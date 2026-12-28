use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
};

use arc_swap::ArcSwapOption;
use sdrmm_device::{Latency, Stop};
use sdrmm_recorder::{AudioWriter, create_unique};
use sdrmm_wire::{AudioRecordingStatus, ServerEvent, StateScope};
use tokio::sync::broadcast;

use crate::{
    EngineError,
    armed::{Armed, Writer},
    audio::{PcmBlock, PcmPayload},
    recording::{ArmedTake, Take, queue_depth, ready_dir},
    supervise::{Received, receive},
};

#[derive(Debug, Default)]
pub(crate) struct AudioRecordingShared {
    frames: AtomicU64,
    bytes: AtomicU64,
    error: OnceLock<String>,
    publication_failed: AtomicBool,
    skip_silence: AtomicBool,
    /// The file the take went on in once its first one was full.
    part: ArcSwapOption<String>,
}

impl AudioRecordingShared {
    pub(crate) fn frames(&self) -> u64 {
        self.frames.load(Ordering::Relaxed)
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }

    pub(crate) fn error(&self) -> Option<String> {
        self.error.get().cloned().or_else(|| {
            self.publication_failed
                .load(Ordering::Relaxed)
                .then(|| "audio publication queue overflow or worker stopped".to_owned())
        })
    }

    pub(crate) fn fail(&self, message: String) {
        let _ = self.error.set(message);
    }

    pub(crate) fn skips_silence(&self) -> bool {
        self.skip_silence.load(Ordering::Relaxed)
    }

    pub(crate) fn set_skip_silence(&self, skip: bool) {
        self.skip_silence.store(skip, Ordering::Relaxed);
    }
}

#[derive(Clone)]
pub(crate) struct AudioRecorderTap {
    tx: mpsc::SyncSender<PcmBlock>,
    shared: Arc<AudioRecordingShared>,
}

impl AudioRecorderTap {
    pub(crate) fn publication_failed(&self) {
        self.shared
            .publication_failed
            .store(true, Ordering::Relaxed);
    }

    #[must_use]
    pub(crate) fn push(&self, block: PcmBlock) -> bool {
        match self.tx.try_send(block) {
            Ok(()) => true,
            Err(mpsc::TrySendError::Full(_)) => {
                self.shared
                    .fail("audio recording queue overflow: disk too slow?".to_string());
                false
            }
            Err(mpsc::TrySendError::Disconnected(_)) => {
                self.shared
                    .fail("audio recording writer stopped".to_string());
                false
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct AudioTaps(Arc<[AudioRecorderTap]>);

impl AudioTaps {
    pub(crate) fn of(taps: Vec<AudioRecorderTap>) -> Option<Self> {
        (!taps.is_empty()).then(|| Self(taps.into()))
    }

    pub(crate) fn push(&self, block: &PcmBlock) {
        for tap in self.0.iter() {
            let _ = tap.push(block.clone());
        }
    }

    pub(crate) fn publication_failed(&self) {
        for tap in self.0.iter() {
            tap.publication_failed();
        }
    }
}

pub(crate) fn create_tap(
    device_rate: f64,
    skip_silence: bool,
) -> (
    AudioRecorderTap,
    mpsc::Receiver<PcmBlock>,
    Arc<AudioRecordingShared>,
) {
    let (tx, rx) = mpsc::sync_channel(queue_depth(device_rate));
    let shared = Arc::new(AudioRecordingShared::default());
    shared.set_skip_silence(skip_silence);
    (
        AudioRecorderTap {
            tx,
            shared: shared.clone(),
        },
        rx,
        shared,
    )
}

pub(crate) fn spawn_writer(
    parts: Parts,
    blocks: mpsc::Receiver<PcmBlock>,
    shared: Arc<AudioRecordingShared>,
) -> Result<Writer, EngineError> {
    let failed = shared.clone();
    Writer::spawn(
        "sdrmm-audiorec",
        Latency::Ordinary,
        move |fault| failed.fail(fault),
        move |stop| write_loop(parts, &blocks, &shared, &stop),
    )
    .map_err(|e| EngineError::RecordingIo(format!("spawn audio recording thread: {e}")))
}

/// The files one take fills, each up to what a WAV holds. `stem` names them all, and `events`
/// hears when the library gained one.
pub(crate) struct Parts {
    writer: AudioWriter,
    stem: String,
    events: broadcast::Sender<ServerEvent>,
    max_frames: u64,
}

impl Parts {
    fn new(writer: AudioWriter, stem: String, events: broadcast::Sender<ServerEvent>) -> Self {
        Self {
            max_frames: writer.frames_left(),
            writer,
            stem,
            events,
        }
    }

    fn write(&mut self, payload: &PcmPayload, shared: &AudioRecordingShared) -> io::Result<()> {
        match payload {
            PcmPayload::Samples(samples) => self.write_frames(samples, shared),
            PcmPayload::Silence(frames) => self.write_silence(*frames, shared),
        }
    }

    fn write_frames(&mut self, mut pcm: &[f32], shared: &AudioRecordingShared) -> io::Result<()> {
        let channels = usize::from(self.writer.channels());
        while !pcm.is_empty() {
            let room = self.room(shared)?.saturating_mul(channels);
            let (now, rest) = pcm.split_at(room.min(pcm.len()));
            self.writer.write_frames(now)?;
            pcm = rest;
        }
        Ok(())
    }

    fn write_silence(
        &mut self,
        mut frames: usize,
        shared: &AudioRecordingShared,
    ) -> io::Result<()> {
        while frames > 0 {
            let now = self.room(shared)?.min(frames);
            self.writer.write_silence(now)?;
            frames -= now;
        }
        Ok(())
    }

    /// The frames the current file still takes, after moving on to the next when it is full.
    fn room(&mut self, shared: &AudioRecordingShared) -> io::Result<usize> {
        if self.frames_left() == 0 {
            self.roll(shared)?;
        }
        Ok(usize::try_from(self.frames_left()).unwrap_or(usize::MAX))
    }

    fn frames_left(&self) -> u64 {
        self.max_frames.saturating_sub(self.writer.frames_written())
    }

    fn roll(&mut self, shared: &AudioRecordingShared) -> io::Result<()> {
        let dir = self.writer.path().parent().unwrap_or_else(|| Path::new(""));
        let next = open_wav(dir, &self.stem, self.writer.channels())?;
        shared.part.store(Some(Arc::new(file_name(next.path()))));
        std::mem::replace(&mut self.writer, next).finalize()?;
        let _ = self.events.send(ServerEvent::StateChanged {
            scope: StateScope::Recordings,
        });
        Ok(())
    }
}

fn open_wav(dir: &Path, stem: &str, channels: u8) -> io::Result<AudioWriter> {
    create_unique(dir, stem, |path| {
        AudioWriter::create(path, sdrmm_decoder::AUDIO_RATE, channels)
    })
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_owned()
}

fn write_loop(
    mut parts: Parts,
    blocks: &mpsc::Receiver<PcmBlock>,
    shared: &AudioRecordingShared,
    stop: &Stop,
) {
    let mut next_frame: Option<u64> = None;
    while let Received::Item(block) = receive(stop, blocks, None) {
        if block.channels != parts.writer.channels() {
            shared.fail(format!(
                "the channel switched to {}-channel audio; a WAV cannot change layout mid-file",
                block.channels
            ));
            break;
        }
        let frames = match &block.payload {
            PcmPayload::Samples(samples) => samples.len() / usize::from(block.channels),
            PcmPayload::Silence(frames) => *frames,
        };
        if let Some(expected) = next_frame
            && block.start_frame > expected
            && !shared.skips_silence()
        {
            let missing = block.start_frame - expected;
            tracing::warn!(missing, "audio recording padding pcm lost upstream");
            if let Err(e) = parts.write_silence(missing as usize, shared) {
                shared.fail(format!("audio recording write failed: {e}"));
                break;
            }
        }
        next_frame = Some(block.start_frame + frames as u64);
        if shared.skips_silence() && matches!(block.payload, PcmPayload::Silence(_)) {
            continue;
        }
        if let Err(e) = parts.write(&block.payload, shared) {
            shared.fail(format!("audio recording write failed: {e}"));
            break;
        }
        shared
            .frames
            .store(parts.writer.frames_written(), Ordering::Relaxed);
        shared
            .bytes
            .store(parts.writer.bytes_written(), Ordering::Relaxed);
    }
    let path = parts.writer.path().to_path_buf();
    let empty = parts.writer.frames_written() == 0;
    if let Err(e) = parts.writer.finalize() {
        shared.fail(format!("audio recording finalize failed: {e}"));
        return;
    }
    if empty && let Err(e) = std::fs::remove_file(&path) {
        tracing::warn!(path = %path.display(), %e, "audio recording could not drop its empty take");
    }
}

#[must_use]
pub fn audio_dir(recordings_dir: &Path) -> PathBuf {
    recordings_dir.join("audio")
}

impl Take<AudioRecordingShared> {
    pub(crate) fn status(
        &self,
        node: String,
        fx: Option<String>,
        channels: u8,
    ) -> AudioRecordingStatus {
        AudioRecordingStatus {
            node,
            fx,
            file: self
                .shared
                .part
                .load()
                .as_deref()
                .unwrap_or(&self.file)
                .clone(),
            started_at: self.started_at.clone(),
            channels,
            frames: self.shared.frames(),
            bytes: self.shared.bytes(),
            error: self.shared.error(),
        }
    }
}

/// What an audio take records and where it lands.
pub(crate) struct WavTake {
    pub(crate) stem: String,
    pub(crate) started_at: jiff::Timestamp,
    pub(crate) channels: u8,
    /// The rate its blocks arrive at, which sizes the queue.
    pub(crate) arrival_rate: f64,
    pub(crate) skip_silence: bool,
    /// Hears when the take goes on in another file.
    pub(crate) events: broadcast::Sender<ServerEvent>,
}

/// Creates an audio take's WAV and starts its writer.
pub(crate) fn arm(
    recordings_dir: Option<&Path>,
    take: &WavTake,
) -> Result<ArmedTake<AudioRecorderTap, AudioRecordingShared>, EngineError> {
    let dir = ready_dir(recordings_dir.map(audio_dir).as_deref())?.to_path_buf();
    let writer = create_writer(&dir, &take.stem, take.channels)?;
    let path = writer.path().to_path_buf();
    let file = file_name(&path);
    let parts = Parts::new(writer, take.stem.clone(), take.events.clone());
    let (tap, blocks, shared) = create_tap(take.arrival_rate, take.skip_silence);
    let writing = shared.clone();
    let armed = Armed::writing(tap, vec![path.clone()], || {
        spawn_writer(parts, blocks, writing)
    })?;
    Ok(ArmedTake::new(armed, path, file, take.started_at, shared))
}

fn create_writer(dir: &Path, stem: &str, channels: u8) -> Result<AudioWriter, EngineError> {
    open_wav(dir, stem, channels)
        .map_err(|e| EngineError::RecordingIo(format!("create {stem} in {}: {e}", dir.display())))
}

#[cfg(test)]
mod tests {
    use sdrmm_recorder::read_audio_info;
    use tempfile::TempDir;

    use super::*;

    const RATE: u32 = 48_000;

    fn parts(writer: AudioWriter) -> Parts {
        let stem = writer.path().file_stem().and_then(|stem| stem.to_str());
        let stem = stem.expect("stem").to_owned();
        Parts::new(writer, stem, broadcast::channel(4).0)
    }

    #[test]
    fn a_full_file_goes_on_in_the_next_without_losing_a_frame() {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("night.wav");
        let writer = AudioWriter::create(&path, RATE, 2).expect("create");
        let mut parts = parts(writer);
        parts.max_frames = 100;
        let mut library = parts.events.subscribe();
        let (tap, blocks, shared) = create_tap(48_000.0, false);
        let mut handle = spawn_writer(parts, blocks, shared.clone()).expect("spawn");

        assert!(tap.push(samples(0, 2, 150)));
        assert!(tap.push(silence(150, 2, 120)));
        drop(tap);
        assert!(handle.finish());

        assert_eq!(shared.error(), None);
        assert_eq!(shared.frames(), 70);
        assert_eq!(
            shared.part.load().as_deref().map(String::as_str),
            Some("night-3.wav")
        );
        for (file, frames) in [("night", 100), ("night-2", 100), ("night-3", 70)] {
            let info = read_audio_info(&dir.path().join(file).with_extension("wav"));
            assert_eq!(info.expect("info").frames, frames, "{file}");
        }
        assert!(matches!(
            library.try_recv(),
            Ok(ServerEvent::StateChanged {
                scope: StateScope::Recordings
            })
        ));
    }

    fn samples(start_frame: u64, channels: u8, frames: usize) -> PcmBlock {
        PcmBlock {
            start_frame,
            channels,
            slot: None,
            payload: PcmPayload::Samples(vec![0.5; frames * usize::from(channels)].into()),
        }
    }

    fn silence(start_frame: u64, channels: u8, frames: usize) -> PcmBlock {
        PcmBlock {
            start_frame,
            channels,
            slot: None,
            payload: PcmPayload::Silence(frames),
        }
    }

    #[test]
    fn the_writer_lays_down_audio_and_squelched_silence_alike() {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("rec.wav");
        let writer = AudioWriter::create(&path, RATE, 1).expect("create");
        let (tap, blocks, shared) = create_tap(48_000.0, false);
        let mut handle = spawn_writer(parts(writer), blocks, shared.clone()).expect("spawn");

        assert!(tap.push(samples(0, 1, 480)));
        assert!(tap.push(silence(480, 1, 480)));
        drop(tap);
        assert!(handle.finish());

        assert_eq!(shared.frames(), 960);
        assert_eq!(shared.bytes(), 1_920);
        assert_eq!(shared.error(), None);
        let info = read_audio_info(&path).expect("info");
        assert_eq!((info.channels, info.frames), (1, 960));
    }

    #[test]
    fn skipping_silence_writes_only_open_squelch_audio_without_padding() {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("skip.wav");
        let writer = AudioWriter::create(&path, RATE, 1).expect("create");
        let (tap, blocks, shared) = create_tap(48_000.0, true);
        let mut handle = spawn_writer(parts(writer), blocks, shared.clone()).expect("spawn");

        assert!(tap.push(samples(0, 1, 480)));
        assert!(tap.push(silence(480, 1, 4_800)));
        assert!(tap.push(samples(5_280, 1, 480)));
        drop(tap);
        assert!(handle.finish());

        assert_eq!(shared.frames(), 960);
        assert_eq!(shared.error(), None);
        let info = read_audio_info(&path).expect("info");
        assert_eq!(info.frames, 960);
    }

    #[test]
    fn a_take_that_caught_no_audio_leaves_no_file_behind() {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("empty.wav");
        let writer = AudioWriter::create(&path, RATE, 1).expect("create");
        let (tap, blocks, shared) = create_tap(48_000.0, true);
        let mut handle = spawn_writer(parts(writer), blocks, shared.clone()).expect("spawn");

        assert!(tap.push(silence(0, 1, 4_800)));
        drop(tap);
        assert!(handle.finish());

        assert_eq!(shared.frames(), 0);
        assert_eq!(shared.error(), None);
        assert!(!path.exists(), "the empty take is gone");
    }

    #[test]
    fn a_layout_change_ends_the_recording_and_says_why() {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("layout.wav");
        let writer = AudioWriter::create(&path, RATE, 1).expect("create");
        let (tap, blocks, shared) = create_tap(48_000.0, false);
        let mut handle = spawn_writer(parts(writer), blocks, shared.clone()).expect("spawn");

        assert!(tap.push(samples(0, 1, 480)));
        assert!(tap.push(samples(480, 2, 480)));
        drop(tap);
        assert!(handle.finish());

        assert!(
            shared.error().expect("fault").contains("layout"),
            "{:?}",
            shared.error()
        );
        let info = read_audio_info(&path).expect("info");
        assert_eq!(
            info.frames, 480,
            "the mono audio before the switch survives"
        );
    }

    #[test]
    fn a_gap_in_the_stamps_is_padded_rather_than_spliced_out() {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("gap.wav");
        let writer = AudioWriter::create(&path, RATE, 1).expect("create");
        let (tap, blocks, shared) = create_tap(48_000.0, false);
        let mut handle = spawn_writer(parts(writer), blocks, shared.clone()).expect("spawn");

        assert!(tap.push(samples(0, 1, 480)));
        assert!(tap.push(samples(1_440, 1, 480)));
        drop(tap);
        assert!(handle.finish());

        assert_eq!(shared.frames(), 1_920);
        assert_eq!(shared.error(), None);
    }

    #[test]
    fn a_full_queue_surfaces_overflow_instead_of_dropping_audio() {
        let (tap, _blocks, shared) = create_tap(48_000.0, false);
        for i in 0..queue_depth(48_000.0) as u64 {
            assert!(tap.push(samples(i * 480, 1, 480)));
        }
        assert!(!tap.push(samples(0, 1, 480)));
        assert!(shared.error().expect("fault").contains("overflow"));
    }

    #[test]
    fn a_dead_writer_surfaces_instead_of_dropping_audio() {
        let (tap, blocks, shared) = create_tap(48_000.0, false);
        drop(blocks);
        assert!(!tap.push(samples(0, 1, 480)));
        assert_eq!(
            shared.error().as_deref(),
            Some("audio recording writer stopped")
        );
    }

    fn wav_take() -> WavTake {
        WavTake {
            stem: "voice".to_owned(),
            started_at: jiff::Timestamp::UNIX_EPOCH,
            channels: 1,
            arrival_rate: 48_000.0,
            skip_silence: false,
            events: broadcast::channel(4).0,
        }
    }

    #[test]
    fn an_armed_take_dropped_unfed_ends_its_writer_and_leaves_no_file() {
        let dir = TempDir::new().expect("tempdir");
        let armed = arm(Some(dir.path()), &wav_take()).expect("armed");
        let counters = Arc::downgrade(&armed.take().shared);
        assert!(armed.take().path.exists());
        drop(armed);
        assert!(counters.upgrade().is_none(), "the writer still runs");
        let left = std::fs::read_dir(audio_dir(dir.path())).expect("audio dir");
        assert_eq!(left.count(), 0);
    }

    #[test]
    fn a_committed_take_keeps_its_wav() {
        let dir = TempDir::new().expect("tempdir");
        let (tap, mut take) = arm(Some(dir.path()), &wav_take()).expect("armed").commit();
        assert!(tap.push(samples(0, 1, 480)));
        drop(tap);
        take.finish();
        assert_eq!(take.file, "voice.wav");
        assert_eq!(take.status("rec".to_owned(), None, 1).frames, 480);
        assert_eq!(read_audio_info(&take.path).expect("info").frames, 480);
    }

    #[test]
    fn a_claimed_name_advances_the_suffix() {
        let dir = TempDir::new().expect("tempdir");
        let names: Vec<String> = (0..3)
            .map(|_| {
                let writer = create_writer(dir.path(), "rec", 1).expect("create");
                let name = writer
                    .path()
                    .file_name()
                    .and_then(|n| n.to_str())
                    .expect("name")
                    .to_owned();
                writer.finalize().expect("finalize");
                name
            })
            .collect();
        assert_eq!(names, ["rec.wav", "rec-2.wav", "rec-3.wav"]);
    }
}
