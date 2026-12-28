use std::{
    sync::{
        Arc, Weak,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use sdrmm_device::Stop;
use sdrmm_wire::DeviceSetStatus;
use tokio::sync::broadcast::{self, error::TryRecvError};

use crate::{
    CaptureRuntime, DeviceSetState, Engine, EngineError, Inner, NetworkExportState,
    SpectrumSnapshot,
    history::TimeMachineState,
    lock_runtime,
    network_export::{NetworkExportTap, NetworkRefeed},
    publishing::recording::RecordingPublisher,
    recording::RecorderTap,
    runtime::{DeviceRuntime, DspCommand, LaneShift, clip::ClipMeter},
    sample_rate_of,
    time_machine::TimeMachineTap,
    transmit::{ChannelFeeds, HeldFeeds},
};

pub(crate) const SWEEPING: &str = "the radio is sweeping in firmware; stop the scan first";
pub(crate) const OTHER_RATE: &str = "it came back at another sample rate";
/// What a scan or hunt shows while its radio is down.
pub(crate) const AWAITING_RADIO: &str = "waiting for the radio";
const RADIO_POLL: Duration = Duration::from_millis(50);
/// How often a scan or hunt whose radio is back reads again before what still fails is its own
/// fault: the runtime that took over opens its lane outputs a moment after it starts.
const SETTLE_TRIES: u32 = 100;

/// How long a lane shows no spectrum before it counts as quiet.
const QUIET: Duration = Duration::from_millis(250);

/// Carries a scan or hunt over a radio that went down, restarted or fell silent under it.
#[derive(Default)]
pub(crate) struct Outage {
    tries: u32,
}

impl Outage {
    /// Whether the radio is why a reading stopped, `failed` or just ended; `waits` says the
    /// reader already shows that it waits for it. `None` when the reader was stopped, or its set
    /// or the engine is gone.
    pub(crate) fn caused(
        &self,
        engine: &Weak<Engine>,
        ds: u32,
        stop: &Stop,
        failed: bool,
        waits: bool,
    ) -> Option<bool> {
        if stop.requested() {
            return None;
        }
        let up = engine.upgrade()?.radio_up(ds)?;
        Some(!(up && failed) || (waits && self.tries < SETTLE_TRIES))
    }

    /// Waits for `lane`, a set and its stream, to show spectrum again after it fell quiet, for
    /// a reader that failed while its radio ran: its failure stands until then. `quiet` says
    /// the lane's silence is what failed it, so the next frame ends the wait, whether the radio
    /// streams again on its own or came back from a fault. A reader that failed otherwise waits
    /// for the lane to fall quiet first. False when `stop` calls the wait off, or the set or
    /// the engine is gone.
    pub(crate) fn speaks(
        &mut self,
        engine: &Weak<Engine>,
        lane: (u32, u32),
        stop: &Stop,
        mut quiet: bool,
    ) -> bool {
        let mut tap = None;
        let mut heard = Instant::now();
        loop {
            if tap.is_none() {
                match subscribed(engine, lane) {
                    None => return false,
                    Some(Err(_)) => quiet = true,
                    Some(Ok(spectrum)) => tap = Some(spectrum),
                }
            }
            if !stop.sleep(RADIO_POLL) {
                return false;
            }
            match tap.as_mut().map(broadcast::Receiver::try_recv) {
                Some(Ok(_) | Err(TryRecvError::Lagged(_))) if quiet => {
                    self.tries = 0;
                    return true;
                }
                Some(Ok(_) | Err(TryRecvError::Lagged(_))) => heard = Instant::now(),
                Some(Err(TryRecvError::Closed)) => quiet = true,
                Some(Err(TryRecvError::Empty)) | None => quiet |= heard.elapsed() >= QUIET,
            }
            if quiet {
                tap = None;
            }
        }
    }

    /// Waits for the radio to run again, and a breath more for the runtime that took over.
    /// False when `stop` calls the wait off, or the set or the engine is gone.
    pub(crate) fn wait(&mut self, engine: &Weak<Engine>, ds: u32, stop: &Stop) -> bool {
        self.tries += 1;
        stop.sleep(RADIO_POLL) && radio_returned(engine, ds, stop)
    }

    /// The reader reads its radio again.
    pub(crate) const fn over(&mut self) {
        self.tries = 0;
    }
}

/// The spectrum of a lane as its radio's runtime of now sends it, or why it has none. `None`
/// once the set or the engine is gone.
fn subscribed(
    engine: &Weak<Engine>,
    (ds, stream): (u32, u32),
) -> Option<Result<broadcast::Receiver<SpectrumSnapshot>, EngineError>> {
    match engine.upgrade()?.subscribe_spectrum(ds, stream) {
        Err(EngineError::DeviceSetNotFound(_)) => None,
        spectrum => Some(spectrum),
    }
}

fn radio_returned(engine: &Weak<Engine>, ds: u32, stop: &Stop) -> bool {
    loop {
        match engine.upgrade().and_then(|engine| engine.radio_up(ds)) {
            None => return false,
            Some(true) => return true,
            Some(false) if stop.sleep(RADIO_POLL) => {}
            Some(false) => return false,
        }
    }
}

/// Taps for the IQ sinks and transmit feeds of a runtime about to be replaced. They are made
/// while it still runs, so each writer has its next feed queued before the old one ends and does
/// not take the end of the old feed for the end of the sink.
#[derive(Default)]
pub(crate) struct Handover {
    recording: Option<RecorderTap>,
    network: Option<NetworkExportTap>,
    history: Option<TimeMachineTap>,
    feeds: HeldFeeds,
}

impl Engine {
    /// Whether the radio of `ds` runs, or `None` once the set is gone.
    pub(crate) fn radio_up(&self, ds: u32) -> Option<bool> {
        let inner = self.lock();
        Some(inner.device_sets.get(&ds)?.status == DeviceSetStatus::Running)
    }

    pub(crate) fn prepare_handover(&self, ds: u32) -> Handover {
        let inner = self.lock();
        let Some(state) = inner.device_sets.get(&ds) else {
            return Handover::default();
        };
        Handover {
            feeds: inner.hold_feeds(ds),
            ..state.prepare_handover()
        }
    }
}

/// A started runtime and what a set reads from it, ready to replace the one the set runs on.
pub(crate) struct Takeover {
    runtime: Arc<DeviceRuntime>,
    cmd_txs: Vec<mpsc::Sender<DspCommand>>,
    overruns: Vec<Arc<AtomicU64>>,
    shifts: Vec<Arc<LaneShift>>,
    stalls: Vec<Arc<AtomicU64>>,
    clip_meters: Vec<Arc<ClipMeter>>,
}

impl Takeover {
    pub(crate) fn of(runtime: CaptureRuntime) -> Self {
        Self {
            cmd_txs: runtime.command_senders(),
            overruns: runtime.overruns_counters(),
            shifts: runtime.lane_shifts(),
            stalls: runtime.stall_counters(),
            clip_meters: runtime.clip_meters(),
            runtime: Arc::new(DeviceRuntime::new(runtime)),
        }
    }

    /// Stops the runtime no set took.
    pub(crate) fn abandon(self) {
        lock_runtime(&self.runtime).stop();
    }
}

impl Inner {
    /// A firmware sweep carries no IQ, so it would starve these sinks for its whole run.
    pub(crate) fn holds_iq_sinks(&self, ds: u32) -> bool {
        self.device_sets
            .get(&ds)
            .is_some_and(DeviceSetState::holds_iq_sinks)
            || self.feeds_transmitter(ds)
    }

    /// Keeps the next feed of every IQ sink of `ds` and of every transmitter it feeds with its
    /// reader, so each waits for the radio instead of ending with the runtime. A feed `prepared`
    /// does not bring is queued here, which its reader only takes while its current feed is held.
    /// A recording needs none: its position sender keeps its writer waiting.
    pub(crate) fn park(&mut self, ds: u32, prepared: Handover) {
        self.park_feeds(ds, prepared.feeds);
        if let Some(state) = self.device_sets.get_mut(&ds) {
            state.park_sinks(prepared.network, prepared.history);
        }
    }

    /// Hands the runtime that took over `ds` what [`Inner::park`] kept. The channel feeds come
    /// back for the channels it is about to host.
    pub(crate) fn resume(&mut self, ds: u32) -> ChannelFeeds {
        let handover = self.unpark(ds);
        self.device_sets
            .get_mut(&ds)
            .map_or_default(|state| state.reattach_iq_sinks(handover))
    }

    /// Lets go of what [`Inner::park`] kept for `ds`, since the runtime that took over cannot
    /// carry it on. The IQ sinks fail with `why` and the transmitters end with their feeds.
    pub(crate) fn forfeit(&mut self, ds: u32, why: &str) {
        self.forfeit_feeds(ds, None);
        if let Some(state) = self.device_sets.get_mut(&ds) {
            drop(state.unpark_sinks());
            state.fail_iq_sinks(why);
        }
    }

    fn unpark(&mut self, ds: u32) -> Handover {
        let feeds = self.unpark_feeds(ds);
        let (network, history) = self
            .device_sets
            .get_mut(&ds)
            .map_or((None, None), DeviceSetState::unpark_sinks);
        Handover {
            recording: None,
            network,
            history,
            feeds,
        }
    }
}

impl DeviceSetState {
    fn holds_iq_sinks(&self) -> bool {
        self.recording.is_some() || self.network_export.is_some() || self.pre_roll.is_some()
    }

    fn prepare_handover(&self) -> Handover {
        Handover {
            recording: self.fresh_recording_tap(),
            network: self.fresh_network_tap(),
            history: self.fresh_history_tap(),
            feeds: HeldFeeds::default(),
        }
    }

    /// Installs the runtime of `takeover` and gives back the one it replaces, to be stopped
    /// outside the engine lock.
    pub(crate) fn adopt(&mut self, takeover: Takeover) -> Arc<DeviceRuntime> {
        self.cmd_txs = takeover.cmd_txs;
        self.adopt_overruns(takeover.overruns);
        self.shifts = takeover.shifts;
        self.overruns_polled = None;
        self.loss = None;
        self.stalls = takeover.stalls;
        self.clip_meters = takeover.clip_meters;
        self.clipping.clear();
        std::mem::replace(&mut self.runtime, takeover.runtime)
    }

    /// Counts what the radio missed while it was gone as lost, for the sinks that waited for it.
    /// Every channel's audio moves on by the outage, so an audio recording pads it.
    pub(crate) fn count_outage(&mut self) {
        let Some(down) = self.down_since.take() else {
            return;
        };
        let gone = down.elapsed().as_secs_f64();
        let missed =
            gone * sample_rate_of(&self.settings) * f64::from(self.physical_streams().max(1));
        self.overruns_retired = self.overruns_retired.saturating_add(missed as u64);
        let unheard = (gone * f64::from(sdrmm_decoder::AUDIO_RATE)) as u64;
        for media in self.media.values() {
            media.sinks.pcm_pos.fetch_add(unheard, Ordering::Relaxed);
        }
    }

    /// Shows every scan and hunt of the set as waiting for its radio.
    pub(crate) fn watchers_wait(&self) {
        for scanner in self.scanners.values() {
            scanner.radio_down();
        }
        for hunt in self.hunts.values() {
            hunt.radio_down();
        }
    }

    /// Hands a channel's baseband recording and export to the host just built for it, so a
    /// rebuild leaves a seam in them instead of ending them.
    pub(crate) fn rearm_baseband_sinks(&self, ch: u32, stream: u32) {
        if let Some(recording) = self.baseband_recordings.get(&ch) {
            let tap = recording.tap.position().resume(&recording.take.shared);
            self.send_dsp(stream, DspCommand::StartBasebandRecording { id: ch, tap });
        }
        let Some(export) = self.channel_exports.get(&ch) else {
            return;
        };
        match export.refeed.as_ref().map(NetworkRefeed::tap) {
            Some(Ok(tap)) => {
                self.send_dsp(stream, DspCommand::StartBasebandExport { id: ch, tap });
            }
            Some(Err(error)) => export.shared.fail(lost(&error.to_string())),
            None => {}
        }
    }

    fn fail_iq_sinks(&mut self, why: &str) {
        if let Some(recording) = &self.recording {
            recording.take.shared.fail(lost(why));
        }
        if let Some(export) = &mut self.network_export {
            export.lose(why);
        }
        if let Some(history) = &mut self.pre_roll {
            history.lose(why);
        }
    }

    fn park_sinks(&mut self, network: Option<NetworkExportTap>, history: Option<TimeMachineTap>) {
        let network = self.network_tap(network);
        if let Some(refeed) = self.network_refeed() {
            refeed.park(network);
        }
        let history = self.history_tap(history);
        if let Some(held) = &mut self.pre_roll {
            held.parked = history;
        }
    }

    fn unpark_sinks(&mut self) -> (Option<NetworkExportTap>, Option<TimeMachineTap>) {
        (
            self.network_refeed().and_then(NetworkRefeed::unpark),
            self.pre_roll.as_mut().and_then(|held| held.parked.take()),
        )
    }

    fn network_refeed(&mut self) -> Option<&mut NetworkRefeed> {
        self.network_export.as_mut()?.refeed.as_mut()
    }

    /// Hands the IQ sinks and lane transmit feeds to the runtime that just took over, so a
    /// restart leaves a marked gap in them instead of ending them. A sink the new runtime cannot
    /// feed fails where the operator sees it. The channel feeds come back for the channels the
    /// new runtime is about to host.
    pub(crate) fn reattach_iq_sinks(&mut self, handover: Handover) -> ChannelFeeds {
        self.reattach_recording(handover.recording);
        self.reattach_network_export(handover.network);
        self.reattach_time_machine(handover.history);
        self.reattach_transmit_feeds(handover.feeds)
    }

    /// A lane feed the new runtime cannot take ends its transmitter, which says its source
    /// stopped.
    fn reattach_transmit_feeds(&self, feeds: HeldFeeds) -> ChannelFeeds {
        let (lanes, channels) = feeds.split();
        for (stream, start) in lanes {
            let handed = self
                .check_lane(stream)
                .and_then(|()| self.hand_over(stream, start));
            if let Err(why) = handed {
                tracing::warn!(stream, %why, "a transmit feed did not survive the restart");
            }
        }
        channels
    }

    fn fresh_recording_tap(&self) -> Option<RecorderTap> {
        let recording = self.recording.as_ref()?;
        Some(recording.position.as_ref()?.resume(&recording.take.shared))
    }

    fn fresh_network_tap(&self) -> Option<NetworkExportTap> {
        let export = self.network_export.as_ref()?;
        export
            .refeed
            .as_ref()?
            .tap()
            .inspect_err(|error| export.shared.fail(lost(&error.to_string())))
            .ok()
    }

    fn fresh_history_tap(&self) -> Option<TimeMachineTap> {
        let history = self.pre_roll.as_ref()?;
        history
            .refeed
            .as_ref()?
            .tap()
            .inspect_err(|error| history.handle.shared().fail(lost(&error.to_string())))
            .ok()
    }

    /// The tap the export's writer reads next: `prepared` when it feeds this export, else a new
    /// one.
    fn network_tap(&self, prepared: Option<NetworkExportTap>) -> Option<NetworkExportTap> {
        let export = self.network_export.as_ref()?;
        prepared
            .filter(|tap| tap.feeds(&export.shared))
            .or_else(|| self.fresh_network_tap())
    }

    /// The tap the history keeper reads next: `prepared` when it feeds this keeper, else a new
    /// one.
    fn history_tap(&self, prepared: Option<TimeMachineTap>) -> Option<TimeMachineTap> {
        let history = self.pre_roll.as_ref()?;
        prepared
            .filter(|tap| tap.feeds(history.handle.shared()))
            .or_else(|| self.fresh_history_tap())
    }

    fn reattach_recording(&self, prepared: Option<RecorderTap>) {
        let Some(recording) = &self.recording else {
            return;
        };
        let Some(tap) = prepared
            .filter(|tap| tap.feeds(&recording.take.shared))
            .or_else(|| self.fresh_recording_tap())
        else {
            return;
        };
        let handed = self.check_lane(recording.stream).and_then(|()| {
            let publisher = RecordingPublisher::new(sample_rate_of(&self.settings))
                .map_err(|error| format!("start recording publisher: {error}"))?;
            self.hand_over(
                recording.stream,
                DspCommand::StartRecording { tap, publisher },
            )
        });
        if let Err(why) = handed {
            recording.take.shared.fail(lost(&why));
        }
    }

    fn reattach_network_export(&mut self, prepared: Option<NetworkExportTap>) {
        let Some(stream) = self.network_export.as_ref().map(|export| export.stream) else {
            return;
        };
        let Some(tap) = self.network_tap(prepared) else {
            return;
        };
        let handed = self
            .check_lane(stream)
            .and_then(|()| self.hand_over(stream, DspCommand::StartNetworkExport { tap }));
        if let (Err(why), Some(export)) = (handed, &mut self.network_export) {
            export.lose(&why);
        }
    }

    fn reattach_time_machine(&mut self, prepared: Option<TimeMachineTap>) {
        let Some(stream) = self.pre_roll.as_ref().map(|history| history.stream) else {
            return;
        };
        let Some(tap) = self.history_tap(prepared) else {
            return;
        };
        let handed = self.check_lane(stream).and_then(|()| {
            self.hand_over(stream, DspCommand::StartTimeMachine { tap: Box::new(tap) })
        });
        if let (Err(why), Some(history)) = (handed, &mut self.pre_roll) {
            history.lose(&why);
        }
    }

    fn check_lane(&self, stream: u32) -> Result<(), String> {
        self.check_physical(stream)
            .map_err(|error: EngineError| error.to_string())
    }

    fn hand_over(&self, stream: u32, command: DspCommand) -> Result<(), String> {
        self.dsp_sender(stream)
            .map_err(|error| error.to_string())?
            .send(command)
            .map_err(|_| format!("stream {stream} takes no IQ sinks"))
    }
}

impl NetworkExportState {
    /// Fails the export for good, so its writer stops waiting for a feed.
    fn lose(&mut self, why: &str) {
        self.shared.lose(lost(why));
        self.refeed = None;
    }
}

impl TimeMachineState {
    /// Fails the history for good, so its keeper stops waiting for a feed.
    fn lose(&mut self, why: &str) {
        self.handle.shared().lose(lost(why));
        self.parked = None;
        self.refeed = None;
    }
}

fn lost(why: &str) -> String {
    format!("stopped when the radio restarted: {why}")
}
