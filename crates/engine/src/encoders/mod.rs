//! Encoders as nodes of their own: each runs on its own clock and hands its baseband to every
//! wire on its output, a transmitter, a baseband recorder or a network export alike.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, MutexGuard, PoisonError, mpsc},
    time::{Duration, Instant},
};

use sdrmm_decoder::encoder::{EncoderParams, encoder};
use sdrmm_device::{Latency, Supervised};
use sdrmm_wire::{
    AudioProcessing, EmissionMask, EncoderInput, NetworkExportSettings, NetworkExportStatus,
    NodeStream, RecordingStatus, ServerEvent, StateScope, ThreadFault,
};
use tokio::sync::{broadcast, watch};

use crate::{
    Engine, EngineError, NetworkExportState,
    armed::{Refused, until_committed},
    check_export_request,
    denoise_models::DenoiseModels,
    ended::Taken,
    network_export,
    recording::{self, ArmedTake, IqTake, RecorderTap, RecordingShared, Take},
    transmit::AirTap,
};

mod run;
mod voice;

const THREAD: &str = "sdrmm-encoder";
/// How long an encoder has to take a message. A plugin's call may run half a second.
const TAKEN_WITHIN: Duration = Duration::from_secs(1);

use run::{Command, EncoderShared, ONE_STREAM_ONLY, Run, Sink, SinkKind};
use voice::Voice;

/// What an encoder node runs: its mode and settings, and the chain its audio passes through.
#[derive(Clone, Debug, PartialEq)]
pub struct EncoderSpec {
    pub params: EncoderParams,
    pub audio: AudioProcessing,
}

/// Where an encoder's baseband sits: its rate, and the width and mask its mode keeps to.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct EncodedBand {
    pub(crate) rate: f64,
    pub(crate) width_hz: f64,
    pub(crate) mask: EmissionMask,
    /// The streams the encoder makes at once, interleaved a frame at a time.
    pub(crate) streams: usize,
}

/// An encoder's baseband take; the encoder's clock holds its tap.
struct EncodedRecording {
    take: Take<RecordingShared>,
}

/// An encoder's baseband take armed but not yet attached.
pub(crate) type EncodedArm = ArmedTake<RecorderTap, RecordingShared>;

impl EncodedRecording {
    fn status(&self) -> RecordingStatus {
        self.take.status(0, None, 0)
    }

    fn finish(mut self) -> RecordingStatus {
        self.take.finish();
        self.status()
    }
}

struct Running {
    spec: EncoderSpec,
    band: EncodedBand,
    commands: mpsc::Sender<Command>,
    shared: Arc<EncoderShared>,
    voice: Option<Voice>,
    thread: Supervised,
    recording: Option<EncodedRecording>,
    export: Option<NetworkExportState>,
}

/// Tells clients to look again once a thread of an encoder has panicked.
fn retold(told: broadcast::Sender<ServerEvent>) -> impl FnOnce(String) + Send + 'static {
    move |_| {
        let _ = told.send(ServerEvent::StateChanged {
            scope: StateScope::All,
        });
    }
}

impl Running {
    /// Starts the encoder's clock and, for audio, its voice chain.
    fn start(
        spec: &EncoderSpec,
        models: &Arc<DenoiseModels>,
        told: broadcast::Sender<ServerEvent>,
        faults: watch::Sender<u64>,
    ) -> Result<Self, EngineError> {
        let found = encoder(&spec.params.type_id)?;
        let descriptor = found.descriptor();
        let band = EncodedBand {
            rate: descriptor.rate_hz,
            width_hz: found.width_hz(&spec.params)?,
            mask: found.mask(&spec.params)?,
            streams: descriptor.streams.max(1) as usize,
        };
        let tx = found.open(&spec.params)?;
        let (commands, received) = mpsc::channel();
        let voice = (descriptor.input == EncoderInput::Audio)
            .then(|| {
                Voice::spawn(
                    spec.audio.clone(),
                    Arc::clone(models),
                    commands.clone(),
                    retold(told.clone()),
                )
            })
            .transpose()?;
        let shared = Arc::new(EncoderShared::new(faults));
        let run = Run::new(tx, &band, shared.clone());
        let thread = Supervised::spawn(THREAD, Latency::Interactive, retold(told), move |stop| {
            run.run(&received, &stop);
        })
        .map_err(|error| EngineError::Audio(format!("spawn encoder thread: {error}")))?;
        Ok(Self {
            spec: spec.clone(),
            band,
            commands,
            shared,
            voice,
            thread,
            recording: None,
            export: None,
        })
    }

    /// True while the clock and the voice chain both run.
    fn alive(&self) -> bool {
        self.thread.alive()
            && self
                .voice
                .as_ref()
                .is_none_or(|voice| voice.thread().alive())
    }

    /// Refuses a take or an export of an encoder that makes several streams at once.
    fn one_stream(&self, refused: fn(String) -> EngineError) -> Result<(), EngineError> {
        if self.band.streams > 1 {
            return Err(refused(ONE_STREAM_ONLY.to_owned()));
        }
        Ok(())
    }

    /// Every thread of the encoder by its name, with what it said if it panicked.
    fn threads(&self) -> [(&'static str, Option<&str>); 2] {
        let voice = self.voice.as_ref().and_then(|voice| voice.thread().fault());
        [(THREAD, self.thread.fault()), (voice::THREAD, voice)]
    }

    /// Runs `spec` on threads that are still going.
    fn runs(&self, spec: &EncoderSpec) -> bool {
        self.alive() && self.spec == *spec
    }

    /// Runs `spec`'s mode on threads that are still going.
    fn runs_mode(&self, spec: &EncoderSpec) -> bool {
        self.alive() && self.spec.params.type_id == spec.params.type_id
    }

    fn send(&self, node: &str, command: Command) -> Result<(), EngineError> {
        self.commands
            .send(command)
            .map_err(|_| EngineError::EncoderNotRunning(node.to_owned()))
    }

    fn node_stream(&self, node: &str) -> Option<NodeStream> {
        if self.recording.is_none() && self.export.is_none() {
            return None;
        }
        Some(NodeStream {
            node: node.to_owned(),
            baseband_recording: self.recording.as_ref().map(EncodedRecording::status),
            network_export: self.export.as_ref().map(|export| export.status(0)),
            ..NodeStream::default()
        })
    }

    /// Stops the clock and closes its take. Gives how the take's file ended, if it recorded,
    /// and the export still to end.
    fn halt(mut self) -> (Option<RecordingStatus>, Option<NetworkExportState>) {
        self.thread.stop_and_join();
        let take = self.recording.take().map(EncodedRecording::finish);
        (take, self.export.take())
    }
}

/// Every encoder node that runs, by its node.
#[derive(Default)]
pub(crate) struct EncoderHub {
    runs: HashMap<String, Running>,
    /// Ticks when an encoder's fault may have changed.
    faults: watch::Sender<u64>,
}

impl EncoderHub {
    fn running(&self, node: &str) -> Result<&Running, EngineError> {
        self.runs
            .get(node)
            .ok_or_else(|| EngineError::EncoderNotRunning(node.to_owned()))
    }

    fn running_mut(&mut self, node: &str) -> Result<&mut Running, EngineError> {
        self.runs
            .get_mut(node)
            .ok_or_else(|| EngineError::EncoderNotRunning(node.to_owned()))
    }

    pub(crate) fn band(&self, node: &str) -> Result<EncodedBand, EngineError> {
        Ok(self.running(node)?.band.clone())
    }

    /// Puts `node` on the air. Its `first` transmitter takes no message sent before it armed.
    pub(crate) fn attach_air(
        &self,
        node: &str,
        tap: AirTap,
        first: bool,
    ) -> Result<(), EngineError> {
        let running = self.running(node)?;
        if first {
            running.send(node, Command::DropUnsent)?;
        }
        running.send(node, Command::Attach(Sink::Air(tap)))
    }

    #[cfg(test)]
    pub(crate) fn thread(&self, node: &str) -> Option<&Supervised> {
        self.runs.get(node).map(|running| &running.thread)
    }

    #[cfg(test)]
    pub(crate) fn voice_thread(&self, node: &str) -> Option<&Supervised> {
        self.runs.get(node)?.voice.as_ref().map(Voice::thread)
    }

    /// Every encoder thread that panicked, by its node.
    pub(crate) fn faults(&self) -> Vec<ThreadFault> {
        self.runs
            .iter()
            .flat_map(|(node, running)| {
                running.threads().into_iter().filter_map(|(thread, fault)| {
                    Some(ThreadFault {
                        thread: thread.to_owned(),
                        node: Some(node.clone()),
                        panics: 1,
                        error: fault?.to_owned(),
                    })
                })
            })
            .collect()
    }

    pub(crate) fn node_streams(&self) -> Vec<NodeStream> {
        self.runs
            .iter()
            .filter_map(|(node, running)| running.node_stream(node))
            .collect()
    }
}

impl Engine {
    pub(crate) fn encoders(&self) -> MutexGuard<'_, EncoderHub> {
        self.encoders.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs the encoder `node`, or brings a running one in line with `spec`. A new mode starts
    /// it over; new settings retune it in place, keeping every sink on it.
    pub fn run_encoder(&self, node: &str, spec: &EncoderSpec) -> Result<(), EngineError> {
        spec.audio.validate().map_err(EngineError::Audio)?;
        let restarted = {
            let mut hub = self.encoders();
            match hub.runs.get_mut(node) {
                Some(running) if running.runs(spec) => return Ok(()),
                Some(running) if running.runs_mode(spec) => {
                    let found = encoder(&spec.params.type_id)?;
                    if !found.same_signal(&running.spec.params, &spec.params) {
                        running.send(node, Command::Retune(found.open(&spec.params)?))?;
                    }
                    if let Some(voice) = &running.voice {
                        voice.set(spec.audio.clone());
                    }
                    running.spec = spec.clone();
                    return Ok(());
                }
                _ => {
                    let started = Running::start(
                        spec,
                        &self.denoise_models,
                        self.event_tx.clone(),
                        hub.faults.clone(),
                    )?;
                    hub.runs.insert(node.to_owned(), started)
                }
            }
        };
        if let Some(old) = restarted {
            self.halt_encoder(node, old);
        }
        self.encoder_changed();
        Ok(())
    }

    /// Halts an encoder taken out of the hub and keeps how its take and its export ended.
    fn halt_encoder(&self, node: &str, running: Running) {
        let (take, export) = running.halt();
        if let Some(export) = export {
            self.end_export(export);
        }
        let Some(status) = take else {
            return;
        };
        self.ended(Taken::EncoderBaseband(node.to_owned()), status.error);
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::Recordings,
        });
    }

    /// Stops every encoder but those of `nodes`.
    pub fn retain_encoders(&self, nodes: &HashSet<String>) {
        let stopped: Vec<(String, Running)> = {
            let mut hub = self.encoders();
            let gone: Vec<String> = hub
                .runs
                .keys()
                .filter(|node| !nodes.contains(*node))
                .cloned()
                .collect();
            gone.iter()
                .filter_map(|node| hub.runs.remove_entry(node))
                .collect()
        };
        if stopped.is_empty() {
            return;
        }
        for (node, running) in stopped {
            self.halt_encoder(&node, running);
        }
        self.encoder_changed();
    }

    #[must_use]
    pub fn runs_encoder(&self, node: &str) -> bool {
        self.encoders().runs.contains_key(node)
    }

    /// Whether the encoder `node` runs in a mode that sends audio rather than messages.
    #[must_use]
    pub fn encoder_takes_audio(&self, node: &str) -> bool {
        self.encoders()
            .runs
            .get(node)
            .is_some_and(|running| running.voice.is_some())
    }

    /// What the encoder `node` last refused, or how much it skipped.
    #[must_use]
    pub fn encoder_fault(&self, node: &str) -> Option<String> {
        self.encoders().runs.get(node)?.shared.fault()
    }

    /// Ticks whenever what [`Self::encoder_fault`] says may have changed.
    #[must_use]
    pub fn subscribe_encoder_faults(&self) -> watch::Receiver<u64> {
        self.encoders().faults.subscribe()
    }

    /// What the encoder `node` runs, if it runs.
    #[must_use]
    pub fn encoder_spec(&self, node: &str) -> Option<EncoderSpec> {
        self.encoders()
            .runs
            .get(node)
            .map(|running| running.spec.clone())
    }

    /// Feeds mono 48 kHz audio, whatever rate the encoder makes baseband at. Audio from different `lane`s is summed in time.
    pub fn encoder_audio(&self, node: &str, lane: u64, pcm: Vec<f32>) -> Result<(), EngineError> {
        let hub = self.encoders();
        let running = hub.running(node)?;
        let voice = running
            .voice
            .as_ref()
            .ok_or_else(|| EngineError::Transmit("this encoder takes no audio".to_owned()))?;
        if voice.speak(lane, pcm) {
            Ok(())
        } else {
            Err(EngineError::EncoderNotRunning(node.to_owned()))
        }
    }

    /// Queues one message, shaped by the form its encoder declares. Waits until the encoder took
    /// or refused it.
    pub fn encoder_message(
        &self,
        node: &str,
        message: &serde_json::Value,
    ) -> Result<(), EngineError> {
        let (answer, answered) = mpsc::sync_channel(1);
        {
            let hub = self.encoders();
            let running = hub.running(node)?;
            let payload = encoder(&running.spec.params.type_id)?.compose(message)?;
            let by = Instant::now() + TAKEN_WITHIN;
            running.send(
                node,
                Command::Message {
                    payload,
                    by,
                    answer,
                },
            )?;
        }
        let taken = answered
            .recv_timeout(2 * TAKEN_WITHIN)
            .map_err(|_| EngineError::Transmit("the encoder did not take the message".into()))?;
        Ok(taken?)
    }

    pub fn start_encoder_baseband_recording(
        &self,
        node: &str,
    ) -> Result<RecordingStatus, EngineError> {
        let status = until_committed(
            || self.arm_encoder_recording(node),
            |armed| self.commit_encoder_recording(node, armed),
        )?;
        self.encoder_changed();
        Ok(status)
    }

    pub(crate) fn arm_encoder_recording(&self, node: &str) -> Result<EncodedArm, EngineError> {
        let rate = {
            let hub = self.encoders();
            let running = hub.running(node)?;
            running.one_stream(EngineError::Recording)?;
            if running.recording.is_some() {
                return Err(EngineError::Recording(
                    "this encoder is already recording".to_owned(),
                ));
            }
            running.band.rate
        };
        recording::arm(
            self.recordings_dir.as_deref(),
            &IqTake {
                prefix: format!("bb_{node}"),
                stream: 0,
                sample_rate: rate,
                center_hz: 0.0,
                hardware: "encoder",
                arrival_rate: rate,
            },
        )
    }

    pub(crate) fn commit_encoder_recording(
        &self,
        node: &str,
        armed: EncodedArm,
    ) -> Result<RecordingStatus, Refused> {
        let refused = {
            let mut hub = self.encoders();
            let running = hub.running_mut(node)?;
            running.one_stream(EngineError::Recording)?;
            if running.recording.is_some() {
                return Err(
                    EngineError::Recording("this encoder is already recording".to_owned()).into(),
                );
            }
            let attached = armed.feed(|tap| {
                running
                    .send(node, Command::Attach(Sink::Record { tap, at: 0 }))
                    .ok()
            });
            match attached {
                Ok(((), take)) => {
                    let recording = EncodedRecording { take };
                    let status = recording.status();
                    running.recording = Some(recording);
                    return Ok(status);
                }
                Err(rest) => rest,
            }
        };
        drop(refused);
        Err(EngineError::EncoderNotRunning(node.to_owned()).into())
    }

    pub fn stop_encoder_baseband_recording(
        &self,
        node: &str,
    ) -> Result<RecordingStatus, EngineError> {
        let take = {
            let mut hub = self.encoders();
            let running = hub.running_mut(node)?;
            let take = running
                .recording
                .take()
                .ok_or_else(|| EngineError::Recording("not recording".to_owned()))?;
            if running
                .send(node, Command::Detach(SinkKind::Record))
                .is_err()
            {
                tracing::debug!(node, "the encoder stopped before its take did");
            }
            take
        };
        let status = take.finish();
        self.encoder_changed();
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::Recordings,
        });
        Ok(status)
    }

    pub fn start_encoder_network_export(
        &self,
        node: &str,
        export: String,
        settings: NetworkExportSettings,
    ) -> Result<NetworkExportStatus, EngineError> {
        check_export_request(&export, &settings)?;
        self.encoders()
            .running(node)?
            .one_stream(EngineError::NetworkExport)?;
        let network_export::Started { armed, shared } = network_export::start(&settings)?;
        let refused = {
            let mut hub = self.encoders();
            let running = hub.running_mut(node)?;
            running.one_stream(EngineError::NetworkExport)?;
            if running.export.is_some() {
                return Err(EngineError::NetworkExport(
                    "this encoder is already being exported".to_owned(),
                ));
            }
            let attached =
                armed.feed(|(tap, _)| running.send(node, Command::Attach(Sink::Export(tap))).ok());
            match attached {
                Ok(((), writer)) => {
                    let state = NetworkExportState {
                        clients_seen: 0,
                        node: export,
                        stream: 0,
                        settings,
                        sample_rate: running.band.rate.round() as u64,
                        center_hz: 0,
                        shared,
                        refeed: None,
                        writer,
                        overruns_at_start: 0,
                        samples_seen: 0,
                        error_seen: false,
                    };
                    let status = state.status(0);
                    running.export = Some(state);
                    Ok(status)
                }
                Err(rest) => Err(rest),
            }
        };
        match refused {
            Ok(status) => {
                self.encoder_changed();
                Ok(status)
            }
            Err(rest) => {
                drop(rest);
                Err(EngineError::EncoderNotRunning(node.to_owned()))
            }
        }
    }

    pub fn stop_encoder_network_export(
        &self,
        node: &str,
        export: &str,
    ) -> Result<NetworkExportStatus, EngineError> {
        let mut state = {
            let mut hub = self.encoders();
            let running = hub.running_mut(node)?;
            if running
                .export
                .as_ref()
                .is_none_or(|held| held.node != export)
            {
                return Err(EngineError::NetworkExport(
                    "this encoder is not being exported".to_owned(),
                ));
            }
            if running
                .send(node, Command::Detach(SinkKind::Export))
                .is_err()
            {
                tracing::debug!(node, "the encoder stopped before its export did");
            }
            running.export.take()
        }
        .ok_or_else(|| EngineError::NetworkExport("the export vanished".to_owned()))?;
        state.join();
        let status = state.status(0);
        self.encoder_changed();
        Ok(status)
    }

    fn encoder_changed(&self) {
        self.lock().revision += 1;
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::All,
        });
    }
}

#[cfg(test)]
mod tests;
