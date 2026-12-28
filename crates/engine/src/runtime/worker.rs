use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use arc_swap::ArcSwap;

use super::{
    ChannelHost, DspCommand, DspMeta, MAX_LANE_CHANNELS, MAX_LANE_MONITORS, Watch,
    clock::SampleClock,
    dsp_block_len,
    frontend::Frontend,
    relief::{Relief, Turn},
    retire::{Reclaimer, Slot},
    shift::LaneShift,
    subbands::Subbands,
};
use crate::{
    audio_recording::AudioTaps,
    capture_ring::CaptureConsumer,
    metrics::QueueMetrics,
    network_export::NetworkExportTap,
    publishing::{recording::RecordingPublisher, spectrum::SpectrumPublisher},
    recording::RecorderTap,
    spectrum::{SpectrumAnalyzer, SpectrumFrame, Tuning},
    time_machine::TimeMachineTap,
};

const IDLE_PARK: Duration = Duration::from_millis(20);
/// How long blocks may gather before their publishers are woken. A USB radio runs the loop dry
/// after every transfer, about 300 times a second.
const PUBLISH_EVERY: Duration = Duration::from_millis(5);

#[derive(Default)]
pub(crate) struct Waker(OnceLock<std::thread::Thread>);

impl Waker {
    pub(crate) fn adopt_current(&self) {
        let _ = self.0.set(std::thread::current());
    }

    pub(crate) fn wake(&self) {
        if let Some(thread) = self.0.get() {
            thread.unpark();
        }
    }
}

pub(super) struct LaneShared {
    pub(super) meta: Arc<ArcSwap<DspMeta>>,
    pub(super) stop: sdrmm_device::Stop,
    pub(super) stalled_us: Arc<AtomicU64>,
    pub(super) shift: Arc<LaneShift>,
    pub(super) waker: Arc<Waker>,
    pub(super) max_age: Duration,
    pub(super) spectrum_size: usize,
    pub(super) spectrum_metrics: Arc<QueueMetrics>,
}

pub(super) enum Retired {
    Subbands(Box<Subbands>),
    Monitor(Box<crate::monitor::MonitorTap>),
    Channel(Box<ChannelHost>),
    Decoder(Box<dyn sdrmm_decoder::Channel>),
    Recording(Option<RecorderTap>, Option<RecordingPublisher>),
    Network(NetworkExportTap),
    Feed(crate::transmit::TxFeedTap),
    Probe(crate::transmit::ProbeTap),
    History(TimeMachineTap),
    AudioTaps(Option<AudioTaps>),
    /// The time text of a position fix a channel let go, its one part on the heap.
    Position(String),
}

impl Retired {
    pub(super) fn release(self) {
        match self {
            Self::Subbands(bands) => drop(bands),
            Self::Monitor(tap) => drop(tap),
            Self::Channel(host) => drop(host),
            Self::Decoder(decoder) => drop(decoder),
            Self::Recording(tap, publisher) => release_recording(tap, publisher),
            Self::Network(tap) => drop(tap),
            Self::Feed(tap) => drop(tap),
            Self::Probe(tap) => drop(tap),
            Self::History(tap) => drop(tap),
            Self::AudioTaps(taps) => drop(taps),
            Self::Position(time) => drop(time),
        }
    }
}

fn release_recording(tap: Option<RecorderTap>, publisher: Option<RecordingPublisher>) {
    if publisher.is_none() {
        drop(tap);
        return;
    }
    let handed = crate::supervise::helper(
        "sdrmm-iq-retire",
        sdrmm_device::Latency::Ordinary,
        move |_| drop((publisher, tap)),
    );
    match handed {
        Ok(thread) => thread.detach(),
        Err(error) => {
            tracing::error!(%error, "recording teardown had no thread and closed here");
        }
    }
}

fn hosted_channels() -> Vec<(u32, Box<ChannelHost>)> {
    Vec::with_capacity(MAX_LANE_CHANNELS)
}

fn hosted_monitors() -> Vec<(u64, Box<crate::monitor::MonitorTap>)> {
    Vec::with_capacity(MAX_LANE_MONITORS)
}

pub(super) fn dsp_loop(
    consumer: &mut CaptureConsumer,
    commands: &mpsc::Receiver<DspCommand>,
    lane: &LaneShared,
    mut analyzer: SpectrumAnalyzer,
    mut publisher: SpectrumPublisher,
    mut retirement: Reclaimer<Retired>,
) {
    let LaneShared {
        meta,
        stop,
        stalled_us,
        shift,
        max_age,
        spectrum_size,
        spectrum_metrics,
        ..
    } = lane;
    let size = *spectrum_size;
    let mut channels = hosted_channels();
    let mut monitors = hosted_monitors();
    let mut tap: Option<RecorderTap> = None;
    let mut recording_publisher: Option<RecordingPublisher> = None;
    let mut network_tap: Option<NetworkExportTap> = None;
    let mut transmit_feed: Option<crate::transmit::TxFeedTap> = None;
    let mut probe: Option<crate::transmit::ProbeTap> = None;
    let mut history: Option<TimeMachineTap> = None;
    let mut seq: u32 = 0;
    let watching = publisher.watching();
    let mut publish = |frame: SpectrumFrame, db: &[f32]| {
        seq = seq.wrapping_add(1);
        publisher.publish(seq, frame, db);
    };
    let mut next_input = None;
    let mut clock = SampleClock::new();
    let mut served = Instant::now();
    let mut published = Instant::now();
    let mut frontend = Frontend::new(*meta.load_full());
    let mut subbands = Box::new(Subbands::new(meta.load().sample_rate));
    let mut shift_hz = 0.0;
    let live = *max_age < Duration::MAX;
    let mut relief = Relief::default();

    while !stop.requested() {
        drain_commands(
            commands,
            &mut channels,
            &mut subbands,
            CommandSinks {
                monitors: &mut monitors,
                tap: &mut tap,
                network_tap: &mut network_tap,
                transmit_feed: &mut transmit_feed,
                probe: &mut probe,
                history: &mut history,
                recording_publisher: &mut recording_publisher,
            },
            &mut retirement,
        );
        let mut snapshot = *meta.load_full();
        let waiting = consumer.front();
        if let Some(by_hz) = waiting.filter(|by_hz| *by_hz != shift_hz) {
            shift_hz = by_hz;
            shift.set(by_hz);
        }
        snapshot.center_hz += shift_hz;
        let watch = watching.get();
        let mut cadence = analyzer.cadence(snapshot.sample_rate, size, watch);
        if live && analyzer.on_cpu() {
            cadence = relief.cadence(cadence, snapshot.sample_rate, size, watch);
        }
        spectrum_metrics.ease(live && analyzer.on_cpu() && relief.eases(watch));
        let tuning = Tuning {
            center_hz: snapshot.center_hz,
            span_hz: snapshot.sample_rate as f32,
        };
        frontend.follow(snapshot);
        subbands.prepare(&mut channels, snapshot.center_hz, snapshot.sample_rate);
        let block_len = waiting.map_or(0, |_| dsp_block_len(snapshot.sample_rate));
        let started = Instant::now();
        let mut display = Duration::ZERO;
        let consumed = consumer.consume_fresh(block_len, *max_age, |raw, total| {
            record_stall(stalled_us, &mut served);
            if next_input.is_some_and(|next| next != total) {
                frontend.reset();
                analyzer.restart(&mut publish);
            }
            next_input = Some(total + raw.len() as u64);
            let slice = frontend.apply(raw);
            subbands.process(slice, total);
            for (_, monitor) in &mut monitors {
                monitor.push(slice, total, snapshot);
            }
            let captured = clock.at(total);
            if tap.as_ref().is_some_and(|t| {
                recording_publisher.as_mut().is_none_or(|publisher| {
                    !publisher.publish(t, slice, total, snapshot.center_hz, captured)
                })
            }) && let Some(slot) = retirement.slot()
            {
                slot.retire(Retired::Recording(tap.take(), recording_publisher.take()));
            }
            if network_tap
                .as_mut()
                .is_some_and(|network| !network.push(slice))
                && let Some(slot) = retirement.slot()
                && let Some(network) = network_tap.take()
            {
                slot.retire(Retired::Network(network));
            }
            if transmit_feed
                .as_mut()
                .is_some_and(|feed| !feed.push(slice, snapshot.sample_rate))
                && let Some(slot) = retirement.slot()
                && let Some(feed) = transmit_feed.take()
            {
                slot.retire(Retired::Feed(feed));
            }
            if probe.as_mut().is_some_and(|heard| !heard.push(slice))
                && let Some(slot) = retirement.slot()
                && let Some(heard) = probe.take()
            {
                slot.retire(Retired::Probe(heard));
            }
            if history
                .as_mut()
                .is_some_and(|keeper| !keeper.push(slice, total, snapshot.center_hz))
                && let Some(slot) = retirement.slot()
                && let Some(keeper) = history.take()
            {
                slot.retire(Retired::History(keeper));
            }
            for (_, host) in &mut channels {
                host.captured_at(captured);
                let selected = host
                    .subband(snapshot.center_hz, snapshot.sample_rate)
                    .and_then(|band| subbands.samples(band));
                if selected.is_some() {
                    host.process_shared_at(slice, total, snapshot.center_hz, selected);
                } else {
                    host.process_at(slice, total, snapshot.center_hz);
                }
            }
            if watch != Watch::Nobody {
                let shown = Instant::now();
                analyzer.push(slice, total, tuning, cadence, &mut publish);
                display += shown.elapsed();
            }
        });
        analyzer.follow(
            watch != Watch::Nobody,
            consumed,
            snapshot.sample_rate,
            &mut publish,
        );
        if let Some(arrival) = consumer.arrival() {
            clock.observe(arrival, snapshot.sample_rate);
        }
        if consumer.take_ended() {
            for (_, host) in &mut channels {
                host.ended();
                host.wake_publisher();
            }
        }
        if consumed == 0 {
            analyzer.idle(cadence, &mut publish);
            if published.elapsed() >= PUBLISH_EVERY {
                published = Instant::now();
                for (_, host) in &mut channels {
                    host.wake_publisher();
                }
            }
            std::thread::park_timeout(IDLE_PARK);
        } else if live {
            relief.observe(Turn {
                span: consumed as f64 / snapshot.sample_rate,
                busy: started.elapsed().as_secs_f64(),
                display: display.as_secs_f64(),
                age: consumer.age(),
            });
        }
    }
    release_recording(tap.take(), recording_publisher.take());
}

fn record_stall(stalled_us: &AtomicU64, served: &mut Instant) {
    let now = Instant::now();
    let gap = u64::try_from(now.duration_since(*served).as_micros()).unwrap_or(u64::MAX);
    *served = now;
    stalled_us.fetch_max(gap, Ordering::Relaxed);
}

struct CommandSinks<'a> {
    monitors: &'a mut Vec<(u64, Box<crate::monitor::MonitorTap>)>,
    tap: &'a mut Option<RecorderTap>,
    network_tap: &'a mut Option<NetworkExportTap>,
    transmit_feed: &'a mut Option<crate::transmit::TxFeedTap>,
    probe: &'a mut Option<crate::transmit::ProbeTap>,
    history: &'a mut Option<TimeMachineTap>,
    recording_publisher: &'a mut Option<RecordingPublisher>,
}

fn drain_commands(
    commands: &mpsc::Receiver<DspCommand>,
    channels: &mut Vec<(u32, Box<ChannelHost>)>,
    subbands: &mut Box<Subbands>,
    sinks: CommandSinks<'_>,
    retirement: &mut Reclaimer<Retired>,
) {
    let CommandSinks {
        monitors,
        tap,
        network_tap,
        transmit_feed,
        probe,
        history,
        recording_publisher,
    } = sinks;
    for _ in 0..64 {
        let Some(slot) = retirement.slot() else {
            break;
        };
        let Ok(cmd) = commands.try_recv() else {
            break;
        };
        match cmd {
            DspCommand::AddMonitor { id, tap } => {
                if monitors.len() < MAX_LANE_MONITORS {
                    monitors.push((id, tap));
                } else {
                    tracing::error!(
                        id,
                        held = MAX_LANE_MONITORS,
                        "this lane holds no more monitors"
                    );
                    slot.retire(Retired::Monitor(tap));
                }
            }
            DspCommand::RemoveMonitor { id } => {
                if let Some(index) = monitors.iter().position(|(held, _)| *held == id) {
                    let (_, tap) = monitors.remove(index);
                    slot.retire(Retired::Monitor(tap));
                }
            }
            DspCommand::SetSubbands(bands) => {
                slot.retire(Retired::Subbands(std::mem::replace(subbands, bands)));
            }
            DspCommand::AddChannel {
                id,
                mut host,
                reset_state,
            } => {
                if let Some((_, previous)) =
                    channels.iter_mut().find(|(existing, _)| *existing == id)
                {
                    if reset_state {
                        host.follow(previous);
                    } else {
                        host.inherit(previous);
                    }
                    std::mem::swap(previous, &mut host);
                    slot.retire(Retired::Channel(host));
                } else if channels.len() < MAX_LANE_CHANNELS {
                    channels.push((id, host));
                } else {
                    tracing::error!(
                        id,
                        held = MAX_LANE_CHANNELS,
                        "this lane holds no more channels"
                    );
                    slot.retire(Retired::Channel(host));
                }
            }
            DspCommand::RemoveChannel { id } => {
                if let Some(index) = channels.iter().position(|(existing, _)| *existing == id) {
                    slot.retire(Retired::Channel(channels.remove(index).1));
                }
            }
            DspCommand::RetuneChannel {
                id,
                frequency_hz,
                fresh,
            } => {
                let unused = if let Some((_, host)) =
                    channels.iter_mut().find(|(existing, _)| *existing == id)
                {
                    host.retune(frequency_hz, fresh)
                } else {
                    tracing::debug!(id, "retune for a channel no longer hosted");
                    fresh
                };
                if let Some(decoder) = unused {
                    slot.retire(Retired::Decoder(decoder));
                }
            }
            DspCommand::SteerChannel { id, doppler } => {
                if let Some((_, host)) = channels.iter_mut().find(|(existing, _)| *existing == id) {
                    host.steer(doppler);
                } else {
                    tracing::debug!(id, "doppler for a channel no longer hosted");
                }
            }
            DspCommand::PositionChanged { id, fix } => {
                let replaced = if let Some(host) = hosted(channels, id) {
                    host.swap_position(fix)
                } else {
                    tracing::debug!(id, "position for a channel no longer hosted");
                    fix
                };
                if let Some(old) = replaced {
                    slot.retire(Retired::Position(old.time));
                }
            }
            DspCommand::StartRecording {
                tap: armed,
                publisher,
            } => {
                slot.retire(Retired::Recording(
                    tap.replace(armed),
                    recording_publisher.replace(publisher),
                ));
            }
            DspCommand::StopRecording => {
                slot.retire(Retired::Recording(tap.take(), recording_publisher.take()));
            }
            DspCommand::SetChannelRecordings { id, taps } => {
                if let Some((_, host)) = channels.iter_mut().find(|(existing, _)| *existing == id) {
                    slot.retire(Retired::AudioTaps(host.set_audio_recordings(taps)));
                } else {
                    tracing::debug!(id, "audio recording for a channel no longer hosted");
                    slot.retire(Retired::AudioTaps(taps));
                }
            }
            cmd @ (DspCommand::StartBasebandRecording { .. }
            | DspCommand::StopBasebandRecording { .. }
            | DspCommand::StartBasebandExport { .. }
            | DspCommand::StopBasebandExport { .. }) => swap_baseband_tap(cmd, channels, slot),
            DspCommand::StartNetworkExport { tap: armed } => {
                if let Some(old) = network_tap.replace(armed) {
                    slot.retire(Retired::Network(old));
                }
            }
            DspCommand::StopNetworkExport => {
                if let Some(old) = network_tap.take() {
                    slot.retire(Retired::Network(old));
                }
            }
            DspCommand::StartTransmitFeed { tap: armed } => {
                if let Some(old) = transmit_feed.replace(armed) {
                    slot.retire(Retired::Feed(old));
                }
            }
            DspCommand::StopTransmitFeed => {
                if let Some(old) = transmit_feed.take() {
                    slot.retire(Retired::Feed(old));
                }
            }
            DspCommand::StartProbe { tap: armed } => {
                if let Some(old) = probe.replace(armed) {
                    slot.retire(Retired::Probe(old));
                }
            }
            DspCommand::StartChannelTransmitFeed { id, tap: armed } => {
                match channels.iter_mut().find(|(existing, _)| *existing == id) {
                    Some((_, host)) => {
                        if let Some(old) = host.set_transmit_feed(Some(armed)) {
                            slot.retire(Retired::Feed(old));
                        }
                    }
                    None => slot.retire(Retired::Feed(armed)),
                }
            }
            DspCommand::StopChannelTransmitFeed { id } => {
                if let Some((_, host)) = channels.iter_mut().find(|(existing, _)| *existing == id)
                    && let Some(old) = host.set_transmit_feed(None)
                {
                    slot.retire(Retired::Feed(old));
                }
            }
            DspCommand::StartTimeMachine { tap: armed } => {
                if let Some(old) = history.replace(*armed) {
                    slot.retire(Retired::History(old));
                }
            }
            DspCommand::StopTimeMachine => {
                if let Some(old) = history.take() {
                    slot.retire(Retired::History(old));
                }
            }
            #[cfg(test)]
            DspCommand::Hold(hold) => hold(),
        }
    }
}

fn hosted(channels: &mut [(u32, Box<ChannelHost>)], id: u32) -> Option<&mut ChannelHost> {
    channels
        .iter_mut()
        .find(|(existing, _)| *existing == id)
        .map(|(_, host)| &mut **host)
}

/// Swaps a channel's baseband recording or export tap and retires the tap it lets go, or one armed
/// for a channel this lane no longer hosts, so no tap is dropped on the DSP thread.
fn swap_baseband_tap(
    cmd: DspCommand,
    channels: &mut [(u32, Box<ChannelHost>)],
    slot: Slot<'_, Retired>,
) {
    match cmd {
        DspCommand::StartBasebandRecording { id, tap } => {
            let replaced = if let Some(host) = hosted(channels, id) {
                host.set_baseband_recording(Some(tap))
            } else {
                tracing::debug!(id, "baseband recording for a channel no longer hosted");
                Some(tap)
            };
            if let Some(old) = replaced {
                slot.retire(Retired::Recording(Some(old), None));
            }
        }
        DspCommand::StopBasebandRecording { id } => {
            if let Some(old) =
                hosted(channels, id).and_then(|host| host.set_baseband_recording(None))
            {
                slot.retire(Retired::Recording(Some(old), None));
            }
        }
        DspCommand::StartBasebandExport { id, tap } => {
            let replaced = if let Some(host) = hosted(channels, id) {
                host.set_baseband_export(Some(tap))
            } else {
                tracing::debug!(id, "baseband export for a channel no longer hosted");
                Some(tap)
            };
            if let Some(old) = replaced {
                slot.retire(Retired::Network(old));
            }
        }
        DspCommand::StopBasebandExport { id } => {
            if let Some(old) = hosted(channels, id).and_then(|host| host.set_baseband_export(None))
            {
                slot.retire(Retired::Network(old));
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use super::*;

    #[test]
    fn taking_in_a_channel_allocates_nothing_on_the_dsp_thread() {
        use sdrmm_test_support::assert_no_alloc;

        let (orders, commands) = mpsc::channel();
        let mut channels = hosted_channels();
        let mut monitors = hosted_monitors();
        let mut subbands = Box::new(Subbands::new(48_000.0));
        let mut tap = None;
        let mut network_tap = None;
        let mut history = None;
        let mut recording_publisher = None;
        let mut retirement = Reclaimer::new(Retired::release).expect("a reclaimer");
        let (host, _pcm) = crate::runtime::channel::tests::nfm_host();
        orders
            .send(DspCommand::AddChannel {
                id: 1,
                host,
                reset_state: false,
            })
            .expect("queued");
        assert_no_alloc("taking in a channel", || {
            drain_commands(
                &commands,
                &mut channels,
                &mut subbands,
                CommandSinks {
                    monitors: &mut monitors,
                    tap: &mut tap,
                    network_tap: &mut network_tap,
                    transmit_feed: &mut None,
                    probe: &mut None,
                    history: &mut history,
                    recording_publisher: &mut recording_publisher,
                },
                &mut retirement,
            );
        });
        assert_eq!(channels.len(), 1);
    }

    fn drain_into(
        commands: &mpsc::Receiver<DspCommand>,
        channels: &mut Vec<(u32, Box<ChannelHost>)>,
        retirement: &mut Reclaimer<Retired>,
    ) {
        drain_commands(
            commands,
            channels,
            &mut Box::new(Subbands::new(48_000.0)),
            CommandSinks {
                monitors: &mut hosted_monitors(),
                tap: &mut None,
                network_tap: &mut None,
                transmit_feed: &mut None,
                probe: &mut None,
                history: &mut None,
                recording_publisher: &mut None,
            },
            retirement,
        );
    }

    fn fix(time: &str) -> sdrmm_wire::PositionFix {
        sdrmm_wire::PositionFix {
            latitude: 48.1,
            longitude: 11.5,
            altitude_m: None,
            accuracy_m: None,
            speed_mps: None,
            track_deg: None,
            time: time.to_owned(),
            time_synced: false,
            attitude: sdrmm_wire::Attitude::default(),
        }
    }

    #[test]
    fn a_position_fix_allocates_nothing_on_the_dsp_thread() {
        let (orders, commands) = mpsc::channel();
        let mut channels = hosted_channels();
        let (host, _pcm) = crate::runtime::channel::tests::nfm_host();
        channels.push((1, host));
        let mut monitors = hosted_monitors();
        let mut subbands = Box::new(Subbands::new(48_000.0));
        let mut retirement = Reclaimer::new(Retired::release).expect("a reclaimer");
        let mut drain = |channels: &mut Vec<(u32, Box<ChannelHost>)>| {
            drain_commands(
                &commands,
                channels,
                &mut subbands,
                CommandSinks {
                    monitors: &mut monitors,
                    tap: &mut None,
                    network_tap: &mut None,
                    transmit_feed: &mut None,
                    probe: &mut None,
                    history: &mut None,
                    recording_publisher: &mut None,
                },
                &mut retirement,
            );
        };
        for time in ["2026-11-30T12:00:00Z", "2026-11-30T12:00:01Z"] {
            orders
                .send(DspCommand::PositionChanged {
                    id: 1,
                    fix: Some(fix(time)),
                })
                .expect("queued");
        }
        drain(&mut channels);
        orders
            .send(DspCommand::PositionChanged {
                id: 1,
                fix: Some(fix("2026-11-30T12:00:02Z")),
            })
            .expect("queued");
        sdrmm_test_support::assert_no_alloc("a position fix", || drain(&mut channels));
    }

    #[test]
    fn a_baseband_tap_let_go_on_the_dsp_thread_is_retired() {
        let (orders, commands) = mpsc::channel();
        let mut channels = hosted_channels();
        let (host, _pcm) = crate::runtime::channel::tests::nfm_host();
        channels.push((1, host));
        let (retired_tx, retired_rx) = mpsc::channel();
        let mut retirement = Reclaimer::new(move |retired: Retired| {
            if let Retired::Recording(Some(_), None) = &retired {
                let _ = retired_tx.send(());
            }
            retired.release();
        })
        .expect("a reclaimer");
        let tap = || crate::recording::create_tap(48_000.0).0;
        for cmd in [
            DspCommand::StartBasebandRecording { id: 1, tap: tap() },
            DspCommand::StartBasebandRecording { id: 1, tap: tap() },
            DspCommand::StopBasebandRecording { id: 1 },
            DspCommand::StartBasebandRecording { id: 9, tap: tap() },
        ] {
            orders.send(cmd).expect("queued");
        }
        drain_into(&commands, &mut channels, &mut retirement);
        drop(retirement);
        assert_eq!(
            retired_rx.try_iter().count(),
            3,
            "the replaced, the stopped and the orphaned tap all go to retirement"
        );
    }

    #[test]
    fn retiring_a_stalled_recording_never_waits_on_the_thread_that_retires_it() {
        use num_complex::Complex;
        use sdrmm_recorder::SigmfWriter;

        use crate::{
            recording::{create_tap, queue_depth, spawn_writer},
            runtime::DSP_BLOCK,
        };

        let rate = 48_000.0;
        let depth = queue_depth(rate);
        let directory = tempfile::tempdir().expect("scratch");
        let stem = directory.path().join("stalled");
        let writer = SigmfWriter::create(&stem, rate, 100e6, "test").expect("a writer");
        let (tap, messages, shared) = create_tap(rate);
        let position = tap.position();
        let samples = vec![Complex::new(0.5, -0.25); DSP_BLOCK];
        for index in 0..depth {
            assert!(tap.push(&samples, (index * DSP_BLOCK) as u64, 100e6));
        }
        let mut publisher = RecordingPublisher::new(rate).expect("a publisher");
        assert!(publisher.publish(&tap, &samples, (depth * DSP_BLOCK) as u64, 100e6, None));
        let retired = tap.clone();
        let (done, finished) = mpsc::channel();
        let retirement = std::thread::spawn(move || {
            Retired::Recording(Some(retired), Some(publisher)).release();
            let _ = done.send(());
        });
        let released = finished.recv_timeout(Duration::from_millis(500)).is_ok();
        let mut handle = spawn_writer(writer, messages, shared.clone()).expect("a writer thread");
        retirement.join().expect("retirement");
        drop(tap);
        drop(position);
        assert!(handle.finish());
        assert!(released, "retirement waited on the stalled writer");
        assert_eq!(shared.error(), None);
        assert_eq!(shared.samples(), ((depth + 1) * DSP_BLOCK) as u64);
    }

    #[test]
    fn a_waker_with_no_thread_yet_is_a_no_op() {
        Waker::default().wake();
    }

    #[test]
    fn waking_releases_a_parked_thread_far_sooner_than_the_backstop() {
        let waker = Arc::new(Waker::default());
        let ready = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let parked = {
            let (waker, ready) = (waker.clone(), ready.clone());
            std::thread::spawn(move || {
                waker.adopt_current();
                ready.store(true, Ordering::Release);
                let start = Instant::now();
                std::thread::park_timeout(Duration::from_secs(30));
                let _ = tx.send(start.elapsed());
            })
        };
        while !ready.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        waker.wake();
        let waited = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the parked thread was never released");
        parked.join().expect("thread panicked");
        assert!(
            waited < Duration::from_secs(5),
            "wake did not beat the backstop: {waited:?}"
        );
    }

    #[test]
    fn the_stall_counter_keeps_the_worst_gap_not_the_last() {
        let stalled = AtomicU64::new(0);
        let mut served = Instant::now()
            .checked_sub(Duration::from_millis(400))
            .unwrap();
        record_stall(&stalled, &mut served);
        let worst = stalled.load(Ordering::Relaxed);
        assert!(worst >= 400_000, "expected the 400 ms gap, got {worst} us");

        record_stall(&stalled, &mut served);
        assert_eq!(
            stalled.load(Ordering::Relaxed),
            worst,
            "a short gap must not erase the worst one"
        );
    }
}
