//! Follows trunked radio systems: hunts the control channel, opens a receiver on every traffic
//! channel a call is granted, and learns where the logical channels transmit. Which protocol a
//! system speaks is the decoder's business, declared through [`sdrmm_decoder::Trunking`].

mod carriers;
mod control;
mod follow;
mod prospect;
mod search;
mod status;
mod talkgroups;

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, Weak, atomic::AtomicU64, mpsc},
    time::{Duration, Instant},
};

use prospect::Prospector;
use sdrmm_decoder::{TrunkGrant, Trunking};
use sdrmm_wire::{
    AUTO_TRUNK_PROTOCOL, ChannelParams, DecodedRecord, DvFrame, DvFrameKind, StateScope, TrunkBand,
    TrunkCallSettings, TrunkChannelEntry, TrunkDiscovery, TrunkKind, TrunkScheme, TrunkSite,
    TrunkSpec, TrunkSystemStatus, TrunkTalkgroups, VoiceKey,
};
use talkgroups::HeardTalkgroups;

use sdrmm_device::Stop;

use crate::{
    Engine,
    supervise::{Received, Service, receive},
};

const RECONCILE_INTERVAL: Duration = Duration::from_secs(1);

const MAX_FOLLOWERS_PER_SYSTEM: usize = 16;

const RETRY_BASE: Duration = Duration::from_secs(5);
const RETRY_MAX: Duration = Duration::from_secs(300);

/// How long a granted traffic channel stays its call's after the last grant naming it, before
/// another call may take its receiver.
const GRANT_HOLD: Duration = Duration::from_secs(3);

/// How long a channel counts as carrying the call its last voice burst named. A superframe of
/// DMR carries its link control once every 360 ms, so a hold of a second rides over a lost one.
const VOICE_HOLD: Duration = Duration::from_secs(1);

/// How long a call may go without a grant or burst before it counts as over, when its
/// terminator was missed.
const CALL_FADE: Duration = Duration::from_secs(3);

/// How long a control channel may go without a control burst before the follower tries the
/// site's other control channels.
const CONTROL_SILENCE: Duration = Duration::from_secs(10);

/// Decoded frames queued for the trunk follower before new ones are dropped.
pub(crate) const INPUT_DEPTH: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrunkSystem {
    pub node: String,
    /// The decoder the node asked for; empty takes the first one that trunks.
    pub decoder: String,
    /// A protocol id the decoder declares, or [`AUTO_TRUNK_PROTOCOL`].
    pub protocol: String,
    pub discovery: TrunkDiscovery,
    pub channel_map: Vec<TrunkChannelEntry>,
    pub band: Option<TrunkBand>,
    pub learned: Vec<TrunkChannelEntry>,
    pub radio: Option<TrunkRadio>,
    pub talkgroups: TrunkTalkgroups,
    pub keys: Vec<VoiceKey>,
    /// The serial port of the vocoder chip followed calls play through.
    pub vocoder: Option<String>,
    /// How long a followed call's receiver stays open after the call ends.
    pub hang: Duration,
}

/// What `system` sets on every call it follows, as `decoder`'s params.
fn call_settings(decoder: &str, system: &TrunkSystem) -> Result<ChannelParams, String> {
    ChannelParams::new(
        decoder,
        &TrunkCallSettings {
            ignore_crc: system.radio.is_some_and(|radio| radio.ignore_crc),
            keys: system.keys.clone(),
            vocoder: system.vocoder.clone(),
        },
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrunkRadio {
    pub device_set: u32,
    pub stream: u32,
    pub control_hz: u64,
    pub ignore_crc: bool,
}

pub(crate) enum TrunkInput {
    Record(Box<DecodedRecord>),
    Configure(Vec<TrunkSystem>),
    Carriers { device_set: u32, heard: Vec<Heard> },
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Heard {
    pub freq_hz: u64,
    pub level_db: f32,
}

#[derive(Clone)]
struct Carrier {
    system_node: String,
    trunking: Trunking,
    spec: TrunkSpec,
    protocol: String,
    device_set: u32,
    stream: u32,
    center_hz: f64,
    sample_rate: f64,
    freq_hz: u64,
    /// The trunk node's settings for its calls, as the decoder's params.
    calls: ChannelParams,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum FollowerKey {
    KnownCarrier {
        system_node: String,
        freq_hz: u64,
        slot: Option<u8>,
    },
    Granted {
        system_node: String,
        logical_channel: u16,
        slot: Option<u8>,
    },
}

impl FollowerKey {
    fn system_node(&self) -> &str {
        match self {
            Self::KnownCarrier { system_node, .. } | Self::Granted { system_node, .. } => {
                system_node
            }
        }
    }

    fn slot(&self) -> Option<u8> {
        match self {
            Self::KnownCarrier { slot, .. } | Self::Granted { slot, .. } => *slot,
        }
    }

    fn logical_channel(&self) -> Option<u16> {
        match self {
            Self::KnownCarrier { .. } => None,
            Self::Granted {
                logical_channel, ..
            } => Some(*logical_channel),
        }
    }
}

struct FollowerChannel {
    device_set: u32,
    stream: u32,
    channel: u32,
    freq_hz: u64,
    /// The call settings it was opened with, as asked for rather than as the engine shaped them.
    calls: ChannelParams,
    call: Option<TrunkGrant>,
    granted: Instant,
    /// The last grant naming this channel or burst decoded on it.
    heard: Instant,
    /// When a terminator ended the call, until a new call starts on the channel.
    ended: Option<Instant>,
    /// The call coming through here, as its voice bursts name it.
    voicing: Option<Voicing>,
    /// Another channel of this system carries the same call, so this one's audio is hushed.
    repeating: bool,
}

/// A call as one channel hears it: who is talking to whom, since when.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Voicing {
    source: u32,
    destination: u32,
    since: Instant,
    heard: Instant,
}

impl FollowerChannel {
    /// Whether it runs on the lane its system's control channel is heard on.
    fn shares_radio(&self, live: &[Carrier], key: &FollowerKey) -> bool {
        live.iter().any(|source| {
            source.system_node == key.system_node()
                && source.device_set == self.device_set
                && source.stream == self.stream
        })
    }

    /// Follows the call its voice bursts name. A header alone says nothing: on a system that
    /// repeats a call on every repeater, each channel announces it.
    fn note_voice(&mut self, frame: &DvFrame, now: Instant) {
        if frame.kind == DvFrameKind::Terminator {
            self.voicing = None;
            return;
        }
        if !matches!(frame.kind, DvFrameKind::Header | DvFrameKind::Voice) {
            return;
        }
        let (Some(source), Some(destination)) = (
            frame.source.filter(|&id| id != 0),
            frame.destination.filter(|&id| id != 0),
        ) else {
            if let Some(voicing) = &mut self.voicing {
                voicing.heard = now;
            }
            return;
        };
        match &mut self.voicing {
            Some(voicing) if voicing.source == source && voicing.destination == destination => {
                voicing.heard = now;
            }
            _ => {
                self.voicing = Some(Voicing {
                    source,
                    destination,
                    since: now,
                    heard: now,
                });
            }
        }
    }

    /// The call coming through here, while its bursts keep decoding.
    fn voicing(&self, now: Instant) -> Option<Voicing> {
        self.voicing
            .filter(|voicing| now.saturating_duration_since(voicing.heard) < VOICE_HOLD)
    }

    fn idle(&self, now: Instant) -> bool {
        self.ended.is_some() || now.saturating_duration_since(self.granted) >= GRANT_HOLD
    }

    /// Still carrying its call: not ended, and granted again or a burst decoded on it within
    /// [`GRANT_HOLD`].
    fn active(&self, now: Instant) -> bool {
        self.call.is_some()
            && self.ended.is_none()
            && now.saturating_duration_since(self.heard) < GRANT_HOLD
    }

    /// Done with its call for `hang`: since its terminator, or since [`CALL_FADE`] passed
    /// without a grant or burst.
    fn retired(&self, now: Instant, hang: Duration) -> bool {
        match self.ended {
            Some(ended) => now.saturating_duration_since(ended) >= hang,
            None => now.saturating_duration_since(self.heard) >= hang.saturating_add(CALL_FADE),
        }
    }
}

/// The control channel a system listens to, and when it last heard the site on it.
struct ControlChannel {
    device_set: u32,
    stream: u32,
    /// The decoder the system asked for when the receiver opened.
    decoder: String,
    channel: u32,
    freq_hz: u64,
    configured_hz: u64,
    heard: Instant,
}

struct Problem {
    freq_hz: u64,
    reason: String,
    since: String,
    attempts: u32,
    next_attempt: Instant,
}

#[derive(Clone, Copy)]
struct Grant {
    slot: Option<u8>,
    freq_hz: u64,
    call: Option<TrunkGrant>,
}

/// The trunk follower as an engine service: it reconciles on every input and at least every
/// [`RECONCILE_INTERVAL`].
pub(crate) struct FollowerService {
    follower: Follower,
    rx: mpsc::Receiver<TrunkInput>,
    next_reconcile: Instant,
}

impl Service for FollowerService {
    type Wake = Option<TrunkInput>;

    fn wait(&mut self, stop: &Stop) -> Option<Option<TrunkInput>> {
        match receive(stop, &self.rx, Some(self.next_reconcile)) {
            Received::Item(input) => Some(Some(input)),
            Received::Idle => Some(None),
            Received::Closed => None,
        }
    }

    fn tick(&mut self, _: &Arc<Engine>, input: Option<TrunkInput>) {
        if self.follower.take(input) || Instant::now() >= self.next_reconcile {
            self.follower.reconcile();
            self.next_reconcile = Instant::now() + RECONCILE_INTERVAL;
        }
    }
}

pub(crate) fn follower(
    engine: &Arc<Engine>,
    rx: mpsc::Receiver<TrunkInput>,
    status: Arc<Mutex<Vec<TrunkSystemStatus>>>,
    dropped: Arc<AtomicU64>,
) -> FollowerService {
    let follower = Follower {
        engine: Arc::downgrade(engine),
        status,
        dropped,
        sites: HashMap::new(),

        systems: Vec::new(),
        carriers: HashMap::new(),
        definitions: HashMap::new(),
        followers: HashMap::new(),
        problems: HashMap::new(),
        detected: HashMap::new(),
        heard_talkgroups: HashMap::new(),
        prospectors: HashMap::new(),
        probes: HashMap::new(),
        controls: HashMap::new(),
        unreachable: HashSet::new(),
        watching: Vec::new(),
        tx: engine.trunk_tx.clone(),
    };
    FollowerService {
        follower,
        rx,
        next_reconcile: Instant::now(),
    }
}

struct Probe {
    system_node: String,
    freq_hz: u64,
}

struct Follower {
    engine: Weak<Engine>,
    status: Arc<Mutex<Vec<TrunkSystemStatus>>>,
    dropped: Arc<AtomicU64>,
    systems: Vec<TrunkSystem>,
    carriers: HashMap<(u32, u32), Carrier>,
    definitions: HashMap<(String, u16), u64>,
    followers: HashMap<FollowerKey, FollowerChannel>,
    problems: HashMap<FollowerKey, Problem>,
    detected: HashMap<String, String>,
    heard_talkgroups: HashMap<String, HeardTalkgroups>,
    sites: HashMap<String, TrunkSite>,
    prospectors: HashMap<String, Prospector>,
    probes: HashMap<(u32, u32), Probe>,
    controls: HashMap<String, ControlChannel>,
    unreachable: HashSet<(u32, u32)>,
    watching: Vec<carriers::Watch>,
    tx: mpsc::SyncSender<TrunkInput>,
}

impl Follower {
    /// Takes one input, or none when the reconcile came due, and says whether to reconcile now.
    fn take(&mut self, input: Option<TrunkInput>) -> bool {
        match input {
            Some(TrunkInput::Record(record)) => self.observe(&record),
            Some(TrunkInput::Carriers { device_set, heard }) => {
                self.note_carriers(device_set, &heard)
            }
            Some(TrunkInput::Configure(systems)) => {
                self.systems = systems;
                true
            }
            None => true,
        }
    }

    fn resolve_carriers(&self, engine: &Engine) -> HashMap<(u32, u32), Carrier> {
        let state = engine.snapshot();
        let mut carriers = HashMap::new();
        for system in &self.systems {
            let Some(control) = self.controls.get(&system.node) else {
                continue;
            };
            let Some((decoder, trunking)) = sdrmm_decoder::trunking(&system.decoder) else {
                continue;
            };
            let (device_set, channel) = (control.device_set, control.channel);
            let Some(set) = state.device_sets.iter().find(|set| set.id == device_set) else {
                continue;
            };
            let Some(info) = set.channels.iter().find(|info| info.id == channel) else {
                continue;
            };
            if info.settings.params.type_id() != decoder {
                continue;
            }
            let calls = match call_settings(&decoder, system) {
                Ok(calls) => calls,
                Err(error) => {
                    tracing::warn!(node = system.node, %error, "trunk call settings");
                    continue;
                }
            };
            let tuned = set
                .settings
                .for_stream(info.stream, &set.capabilities.per_stream);
            let Some(center_hz) = set.heard_center_hz(info.stream) else {
                continue;
            };
            let absolute = info.settings.frequency_hz;
            if !absolute.is_finite() || absolute <= 0.0 {
                continue;
            }
            carriers.insert(
                (device_set, channel),
                Carrier {
                    system_node: system.node.clone(),
                    trunking,
                    spec: (trunking.spec)(),
                    protocol: system.protocol.clone(),
                    device_set,
                    stream: info.stream,
                    center_hz,
                    sample_rate: crate::sample_rate_of(&tuned),
                    freq_hz: absolute.round() as u64,
                    calls,
                },
            );
        }
        carriers
    }

    fn scheme_of<'a>(&'a self, carrier: &'a Carrier) -> Option<&'a TrunkScheme> {
        let id = if carrier.protocol == AUTO_TRUNK_PROTOCOL {
            self.detected.get(&carrier.system_node)?
        } else {
            &carrier.protocol
        };
        carrier.spec.scheme(id)
    }

    fn kind_of(&self, carrier: &Carrier) -> Option<TrunkKind> {
        self.scheme_of(carrier).map(|scheme| scheme.kind)
    }

    fn talkgroups_of(&self, system_node: &str) -> Option<&TrunkTalkgroups> {
        self.systems
            .iter()
            .find(|system| system.node == system_node)
            .map(|system| &system.talkgroups)
    }

    fn observe(&mut self, record: &DecodedRecord) -> bool {
        let Some(engine) = self.engine.upgrade() else {
            return false;
        };
        let Some(frame) = record.event.read::<DvFrame>() else {
            return false;
        };
        let frame = &frame;
        if self.note_traffic(&engine, record.device_set, record.channel, frame) {
            return false;
        }
        if let Some(probe) = self.probes.get(&(record.device_set, record.channel)) {
            let (system_node, freq_hz) = (probe.system_node.clone(), probe.freq_hz);
            return self.prospect(&engine, &system_node, freq_hz, frame);
        }
        let Some(carrier) = self
            .carriers
            .get(&(record.device_set, record.channel))
            .cloned()
        else {
            return false;
        };
        if let Some(protocol) = &frame.trunk_protocol {
            self.note_detection(&carrier, protocol);
        }
        if frame.kind == DvFrameKind::Control {
            self.note_control(&carrier, frame);
        }
        match self.kind_of(&carrier) {
            Some(TrunkKind::Distributed) => {
                if let Some(prospector) = self.prospectors.get_mut(&carrier.system_node) {
                    prospector.note_rest(frame.rest_channel);
                }
                self.provision_known_carrier(&engine, &carrier);
                false
            }
            Some(TrunkKind::Grants) => self.observe_grants(&engine, &carrier, frame),
            None => false,
        }
    }

    fn note_detection(&mut self, carrier: &Carrier, protocol: &str) {
        let system_node = carrier.system_node.as_str();
        if self.detected.get(system_node).map(String::as_str) == Some(protocol)
            || carrier.spec.scheme(protocol).is_none()
        {
            return;
        }
        self.detected
            .insert(system_node.to_owned(), protocol.to_owned());
        tracing::info!(node = system_node, protocol, "trunk system identified");
        self.publish();
    }

    /// A control burst from the site: the control channel is alive, and it may name the site.
    fn note_control(&mut self, carrier: &Carrier, frame: &DvFrame) {
        if let Some(control) = self.controls.get_mut(&carrier.system_node) {
            control.heard = Instant::now();
        }
        let site = self.sites.entry(carrier.system_node.clone()).or_default();
        let before = *site;
        site.system_id = frame.system_id.map(u32::from).or(site.system_id);
        site.network_id = frame.network_id.or(site.network_id);
        site.site_id = frame.site_id.map(u32::from).or(site.site_id);
        if *site != before {
            self.publish();
        }
    }

    fn reconcile(&mut self) {
        let Some(engine) = self.engine.upgrade() else {
            return;
        };
        self.tune_control_channels(&engine);
        self.carriers = self.resolve_carriers(&engine);
        self.fail_over_silent_controls();
        if self.retune_drifted(&engine) {
            self.carriers = self.resolve_carriers(&engine);
        }
        let live: Vec<Carrier> = self.carriers.values().cloned().collect();
        let orphaned: Vec<FollowerKey> = self
            .followers
            .iter()
            .filter(|(key, follower)| {
                !self.system_holds(&live, key) || !follower.shares_radio(&live, key)
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in orphaned {
            self.drop_follower(&engine, &key);
        }
        self.retire_ended(&engine);
        let systems: Vec<String> = self
            .systems
            .iter()
            .map(|system| system.node.clone())
            .collect();
        let now = Instant::now();
        for system in &systems {
            self.settle_repeats(&engine, system, now);
        }
        let nodes: Vec<&str> = self
            .systems
            .iter()
            .map(|system| system.node.as_str())
            .collect();
        self.definitions
            .retain(|(node, _), _| nodes.contains(&node.as_str()));
        self.detected
            .retain(|node, _| nodes.contains(&node.as_str()));
        self.sites.retain(|node, _| nodes.contains(&node.as_str()));
        self.heard_talkgroups
            .retain(|node, _| nodes.contains(&node.as_str()));
        let settled: Vec<FollowerKey> = self
            .problems
            .keys()
            .filter(|key| !nodes.contains(&key.system_node()) || !self.system_holds(&live, key))
            .cloned()
            .collect();
        for key in settled {
            self.problems.remove(&key);
        }
        self.prospectors
            .retain(|node, _| nodes.contains(&node.as_str()));
        for system in &self.systems {
            if let Some(prospector) = self.prospectors.get_mut(&system.node) {
                prospector.configure(&system.discovery, &system.channel_map, system.band);
            } else {
                let mut prospector =
                    Prospector::new(&system.discovery, &system.channel_map, system.band);
                prospector.adopt(&system.learned);
                self.prospectors.insert(system.node.clone(), prospector);
            }
        }
        for carrier in &live {
            if self.kind_of(carrier) == Some(TrunkKind::Distributed) {
                self.provision_known_carrier(&engine, carrier);
            }
        }
        self.watch_bands(&engine, &live);
        let before = self.probes.len();
        self.search(&engine, &live);
        if self.probes.len() != before {
            for device_set in device_sets(&live) {
                engine.emit_scope(StateScope::DeviceSet(device_set));
            }
        }
        self.publish();
    }

    fn system_holds(&self, live: &[Carrier], key: &FollowerKey) -> bool {
        match key {
            FollowerKey::KnownCarrier {
                system_node,
                freq_hz,
                ..
            } => live.iter().any(|source| {
                source.system_node == *system_node
                    && self.kind_of(source) == Some(TrunkKind::Distributed)
                    && self.repeaters_of(source).contains(freq_hz)
            }),
            FollowerKey::Granted { system_node, .. } => live.iter().any(|source| {
                source.system_node == *system_node
                    && self.kind_of(source) == Some(TrunkKind::Grants)
            }),
        }
    }
}

fn device_sets(live: &[Carrier]) -> Vec<u32> {
    let mut sets: Vec<u32> = live.iter().map(|carrier| carrier.device_set).collect();
    sets.sort_unstable();
    sets.dedup();
    sets
}

#[cfg(test)]
mod tests;
