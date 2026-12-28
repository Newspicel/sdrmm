use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    EventOutputNode, GpsNode, MAX_NMEA_BAUD, MAX_NMEA_UPDATE_INTERVAL_MS,
    MAX_POSITION_ENDPOINT_LEN, MIN_NMEA_BAUD, MIN_NMEA_UPDATE_INTERVAL_MS, PositionSource,
    channel::{ChannelDescriptor, ChannelParams},
    device::{DeviceBackend, DeviceInfo, GENERATOR_PREFIX, recording_stem_valid},
    fusion::TriangulationParams,
    hunt::HuntSweepParams,
    workspace::MAX_NAME_LEN,
};

mod contract;
mod ports;
mod registry;
pub mod resolve;

pub use contract::*;
pub use ports::*;
pub use registry::*;
pub use resolve::{
    ArrayOffer, ChannelAddr, Feed, Held, LaneWire, NodeProblem, ProblemSource, Reach, RefusedEdge,
    ResolveCtx, ResolvedEdge, ResolvedNode, ResolvedPatch, ResolvedPort, ResolvedState, Runs, Tap,
    UnboundReason,
};

pub const MAX_NODES: usize = 1024;
pub const MAX_EDGES: usize = 2048;
pub const MAX_NODE_ID_LEN: usize = 64;
pub const MAX_COORD: f32 = 100_000.0;
pub const MAX_NODE_SIZE: f32 = 10_000.0;
pub const RACK_COLS: u16 = 12;
pub const RACK_ROWS: u16 = 8;
pub const MAX_STREAMS: u32 = 16;
pub const MAX_CHANNELS_PER_RADIO: usize = 64;
pub const MAX_MONITORS_PER_RADIO: usize = 128;

#[must_use]
pub fn stream_port(base: &str, index: u32) -> String {
    if index == 0 {
        base.to_owned()
    } else {
        format!("{base}{}", index + 1)
    }
}

#[must_use]
pub fn port_index(base: &str, name: &str, limit: u32) -> Option<u32> {
    if name == base {
        return Some(0);
    }
    let suffix = name.strip_prefix(base)?;
    let n: u32 = suffix.parse().ok()?;
    if !(2..=limit).contains(&n) || suffix != n.to_string() {
        return None;
    }
    Some(n - 1)
}

#[must_use]
pub fn port_stream(base: &str, name: &str) -> Option<u32> {
    port_index(base, name, MAX_STREAMS)
}

#[must_use]
pub fn port_lane(base: &str, name: &str) -> Option<u32> {
    port_index(base, name, crate::array::MAX_ARRAY_LANES)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum NodeCategory {
    Source,
    Channel,
    Encoder,
    Tool,
    Output,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DeviceRef {
    pub backend: DeviceBackend,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

impl DeviceRef {
    #[must_use]
    pub fn from_info(info: &DeviceInfo) -> Self {
        let variant = info.serial.as_ref().is_some_and(|serial| {
            info.key
                .strip_prefix(serial)
                .is_some_and(|suffix| suffix.starts_with('@'))
        });
        Self {
            backend: info.driver,
            serial: info.serial.clone(),
            key: (info.serial.is_none() || variant).then(|| info.key.clone()),
        }
    }

    #[must_use]
    pub fn is_generator(&self) -> bool {
        self.backend == DeviceBackend::VIRTUAL
            && self
                .key
                .as_deref()
                .is_some_and(|key| key.starts_with(GENERATOR_PREFIX))
    }

    #[must_use]
    pub fn is_recording(&self) -> bool {
        self.backend == DeviceBackend::RECORDING
    }

    /// A generator belongs to the node that names it, so a copied node opens its own rather than
    /// fighting the original for one device.
    #[must_use]
    pub fn owned_by(self, node_id: &str) -> Self {
        if !self.is_generator() {
            return self;
        }
        Self {
            key: Some(generator_key(node_id)),
            ..self
        }
    }

    #[must_use]
    pub fn valid(&self) -> bool {
        !self.is_recording() || self.key.as_deref().is_none_or(recording_stem_valid)
    }

    /// Whether this names a device to open. A recording pinned without a file is a node waiting
    /// for the operator to pick one from the library.
    #[must_use]
    pub fn opens(&self) -> bool {
        !self.is_recording() || self.key.is_some()
    }

    #[must_use]
    pub fn matches(&self, info: &DeviceInfo) -> bool {
        if self.backend != info.driver {
            return false;
        }
        match (&self.serial, &info.serial) {
            (Some(want), Some(have)) => {
                want == have && self.key.as_ref().is_none_or(|key| *key == info.key)
            }
            (Some(_), None) => false,
            (None, _) => match &self.key {
                Some(key) => *key == info.key,
                None => true,
            },
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DeviceNode {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<DeviceRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub locked_streams: Vec<u32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub split_tuning: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stopped: bool,
    #[serde(default, skip_serializing_if = "crate::RadioUse::is_receive")]
    pub radio_use: crate::RadioUse,
    /// Set by the server, never saved: a wired controller lets this radio rest for now.
    #[serde(skip)]
    pub waiting: bool,
}

impl DeviceNode {
    #[must_use]
    pub fn tuning_locked(&self, stream: u32) -> bool {
        self.locked_streams.contains(&stream)
    }

    /// What this node uses its radio for: a recording or a generator only receives, and an
    /// open radio's duplex narrows the setting.
    #[must_use]
    pub fn use_on(&self, duplex: Option<crate::Duplex>) -> crate::RadioUse {
        let plays = self
            .device
            .as_ref()
            .is_some_and(|device| device.is_recording() || device.is_generator());
        match duplex {
            _ if plays => crate::RadioUse::Receive,
            Some(duplex) => self.radio_use.within(duplex),
            None => self.radio_use,
        }
    }
}

#[must_use]
pub fn generator_key(node_id: &str) -> String {
    format!("{GENERATOR_PREFIX}{}", node_id.replace(':', "-"))
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ChannelNode {
    pub channel_type: String,
    #[serde(default)]
    pub tuning_locked: bool,
    #[serde(default, skip_serializing_if = "crate::AudioProcessing::is_off")]
    pub audio: crate::AudioProcessing,
}

pub const MAX_TRUNK_SEARCH_RANGES: usize = 8;
pub const MAX_TRUNK_SEARCH_CANDIDATES: usize = 512;
pub const MIN_TRUNK_SEARCH_STEP_HZ: u64 = 1_250;
pub const MAX_TRUNK_CHANNEL_MAP: usize = 512;
pub const MAX_TRUNK_PROBES: u8 = 8;
pub const DEFAULT_TRUNK_PROBES: u8 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TrunkSearchRange {
    pub start_hz: u64,
    pub end_hz: u64,
    pub step_hz: u64,
}

impl TrunkSearchRange {
    #[must_use]
    pub fn valid(&self) -> bool {
        self.step_hz >= MIN_TRUNK_SEARCH_STEP_HZ
            && self.start_hz > 0
            && self.end_hz >= self.start_hz
            && self.candidates() <= MAX_TRUNK_SEARCH_CANDIDATES
    }

    #[must_use]
    pub fn candidates(&self) -> usize {
        if self.step_hz == 0 || self.end_hz < self.start_hz {
            return 0;
        }
        ((self.end_hz - self.start_hz) / self.step_hz) as usize + 1
    }

    pub fn frequencies(&self) -> impl Iterator<Item = u64> + '_ {
        (0..self.candidates() as u64).map(|step| self.start_hz + step * self.step_hz)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TrunkChannelEntry {
    pub lcn: u16,
    pub freq_hz: u64,
}

pub const MIN_TRUNK_BAND_SPACING_HZ: u64 = 1_250;
pub const MAX_TRUNK_BAND_SPACING_HZ: u64 = 1_000_000;

/// Channel numbers counted up from a base frequency, as a site's channel plan numbers them:
/// channel N transmits on `base_hz + N * spacing_hz`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TrunkBand {
    pub base_hz: u64,
    pub spacing_hz: u64,
}

impl TrunkBand {
    #[must_use]
    pub fn valid(&self) -> bool {
        self.base_hz > 0
            && (MIN_TRUNK_BAND_SPACING_HZ..=MAX_TRUNK_BAND_SPACING_HZ).contains(&self.spacing_hz)
    }

    #[must_use]
    pub fn frequency(&self, channel: u16) -> u64 {
        self.base_hz
            .saturating_add(u64::from(channel).saturating_mul(self.spacing_hz))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TrunkDiscovery {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ranges: Vec<TrunkSearchRange>,
    #[serde(default)]
    pub max_probes: u8,
}

impl TrunkDiscovery {
    #[must_use]
    pub fn valid(&self) -> bool {
        self.ranges.len() <= MAX_TRUNK_SEARCH_RANGES
            && self.ranges.iter().all(TrunkSearchRange::valid)
            && self.candidates() <= MAX_TRUNK_SEARCH_CANDIDATES
            && self.max_probes <= MAX_TRUNK_PROBES
    }

    #[must_use]
    pub fn candidates(&self) -> usize {
        self.ranges.iter().map(TrunkSearchRange::candidates).sum()
    }

    #[must_use]
    pub fn probes(&self) -> u8 {
        if self.max_probes == 0 {
            DEFAULT_TRUNK_PROBES
        } else {
            self.max_probes.min(MAX_TRUNK_PROBES)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct TrunkNode {
    /// The decoder the system's control and traffic channels run; empty picks the first
    /// registered decoder that can trunk.
    #[serde(default)]
    pub decoder: String,
    /// A protocol id the decoder declares, or [`crate::AUTO_TRUNK_PROTOCOL`].
    #[serde(default = "auto_protocol")]
    pub protocol: String,
    #[serde(default)]
    pub discovery: TrunkDiscovery,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channel_map: Vec<TrunkChannelEntry>,
    /// Where numbered channels sit when the operator knows the plan; the map's own entries win.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub band: Option<TrunkBand>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_hz: Option<u64>,
    #[serde(default)]
    pub ignore_crc: bool,
    #[serde(default, skip_serializing_if = "crate::TrunkTalkgroups::is_empty")]
    pub talkgroups: crate::TrunkTalkgroups,
    /// What the operator calls the radios heard on this system.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub radios: Vec<crate::RadioName>,
    /// Voice privacy keys the followed calls are deciphered with.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<crate::VoiceKey>,
    /// The serial port of a DVSI vocoder chip the followed calls play through; unset is blip25.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vocoder: Option<String>,
    /// Seconds a followed call's channel stays open after the call ends.
    #[serde(default = "default_hang_s")]
    pub hang_s: u32,
    #[serde(default, skip_serializing_if = "crate::AudioProcessing::is_off")]
    pub audio: crate::AudioProcessing,
}

fn auto_protocol() -> String {
    crate::AUTO_TRUNK_PROTOCOL.to_owned()
}

const fn default_hang_s() -> u32 {
    crate::trunk::DEFAULT_TRUNK_HANG_S
}

impl TrunkNode {
    #[must_use]
    pub fn valid(&self) -> bool {
        self.discovery.valid()
            && self.talkgroups.valid()
            && crate::trunk::names_fit(&self.radios)
            && self.keys.len() <= crate::MAX_VOICE_KEYS
            && self.keys.iter().all(crate::VoiceKey::valid)
            && self.channel_map.len() <= MAX_TRUNK_CHANNEL_MAP
            && self.channel_map.iter().all(|entry| entry.freq_hz > 0)
            && self.band.as_ref().is_none_or(TrunkBand::valid)
            && self.control_hz.is_none_or(|hz| hz > 0)
            && self.hang_s <= crate::trunk::MAX_TRUNK_HANG_S
    }
}

pub const DEFAULT_SIGNAL_MAP_OFFSET_HZ: i64 = 0;
pub const DEFAULT_SIGNAL_MAP_BANDWIDTH_HZ: u64 = 12_500;
pub const MAX_SIGNAL_MAP_OFFSET_HZ: i64 = 1_000_000_000_000;
pub const MAX_SIGNAL_MAP_BANDWIDTH_HZ: u64 = 100_000_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(default)]
pub struct RecorderNode {
    pub recording: bool,
    /// Seconds of a radio's IQ kept in memory ahead of the record button, so a saved file starts
    /// before the press. Zero records from the press on. Channels wired in record from the press.
    #[serde(default)]
    pub pre_roll_s: u32,
}

impl RecorderNode {
    #[must_use]
    pub const fn valid(&self) -> bool {
        crate::preroll::pre_roll_valid(self.pre_roll_s)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(default)]
pub struct AudioRecorderNode {
    pub recording: bool,
    pub skip_silence: bool,
}

pub const MAX_AUDIO_DEVICE_LEN: usize = 256;

/// Where a speaker plays and how loud each wire is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default)]
pub struct SpeakerNode {
    /// None for the listener's system default. Devices are kept by name, since a browser salts
    /// device ids per origin and the app's port changes between runs.
    pub output: Option<SpeakerOutput>,
    /// Fader position per wired source node, 0 silent to 1 full. A source not listed plays full.
    pub volumes: BTreeMap<String, f32>,
    /// The fader over every wire at once, 0 silent to 1 full.
    pub master: f32,
}

impl Default for SpeakerNode {
    fn default() -> Self {
        Self {
            output: None,
            volumes: BTreeMap::new(),
            master: 1.0,
        }
    }
}

/// Decibels a speaker's fader spans from full down to just above silence.
pub const SPEAKER_VOLUME_RANGE_DB: f32 = 60.0;

/// A bare name is a device of the listener's own machine, as a speaker always stored it.
/// Unknown fields are refused, so a stray object never falls back to the server's card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(untagged, deny_unknown_fields)]
pub enum SpeakerOutput {
    Listener(String),
    /// The server's own sound card: a device by name, or None for the server's default.
    Server {
        server: Option<String>,
    },
}

impl SpeakerNode {
    #[must_use]
    pub fn valid(&self) -> bool {
        self.output_valid()
            && (0.0..=1.0).contains(&self.master)
            && self.volumes.len() <= MAX_EDGES
            && self.volumes.iter().all(|(source, volume)| {
                !source.is_empty()
                    && source.len() <= MAX_NODE_ID_LEN
                    && (0.0..=1.0).contains(volume)
            })
    }

    fn output_valid(&self) -> bool {
        let name = match &self.output {
            None | Some(SpeakerOutput::Server { server: None }) => return true,
            Some(SpeakerOutput::Listener(name) | SpeakerOutput::Server { server: Some(name) }) => {
                name
            }
        };
        !name.is_empty() && name.chars().count() <= MAX_AUDIO_DEVICE_LEN
    }

    /// The server device this speaker plays on, None for the default; absent when it plays on
    /// the listener's machine.
    #[must_use]
    pub fn server_output(&self) -> Option<Option<&str>> {
        match &self.output {
            Some(SpeakerOutput::Server { server }) => Some(server.as_deref()),
            _ => None,
        }
    }

    /// Where the fader of the wire from `source` sits.
    #[must_use]
    pub fn volume(&self, source: &str) -> f32 {
        self.volumes.get(source).copied().unwrap_or(1.0)
    }

    /// The linear gain of the wire from `source` under the master, on the same curve as the
    /// browser's fader. The two faders add in decibels, and either at zero silences the wire.
    #[must_use]
    pub fn gain(&self, source: &str) -> f32 {
        let wire = self.volume(source).clamp(0.0, 1.0);
        let master = self.master.clamp(0.0, 1.0);
        if wire <= 0.0 || master <= 0.0 {
            return 0.0;
        }
        10f32.powf((wire + master - 2.0) * SPEAKER_VOLUME_RANGE_DB / 20.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(default)]
pub struct SignalMapNode {
    pub offset_hz: i64,
    pub bandwidth_hz: u64,
    /// The operator started the survey; the server records again after a restart or switch.
    pub recording: bool,
}

impl Default for SignalMapNode {
    fn default() -> Self {
        Self {
            offset_hz: DEFAULT_SIGNAL_MAP_OFFSET_HZ,
            bandwidth_hz: DEFAULT_SIGNAL_MAP_BANDWIDTH_HZ,
            recording: false,
        }
    }
}

impl Default for TrunkNode {
    fn default() -> Self {
        Self {
            decoder: String::new(),
            protocol: auto_protocol(),
            discovery: TrunkDiscovery::default(),
            channel_map: Vec::new(),
            band: None,
            control_hz: None,
            ignore_crc: false,
            talkgroups: crate::TrunkTalkgroups::default(),
            radios: Vec::new(),
            keys: Vec::new(),
            vocoder: None,
            hang_s: default_hang_s(),
            audio: crate::AudioProcessing::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct HuntNode {
    #[serde(default = "default_clicks")]
    pub clicks: bool,
    #[serde(default)]
    pub sweep: HuntSweepParams,
    /// The operator started the hunt; the server keeps it going across restarts and switches.
    #[serde(default)]
    pub running: bool,
}

const fn default_clicks() -> bool {
    true
}

impl Default for HuntNode {
    fn default() -> Self {
        Self {
            clicks: default_clicks(),
            sweep: HuntSweepParams::default(),
            running: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DecoderLogNode {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<crate::LogGroupKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ScannerNode {
    #[serde(default)]
    pub settings: crate::ScanSettings,
    /// The operator started the scan; the server keeps it going across restarts and switches.
    #[serde(default)]
    pub running: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct TriangulationNode {
    #[serde(default)]
    pub settings: TriangulationParams,
}

impl NodeBody {
    #[must_use]
    pub fn device_ref(&self, node_id: &str) -> Option<DeviceRef> {
        match self {
            Self::Device(device) => device
                .device
                .clone()
                .filter(|pinned| {
                    !device.stopped && !device.waiting && pinned.valid() && pinned.opens()
                })
                .map(|pinned| pinned.owned_by(node_id)),
            _ => None,
        }
    }

    #[must_use]
    pub const fn stopped(&self) -> bool {
        match self {
            Self::Device(device) => device.stopped && device.device.is_some(),
            _ => false,
        }
    }

    const fn rest(&mut self) {
        match self {
            Self::Device(device) => device.waiting = true,
            Self::Recorder(RecorderNode { recording, .. })
            | Self::AudioRecorder(AudioRecorderNode { recording, .. }) => *recording = false,
            _ => {}
        }
    }

    #[must_use]
    pub const fn waiting(&self) -> bool {
        match self {
            Self::Device(device) => device.waiting && !device.stopped && device.device.is_some(),
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Position {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Size {
    pub w: f32,
    pub h: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct PatchNode {
    pub id: String,
    #[serde(flatten)]
    pub body: NodeBody,
    pub position: Position,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<Size>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
pub struct PortRef {
    pub node: String,
    pub port: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
pub struct PatchEdge {
    pub from: PortRef,
    pub to: PortRef,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct PatchGraph {
    pub nodes: Vec<PatchNode>,
    #[serde(default)]
    pub edges: Vec<PatchEdge>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RackCell {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RackSlot {
    pub node: String,
    #[serde(flatten)]
    pub cell: RackCell,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RackLayout {
    #[serde(default)]
    pub slots: Vec<RackSlot>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PatchError {
    TooManyNodes,
    TooManyEdges,
    NodeId(String),
    DuplicateNode(String),
    Label(String),
    Geometry(String),
    Gps(String),
    ChannelType(String),
    NodeSettings(String),
    UnknownNode(String),
    UnknownPort(PortRef),
    Direction(PortRef),
    TypeMismatch {
        from: PortType,
        to: PortType,
    },
    DuplicateEdge(PortRef),
    SelfEdge(String),
    Cycle(String),
    RackCell(String),
    DuplicateRackSlot(String),
    RackOverlap(String),
    Refused {
        edge: Box<PatchEdge>,
        refusal: Refusal,
    },
}

impl std::fmt::Display for PatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooManyNodes => write!(f, "too many nodes (max {MAX_NODES})"),
            Self::TooManyEdges => write!(f, "too many edges (max {MAX_EDGES})"),
            Self::NodeId(id) => write!(f, "invalid node id {id:?}"),
            Self::DuplicateNode(id) => write!(f, "duplicate node id {id}"),
            Self::Label(id) => {
                write!(
                    f,
                    "label of node {id} must be 1..={MAX_NAME_LEN} characters"
                )
            }
            Self::Geometry(id) => write!(f, "node {id} sits outside the canvas bounds"),
            Self::Gps(reason) => write!(f, "invalid GPS source: {reason}"),
            Self::ChannelType(ty) => write!(f, "unknown channel type {ty:?}"),
            Self::NodeSettings(id) => write!(f, "invalid settings for node {id}"),
            Self::UnknownNode(id) => write!(f, "edge names unknown node {id}"),
            Self::UnknownPort(port) => {
                write!(f, "node {} has no port {}", port.node, port.port)
            }
            Self::Direction(port) => write!(
                f,
                "port {} of node {} is on the wrong side of that wire",
                port.port, port.node
            ),
            Self::TypeMismatch { from, to } => write!(
                f,
                "a {} output cannot feed a {} input",
                from.as_str(),
                to.as_str()
            ),
            Self::DuplicateEdge(port) => {
                write!(f, "duplicate wire into {}.{}", port.node, port.port)
            }
            Self::SelfEdge(id) => write!(f, "node {id} cannot wire to itself"),
            Self::Cycle(id) => write!(f, "node {id} sits on a loop of wires"),
            Self::RackCell(node) => write!(
                f,
                "rack slot for {node} is outside the {RACK_COLS}×{RACK_ROWS} grid"
            ),
            Self::DuplicateRackSlot(node) => write!(f, "node {node} is pinned twice"),
            Self::RackOverlap(node) => write!(f, "rack slot for {node} overlaps another"),
            Self::Refused { refusal, .. } => f.write_str(&refusal.text()),
        }
    }
}

impl std::error::Error for PatchError {}

impl PatchGraph {
    #[must_use]
    pub fn node(&self, id: &str) -> Option<&PatchNode> {
        self.nodes.iter().find(|node| node.id == id)
    }

    /// The node whose Audio FX chain the listeners of `source` hear through: the source itself
    /// while its chain is on.
    #[must_use]
    pub fn audio_fx(&self, source: &str) -> Option<String> {
        self.node(source)
            .and_then(|node| node.body.audio_chain())
            .is_some_and(crate::AudioProcessing::is_active)
            .then(|| source.to_owned())
    }

    pub fn device_nodes(&self) -> impl Iterator<Item = &PatchNode> {
        self.nodes.iter().filter(|node| node.body.opens_device())
    }

    #[must_use]
    pub fn wired_lanes(&self, array: &str) -> usize {
        self.edges
            .iter()
            .filter(|edge| edge.to.node == array)
            .filter_map(|edge| port_lane(ARRAY_LANE_PORT, &edge.to.port))
            .filter_map(|lane| usize::try_from(lane).ok())
            .map(|lane| lane + 1)
            .max()
            .unwrap_or(0)
    }

    /// The patch as the server runs it: a radio or recorder with a wired run input rests unless
    /// `held(node, controller)` says one of its controllers holds it on.
    #[must_use]
    pub fn rested(&self, held: impl Fn(&str, &str) -> bool) -> Self {
        let mut out = self.clone();
        for node in &mut out.nodes {
            let mut controllers = self
                .edges
                .iter()
                .filter(|edge| edge.to.node == node.id && edge.to.port == CONTROL_PORT)
                .map(|edge| edge.from.node.as_str())
                .peekable();
            if controllers.peek().is_some() && !controllers.any(|from| held(&node.id, from)) {
                node.body.rest();
            }
        }
        out
    }

    pub fn settle_arrays(&mut self) -> bool {
        let wired: Vec<usize> = self
            .nodes
            .iter()
            .map(|node| self.wired_lanes(&node.id))
            .collect();
        let mut settled = false;
        for (node, lanes) in self.nodes.iter_mut().zip(wired) {
            if let NodeBody::Array(crate::array::ArrayNode {
                geometry: crate::array::ArrayGeometry::Explicit { positions },
                ..
            }) = &mut node.body
                && positions.len() < lanes
            {
                positions.resize(lanes, crate::array::ArrayElement::default());
                settled = true;
            }
        }
        settled
    }

    #[must_use]
    pub fn released_radios(&self, before: &Self) -> Vec<String> {
        before
            .nodes
            .iter()
            .filter_map(|old| {
                let NodeBody::Device(DeviceNode {
                    device: Some(held), ..
                }) = &old.body
                else {
                    return None;
                };
                let NodeBody::Device(now) = &self.node(&old.id)?.body else {
                    return None;
                };
                (now.device.as_ref() != Some(held)).then(|| old.id.clone())
            })
            .collect()
    }

    #[must_use]
    pub fn same_topology(&self, other: &Self) -> bool {
        self.edges == other.edges
            && self.nodes.len() == other.nodes.len()
            && self
                .nodes
                .iter()
                .zip(&other.nodes)
                .all(|(a, b)| a.id == b.id && a.body == b.body)
    }

    pub fn validate(&self) -> Result<(), PatchError> {
        resolve::compile(self, &ResolveCtx::default()).map(drop)
    }

    pub fn validate_against(&self, channels: &[ChannelDescriptor]) -> Result<(), PatchError> {
        self.validate_beside(channels, &[])
    }

    /// `validate_against` for an edit of a stored patch: a channel `known` already holds
    /// passes while its decoder is not loaded.
    pub fn validate_beside(
        &self,
        channels: &[ChannelDescriptor],
        known: &[&Self],
    ) -> Result<(), PatchError> {
        let ctx = ResolveCtx {
            descriptors: Some(channels),
            live: None,
        };
        resolve::compile_beside(self, &ctx, known).map(drop)
    }
}

pub(super) fn validate_gps_source(source: &PositionSource) -> Result<(), PatchError> {
    match source {
        PositionSource::Phone { phone } => {
            if crate::phone::valid_phone_id(phone) {
                Ok(())
            } else {
                Err(PatchError::Gps("phone id is not valid".to_owned()))
            }
        }
        PositionSource::Fixed { lat, lon, .. } => {
            if (-90.0..=90.0).contains(lat) && (-180.0..=180.0).contains(lon) {
                Ok(())
            } else {
                Err(PatchError::Gps(
                    "a fixed position has to be on the globe".to_owned(),
                ))
            }
        }
        PositionSource::Gpsd { address } => {
            if address.is_empty() || address.len() > MAX_POSITION_ENDPOINT_LEN {
                Err(PatchError::Gps(
                    "gpsd address is empty or too long".to_owned(),
                ))
            } else if !valid_host_port(address) {
                Err(PatchError::Gps(
                    "gpsd address must be a host and non-zero port".to_owned(),
                ))
            } else {
                Ok(())
            }
        }
        PositionSource::Nmea {
            device,
            baud,
            update_interval_ms,
        } => {
            if device.is_empty() || device.len() > MAX_POSITION_ENDPOINT_LEN {
                return Err(PatchError::Gps(
                    "NMEA device is empty or too long".to_owned(),
                ));
            }
            if !(MIN_NMEA_BAUD..=MAX_NMEA_BAUD).contains(baud) {
                return Err(PatchError::Gps(format!(
                    "NMEA baud rate is outside {MIN_NMEA_BAUD}..={MAX_NMEA_BAUD}"
                )));
            }
            if !(MIN_NMEA_UPDATE_INTERVAL_MS..=MAX_NMEA_UPDATE_INTERVAL_MS)
                .contains(update_interval_ms)
            {
                return Err(PatchError::Gps(format!(
                    "NMEA update interval is outside {MIN_NMEA_UPDATE_INTERVAL_MS}..={MAX_NMEA_UPDATE_INTERVAL_MS} ms"
                )));
            }
            Ok(())
        }
    }
}

pub(crate) fn valid_host_port(address: &str) -> bool {
    let Some((host, port)) = address.rsplit_once(':') else {
        return false;
    };
    if port.parse::<u16>().ok().is_none_or(|port| port == 0) {
        return false;
    }
    if let Some(ipv6) = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
    {
        return ipv6.parse::<std::net::Ipv6Addr>().is_ok();
    }
    !host.is_empty()
        && !host.contains(':')
        && host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
}

pub(super) fn check_geometry(node: &PatchNode) -> Result<(), PatchError> {
    let bad_position = !node.position.x.is_finite()
        || !node.position.y.is_finite()
        || node.position.x.abs() > MAX_COORD
        || node.position.y.abs() > MAX_COORD;
    let bad_size = node.size.is_some_and(|size| {
        !size.w.is_finite()
            || !size.h.is_finite()
            || size.w <= 0.0
            || size.h <= 0.0
            || size.w > MAX_NODE_SIZE
            || size.h > MAX_NODE_SIZE
    });
    if bad_position || bad_size {
        return Err(PatchError::Geometry(node.id.clone()));
    }
    Ok(())
}

impl RackLayout {
    pub fn validate(&self, graph: &PatchGraph) -> Result<(), PatchError> {
        let mut seen: Vec<&str> = Vec::with_capacity(self.slots.len());
        for slot in &self.slots {
            if graph.node(&slot.node).is_none() {
                return Err(PatchError::UnknownNode(slot.node.clone()));
            }
            if seen.contains(&slot.node.as_str()) {
                return Err(PatchError::DuplicateRackSlot(slot.node.clone()));
            }
            seen.push(&slot.node);
            let cell = slot.cell;
            if cell.w == 0
                || cell.h == 0
                || u32::from(cell.x) + u32::from(cell.w) > u32::from(RACK_COLS)
                || u32::from(cell.y) + u32::from(cell.h) > u32::from(RACK_ROWS)
            {
                return Err(PatchError::RackCell(slot.node.clone()));
            }
        }
        for (i, slot) in self.slots.iter().enumerate() {
            if self.slots[..i]
                .iter()
                .any(|other| other.cell.overlaps(slot.cell))
            {
                return Err(PatchError::RackOverlap(slot.node.clone()));
            }
        }
        Ok(())
    }
}

impl RackCell {
    #[must_use]
    pub fn overlaps(self, other: Self) -> bool {
        self.x < other.x + other.w
            && other.x < self.x + self.w
            && self.y < other.y + other.h
            && other.y < self.y + self.h
    }
}

impl ChannelParams {
    #[must_use]
    pub fn default_for(type_id: &str) -> Option<Self> {
        serde_json::from_value(serde_json::json!({ "type": type_id, "settings": {} })).ok()
    }
}

#[cfg(test)]
mod tests;
