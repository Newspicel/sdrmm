use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use arc_swap::ArcSwap;
use num_complex::Complex;
use sdrmm_device::{
    DeviceError, Faults, LaneMark, PlaybackShared, RxSink, SdrDevice, Worker,
    check_stream_settings, single_rx_sink,
};
use sdrmm_recorder::{SigmfCapture, SigmfError, SigmfReader};
use sdrmm_wire::{
    Capabilities, DcArtifact, DeviceSettings, Duplex, ExtraSetting, ExtraValue, Range, Readout,
    StreamScope,
};

use crate::{BLOCK_SECS, DRIVER_ID, recorded_center};

pub const LOOP_SETTING: &str = "loop";

const ROOM_POLL: Duration = Duration::from_millis(1);

#[derive(Clone, Copy)]
struct PlaybackParams {
    looping: bool,
}

pub struct FilePlayback {
    stem: PathBuf,
    sample_rate: f64,
    playback_speed: f64,
    capabilities: Capabilities,
    settings: DeviceSettings,
    shared: Arc<ArcSwap<PlaybackParams>>,
    transport: Arc<PlaybackShared>,
    centers: Arc<RecordedCenters>,
    worker: Worker,
}

/// The centers a recording was taken at, by the sample each took hold on. The nominal one is
/// what the device reports for the whole recording.
struct RecordedCenters {
    nominal_hz: f64,
    changes: Vec<(u64, f64)>,
}

impl RecordedCenters {
    fn of(captures: &[SigmfCapture]) -> Result<Self, DeviceError> {
        let nominal_hz = captures
            .first()
            .and_then(|capture| capture.frequency)
            .unwrap_or(0.0);
        let mut changes: Vec<(u64, f64)> = captures
            .iter()
            .filter_map(|capture| Some((capture.sample_start, capture.frequency?)))
            .collect();
        if let Some((_, center_hz)) = changes.iter().find(|(_, hz)| !hz.is_finite()) {
            return Err(DeviceError::Unsupported(format!(
                "recorded center_hz {center_hz}"
            )));
        }
        changes.sort_by_key(|(at, _)| *at);
        changes.dedup_by(|later, kept| {
            let same_sample = later.0 == kept.0;
            if same_sample {
                kept.1 = later.1;
            }
            same_sample
        });
        if changes.first().is_none_or(|(at, _)| *at > 0) {
            changes.insert(0, (0, nominal_hz));
        }
        changes.dedup_by_key(|(_, center_hz)| *center_hz);
        Ok(Self {
            nominal_hz,
            changes,
        })
    }

    fn moves(&self) -> bool {
        self.changes.len() > 1
    }

    fn begun(&self, sample: u64) -> usize {
        self.changes.partition_point(|(at, _)| *at <= sample)
    }

    fn at(&self, sample: u64) -> f64 {
        self.begun(sample)
            .checked_sub(1)
            .map_or(self.nominal_hz, |change| self.changes[change].1)
    }

    fn shift_at(&self, sample: u64) -> f64 {
        self.at(sample) - self.nominal_hz
    }

    fn samples_to_change(&self, sample: u64) -> usize {
        self.changes
            .get(self.begun(sample))
            .map_or(usize::MAX, |(at, _)| {
                usize::try_from(at - sample).unwrap_or(usize::MAX)
            })
    }
}

impl FilePlayback {
    pub fn open(stem: &Path) -> Result<Self, DeviceError> {
        Self::open_at_speed(stem, 1.0)
    }

    pub(crate) fn open_at_speed(stem: &Path, playback_speed: f64) -> Result<Self, DeviceError> {
        let reader = SigmfReader::open(stem).map_err(|err| open_error(stem, err))?;
        let meta = reader.meta();
        let Some(sample_rate) = meta.global.sample_rate else {
            return Err(DeviceError::Unsupported(
                "recording has no core:sample_rate".to_string(),
            ));
        };
        if !sample_rate.is_finite() || sample_rate <= 0.0 {
            return Err(DeviceError::Unsupported(format!(
                "recorded sample_rate {sample_rate}"
            )));
        }
        let centers = Arc::new(RecordedCenters::of(&meta.captures)?);
        let center_hz = centers.nominal_hz;
        let capabilities = Capabilities {
            freq_ranges: vec![Range {
                min: center_hz,
                max: center_hz,
                step: None,
            }],
            sample_rates: vec![sample_rate],
            sample_rate_ranges: Vec::new(),
            gains: Vec::new(),
            antennas: Vec::new(),
            bandwidths: Vec::new(),
            bandwidth_ranges: Vec::new(),
            bandwidth_auto: false,
            bias_tee: false,
            agc: sdrmm_wire::Agc::None,
            extra: vec![ExtraSetting::bool(LOOP_SETTING, "Loop", true)],
            ppm: false,
            duplex: Duplex::RxOnly,
            rx_streams: 1,
            tx_streams: 0,
            per_stream: StreamScope::default(),
            directional: None,
            dc_artifact: DcArtifact::None,
            hardware_sweep: false,
            coherence: sdrmm_wire::Coherence::None,
            noise_source: sdrmm_wire::NoiseSource::None,
            retune_keeps_phase: false,
            rx_inputs: Vec::new(),
            clean_fraction: None,
            bank: None,
        };
        let settings = DeviceSettings {
            center_hz: Some(center_hz),
            sample_rate: Some(sample_rate),
            extra: vec![ExtraValue {
                name: LOOP_SETTING.to_string(),
                value: serde_json::Value::Bool(true),
            }],
            ..DeviceSettings::default()
        };
        Ok(Self {
            stem: stem.to_path_buf(),
            sample_rate,
            playback_speed,
            capabilities,
            settings,
            shared: Arc::new(ArcSwap::from_pointee(PlaybackParams { looping: true })),
            transport: Arc::new(PlaybackShared::new(reader.total_samples())),
            centers,
            worker: Worker::new(),
        })
    }

    fn looping(&self) -> bool {
        self.settings
            .extra
            .iter()
            .find(|extra| extra.name == LOOP_SETTING)
            .and_then(|extra| extra.value.as_bool())
            .unwrap_or(true)
    }
}

struct Progress<'a> {
    transport: &'a PlaybackShared,
    centers: &'a RecordedCenters,
    start: u64,
    generation: u64,
}

/// Hands a block over a real-time piece at a time, waiting for room rather than overwriting
/// capture the DSP has not read yet. A recording is not a radio: nothing behind it insists on
/// wall-clock time, so the reader is the one that waits. Returns false when the stream was asked
/// to stop.
///
/// The position is published before the piece it covers reaches the sink, never after: a pause
/// landing between the two would otherwise freeze the transport behind capture already played
/// and replay it on resume.
fn hand_over(
    sink: &mut RxSink,
    block: &[Complex<f32>],
    piece: usize,
    running: &AtomicBool,
    progress: &Progress<'_>,
    told_hz: &mut f64,
) -> bool {
    let mut sent = 0;
    while sent < block.len() {
        if !running.load(Ordering::Acquire) {
            return false;
        }
        let at = progress.start + sent as u64;
        let want = piece
            .min(block.len() - sent)
            .min(progress.centers.samples_to_change(at));
        if sink.room().is_some_and(|room| room.free() < want) {
            if progress.transport.seek_pending() {
                return true;
            }
            std::thread::sleep(ROOM_POLL);
            continue;
        }
        let end = sent + want;
        progress
            .transport
            .set_position(progress.start + end as u64, progress.generation);
        let by_hz = progress.centers.shift_at(at);
        if by_hz != *told_hz {
            sink.mark(LaneMark::Shifted { by_hz });
            *told_hz = by_hz;
        }
        sink.push(&block[sent..end]);
        sent = end;
    }
    true
}

fn open_error(stem: &Path, err: SigmfError) -> DeviceError {
    match err {
        SigmfError::Io(io) if io.kind() == std::io::ErrorKind::NotFound => {
            DeviceError::NotFound(format!(
                "{DRIVER_ID}:{}",
                stem.file_name().unwrap_or(stem.as_os_str()).display()
            ))
        }
        SigmfError::UnsupportedDatatype(_) => DeviceError::Unsupported(err.to_string()),
        other => DeviceError::Io(other.to_string()),
    }
}

impl SdrDevice for FilePlayback {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    fn settings(&self) -> &DeviceSettings {
        &self.settings
    }

    fn apply(&mut self, settings: &DeviceSettings) -> Result<(), DeviceError> {
        check_stream_settings(settings, &self.capabilities)?;
        if let Some(rate) = settings.sample_rate
            && !self.capabilities.sample_rates.contains(&rate)
        {
            return Err(DeviceError::Unsupported(format!(
                "sample_rate {rate}: a recording plays at its recorded rate"
            )));
        }
        if let Some(f) = settings.center_hz
            && !self
                .capabilities
                .freq_ranges
                .iter()
                .any(|r| r.min <= f && f <= r.max)
        {
            return Err(DeviceError::Unsupported(format!(
                "center_hz {f}: a recording is pinned to its recorded center"
            )));
        }
        if settings.agc.is_some() {
            return Err(DeviceError::Unsupported(
                "agc: a recording has no AGC".to_string(),
            ));
        }
        for extra in &settings.extra {
            if extra.name != LOOP_SETTING {
                return Err(DeviceError::Unsupported(format!("extra `{}`", extra.name)));
            }
            if !extra.value.is_boolean() {
                return Err(DeviceError::Unsupported(format!(
                    "`{LOOP_SETTING}` must be a boolean, got {}",
                    extra.value
                )));
            }
        }
        self.settings.merge_from(settings);
        self.shared.store(Arc::new(PlaybackParams {
            looping: self.looping(),
        }));
        Ok(())
    }

    fn rx_start(&mut self, sinks: Vec<RxSink>) -> Result<(), DeviceError> {
        let mut sink = single_rx_sink(sinks)?;
        let shared = self.shared.clone();
        let transport = self.transport.clone();
        let stem = self.stem.clone();
        let centers = self.centers.clone();
        let sample_rate = self.sample_rate;
        let playback_speed = self.playback_speed;
        let faults = Faults::of([&sink]);
        self.worker
            .start("sdrmm-playback-rx", faults, move |running| {
                let mut reader = match SigmfReader::open(&stem) {
                    Ok(reader) => reader,
                    Err(err) => {
                        sink.fail(DeviceError::Io(err.to_string()));
                        return;
                    }
                };
                let piece = ((sample_rate * BLOCK_SECS).round() as usize).max(1);
                let n = ((piece as f64 * playback_speed).round() as usize).max(1);
                let mut block = vec![Complex::new(0.0f32, 0.0); n];
                let mut told_hz = 0.0;
                let mut next = Instant::now();
                'stream: while running.load(Ordering::Acquire) {
                    let params = *shared.load_full();
                    let position_generation = transport.position_generation();
                    if let Some(target) = transport.take_seek()
                        && let Err(err) = reader.seek_to(target)
                    {
                        sink.fail(DeviceError::Io(err.to_string()));
                        return;
                    }
                    if transport.paused() {
                        std::thread::sleep(Duration::from_secs_f64(BLOCK_SECS));
                        next = Instant::now();
                        continue;
                    }
                    let mut filled = 0;
                    let mut at_end = false;
                    while filled < block.len() {
                        match reader.read_block(&mut block[filled..]) {
                            Ok(0) if params.looping && reader.total_samples() > 0 => {
                                if filled > 0 {
                                    break;
                                }
                                if let Err(err) = reader.rewind() {
                                    sink.fail(DeviceError::Io(err.to_string()));
                                    return;
                                }
                            }
                            Ok(0) => {
                                at_end = true;
                                break;
                            }
                            Ok(read) => filled += read,
                            Err(err) => {
                                sink.fail(DeviceError::Io(err.to_string()));
                                return;
                            }
                        }
                    }
                    let progress = Progress {
                        transport: &transport,
                        centers: &centers,
                        start: reader.position().saturating_sub(filled as u64),
                        generation: position_generation,
                    };
                    if filled > 0
                        && !hand_over(
                            &mut sink,
                            &block[..filled],
                            piece,
                            running,
                            &progress,
                            &mut told_hz,
                        )
                    {
                        return;
                    }
                    if at_end {
                        sink.mark(LaneMark::Ended);
                        while running.load(Ordering::Acquire) {
                            std::thread::sleep(Duration::from_secs_f64(BLOCK_SECS));
                            if shared.load_full().looping || transport.seek_pending() {
                                next = Instant::now();
                                continue 'stream;
                            }
                        }
                        return;
                    }

                    next += Duration::from_secs_f64(filled as f64 / sample_rate / playback_speed);
                    let now = Instant::now();
                    if next > now {
                        std::thread::sleep(next - now);
                    } else {
                        next = now;
                    }
                }
            })
    }

    fn rx_stop(&mut self) {
        self.worker.stop();
    }

    fn playback(&self) -> Option<Arc<PlaybackShared>> {
        Some(self.transport.clone())
    }

    fn readouts(&self) -> Result<Vec<Readout>, DeviceError> {
        if !self.centers.moves() {
            return Ok(Vec::new());
        }
        let playing = self.transport.status().position_samples.saturating_sub(1);
        Ok(vec![recorded_center(self.centers.at(playing))])
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, sync::mpsc, time::Duration};

    use sdrmm_device::SinkRoom;
    use sdrmm_recorder::{SigmfWriter, data_path, meta_path};
    use sdrmm_wire::{AgcSetting, PlaybackAction, PlaybackRequest, StreamSettings};
    use tempfile::TempDir;

    use super::*;

    fn tone(n: usize) -> Vec<Complex<f32>> {
        (0..n)
            .map(|i| {
                let phase = i as f32 * 0.01;
                Complex::new(phase.cos(), phase.sin())
            })
            .collect()
    }

    fn record(dir: &Path, name: &str, samples: &[Complex<f32>]) -> PathBuf {
        let stem = dir.join(name);
        let mut writer = SigmfWriter::create(&stem, 250_000.0, 100_000_000.0, "test").unwrap();
        writer.write_block(samples).unwrap();
        writer.finalize().unwrap();
        stem
    }

    fn loop_setting(on: bool) -> DeviceSettings {
        DeviceSettings {
            extra: vec![ExtraValue {
                name: LOOP_SETTING.to_string(),
                value: serde_json::Value::Bool(on),
            }],
            ..DeviceSettings::default()
        }
    }

    fn start(dev: &mut FilePlayback) -> mpsc::Receiver<Vec<Complex<f32>>> {
        let (tx, rx) = mpsc::channel();
        dev.rx_start(vec![RxSink::new(move |s, _| {
            let _ = tx.send(s.to_vec());
        })])
        .unwrap();
        rx
    }

    fn collect(rx: &mpsc::Receiver<Vec<Complex<f32>>>, at_least: usize) -> Vec<Complex<f32>> {
        let mut out = Vec::new();
        while out.len() < at_least {
            out.extend(rx.recv_timeout(Duration::from_secs(2)).unwrap());
        }
        out
    }

    fn assert_bits_eq(a: &[Complex<f32>], b: &[Complex<f32>]) {
        assert_eq!(a.len(), b.len());
        for (i, (x, y)) in a.iter().zip(b).enumerate() {
            assert_eq!(x.re.to_bits(), y.re.to_bits(), "re mismatch at {i}");
            assert_eq!(x.im.to_bits(), y.im.to_bits(), "im mismatch at {i}");
        }
    }

    fn transport(action: PlaybackAction, position_samples: Option<u64>) -> PlaybackRequest {
        PlaybackRequest {
            action,
            position_samples,
        }
    }

    fn start_with_room(
        dev: &mut FilePlayback,
        room: Arc<SinkRoom>,
    ) -> mpsc::Receiver<Vec<Complex<f32>>> {
        let (tx, rx) = mpsc::channel();
        let taken = room.clone();
        dev.rx_start(vec![
            RxSink::new(move |s: &[Complex<f32>], _| {
                taken.took(s.len());
                let _ = tx.send(s.to_vec());
            })
            .with_room(room),
        ])
        .unwrap();
        rx
    }

    #[test]
    fn a_recording_waits_for_room_rather_than_outrunning_what_reads_it() {
        let dir = TempDir::new().unwrap();
        let recorded = tone(250_000);
        let stem = record(dir.path(), "backpressure", &recorded);

        let piece = (250_000.0 * BLOCK_SECS) as usize;
        let mut dev = FilePlayback::open_at_speed(&stem, 20.0).unwrap();
        let room = Arc::new(SinkRoom::new(0));
        let rx = start_with_room(&mut dev, room.clone());

        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
        room.freed(piece - 1);
        assert!(
            rx.recv_timeout(Duration::from_millis(200)).is_err(),
            "less room than a piece is no room at all"
        );

        room.freed(1);
        let first = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(first.len(), piece, "a full ring is never overwritten");
        assert_bits_eq(&first, &recorded[..piece]);
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());

        room.freed(recorded.len());
        let played = collect(&rx, piece);
        assert_bits_eq(&played[..piece], &recorded[piece..piece * 2]);
        dev.rx_stop();
    }

    #[test]
    fn pause_stops_consuming_and_play_resumes_where_it_stopped() {
        let dir = TempDir::new().unwrap();
        let recorded = tone(250_000);
        let stem = record(dir.path(), "paused", &recorded);

        let mut dev = FilePlayback::open(&stem).unwrap();
        let control = dev.playback().expect("a recording has a transport");
        assert_eq!(control.status().total_samples, 250_000);

        let rx = start(&mut dev);
        let before = collect(&rx, 1);
        control.control(&transport(PlaybackAction::Pause, None));

        while rx.recv_timeout(Duration::from_millis(200)).is_ok() {}
        let at_pause = control.status();
        assert!(at_pause.paused);
        assert!(at_pause.position_samples >= before.len() as u64);
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());

        control.control(&transport(PlaybackAction::Play, None));
        let after = collect(&rx, 1);
        assert!(!control.status().paused);
        assert!(
            control.status().position_samples > at_pause.position_samples,
            "playback resumed"
        );
        assert!(!after.is_empty());
        dev.rx_stop();
    }

    #[test]
    fn the_position_is_published_before_the_samples_reach_the_sink() {
        let dir = TempDir::new().unwrap();
        let recorded = tone(50_000);
        let stem = record(dir.path(), "ahead", &recorded);

        let mut dev = FilePlayback::open(&stem).unwrap();
        let control = dev.playback().unwrap();
        let seen = control;
        let (tx, rx) = mpsc::channel();
        let mut delivered = 0u64;
        dev.rx_start(vec![RxSink::new(move |s: &[Complex<f32>], _| {
            delivered += s.len() as u64;
            let _ = tx.send((delivered, seen.status().position_samples));
        })])
        .unwrap();

        for _ in 0..4 {
            let (delivered, position) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
            assert!(
                position >= delivered,
                "transport reports {position} with {delivered} already played"
            );
        }
        dev.rx_stop();
    }

    #[test]
    fn stop_pauses_and_rewinds_so_play_starts_over() {
        let dir = TempDir::new().unwrap();
        let recorded = tone(250_000);
        let stem = record(dir.path(), "stopped", &recorded);

        let mut dev = FilePlayback::open(&stem).unwrap();
        let control = dev.playback().unwrap();
        let rx = start(&mut dev);
        collect(&rx, 1);

        control.control(&transport(PlaybackAction::Stop, None));
        while rx.recv_timeout(Duration::from_millis(200)).is_ok() {}
        let stopped = control.status();
        assert!(stopped.paused);
        assert_eq!(stopped.position_samples, 0);

        control.control(&transport(PlaybackAction::Play, None));
        assert_bits_eq(&recorded[..1_000], &collect(&rx, 1_000)[..1_000]);
        dev.rx_stop();
    }

    #[test]
    fn a_seek_replays_from_exactly_that_sample() {
        let dir = TempDir::new().unwrap();
        let recorded = tone(250_000);
        let stem = record(dir.path(), "sought", &recorded);

        let mut dev = FilePlayback::open(&stem).unwrap();
        let control = dev.playback().unwrap();
        control.control(&transport(PlaybackAction::Pause, None));
        let rx = start(&mut dev);
        while rx.recv_timeout(Duration::from_millis(200)).is_ok() {}

        control.control(&transport(PlaybackAction::Seek, Some(100_000)));
        assert_eq!(control.status().position_samples, 100_000);
        control.control(&transport(PlaybackAction::Play, None));

        assert_bits_eq(&recorded[100_000..101_000], &collect(&rx, 1_000)[..1_000]);
        dev.rx_stop();
    }

    #[test]
    fn seeking_back_wakes_a_transport_parked_at_the_end() {
        let dir = TempDir::new().unwrap();
        let recorded = tone(2_000);
        let stem = record(dir.path(), "parked", &recorded);

        let mut dev = FilePlayback::open(&stem).unwrap();
        dev.apply(&loop_setting(false)).unwrap();
        let control = dev.playback().unwrap();
        let rx = start(&mut dev);
        assert_bits_eq(&recorded, &collect(&rx, 2_000));
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());

        control.control(&transport(PlaybackAction::Seek, Some(0)));
        assert_bits_eq(&recorded, &collect(&rx, 2_000));
        dev.rx_stop();
    }

    #[test]
    fn the_reported_position_follows_playback_and_wraps_with_the_loop() {
        let dir = TempDir::new().unwrap();
        let recorded = tone(50_000);
        let stem = record(dir.path(), "position", &recorded);

        let mut dev = FilePlayback::open(&stem).unwrap();
        let control = dev.playback().unwrap();
        let rx = start(&mut dev);

        collect(&rx, 25_000);
        let status = control.status();
        assert!(status.position_samples > 0);
        assert!(status.position_samples <= 50_000, "never past the end");

        collect(&rx, 100_000);
        assert!(control.status().position_samples <= 50_000);
        dev.rx_stop();
    }

    #[test]
    fn plays_exact_samples_once_then_parks() {
        let dir = TempDir::new().unwrap();
        let recorded = tone(10_000);
        let stem = record(dir.path(), "once", &recorded);

        let mut dev = FilePlayback::open(&stem).unwrap();
        dev.apply(&loop_setting(false)).unwrap();
        let rx = start(&mut dev);
        assert_bits_eq(&recorded, &collect(&rx, 10_000));
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
        dev.rx_stop();

        let rx = start(&mut dev);
        assert_bits_eq(&recorded, &collect(&rx, 10_000));
        dev.rx_stop();
    }

    #[test]
    fn a_recording_played_once_says_where_it_ends() {
        use sdrmm_device::{LaneEvent, SinkItem};

        let dir = TempDir::new().unwrap();
        let stem = record(dir.path(), "ends", &tone(10_000));
        let mut dev = FilePlayback::open(&stem).unwrap();
        dev.apply(&loop_setting(false)).unwrap();
        let (tx, rx) = mpsc::channel();
        dev.rx_start(vec![RxSink::with_items(
            move |item: SinkItem<'_>| {
                let _ = tx.send(match item {
                    SinkItem::Samples { samples, .. } => Ok(samples.len()),
                    SinkItem::Event(event) => Err(event),
                });
            },
            |_| {},
        )])
        .unwrap();
        let mut played = 0;
        let end = loop {
            match rx.recv_timeout(Duration::from_secs(2)).unwrap() {
                Ok(samples) => played += samples,
                Err(event) => break event,
            }
        };
        assert_eq!(played, 10_000);
        assert_eq!(
            end,
            LaneEvent::Mark {
                at: 10_000,
                mark: LaneMark::Ended
            }
        );
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
        dev.rx_stop();
    }

    #[test]
    fn loop_wraps_to_sample_zero_exactly() {
        let dir = TempDir::new().unwrap();
        let recorded = tone(1_000);
        let stem = record(dir.path(), "looped", &recorded);

        let mut dev = FilePlayback::open(&stem).unwrap();
        let rx = start(&mut dev);
        let streamed = collect(&rx, 12_000);
        dev.rx_stop();
        for (i, sample) in streamed.iter().enumerate() {
            let expected = recorded[i % recorded.len()];
            assert_eq!(
                sample.re.to_bits(),
                expected.re.to_bits(),
                "re mismatch at {i}"
            );
            assert_eq!(
                sample.im.to_bits(),
                expected.im.to_bits(),
                "im mismatch at {i}"
            );
        }
    }

    #[test]
    fn accelerated_playback_keeps_the_real_time_wake_up_rate() {
        const SPEED: f64 = 8.0;
        let dir = TempDir::new().unwrap();
        let recorded = tone(300_000);
        let stem = record(dir.path(), "accelerated", &recorded);

        let mut real_time = FilePlayback::open(&stem).unwrap();
        let rx = start(&mut real_time);
        let block = rx.recv_timeout(Duration::from_secs(2)).unwrap().len();
        real_time.rx_stop();
        assert_eq!(block, (250_000.0 * BLOCK_SECS) as usize);

        let mut fast = FilePlayback::open_at_speed(&stem, SPEED).unwrap();
        let rx = start(&mut fast);
        let mut fast_block = Vec::new();
        while fast_block.len() < block * SPEED as usize {
            let piece = rx.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(piece.len(), block, "a real-time piece at a time");
            fast_block.extend(piece);
        }
        fast.rx_stop();

        assert_eq!(fast_block.len(), block * SPEED as usize);
        assert_bits_eq(&recorded[..fast_block.len()], &fast_block);
    }

    #[test]
    fn pins_capabilities_to_the_recording() {
        let dir = TempDir::new().unwrap();
        let stem = record(dir.path(), "pinned", &tone(10));

        let dev = FilePlayback::open(&stem).unwrap();
        let caps = dev.capabilities();
        assert_eq!(caps.sample_rates, vec![250_000.0]);
        assert_eq!(caps.freq_ranges.len(), 1);
        assert_eq!(caps.freq_ranges[0].min, 100_000_000.0);
        assert_eq!(caps.freq_ranges[0].max, 100_000_000.0);
        assert!(matches!(
            &caps.extra[..],
            [ExtraSetting::Bool { name, label: Some(label), default: true, .. }]
                if name == LOOP_SETTING && label == "Loop"
        ));
        assert_eq!(caps.freq_ranges[0].min, caps.freq_ranges[0].max);
        assert!(!caps.ppm);
        assert_eq!(dev.settings().center_hz, Some(100_000_000.0));
        assert_eq!(dev.settings().sample_rate, Some(250_000.0));
    }

    #[test]
    fn rejects_retune_rate_change_and_bad_extras() {
        let dir = TempDir::new().unwrap();
        let stem = record(dir.path(), "fixed", &tone(10));
        let mut dev = FilePlayback::open(&stem).unwrap();

        for bad in [
            DeviceSettings {
                sample_rate: Some(2_048_000.0),
                ..DeviceSettings::default()
            },
            DeviceSettings {
                center_hz: Some(101_000_000.0),
                ..DeviceSettings::default()
            },
            DeviceSettings {
                agc: Some(AgcSetting::switched(true)),
                ..DeviceSettings::default()
            },
            DeviceSettings {
                extra: vec![ExtraValue {
                    name: LOOP_SETTING.to_string(),
                    value: serde_json::json!("yes"),
                }],
                ..DeviceSettings::default()
            },
            DeviceSettings {
                streams: vec![StreamSettings {
                    stream: 0,
                    center_hz: Some(100_000_000.0),
                    ..StreamSettings::default()
                }],
                ..DeviceSettings::default()
            },
        ] {
            assert!(
                matches!(dev.apply(&bad), Err(DeviceError::Unsupported(_))),
                "must reject {bad:?}"
            );
        }
        assert!(dev.looping());

        dev.apply(&DeviceSettings {
            center_hz: Some(100_000_000.0),
            sample_rate: Some(250_000.0),
            ..DeviceSettings::default()
        })
        .unwrap();
        dev.apply(&loop_setting(false)).unwrap();
        assert!(!dev.looping());
        assert_eq!(dev.settings().extra.len(), 1);
    }

    #[test]
    fn open_missing_recording_is_not_found() {
        let dir = TempDir::new().unwrap();
        let stem = dir.path().join("nope");
        match FilePlayback::open(&stem) {
            Err(DeviceError::NotFound(id)) => {
                assert_eq!(id, "recording:nope");
            }
            Err(other) => panic!("expected NotFound, got {other:?}"),
            Ok(_) => panic!("expected NotFound, got a device"),
        }
    }

    #[test]
    fn open_corrupt_meta_is_io() {
        let dir = TempDir::new().unwrap();
        let stem = dir.path().join("corrupt");
        fs::write(meta_path(&stem), "not json").unwrap();
        fs::write(data_path(&stem), []).unwrap();
        assert!(matches!(FilePlayback::open(&stem), Err(DeviceError::Io(_))));
    }

    #[test]
    fn open_rejects_foreign_datatype_and_bad_rate() {
        let dir = TempDir::new().unwrap();
        for (name, meta) in [
            (
                "foreign",
                r#"{"global":{"core:datatype":"ci16_le","core:version":"1.2.6","core:sample_rate":48000.0},"captures":[]}"#,
            ),
            (
                "zero_rate",
                r#"{"global":{"core:datatype":"cf32_le","core:version":"1.2.6","core:sample_rate":0.0},"captures":[]}"#,
            ),
            (
                "no_rate",
                r#"{"global":{"core:datatype":"cf32_le","core:version":"1.2.6"},"captures":[]}"#,
            ),
        ] {
            let stem = dir.path().join(name);
            fs::write(meta_path(&stem), meta).unwrap();
            fs::write(data_path(&stem), []).unwrap();
            assert!(
                matches!(FilePlayback::open(&stem), Err(DeviceError::Unsupported(_))),
                "{name} must be rejected"
            );
        }
    }

    #[test]
    fn a_retuned_recording_shows_the_center_in_force() {
        let dir = TempDir::new().unwrap();
        let stem = dir.path().join("retuned");
        let mut writer = SigmfWriter::create(&stem, 250_000.0, 100e6, "test").unwrap();
        writer.write_block(&tone(100)).unwrap();
        writer.add_capture(88.5e6);
        writer.write_block(&tone(100)).unwrap();
        writer.finalize().unwrap();

        let dev = FilePlayback::open(&stem).unwrap();
        let control = dev.playback().unwrap();
        for (at, center_hz) in [(0, 100e6), (100, 100e6), (101, 88.5e6), (200, 88.5e6)] {
            control.control(&transport(PlaybackAction::Seek, Some(at)));
            assert_eq!(
                dev.readouts().unwrap(),
                [recorded_center(center_hz)],
                "{at}"
            );
        }

        let still = FilePlayback::open(&record(dir.path(), "still", &tone(10))).unwrap();
        assert!(still.readouts().unwrap().is_empty());
    }

    const RETUNED_AT: usize = 9_000;

    fn retuned_recording(dir: &Path, samples: &[Complex<f32>]) -> PathBuf {
        let stem = dir.join("moved");
        let mut writer = SigmfWriter::create(&stem, 250_000.0, 100e6, "test").unwrap();
        writer.write_block(&samples[..RETUNED_AT]).unwrap();
        writer.add_capture(88.5e6);
        writer.write_block(&samples[RETUNED_AT..]).unwrap();
        writer.finalize().unwrap();
        stem
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Heard {
        Samples { first: Complex<f32>, len: usize },
        Shifted(f64),
    }

    fn listen(dev: &mut FilePlayback) -> mpsc::Receiver<Heard> {
        use sdrmm_device::{LaneEvent, SinkItem};

        let (tx, rx) = mpsc::channel();
        dev.rx_start(vec![RxSink::with_items(
            move |item: SinkItem<'_>| {
                let heard = match item {
                    SinkItem::Samples { samples, .. } => Heard::Samples {
                        first: samples[0],
                        len: samples.len(),
                    },
                    SinkItem::Event(LaneEvent::Mark {
                        mark: LaneMark::Shifted { by_hz },
                        ..
                    }) => Heard::Shifted(by_hz),
                    SinkItem::Event(_) => return,
                };
                let _ = tx.send(heard);
            },
            |_| {},
        )])
        .unwrap();
        rx
    }

    fn shifts_and_counts(rx: &mpsc::Receiver<Heard>, samples: usize) -> Vec<(f64, usize)> {
        let mut runs = vec![(0.0, 0)];
        let mut heard = 0;
        while heard < samples {
            match rx.recv_timeout(Duration::from_secs(2)).unwrap() {
                Heard::Samples { len, .. } => {
                    heard += len;
                    runs.last_mut().unwrap().1 += len;
                }
                Heard::Shifted(by_hz) => runs.push((by_hz, 0)),
            }
        }
        runs
    }

    #[test]
    fn a_retune_lands_on_its_exact_sample_and_the_loop_takes_it_back() {
        let dir = TempDir::new().unwrap();
        let recorded = tone(20_000);
        let stem = retuned_recording(dir.path(), &recorded);
        for speed in [1.0, 20.0] {
            let mut dev = FilePlayback::open_at_speed(&stem, speed).unwrap();
            let before = dev.settings().clone();
            for _ in 0..2 {
                let rx = listen(&mut dev);
                let runs = shifts_and_counts(&rx, 40_000);
                assert_eq!(
                    runs[..4],
                    [
                        (0.0, RETUNED_AT),
                        (-11.5e6, 20_000 - RETUNED_AT),
                        (0.0, RETUNED_AT),
                        (-11.5e6, 20_000 - RETUNED_AT)
                    ],
                    "at {speed}x"
                );
                dev.rx_stop();
            }
            assert_eq!(*dev.settings(), before);
            assert_eq!(dev.capabilities().freq_ranges.len(), 1);
        }
    }

    #[test]
    fn a_seek_over_a_retune_lands_on_the_center_there() {
        let dir = TempDir::new().unwrap();
        let recorded = tone(20_000);
        let stem = retuned_recording(dir.path(), &recorded);
        let mut dev = FilePlayback::open(&stem).unwrap();
        dev.apply(&loop_setting(false)).unwrap();
        let control = dev.playback().unwrap();
        control.control(&transport(PlaybackAction::Pause, None));
        let rx = listen(&mut dev);
        let mut told = 0.0;
        for (target, by_hz) in [(12_000_u64, -11.5e6), (15_000, -11.5e6), (100, 0.0)] {
            control.control(&transport(PlaybackAction::Seek, Some(target)));
            control.control(&transport(PlaybackAction::Play, None));
            loop {
                match rx.recv_timeout(Duration::from_secs(2)).unwrap() {
                    Heard::Shifted(by_hz) => told = by_hz,
                    Heard::Samples { first, .. } if first == recorded[target as usize] => break,
                    Heard::Samples { .. } => {}
                }
            }
            control.control(&transport(PlaybackAction::Pause, None));
            assert_eq!(told, by_hz, "at {target}");
        }
        dev.rx_stop();
    }

    #[test]
    fn a_pause_says_nothing_about_the_center() {
        let dir = TempDir::new().unwrap();
        let recorded = tone(250_000);
        let stem = retuned_recording(dir.path(), &recorded);
        let mut dev = FilePlayback::open(&stem).unwrap();
        let control = dev.playback().unwrap();
        control.control(&transport(PlaybackAction::Seek, Some(10_000)));
        let rx = listen(&mut dev);
        shifts_and_counts(&rx, 1);
        control.control(&transport(PlaybackAction::Pause, None));
        while rx.recv_timeout(Duration::from_millis(200)).is_ok() {}
        control.control(&transport(PlaybackAction::Play, None));
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            Heard::Samples { .. }
        ));
        dev.rx_stop();
    }

    fn capture_at(sample_start: u64, frequency: Option<f64>) -> SigmfCapture {
        SigmfCapture {
            sample_start,
            frequency,
            ..SigmfCapture::default()
        }
    }

    #[test]
    fn captures_out_of_order_or_doubled_still_name_one_center_a_sample() {
        let centers = RecordedCenters::of(&[
            capture_at(0, Some(100e6)),
            capture_at(300, Some(103e6)),
            capture_at(100, Some(101e6)),
            capture_at(100, Some(102e6)),
            capture_at(200, None),
        ])
        .unwrap();
        for (sample, center_hz, ahead) in [
            (0, 100e6, 100),
            (99, 100e6, 1),
            (100, 102e6, 200),
            (299, 102e6, 1),
            (300, 103e6, usize::MAX),
        ] {
            assert_eq!(centers.at(sample), center_hz, "{sample}");
            assert_eq!(centers.samples_to_change(sample), ahead, "{sample}");
        }

        let late = RecordedCenters::of(&[capture_at(0, None), capture_at(50, Some(7e6))]).unwrap();
        assert_eq!((late.shift_at(49), late.shift_at(50)), (0.0, 7e6));
        assert!(RecordedCenters::of(&[]).is_ok_and(|centers| !centers.moves()));
        for center_hz in [f64::NAN, f64::INFINITY] {
            assert!(matches!(
                RecordedCenters::of(&[capture_at(0, Some(100e6)), capture_at(10, Some(center_hz))]),
                Err(DeviceError::Unsupported(_))
            ));
        }
    }

    #[test]
    fn empty_recording_streams_nothing() {
        let dir = TempDir::new().unwrap();
        let stem = record(dir.path(), "empty", &[]);
        let mut dev = FilePlayback::open(&stem).unwrap();
        let rx = start(&mut dev);
        assert!(rx.recv_timeout(Duration::from_millis(150)).is_err());
        dev.rx_stop();
    }

    #[test]
    fn vanished_data_surfaces_through_the_fatal_handler() {
        let dir = TempDir::new().unwrap();
        let stem = record(dir.path(), "vanishing", &tone(10));
        let mut dev = FilePlayback::open(&stem).unwrap();
        fs::remove_file(data_path(&stem)).unwrap();

        let (tx, rx) = mpsc::channel();
        dev.rx_start(vec![RxSink::with_fatal_handler(
            |_, _| {},
            move |err| {
                let _ = tx.send(err);
            },
        )])
        .unwrap();
        let err = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(err, DeviceError::Io(_)));
        dev.rx_stop();
    }
}
