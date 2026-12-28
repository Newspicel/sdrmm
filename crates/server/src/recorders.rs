use std::{
    collections::{HashMap, HashSet},
    fmt::Display,
    hash::Hash,
    sync::{Arc, Mutex},
};

use sdrmm_engine::{EndedTake, Engine, FinalizedRecording, Taken};
use sdrmm_wire::{
    AUDIO_PORT, AudioFrom, AudioRecordingStatus, AudioRoute, BASEBAND_PORT, IQ_PORT,
    NetworkExportStatus, NodeBody, NodeKind, PatchGraph, PatchNode, PreRollStatus, RecorderNode,
    RecordingStatus, ResolvedPatch, ServerEvent, StateScope, StateSnapshot,
};

use crate::{
    gps::GpsHub,
    problems::{ProblemBoard, Refusals},
    resolved::Resolved,
    rest::{lock_gate, reconcile_recordings},
    store::Store,
};

pub(crate) struct Hooks {
    pub(crate) store: Arc<Store>,
    pub(crate) gate: Arc<Mutex<()>>,
    pub(crate) gps: Arc<GpsHub>,
    pub(crate) problems: Arc<ProblemBoard>,
}

const ONE_TAKE_PER_CHANNEL: &str = "Records each channel once";
const ONE_TAKE_PER_RADIO: &str = "Another recorder holds this radio";
const ONE_HISTORY_PER_RADIO: &str = "Another recorder holds this radio's pre-roll";
const BASEBAND_TAKE: &str = "Baseband recording";
const AUDIO_TAKE: &str = "Audio recording";
const IQ_TAKE: &str = "IQ recording";
const EXPORT: &str = "Network export";

/// Where a recorder's take comes from: a radio channel, or a voice the server carries.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Heard {
    Channel { device_set: u32, channel: u32 },
    Voice(String),
}

impl Heard {
    fn of(route: &AudioRoute) -> Self {
        match &route.from {
            AudioFrom::Channel {
                device_set,
                channel,
            } => Self::Channel {
                device_set: *device_set,
                channel: *channel,
            },
            AudioFrom::Voice { node, .. } => Self::Voice(node.clone()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct AudioTake {
    node: String,
    heard: Heard,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct WantedAudio {
    route: AudioRoute,
    skip_silence: bool,
}

struct Tick<'a> {
    engine: &'a Arc<Engine>,
    hooks: &'a Hooks,
    graph: &'a PatchGraph,
    finished: bool,
    moved_iq: bool,
    refusals: &'a mut Refusals,
}

/// Starts and stops every take the patch's recorders ask for. What the engine refuses, and the
/// fault a take's file ended in, land on the recorders that asked.
pub(crate) fn reconcile(
    engine: &Arc<Engine>,
    resolved: &Resolved,
    hooks: &Hooks,
    refusals: &mut Refusals,
) {
    let cut = engine.take_ended();
    let snapshot = engine.snapshot();
    let (graph, patch) = (&resolved.graph, &resolved.patch);
    let audio = wanted_audio(graph, patch, refusals);
    let iq = wanted_iq(graph, patch, refusals);
    let history = wanted_history(graph, patch, refusals);
    let wired = Wired {
        encoded: wired_encoded(graph, patch),
        baseband: wired_baseband(graph, patch),
    };
    let mut tick = Tick {
        engine,
        hooks,
        graph,
        finished: false,
        moved_iq: false,
        refusals,
    };
    tick.cut(cut, &wired);
    tick.audio(&audio, &snapshot);
    tick.encoded(&wired.encoded, &snapshot);
    tick.baseband(&wired.baseband, &snapshot);
    tick.history(&history, &snapshot);
    tick.iq(&iq, &snapshot);
    tick.finish();
}

impl Tick<'_> {
    fn audio(&mut self, wanted: &HashMap<AudioTake, WantedAudio>, snapshot: &StateSnapshot) {
        let current = running_audio(snapshot);
        for (take, fx) in &current {
            if wanted.get(take).is_some_and(|want| want.route.fx == *fx) {
                continue;
            }
            let stopped = match &take.heard {
                Heard::Channel {
                    device_set,
                    channel,
                } => self
                    .engine
                    .stop_audio_recording(&take.node, *device_set, *channel),
                Heard::Voice(voice) => self.engine.stop_voice_recording(&take.node, voice),
            };
            self.ended(AUDIO_TAKE, [&take.node], stopped);
        }
        for (take, want) in wanted {
            if current.get(take) == Some(&want.route.fx) {
                let skipped = match &take.heard {
                    Heard::Channel {
                        device_set,
                        channel,
                    } => self.engine.set_audio_skip_silence(
                        &take.node,
                        *device_set,
                        *channel,
                        want.skip_silence,
                    ),
                    Heard::Voice(voice) => {
                        self.engine
                            .set_voice_skip_silence(&take.node, voice, want.skip_silence)
                    }
                };
                self.refusals.outcome([&take.node], skipped);
                continue;
            }
            let started =
                self.engine
                    .start_audio_recording(&take.node, &want.route, want.skip_silence);
            self.refusals.outcome([&take.node], started);
        }
    }

    fn baseband(&mut self, wired: &HashMap<(u32, u32), Askers>, snapshot: &StateSnapshot) {
        let current = running_baseband(snapshot);
        for key in unasked(&current, wired) {
            let stopped = self.engine.stop_channel_baseband_recording(key.0, key.1);
            self.ended(BASEBAND_TAKE, wired_to(wired.get(key)), stopped);
        }
        for (&(device_set, channel), askers) in missing(&current, wired) {
            let started = self
                .engine
                .start_channel_baseband_recording(device_set, channel);
            self.refusals.outcome(&askers.on, started);
        }
    }

    fn encoded(&mut self, wired: &HashMap<String, Askers>, snapshot: &StateSnapshot) {
        let current = running_encoded(snapshot);
        for encoder in unasked(&current, wired) {
            let stopped = self.engine.stop_encoder_baseband_recording(encoder);
            self.ended(BASEBAND_TAKE, wired_to(wired.get(encoder)), stopped);
        }
        for (encoder, askers) in missing(&current, wired) {
            let started = self.engine.start_encoder_baseband_recording(encoder);
            self.refusals.outcome(&askers.on, started);
        }
    }

    /// Takes the end of every take and export the engine cut itself since the last pass.
    fn cut(&mut self, cut: Vec<EndedTake>, wired: &Wired) {
        for take in cut {
            match &take.taken {
                Taken::ChannelBaseband {
                    device_set,
                    channel,
                } => {
                    let askers = wired.baseband.get(&(*device_set, *channel));
                    self.closed(BASEBAND_TAKE, wired_to(askers), take.fault);
                }
                Taken::EncoderBaseband(encoder) => {
                    let askers = wired.encoded.get(encoder);
                    self.closed(BASEBAND_TAKE, wired_to(askers), take.fault);
                }
                Taken::Audio { recorder } => self.closed(AUDIO_TAKE, [recorder], take.fault),
                Taken::Iq { recorder } => self.closed(IQ_TAKE, recorder, take.fault),
                Taken::NetworkExport { node } => {
                    if let Some(fault) = &take.fault {
                        self.faulted(EXPORT, [node], fault);
                    }
                }
            }
        }
    }

    /// Takes the answer to a stop: the engine's refusal, or how the take's file ended. True
    /// if the take stopped.
    fn ended(
        &mut self,
        kind: &str,
        nodes: impl IntoIterator<Item = impl AsRef<str>>,
        stopped: Result<impl Closed, impl Display>,
    ) -> bool {
        match stopped {
            Ok(take) => {
                self.closed(kind, nodes, take.fault());
                true
            }
            Err(refused) => {
                self.faulted(kind, nodes, &refused.to_string());
                false
            }
        }
    }

    /// Takes the end of a take whose file closed, with the fault it closed in.
    fn closed(
        &mut self,
        kind: &str,
        nodes: impl IntoIterator<Item = impl AsRef<str>>,
        fault: Option<String>,
    ) {
        self.finished = true;
        if let Some(fault) = fault {
            self.faulted(kind, nodes, &fault);
        }
    }

    /// Puts what went wrong with a take on those of `nodes` in the patch, or tells every
    /// client when none is.
    fn faulted(
        &mut self,
        kind: &str,
        nodes: impl IntoIterator<Item = impl AsRef<str>>,
        fault: &str,
    ) {
        let mut landed = false;
        for node in nodes {
            if self.graph.node(node.as_ref()).is_some() {
                self.refusals.refuse(node.as_ref(), fault);
                landed = true;
            }
        }
        if !landed {
            tell_clients(self.engine, kind, fault);
        }
    }

    fn history(&mut self, wanted: &HashMap<u32, Hold>, snapshot: &StateSnapshot) {
        let current = held_history(snapshot);
        for (&device_set, hold) in &current {
            if wanted.get(&device_set) == Some(hold) {
                continue;
            }
            let dropped = self.engine.drop_pre_roll(device_set, &hold.node);
            if let Some(held) = self.refusals.outcome([&hold.node], dropped)
                && held.capture.is_some()
            {
                self.closed(IQ_TAKE, [&hold.node], held.error);
            }
        }
        for (&device_set, want) in wanted {
            if current.get(&device_set) == Some(want) {
                continue;
            }
            let armed =
                self.engine
                    .arm_pre_roll(device_set, &want.node, want.stream, want.pre_roll_s);
            self.refusals.outcome([&want.node], armed);
        }
    }

    fn iq(&mut self, wanted: &HashMap<u32, Take>, snapshot: &StateSnapshot) {
        let current = running_iq(snapshot);
        for (&device_set, take) in &current {
            if wanted.get(&device_set) == Some(take) {
                continue;
            }
            let stopped = if let Some(node) = take.held_by() {
                let stopped = self.engine.stop_pre_roll_capture(device_set, node);
                self.ended(IQ_TAKE, &take.node, stopped)
            } else {
                let stopped = self.engine.stop_recording(device_set);
                self.ended(IQ_TAKE, &take.node, stopped)
            };
            self.moved_iq |= stopped;
        }
        for (&device_set, take) in wanted {
            if current.get(&device_set) == Some(take) {
                continue;
            }
            let started = match take.held_by() {
                Some(node) => self
                    .engine
                    .start_pre_roll_capture(device_set, node)
                    .map(drop),
                None => self
                    .engine
                    .start_recording(device_set, take.stream, take.node.as_deref()),
            };
            if self.refusals.outcome(&take.node, started).is_some() {
                self.moved_iq = true;
            }
        }
    }

    fn finish(self) {
        if self.moved_iq {
            self.hooks.gps.route_for(self.engine, &self.hooks.problems);
        }
        if !self.finished {
            return;
        }
        if let Some(dir) = self.engine.recordings_dir() {
            let _gate = lock_gate(&self.hooks.gate);
            if let Err(error) = reconcile_recordings(dir, &self.hooks.store) {
                tracing::warn!(?error, "could not index a finished recording");
            }
        }
        self.engine.emit_scope(StateScope::Recordings);
    }
}

/// Tells every client what went wrong with a take no node in the patch answers for.
fn tell_clients(engine: &Engine, kind: &str, fault: &str) {
    engine.emit_event(ServerEvent::Error {
        message: format!("{kind}: {fault}"),
    });
}

/// Takes how an export ended that was stopped as its node left the patch. Its fault goes to
/// every client, as that of an export the engine cut does once its node is gone.
pub(crate) fn export_stopped(engine: &Engine, stopped: &NetworkExportStatus) {
    if let Some(fault) = &stopped.error {
        tracing::warn!(node = stopped.node, fault, "an export stopped with a fault");
        tell_clients(engine, EXPORT, fault);
    }
}

fn recording(body: &NodeBody) -> bool {
    match body {
        NodeBody::Recorder(recorder) => recorder.recording,
        NodeBody::AudioRecorder(recorder) => recorder.recording,
        _ => false,
    }
}

fn skips_silence(body: &NodeBody) -> bool {
    matches!(body, NodeBody::AudioRecorder(recorder) if recorder.skip_silence)
}

fn switched_on(graph: &PatchGraph, kind: NodeKind) -> impl Iterator<Item = &PatchNode> {
    graph
        .nodes
        .iter()
        .filter(move |node| node.body.kind() == kind && recording(&node.body))
}

fn running_audio(snapshot: &StateSnapshot) -> HashMap<AudioTake, Option<String>> {
    let channels = snapshot.device_sets.iter().flat_map(|set| {
        set.channels.iter().flat_map(move |channel| {
            let heard = Heard::Channel {
                device_set: set.id,
                channel: channel.id,
            };
            channel
                .audio_recordings
                .iter()
                .map(move |status| (heard.clone(), status))
        })
    });
    let voices = snapshot.node_streams.iter().flat_map(|stream| {
        stream
            .audio_recordings
            .iter()
            .map(|status| (Heard::Voice(stream.node.clone()), status))
    });
    channels
        .chain(voices)
        .map(|(heard, status)| {
            let take = AudioTake {
                node: status.node.clone(),
                heard,
            };
            (take, status.fx.clone())
        })
        .collect()
}

fn wanted_audio(
    graph: &PatchGraph,
    patch: &ResolvedPatch,
    refusals: &mut Refusals,
) -> HashMap<AudioTake, WantedAudio> {
    let mut wanted = HashMap::new();
    for node in switched_on(graph, NodeKind::AudioRecorder) {
        let skip_silence = skips_silence(&node.body);
        let mut twice = false;
        let routes = patch
            .feeds(&node.id, AUDIO_PORT)
            .iter()
            .flat_map(|feed| feed.audio_routes(graph));
        for route in routes {
            {
                let take = AudioTake {
                    node: node.id.clone(),
                    heard: Heard::of(&route),
                };
                if wanted.contains_key(&take) {
                    twice = true;
                    continue;
                }
                wanted.insert(
                    take,
                    WantedAudio {
                        route,
                        skip_silence,
                    },
                );
            }
        }
        if twice {
            refusals.refuse(&node.id, ONE_TAKE_PER_CHANNEL);
        }
    }
    wanted
}

/// The encoders whose baseband a recorder records.
fn running_encoded(snapshot: &StateSnapshot) -> HashSet<String> {
    snapshot
        .node_streams
        .iter()
        .filter(|stream| stream.baseband_recording.is_some())
        .map(|stream| stream.node.clone())
        .collect()
}

/// The recorders wired to one baseband. Those switched on ask for its take.
#[derive(Debug, Default, PartialEq, Eq)]
struct Askers {
    on: Vec<String>,
    off: Vec<String>,
}

impl Askers {
    fn add(&mut self, recorder: &PatchNode) {
        let side = if recording(&recorder.body) {
            &mut self.on
        } else {
            &mut self.off
        };
        side.push(recorder.id.clone());
    }

    fn wanted(&self) -> bool {
        !self.on.is_empty()
    }

    fn all(&self) -> impl Iterator<Item = &String> {
        self.on.iter().chain(&self.off)
    }
}

/// The running takes no recorder asks for.
fn unasked<'a, K: Eq + Hash>(
    running: &'a HashSet<K>,
    wired: &'a HashMap<K, Askers>,
) -> impl Iterator<Item = &'a K> {
    running
        .iter()
        .filter(|take| !wired.get(*take).is_some_and(Askers::wanted))
}

/// The takes a recorder asks for that do not run.
fn missing<'a, K: Eq + Hash>(
    running: &'a HashSet<K>,
    wired: &'a HashMap<K, Askers>,
) -> impl Iterator<Item = (&'a K, &'a Askers)> {
    wired
        .iter()
        .filter(|(take, askers)| askers.wanted() && !running.contains(*take))
}

/// Every recorder wired to a baseband, asking for its take or not.
fn wired_to(askers: Option<&Askers>) -> impl Iterator<Item = &String> {
    askers.into_iter().flat_map(Askers::all)
}

/// The recorders wired to each baseband the patch offers.
struct Wired {
    encoded: HashMap<String, Askers>,
    baseband: HashMap<(u32, u32), Askers>,
}

/// A take a stop closed, as the engine answers the stop.
trait Closed {
    /// The fault its file ended in.
    fn fault(self) -> Option<String>;
}

impl Closed for RecordingStatus {
    fn fault(self) -> Option<String> {
        self.error
    }
}

impl Closed for AudioRecordingStatus {
    fn fault(self) -> Option<String> {
        self.error
    }
}

impl Closed for FinalizedRecording {
    fn fault(self) -> Option<String> {
        self.error
    }
}

impl Closed for PreRollStatus {
    fn fault(self) -> Option<String> {
        self.error
    }
}

fn recorders(graph: &PatchGraph) -> impl Iterator<Item = &PatchNode> {
    graph
        .nodes
        .iter()
        .filter(|node| node.body.kind() == NodeKind::Recorder)
}

/// The encoders a recorder is wired to, each with those recorders.
fn wired_encoded(graph: &PatchGraph, patch: &ResolvedPatch) -> HashMap<String, Askers> {
    let mut wired: HashMap<String, Askers> = HashMap::new();
    for recorder in recorders(graph) {
        for feed in patch.feeds(&recorder.id, BASEBAND_PORT) {
            if let Some(sdrmm_wire::Tap::Node { node, .. }) = &feed.tap {
                wired.entry(node.clone()).or_default().add(recorder);
            }
        }
    }
    wired
}

fn running_baseband(snapshot: &StateSnapshot) -> HashSet<(u32, u32)> {
    snapshot
        .device_sets
        .iter()
        .flat_map(|set| {
            set.channels
                .iter()
                .filter(|channel| channel.baseband_recording.is_some())
                .map(move |channel| (set.id, channel.id))
        })
        .collect()
}

/// The channels a recorder is wired to, each with those recorders.
fn wired_baseband(graph: &PatchGraph, patch: &ResolvedPatch) -> HashMap<(u32, u32), Askers> {
    let mut wired: HashMap<(u32, u32), Askers> = HashMap::new();
    for recorder in recorders(graph) {
        let channels = patch
            .feeds(&recorder.id, BASEBAND_PORT)
            .iter()
            .flat_map(|feed| feed.tap.iter().flat_map(sdrmm_wire::Tap::channels));
        for addr in channels {
            wired
                .entry((addr.device_set, addr.channel))
                .or_default()
                .add(recorder);
        }
    }
    wired
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Take {
    stream: u32,
    node: Option<String>,
    pre_roll_s: u32,
}

impl Take {
    /// The recorder whose pre-roll carries this take, so the capture goes through the ring rather
    /// than straight from the live lane.
    fn held_by(&self) -> Option<&str> {
        (self.pre_roll_s > 0)
            .then_some(self.node.as_deref())
            .flatten()
    }
}

fn running_iq(snapshot: &StateSnapshot) -> HashMap<u32, Take> {
    snapshot
        .device_sets
        .iter()
        .filter_map(|set| {
            if let Some(held) = set.pre_roll.as_ref().filter(|held| held.capture.is_some()) {
                let take = Take {
                    stream: held.stream,
                    node: Some(held.node.clone()),
                    pre_roll_s: held.pre_roll_s,
                };
                return Some((set.id, take));
            }
            set.recording.as_ref().map(|status| {
                let take = Take {
                    stream: status.stream,
                    node: status.node.clone(),
                    pre_roll_s: 0,
                };
                (set.id, take)
            })
        })
        .collect()
}

fn wanted_iq(
    graph: &PatchGraph,
    patch: &ResolvedPatch,
    refusals: &mut Refusals,
) -> HashMap<u32, Take> {
    let mut wanted: HashMap<u32, Take> = HashMap::new();
    for node in switched_on(graph, NodeKind::Recorder) {
        let pre_roll_s = pre_roll_of(&node.body).map_or(0, |recorder| recorder.pre_roll_s);
        let mut shut_out = false;
        for (device_set, stream) in patch
            .feeds(&node.id, IQ_PORT)
            .iter()
            .filter_map(|feed| feed.tap.as_ref()?.lane())
        {
            let take = wanted.entry(device_set).or_insert_with(|| Take {
                stream,
                node: Some(node.id.clone()),
                pre_roll_s,
            });
            shut_out |= take.node.as_deref() != Some(node.id.as_str());
        }
        if shut_out {
            refusals.refuse(&node.id, ONE_TAKE_PER_RADIO);
        }
    }
    wanted
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Hold {
    node: String,
    stream: u32,
    pre_roll_s: u32,
}

fn held_history(snapshot: &StateSnapshot) -> HashMap<u32, Hold> {
    snapshot
        .device_sets
        .iter()
        .filter_map(|set| {
            set.pre_roll.as_ref().map(|held| {
                let hold = Hold {
                    node: held.node.clone(),
                    stream: held.stream,
                    pre_roll_s: held.pre_roll_s,
                };
                (set.id, hold)
            })
        })
        .collect()
}

fn pre_roll_of(body: &NodeBody) -> Option<&RecorderNode> {
    match body {
        NodeBody::Recorder(recorder) => Some(recorder),
        _ => None,
    }
}

fn holding_pre_roll(body: &NodeBody) -> Option<&RecorderNode> {
    pre_roll_of(body).filter(|recorder| recorder.pre_roll_s > 0)
}

fn wanted_history(
    graph: &PatchGraph,
    patch: &ResolvedPatch,
    refusals: &mut Refusals,
) -> HashMap<u32, Hold> {
    let mut wanted: HashMap<u32, Hold> = HashMap::new();
    for node in &graph.nodes {
        let Some(recorder) = holding_pre_roll(&node.body) else {
            continue;
        };
        let mut shut_out = false;
        for (device_set, stream) in patch
            .feeds(&node.id, IQ_PORT)
            .iter()
            .filter_map(|feed| feed.tap.as_ref()?.lane())
        {
            let hold = wanted.entry(device_set).or_insert_with(|| Hold {
                node: node.id.clone(),
                stream,
                pre_roll_s: recorder.pre_roll_s,
            });
            shut_out |= hold.node != node.id;
        }
        if shut_out {
            refusals.refuse(&node.id, ONE_HISTORY_PER_RADIO);
        }
    }
    wanted
}

#[cfg(test)]
mod tests {
    use sdrmm_wire::DeviceBackend;

    use sdrmm_wire::{
        AudioRecorderNode, ChannelNode, DeviceNode, DeviceRef, PatchEdge, PatchNode, PortRef,
        Position, RecorderNode,
    };

    use super::*;

    fn node(id: &str, body: NodeBody) -> PatchNode {
        PatchNode {
            id: id.to_owned(),
            body,
            position: Position { x: 0.0, y: 0.0 },
            size: None,
            label: None,
        }
    }

    fn wire(from: (&str, &str), to: (&str, &str)) -> PatchEdge {
        PatchEdge {
            from: PortRef {
                node: from.0.to_owned(),
                port: from.1.to_owned(),
            },
            to: PortRef {
                node: to.0.to_owned(),
                port: to.1.to_owned(),
            },
        }
    }

    fn audio(from: &str, to: &str) -> PatchEdge {
        wire((from, "audio"), (to, "audio"))
    }

    fn channel(id: &str) -> PatchNode {
        node(
            id,
            NodeBody::Channel(ChannelNode {
                channel_type: "nfm".to_owned(),
                tuning_locked: false,
                audio: Default::default(),
            }),
        )
    }

    fn on(recording: bool) -> RecorderNode {
        RecorderNode {
            recording,
            pre_roll_s: 0,
        }
    }

    fn held(pre_roll_s: u32) -> RecorderNode {
        RecorderNode {
            recording: false,
            pre_roll_s,
        }
    }

    fn hooks() -> Hooks {
        Hooks {
            store: Arc::new(Store::open(None).expect("store")),
            gate: Arc::new(Mutex::new(())),
            gps: Arc::new(GpsHub::default()),
            problems: Arc::default(),
        }
    }

    fn audio_on(recording: bool) -> AudioRecorderNode {
        AudioRecorderNode {
            recording,
            skip_silence: false,
        }
    }

    fn resolved(graph: Option<PatchGraph>, engine: &Engine) -> Resolved {
        graph.map_or_else(Resolved::default, |graph| Resolved {
            patch: crate::workspace::resolve(&graph, &engine.snapshot()),
            graph: Arc::new(graph),
            ..Resolved::default()
        })
    }

    fn wanted(graph: &PatchGraph, engine: &Engine) -> (HashMap<AudioTake, WantedAudio>, Refusals) {
        let resolved = resolved(Some(graph.clone()), engine);
        let mut refusals = Refusals::default();
        let wanted = wanted_audio(&resolved.graph, &resolved.patch, &mut refusals);
        (wanted, refusals)
    }

    /// One pass of the recorders' part, as their follower runs it.
    fn tick(engine: &Arc<Engine>, resolved: &Resolved, hooks: &Hooks) {
        let source = crate::audio_fx::FOLLOWER.part.source;
        hooks.problems.pass(engine, source, |refusals| {
            reconcile(engine, resolved, hooks, refusals);
        });
    }

    fn take(node: &str, ds: u32, ch: u32) -> AudioTake {
        AudioTake {
            node: node.to_owned(),
            heard: Heard::Channel {
                device_set: ds,
                channel: ch,
            },
        }
    }

    fn patch(recording: bool) -> PatchGraph {
        PatchGraph {
            nodes: vec![
                node(
                    "dev",
                    NodeBody::Device(DeviceNode {
                        device: Some(DeviceRef {
                            backend: DeviceBackend::VIRTUAL,
                            serial: None,
                            key: None,
                        }),
                        ..DeviceNode::default()
                    }),
                ),
                channel("ch"),
                node("iq", NodeBody::Recorder(on(recording))),
                node("base", NodeBody::Recorder(on(recording))),
                node("audio", NodeBody::AudioRecorder(audio_on(recording))),
            ],
            edges: vec![
                wire(("dev", "iq"), ("ch", "iq")),
                wire(("dev", "iq"), ("iq", "iq")),
                wire(("ch", "baseband"), ("base", "baseband")),
                audio("ch", "audio"),
            ],
        }
    }

    struct Running {
        iq: bool,
        baseband: bool,
        audio: usize,
    }

    fn running(engine: &Engine, ch: u32) -> Running {
        let snapshot = engine.snapshot();
        let set = &snapshot.device_sets[0];
        let channel = set
            .channels
            .iter()
            .find(|channel| channel.id == ch)
            .expect("channel");
        Running {
            iq: set.recording.is_some(),
            baseband: channel.baseband_recording.is_some(),
            audio: channel.audio_recordings.len(),
        }
    }

    fn radio(dir: &tempfile::TempDir) -> (Arc<Engine>, u32, u32) {
        radio_in(Some(dir.path().to_path_buf()))
    }

    fn radio_in(recordings: Option<std::path::PathBuf>) -> (Arc<Engine>, u32, u32) {
        let mut registry = sdrmm_device::DeviceRegistry::new();
        registry.register(1, Box::new(sdrmm_device_virtual::VirtualDriver::new()));
        let engine = Engine::with_registry(registry, recordings);
        let ds = engine.create_device_set("virtual:band").expect("radio");
        let settings = sdrmm_decoder::default_settings("nfm").expect("nfm");
        let ch = engine
            .add_channel_for(ds, 0, settings, Some("ch"))
            .expect("channel");
        (engine, ds, ch)
    }

    #[test]
    fn each_recorder_on_a_route_owns_its_take_and_silence_choice() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let (engine, ds, ch) = radio(&dir);
        let route = AudioRoute::channel(ds, ch);
        let mut graph = patch(true);
        graph.nodes.push(node(
            "quiet",
            NodeBody::AudioRecorder(AudioRecorderNode {
                recording: true,
                skip_silence: true,
            }),
        ));
        graph.edges.push(audio("ch", "quiet"));
        let (wanted, doubled) = wanted(&graph, &engine);
        assert!(doubled.is_empty());
        let skip = |node: &str| {
            wanted
                .get(&take(node, ds, ch))
                .map(|want| (want.route.clone(), want.skip_silence))
        };
        assert_eq!(skip("audio"), Some((route.clone(), false)));
        assert_eq!(skip("quiet"), Some((route, true)));
        engine.remove_device_set(ds).expect("close");
    }

    #[test]
    fn a_second_iq_recorder_on_one_radio_says_it_is_shut_out() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let (engine, ds, _) = radio(&dir);
        let mut graph = patch(true);
        graph.nodes.push(node("late", NodeBody::Recorder(on(true))));
        graph.edges.push(wire(("dev", "iq"), ("late", "iq")));
        let resolved = resolved(Some(graph), &engine);
        let mut held = Refusals::default();
        let wanted = wanted_iq(&resolved.graph, &resolved.patch, &mut held);
        assert_eq!(
            wanted.get(&ds).and_then(|take| take.node.as_deref()),
            Some("iq")
        );
        assert_eq!(
            held.iter().collect::<Vec<_>>(),
            [("late", ONE_TAKE_PER_RADIO)]
        );
        engine.remove_device_set(ds).expect("close");
    }

    #[test]
    fn a_second_time_machine_on_one_radio_says_it_is_shut_out() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let (engine, ds, _) = radio(&dir);
        let mut graph = patch(false);
        for id in ["history", "late"] {
            graph.nodes.push(node(id, NodeBody::Recorder(held(1))));
            graph.edges.push(wire(("dev", "iq"), (id, "iq")));
        }
        let resolved = resolved(Some(graph), &engine);
        let mut taken = Refusals::default();
        let wanted = wanted_history(&resolved.graph, &resolved.patch, &mut taken);
        assert_eq!(
            wanted.get(&ds).map(|hold| hold.node.as_str()),
            Some("history")
        );
        assert_eq!(
            taken.iter().collect::<Vec<_>>(),
            [("late", ONE_HISTORY_PER_RADIO)]
        );
        engine.remove_device_set(ds).expect("close");
    }

    #[test]
    fn the_patch_arms_the_time_machine_and_takes_it_back() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let (engine, ds, _) = radio(&dir);
        let hooks = hooks();
        let drawn = |pre_roll_s: u32| {
            let mut graph = patch(false);
            graph
                .nodes
                .push(node("history", NodeBody::Recorder(held(pre_roll_s))));
            graph.edges.push(wire(("dev", "iq"), ("history", "iq")));
            graph
        };
        let holder = || {
            engine.snapshot().device_sets[0]
                .pre_roll
                .as_ref()
                .map(|held| held.node.clone())
        };

        tick(&engine, &resolved(Some(drawn(1)), &engine), &hooks);
        assert_eq!(holder().as_deref(), Some("history"));
        tick(&engine, &resolved(Some(drawn(1)), &engine), &hooks);
        assert_eq!(
            holder().as_deref(),
            Some("history"),
            "a second tick re-armed"
        );

        tick(&engine, &resolved(Some(drawn(0)), &engine), &hooks);
        assert_eq!(holder(), None);

        tick(&engine, &resolved(Some(drawn(1)), &engine), &hooks);
        tick(&engine, &resolved(Some(patch(false)), &engine), &hooks);
        assert_eq!(
            holder(),
            None,
            "a time machine off the canvas holds nothing"
        );
        engine.remove_device_set(ds).expect("close");
    }

    #[test]
    fn the_switches_on_the_patch_start_and_stop_every_kind_of_recording() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let (engine, ds, ch) = radio(&dir);
        let hooks = hooks();

        tick(&engine, &resolved(Some(patch(true)), &engine), &hooks);
        let started = running(&engine, ch);
        assert!(started.iq && started.baseband && started.audio == 1);
        assert_eq!(
            engine.snapshot().device_sets[0]
                .recording
                .as_ref()
                .and_then(|status| status.node.as_deref()),
            Some("iq"),
            "the IQ take names the recorder that asked for it"
        );
        tick(&engine, &resolved(Some(patch(true)), &engine), &hooks);
        assert_eq!(
            running(&engine, ch).audio,
            1,
            "a second tick doubled a file"
        );

        let mut two = patch(true);
        two.nodes
            .push(node("other", NodeBody::AudioRecorder(audio_on(true))));
        two.edges.push(audio("ch", "other"));
        tick(&engine, &resolved(Some(two), &engine), &hooks);
        assert_eq!(
            running(&engine, ch).audio,
            2,
            "each recorder on the route owns a file"
        );

        tick(&engine, &resolved(Some(patch(false)), &engine), &hooks);
        let stopped = running(&engine, ch);
        assert!(!stopped.iq && !stopped.baseband && stopped.audio == 0);

        tick(&engine, &resolved(Some(patch(true)), &engine), &hooks);
        tick(&engine, &resolved(None, &engine), &hooks);
        let closed = running(&engine, ch);
        assert!(!closed.iq && !closed.baseband && closed.audio == 0);
        engine.remove_device_set(ds).expect("close");
    }

    fn take_status(error: Option<&str>) -> RecordingStatus {
        RecordingStatus {
            file: "bb.sigmf-data".to_owned(),
            stream: 0,
            node: None,
            started_at: String::new(),
            samples: 0,
            bytes: 0,
            overruns: 0,
            error: error.map(str::to_owned),
        }
    }

    /// A snapshot showing baseband takes the engine does not hold, so it refuses to stop them.
    fn phantom_takes(engine: &Engine, ch: u32) -> StateSnapshot {
        let mut snapshot = engine.snapshot();
        let channel = snapshot.device_sets[0]
            .channels
            .iter_mut()
            .find(|channel| channel.id == ch)
            .expect("channel");
        channel.baseband_recording = Some(take_status(None));
        snapshot.node_streams.push(sdrmm_wire::NodeStream {
            node: "enc".to_owned(),
            baseband_recording: Some(take_status(None)),
            ..sdrmm_wire::NodeStream::default()
        });
        snapshot
    }

    fn told_to_clients(events: &mut tokio::sync::broadcast::Receiver<ServerEvent>) -> Vec<String> {
        std::iter::from_fn(|| events.try_recv().ok())
            .filter_map(|event| match event {
                ServerEvent::Error { message } => Some(message),
                _ => None,
            })
            .collect()
    }

    fn audio_status(error: Option<&str>) -> AudioRecordingStatus {
        AudioRecordingStatus {
            node: "audio".to_owned(),
            fx: None,
            file: "audio.wav".to_owned(),
            started_at: String::new(),
            channels: 1,
            frames: 0,
            bytes: 0,
            error: error.map(str::to_owned),
        }
    }

    fn iq_status(error: Option<&str>) -> FinalizedRecording {
        FinalizedRecording {
            stem: "rec".into(),
            stream: 0,
            started_at: String::new(),
            samples: 0,
            bytes: 0,
            overruns: 0,
            error: error.map(str::to_owned),
        }
    }

    fn tick_on<'a>(
        engine: &'a Arc<Engine>,
        hooks: &'a Hooks,
        resolved: &'a Resolved,
        refusals: &'a mut Refusals,
    ) -> Tick<'a> {
        Tick {
            engine,
            hooks,
            graph: &resolved.graph,
            finished: false,
            moved_iq: false,
            refusals,
        }
    }

    fn cut(taken: Taken, fault: Option<&str>) -> EndedTake {
        EndedTake {
            taken,
            fault: fault.map(str::to_owned),
        }
    }

    #[test]
    fn a_stop_puts_the_fault_its_file_ended_in_on_its_recorder() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let (engine, ds, _) = radio(&dir);
        let hooks = hooks();
        let resolved = resolved(Some(patch(false)), &engine);
        let mut events = engine.subscribe_events();
        let mut refusals = Refusals::default();
        let mut tick = tick_on(&engine, &hooks, &resolved, &mut refusals);

        let refused: Result<AudioRecordingStatus, _> = Err("not recording");
        assert!(!tick.ended(AUDIO_TAKE, ["audio"], refused));
        assert!(!tick.finished, "a stop that failed finished a file");
        let clean: Result<_, String> = Ok(audio_status(None));
        assert!(tick.ended(AUDIO_TAKE, ["audio"], clean));
        assert!(tick.finished);
        let broken: Result<_, String> = Ok(audio_status(Some("short write")));
        assert!(tick.ended(AUDIO_TAKE, ["audio"], broken));
        let broken: Result<_, String> = Ok(iq_status(Some("disk full")));
        assert!(tick.ended(IQ_TAKE, Some("iq"), broken));

        assert_eq!(
            refusals.iter().collect::<Vec<_>>(),
            [
                ("audio", "not recording"),
                ("audio", "short write"),
                ("iq", "disk full")
            ]
        );
        assert!(told_to_clients(&mut events).is_empty());
        engine.remove_device_set(ds).expect("close");
    }

    #[test]
    fn a_fault_with_no_recorder_on_the_canvas_is_told_to_every_client() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let (engine, ds, _) = radio(&dir);
        let hooks = hooks();
        let resolved = resolved(Some(patch(false)), &engine);
        let mut events = engine.subscribe_events();
        let mut refusals = Refusals::default();
        let mut tick = tick_on(&engine, &hooks, &resolved, &mut refusals);

        let deleted: Result<_, String> = Ok(audio_status(Some("short write")));
        tick.ended(AUDIO_TAKE, ["deleted"], deleted);
        let unowned: Result<_, String> = Ok(iq_status(Some("disk full")));
        tick.ended(IQ_TAKE, None::<&str>, unowned);

        assert!(refusals.is_empty(), "{refusals:?}");
        assert_eq!(
            told_to_clients(&mut events),
            ["Audio recording: short write", "IQ recording: disk full"]
        );
        engine.remove_device_set(ds).expect("close");
    }

    #[test]
    fn a_take_the_engine_cut_lands_on_the_recorders_wired_to_it() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let (engine, ds, ch) = radio(&dir);
        let hooks = hooks();
        let resolved = resolved(Some(patch(false)), &engine);
        let wired = Wired {
            encoded: HashMap::from([(
                "enc".to_owned(),
                Askers {
                    on: vec!["iq".to_owned()],
                    off: Vec::new(),
                },
            )]),
            baseband: wired_baseband(&resolved.graph, &resolved.patch),
        };
        let channel = Taken::ChannelBaseband {
            device_set: ds,
            channel: ch,
        };
        let recorder = |node: &str| Taken::Audio {
            recorder: node.to_owned(),
        };
        let mut events = engine.subscribe_events();
        let mut refusals = Refusals::default();
        let mut tick = tick_on(&engine, &hooks, &resolved, &mut refusals);

        tick.cut(vec![cut(recorder("audio"), None)], &wired);
        assert!(tick.finished, "a file the engine closed went unindexed");
        assert!(tick.refusals.is_empty());
        tick.cut(
            vec![
                cut(channel, Some("disk full")),
                cut(Taken::EncoderBaseband("enc".to_owned()), Some("no room")),
                cut(recorder("audio"), Some("short write")),
                cut(Taken::EncoderBaseband("unwired".to_owned()), Some("lost")),
            ],
            &wired,
        );

        assert_eq!(
            refusals.iter().collect::<Vec<_>>(),
            [
                ("audio", "short write"),
                ("base", "disk full"),
                ("iq", "no room")
            ]
        );
        assert_eq!(told_to_clients(&mut events), ["Baseband recording: lost"]);
        engine.remove_device_set(ds).expect("close");
    }

    #[test]
    fn a_cut_iq_take_or_export_tells_its_own_node() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let (engine, ds, _) = radio(&dir);
        let hooks = hooks();
        let mut graph = patch(false);
        graph
            .nodes
            .push(node("net", NodeBody::default_for(NodeKind::NetworkExport)));
        let resolved = resolved(Some(graph), &engine);
        let wired = Wired {
            encoded: HashMap::new(),
            baseband: HashMap::new(),
        };
        let export = |node: &str| Taken::NetworkExport {
            node: node.to_owned(),
        };
        let iq = |recorder: Option<&str>| Taken::Iq {
            recorder: recorder.map(str::to_owned),
        };
        let mut events = engine.subscribe_events();
        let mut refusals = Refusals::default();
        let mut tick = tick_on(&engine, &hooks, &resolved, &mut refusals);

        tick.cut(vec![cut(export("net"), None)], &wired);
        assert!(!tick.finished, "an export left a file to index");
        tick.cut(vec![cut(iq(Some("iq")), None)], &wired);
        assert!(tick.finished, "a file the engine closed went unindexed");
        assert!(tick.refusals.is_empty());
        tick.cut(
            vec![
                cut(iq(Some("iq")), Some("disk full")),
                cut(iq(None), Some("lost")),
                cut(export("net"), Some("peer gone")),
                cut(export("deleted"), Some("peer gone")),
            ],
            &wired,
        );

        assert_eq!(
            refusals.iter().collect::<Vec<_>>(),
            [("iq", "disk full"), ("net", "peer gone")]
        );
        assert_eq!(
            told_to_clients(&mut events),
            ["IQ recording: lost", "Network export: peer gone"]
        );
        engine.remove_device_set(ds).expect("close");
    }

    #[test]
    fn an_export_stopped_with_its_node_gone_tells_every_client_its_fault() {
        let engine = Engine::new(None);
        let mut events = engine.subscribe_events();
        let stopped = |error: Option<&str>| NetworkExportStatus {
            node: "net".to_owned(),
            stream: 0,
            settings: sdrmm_wire::NetworkExportSettings::default(),
            sample_rate: 0,
            center_hz: 0,
            samples: 0,
            bytes: 0,
            packets: 0,
            clients: 0,
            overruns: 0,
            error: error.map(str::to_owned),
        };

        export_stopped(&engine, &stopped(None));
        assert!(told_to_clients(&mut events).is_empty());
        export_stopped(&engine, &stopped(Some("peer gone")));
        assert_eq!(told_to_clients(&mut events), ["Network export: peer gone"]);
    }

    /// A take may put a file in the folder while it is being emptied, so once is not enough.
    #[cfg(unix)]
    fn remove_under_writers(dir: &std::path::Path) {
        let gone = (0..100).any(|_| std::fs::remove_dir_all(dir).is_ok() || !dir.exists());
        assert!(gone, "the recordings folder stayed");
    }

    #[cfg(unix)]
    #[test]
    fn a_radio_removed_under_its_takes_says_on_their_recorders_how_they_ended() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let (engine, ds, _) = radio(&dir);
        let hooks = hooks();
        tick(&engine, &resolved(Some(patch(true)), &engine), &hooks);
        remove_under_writers(dir.path());

        engine.remove_device_set(ds).expect("removed");
        let mut events = engine.subscribe_events();
        tick(&engine, &resolved(Some(patch(true)), &engine), &hooks);
        let on_recorder = hooks.problems.of("iq");
        assert_eq!(on_recorder.len(), 1, "{on_recorder:?}");
        assert!(on_recorder[0].starts_with("recording "), "{on_recorder:?}");
        let unwired = told_to_clients(&mut events);
        assert_eq!(unwired.len(), 1, "{unwired:?}");
        assert!(
            unwired[0].starts_with("Baseband recording: recording "),
            "the channel went with its radio, so no wire names a recorder: {unwired:?}"
        );
        assert!(engine.take_ended().is_empty());
    }

    #[test]
    fn a_pass_takes_what_the_engine_cut_and_starts_what_is_still_asked() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let (engine, ds, ch) = radio(&dir);
        let hooks = hooks();
        tick(&engine, &resolved(Some(patch(true)), &engine), &hooks);
        let waiting = engine.ended_waiting();

        engine.remove_channel(ds, ch).expect("removed");
        assert!(*waiting.borrow(), "the engine cut takes and told nobody");
        let settings = sdrmm_decoder::default_settings("nfm").expect("nfm");
        let again = engine
            .add_channel_for(ds, 0, settings, Some("ch"))
            .expect("channel");
        tick(&engine, &resolved(Some(patch(true)), &engine), &hooks);

        assert!(!*waiting.borrow());
        assert!(engine.take_ended().is_empty());
        let restarted = running(&engine, again);
        assert!(restarted.baseband && restarted.audio == 1);
        for recorder in ["base", "audio"] {
            assert!(
                hooks.problems.of(recorder).is_empty(),
                "{recorder} shows a fault for a take that closed whole"
            );
        }
        engine.remove_device_set(ds).expect("close");
    }

    #[cfg(unix)]
    #[test]
    fn a_take_whose_file_cannot_close_says_so_on_its_recorder() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let (engine, ds, _) = radio(&dir);
        let hooks = hooks();
        tick(&engine, &resolved(Some(patch(true)), &engine), &hooks);
        remove_under_writers(dir.path());

        tick(&engine, &resolved(Some(patch(false)), &engine), &hooks);
        for recorder in ["iq", "base"] {
            let told = hooks.problems.of(recorder);
            assert_eq!(told.len(), 1, "{recorder}: {told:?}");
            assert!(told[0].starts_with("recording "), "{told:?}");
        }
        engine.remove_device_set(ds).expect("close");
    }

    #[test]
    fn a_baseband_stop_that_fails_lands_on_the_recorders_wired_to_it() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let (engine, ds, ch) = radio(&dir);
        let hooks = hooks();
        let resolved = resolved(Some(patch(false)), &engine);
        let snapshot = phantom_takes(&engine, ch);
        let encoded = HashMap::from([(
            "enc".to_owned(),
            Askers {
                on: Vec::new(),
                off: vec!["iq".to_owned()],
            },
        )]);
        let mut events = engine.subscribe_events();
        let mut refusals = Refusals::default();
        let mut tick = tick_on(&engine, &hooks, &resolved, &mut refusals);
        tick.baseband(&wired_baseband(&resolved.graph, &resolved.patch), &snapshot);
        tick.encoded(&encoded, &snapshot);
        assert!(!tick.finished, "a stop that failed finished a file");
        let refused: Vec<&str> = refusals.iter().map(|(node, _)| node).collect();
        assert_eq!(refused, ["base", "iq"]);
        assert!(told_to_clients(&mut events).is_empty());
        engine.remove_device_set(ds).expect("close");
    }

    #[test]
    fn a_baseband_stop_that_fails_with_no_recorder_wired_is_told_to_every_client() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let (engine, ds, ch) = radio(&dir);
        let hooks = hooks();
        let mut unwired = patch(false);
        unwired.edges.retain(|edge| edge.to.node != "base");
        let resolved = resolved(Some(unwired), &engine);
        let snapshot = phantom_takes(&engine, ch);
        let mut events = engine.subscribe_events();
        let mut refusals = Refusals::default();
        let mut tick = tick_on(&engine, &hooks, &resolved, &mut refusals);
        tick.baseband(&wired_baseband(&resolved.graph, &resolved.patch), &snapshot);
        tick.encoded(&HashMap::new(), &snapshot);
        assert!(refusals.is_empty(), "{refusals:?}");
        let told = told_to_clients(&mut events);
        assert_eq!(told.len(), 2, "{told:?}");
        assert!(
            told.iter()
                .all(|message| message.starts_with(BASEBAND_TAKE))
        );
        engine.remove_device_set(ds).expect("close");
    }

    #[test]
    fn a_recorder_that_cannot_record_says_why_on_its_node() {
        let (engine, ds, _) = radio_in(None);
        let hooks = hooks();
        let recorders_on_canvas = ["iq", "base", "audio"];

        tick(&engine, &resolved(Some(patch(true)), &engine), &hooks);
        tick(&engine, &resolved(Some(patch(true)), &engine), &hooks);
        for recorder in recorders_on_canvas {
            assert_eq!(
                hooks.problems.of(recorder).len(),
                1,
                "{recorder} kept its refusal to itself"
            );
        }

        tick(&engine, &resolved(Some(patch(false)), &engine), &hooks);
        for recorder in recorders_on_canvas {
            assert!(
                hooks.problems.of(recorder).is_empty(),
                "{recorder} still says it cannot record when off"
            );
        }
        engine.remove_device_set(ds).expect("close");
    }
}
