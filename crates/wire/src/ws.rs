use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    clock::ClockReply,
    position::PositionFix,
    presence::{Peer, Pointer},
    workspace::PatchApplyReport,
};

pub const WS_SUBPROTOCOL: &str = "sdrmm";
pub const WS_BEARER_PROTOCOL_PREFIX: &str = "sdrmm.bearer.";
/// Closes a socket whose phone key or signed-in session ended.
pub const WS_CLOSE_REVOKED: u16 = 4003;
pub const WEBTRANSPORT_PATH: &str = "/api/wt";
/// Every message on a WebTransport stream follows its own length, a little-endian `u32`.
pub const WEBTRANSPORT_LENGTH_BYTES: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "scope", content = "id", rename_all = "snake_case")]
pub enum StateScope {
    All,
    Devices,
    DeviceSet(u32),
    Presets,
    Bookmarks,
    SavedRadios,
    Recordings,
    Clients,
    DecoderLog,
    Images,
    Workspaces,
    Workspace(i64),
    Arrays,
    Phones,
    Missions,
    /// The decoder registry changed, as a plugin reload changes it: channel types, event kinds
    /// and the patch catalog.
    Decoders,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum StreamKind {
    Spectrum,
    Audio,
    Video,
    Iq,
    Symbols,
    RangeDoppler,
    SpatialSpectrum,
    Visibility,
    FusionGrid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SurfaceFit {
    pub cols: u16,
    pub rows: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceRefusal {
    NoSurface,
    FitNotPositive,
    NoStreamIds,
}

impl SurfaceRefusal {
    pub const ALL: [Self; 3] = [Self::NoSurface, Self::FitNotPositive, Self::NoStreamIds];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::NoSurface => "No surface",
            Self::FitNotPositive => "Fit must be positive",
            Self::NoStreamIds => "Too many streams",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct StreamParams {
    #[serde(default = "default_fps")]
    pub fps: u16,
    #[serde(default = "default_bins")]
    pub bins: u16,
    /// Also send the spectrum this port can derive from its own signal, for ports that carry
    /// something else as well.
    #[serde(default)]
    pub spectrum: bool,
    #[serde(default)]
    pub overlap: SpectrumOverlap,
}

/// How far a Scope overlaps the transforms it averages. A lane runs the most any open Scope
/// asks for.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    ToSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum SpectrumOverlap {
    /// Transforms side by side, the least CPU.
    Off,
    /// As much overlap as a share of this CPU affords.
    #[default]
    Auto,
    /// Every transform the display can average, whatever it costs.
    Full,
}

impl SpectrumOverlap {
    pub const ALL: [Self; 3] = [Self::Off, Self::Auto, Self::Full];
}

const fn default_fps() -> u16 {
    25
}

const fn default_bins() -> u16 {
    1024
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if takes a reference"
)]
const fn is_first(index: &u32) -> bool {
    *index == 0
}

impl Default for StreamParams {
    fn default() -> Self {
        Self {
            fps: default_fps(),
            bins: default_bins(),
            spectrum: false,
            overlap: SpectrumOverlap::Auto,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PortActivity {
    pub node: String,
    pub port: String,
    pub emitted: u64,
    pub delivered: u64,
    pub unrouted: u64,
    pub ignored: u64,
    pub lost: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "type", content = "data")]
pub enum ServerEvent {
    FeedStatus(crate::event_output::FeedStatus),
    VoiceChatStatus(crate::voice_chat::VoiceChatStatus),
    EventOutputStatus(crate::event_output::EventOutputStatus),
    StreamOutStatus(crate::stream_out::StreamOutStatus),
    PipelineHealth {
        queues: Vec<crate::PipelineQueue>,
        websocket: crate::QueueHealth,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        link: Option<crate::LinkHealth>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        threads: Vec<crate::ThreadFault>,
    },
    DeviceReadouts {
        device_set: u32,
        readouts: Vec<crate::Readout>,
    },
    /// Answers a `SyncClock`.
    ClockSync(ClockReply),
    Hello {
        revision: u64,
        protocol: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        phone: Option<String>,
    },
    StateChanged {
        scope: StateScope,
    },
    SurfaceStreamStarted {
        stream_id: u16,
        node: String,
        kind: StreamKind,
    },
    SurfaceRefused {
        node: String,
        reason: SurfaceRefusal,
    },
    PortStream {
        stream_id: u16,
        node: String,
        port: String,
        source: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        via: Vec<String>,
        #[serde(default, skip_serializing_if = "is_first")]
        index: u32,
        kind: StreamKind,
    },
    PortRefused {
        node: String,
        port: String,
        reason: String,
    },
    StreamStopped {
        stream_id: u16,
        kind: StreamKind,
    },
    DecodedLost {
        count: u64,
    },
    ChannelLevels {
        device_set: u32,
        levels: Vec<crate::state::ChannelLevel>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        lanes: Vec<crate::state::LaneLevel>,
    },
    ScannerUpdate {
        device_set: u32,
        status: Box<crate::scan::ScannerStatus>,
    },
    HuntUpdate {
        device_set: u32,
        status: Box<crate::hunt::HuntStatus>,
    },
    ChannelStatus {
        node: String,
        status: Box<crate::channel::ChannelStatus>,
    },
    SatelliteUpdate {
        status: Box<crate::satellite::SatelliteStatus>,
    },
    RotatorUpdate {
        status: Box<crate::rotator::RotatorStatus>,
    },
    AimUpdate {
        status: Box<crate::aim::AimStatus>,
    },
    TranscriberUpdate {
        status: Box<crate::speech::TranscriberStatus>,
    },
    SkyScanUpdate {
        status: Box<crate::sky_scan::SkyScanStatus>,
    },
    StarTrackerUpdate {
        status: Box<crate::star_tracker::StarTrackerStatus>,
    },
    SpectrometerUpdate {
        status: Box<crate::spectrometer::SpectrometerStatus>,
    },
    AudioFileUpdate {
        status: Box<crate::audio_file::AudioFileStatus>,
    },
    SkyMapUpdate {
        status: Box<crate::sky_map::SkyMapStatus>,
    },
    AtlasUpdate {
        status: Box<crate::atlas::AtlasStatus>,
    },
    SpectrumMonitorUpdate {
        status: Box<crate::monitor::SpectrumMonitorStatus>,
    },
    ScheduleUpdate {
        status: Box<crate::schedule::ScheduleStatus>,
    },
    PositionChanged {
        node: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fix: Option<PositionFix>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        /// What the node waits for, never a fault: a wire, a setting or data still to come.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        waiting: Option<String>,
    },
    ArrayUpdate {
        status: Box<crate::array::ArrayStatus>,
    },
    ProcessorUpdate {
        node: String,
        reading: Box<crate::processor::ProcessorReading>,
        /// Readouts and health the processor derives from `reading`, for any face to show.
        #[serde(default)]
        status: Box<crate::channel::ChannelStatus>,
        /// What the processor puts on the face from `reading`.
        #[serde(default)]
        view: Box<crate::processor::view::ProcessorView>,
    },
    DfFusionUpdate {
        node: String,
        state: Box<crate::fusion::DfFusionState>,
        /// Readouts derived from `state`.
        #[serde(default)]
        status: Box<crate::channel::ChannelStatus>,
    },
    SurveyUpdate {
        node: String,
        update: Box<crate::survey::SurveyUpdate>,
    },
    Peers {
        you: u32,
        peers: Vec<Peer>,
    },
    PeerPointer {
        peer: u32,
        pointer: Pointer,
    },
    WorkspaceSwitched {
        id: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
        report: PatchApplyReport,
    },
    PatchResolved(Box<crate::patch::ResolvedPatch>),
    NodeProblems {
        problems: Vec<crate::patch::NodeProblem>,
    },
    NodeActivity {
        ports: Vec<PortActivity>,
    },
    SinkSnapshot {
        node: String,
        feed: Box<crate::sink::SinkFeed>,
    },
    SinkUpdate {
        node: String,
        update: Box<crate::sink::SinkUpdate>,
    },
    Error {
        message: String,
    },
}

impl ServerEvent {
    /// A triangulation's state with the readouts its face shows.
    #[must_use]
    pub fn fusion_update(node: String, state: crate::fusion::DfFusionState) -> Self {
        Self::DfFusionUpdate {
            node,
            status: Box::new(state.status()),
            state: Box::new(state),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "type", content = "data")]
pub enum ClientCommand {
    SubscribeDiagnostics {
        enabled: bool,
    },
    PublishPose {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fix: Option<PositionFix>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Asks the server's time, stamped with the asker's own in microseconds since the Unix
    /// epoch. A pose source asks so it can stamp its fixes on the server's clock.
    SyncClock {
        sent_us: i64,
    },
    SubscribeSurface {
        node: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fit: Option<SurfaceFit>,
    },
    UnsubscribeSurface {
        node: String,
    },
    SubscribePort {
        node: String,
        port: String,
        #[serde(default)]
        params: StreamParams,
    },
    UnsubscribePort {
        node: String,
        port: String,
    },
    SubscribeSink {
        node: String,
    },
    UnsubscribeSink {
        node: String,
    },
    Present {
        author: String,
        #[serde(default)]
        name: String,
    },
    Point(Pointer),
    /// How big the canvas draws these nodes. Only a browser knows, and whoever places a node
    /// for the operator needs it to keep clear of the others.
    DrawnFaces {
        workspace: i64,
        faces: Vec<DrawnFace>,
    },
    /// One frame of a keyed Microphone node: base64 of mono 16-bit little-endian PCM at 48 kHz.
    Speak {
        node: String,
        pcm: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DrawnFace {
    pub node: String,
    pub size: crate::patch::Size,
}

impl DrawnFace {
    #[must_use]
    pub fn fits(&self) -> bool {
        let side = |length: f32| length > 0.0 && length <= crate::patch::MAX_NODE_SIZE;
        self.node.len() <= crate::patch::MAX_NODE_ID_LEN && side(self.size.w) && side(self.size.h)
    }
}

#[cfg(test)]
mod tests;
