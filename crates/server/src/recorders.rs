use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};

use sdrmm_engine::Engine;
use sdrmm_wire::{
    AUDIO_PORT, AudioFrom, AudioRoute, BASEBAND_PORT, IQ_PORT, NodeBody, NodeKind, PatchGraph,
    RecorderNode, ResolvedPatch, StateScope, StateSnapshot,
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
    finished: bool,
    moved_iq: bool,
    refusals: &'a mut Refusals,
}

/// Starts and stops every take the patch's recorders ask for. What the engine refuses lands on
/// the recorders that asked.
pub(crate) fn reconcile(
    engine: &Arc<Engine>,
    resolved: &Resolved,
    hooks: &Hooks,
    refusals: &mut Refusals,
) {
    let snapshot = engine.snapshot();
    let (graph, patch) = (&resolved.graph, &resolved.patch);
    let audio = wanted_audio(graph, patch, refusals);
    let iq = wanted_iq(graph, patch, refusals);
    let history = wanted_history(graph, patch, refusals);
    let mut tick = Tick {
        engine,
        hooks,
        finished: false,
        moved_iq: false,
        refusals,
    };
    tick.audio(&audio, &snapshot);
    tick.encoded(&wanted_encoded(graph, patch), &snapshot);
    tick.baseband(&wanted_baseband(graph, patch), &snapshot);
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
            if self.refusals.outcome([&take.node], stopped).is_some() {
                self.finished = true;
            }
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

    fn baseband(&mut self, wanted: &HashMap<(u32, u32), Vec<String>>, snapshot: &StateSnapshot) {
        let current = running_baseband(snapshot);
        for &(device_set, channel) in current.iter().filter(|key| !wanted.contains_key(*key)) {
            match self
                .engine
                .stop_channel_baseband_recording(device_set, channel)
            {
                Ok(_) => self.finished = true,
                Err(error) => {
                    tracing::warn!(device_set, channel, %error, "could not stop a baseband recording");
                }
            }
        }
        let missing = wanted.iter().filter(|(key, _)| !current.contains(*key));
        for (&(device_set, channel), nodes) in missing {
            let started = self
                .engine
                .start_channel_baseband_recording(device_set, channel);
            self.refusals.outcome(nodes, started);
        }
    }

    fn encoded(&mut self, wanted: &HashMap<String, Vec<String>>, snapshot: &StateSnapshot) {
        let current = running_encoded(snapshot);
        for encoder in current
            .iter()
            .filter(|encoder| !wanted.contains_key(*encoder))
        {
            match self.engine.stop_encoder_baseband_recording(encoder) {
                Ok(_) => self.finished = true,
                Err(error) => {
                    tracing::warn!(encoder, %error, "could not stop an encoder recording");
                }
            }
        }
        let missing = wanted
            .iter()
            .filter(|(encoder, _)| !current.contains(*encoder));
        for (encoder, nodes) in missing {
            let started = self.engine.start_encoder_baseband_recording(encoder);
            self.refusals.outcome(nodes, started);
        }
    }

    fn history(&mut self, wanted: &HashMap<u32, Hold>, snapshot: &StateSnapshot) {
        let current = held_history(snapshot);
        for (&device_set, hold) in &current {
            if wanted.get(&device_set) == Some(hold) {
                continue;
            }
            let dropped = self.engine.drop_pre_roll(device_set, &hold.node);
            if let Some(status) = self.refusals.outcome([&hold.node], dropped) {
                self.finished |= status.capture.is_some();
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
            let stopped = match take.held_by() {
                Some(node) => self
                    .engine
                    .stop_pre_roll_capture(device_set, node)
                    .map(drop),
                None => self.engine.stop_recording(device_set).map(drop),
            };
            if self.refusals.outcome(&take.node, stopped).is_some() {
                self.finished = true;
                self.moved_iq = true;
            }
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

fn switched_on(graph: &PatchGraph, kind: NodeKind) -> impl Iterator<Item = &sdrmm_wire::PatchNode> {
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

/// The encoders a recorder records, each with the recorders that asked for it.
fn wanted_encoded(graph: &PatchGraph, patch: &ResolvedPatch) -> HashMap<String, Vec<String>> {
    let mut wanted: HashMap<String, Vec<String>> = HashMap::new();
    for recorder in switched_on(graph, NodeKind::Recorder) {
        for feed in patch.feeds(&recorder.id, BASEBAND_PORT) {
            if let Some(sdrmm_wire::Tap::Node { node, .. }) = &feed.tap {
                wanted
                    .entry(node.clone())
                    .or_default()
                    .push(recorder.id.clone());
            }
        }
    }
    wanted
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

/// The channels a recorder records, each with the recorders that asked for it.
fn wanted_baseband(graph: &PatchGraph, patch: &ResolvedPatch) -> HashMap<(u32, u32), Vec<String>> {
    let mut wanted: HashMap<(u32, u32), Vec<String>> = HashMap::new();
    for recorder in switched_on(graph, NodeKind::Recorder) {
        let channels = patch
            .feeds(&recorder.id, BASEBAND_PORT)
            .iter()
            .flat_map(|feed| feed.tap.iter().flat_map(sdrmm_wire::Tap::channels));
        for addr in channels {
            wanted
                .entry((addr.device_set, addr.channel))
                .or_default()
                .push(recorder.id.clone());
        }
    }
    wanted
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
