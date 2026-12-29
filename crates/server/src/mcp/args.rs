use std::collections::BTreeMap;

use sdrmm_wire::{LogGroupKey, Position, Size};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use utoipa::ToSchema;

pub(super) type Object = Map<String, Value>;

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct OverviewArgs {
    /// First node to list. Default 0.
    #[serde(default)]
    pub offset: usize,
    /// Most nodes to list. Default 100.
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct InspectArgs {
    /// Node ids from overview, at most 20.
    pub nodes: Vec<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ScreenshotArgs {
    /// Only these nodes and what surrounds them. Default: the whole canvas.
    #[serde(default)]
    pub nodes: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum Scope {
    Node,
    NodeType,
    Decoder,
    Encoder,
    Processor,
    Device,
    Workspace,
    Example,
    Template,
    Preset,
    Bookmark,
    Recording,
    AudioRecording,
    Satellite,
    Band,
    Tool,
    Guide,
    Api,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SearchArgs {
    /// Words that must all match. A frequency such as "446 MHz" finds bands and bookmarks there.
    /// Empty lists everything in the scopes named.
    #[serde(default)]
    pub query: String,
    /// Where to look. Default: everywhere but satellite.
    #[serde(default)]
    pub scopes: Vec<Scope>,
    /// Default 20, at most 200.
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct DescribeArgs {
    /// Refs from search, such as `node_type:channel`, `decoder:nfm`, `guide:build`,
    /// "api:GET /api/recordings" or "schema:ScanSettings". At most 10.
    pub refs: Vec<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum CanvasOp {
    /// Adds a node. Without a position it lands beside what it is wired to.
    Add {
        /// A name of your own for later ops in this call. The answer maps it to the real id.
        #[serde(default)]
        name: Option<String>,
        /// Node kind, such as `device`, `channel`, `speaker` or `decoder_log`.
        kind: String,
        /// Which decoder, encoder or processor a channel, encoder or processor node runs.
        #[serde(default, rename = "type")]
        picks: Option<String>,
        /// Node settings laid over the defaults that describe shows.
        #[serde(default)]
        #[schema(value_type = Object)]
        data: Object,
        /// Channel nodes only: `frequency_hz`, squelch, and the decoder's own settings under
        /// "decoder".
        #[serde(default)]
        #[schema(value_type = Object)]
        channel: Object,
        #[serde(default)]
        label: Option<String>,
        /// Leave out unless the user asked for a place. Taken spots shift to the nearest room.
        #[serde(default)]
        position: Option<Position>,
        #[serde(default)]
        size: Option<Size>,
    },
    /// Changes a node. Only what is given changes; null in data clears a setting.
    Set {
        node: String,
        #[serde(default)]
        #[schema(value_type = Object)]
        data: Object,
        /// An empty label goes back to the default name.
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        position: Option<Position>,
        #[serde(default)]
        size: Option<Size>,
    },
    /// Removes a node and its wires, and closes what ran behind it.
    Remove { node: String },
    /// Draws a wire. An end is "node.port", or "node" when only one pair of ports fits.
    Connect { from: String, to: String },
    /// Cuts a wire. Without ports it cuts every wire between the two.
    Disconnect { from: String, to: String },
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct EditArgs {
    /// Run in order. If one fails, nothing changes.
    pub ops: Vec<CanvasOp>,
    /// Checks the ops and answers what they would do, without doing it.
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ArrangeArgs {
    /// Only these nodes; the others stay put. Default: every node.
    #[serde(default)]
    pub nodes: Vec<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum HistoryAction {
    Undo,
    Redo,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct HistoryArgs {
    pub action: HistoryAction,
    /// Default 1, at most 20.
    #[serde(default)]
    pub steps: Option<u32>,
}

/// Give exactly one.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct OpenArgs {
    /// Id of a stored workspace.
    #[serde(default)]
    pub id: Option<i64>,
    /// Creates an empty workspace of this name.
    #[serde(default)]
    pub create: Option<String>,
    /// Creates one from an example; search scope "example" lists them.
    #[serde(default)]
    pub example: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct TuneArgs {
    /// A device, array, channel or other tunable node.
    pub node: String,
    #[serde(default)]
    pub freq_hz: Option<f64>,
    /// Only the fields given change. Radio: `sample_rate`, gains, agc, antenna, ppm, tuning.
    /// Array: gain, `trim_db`. Channel: squelch, and decoder settings under "decoder". inspect
    /// shows the current values and what a radio can do.
    #[serde(default)]
    #[schema(value_type = Object)]
    pub settings: Object,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ControlArgs {
    pub node: String,
    /// scan, hunt, playback, `network_export`, retype, processor, spectrometer, `sky_map` or
    /// atlas.
    pub action: String,
    /// The action's argument: "start", "stop", "skip" or {"jump":{"hz":...}} for scan; "start",
    /// "stop", "sweep" or "mark" for hunt; "start" or "stop" for `network_export`;
    /// `{"channel_type":"nfm"}` for retype. `schema:NodeAction` in describe has the rest.
    #[serde(default)]
    pub with: Value,
}

#[derive(Clone, Copy, Debug, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum TransmitStep {
    Arm,
    Disarm,
    Send,
    CalibrateArray,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct TransmitArgs {
    /// A transmitter node to arm or disarm, an encoder node to send from.
    pub node: String,
    pub step: TransmitStep,
    /// What the encoder sends, in the form "encoder:<type>" in describe shows.
    #[serde(default)]
    pub message: Value,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SpectrumArgs {
    /// A device node, or a channel node to look at just its slice.
    pub node: String,
    /// Receive stream of a radio with several. Default 0.
    #[serde(default)]
    pub stream: Option<u32>,
    #[serde(default)]
    pub from_hz: Option<f64>,
    #[serde(default)]
    pub to_hz: Option<f64>,
    /// How long to average, 50 to 10000. Default 500. Longer shows weaker signals.
    #[serde(default)]
    pub average_ms: Option<u64>,
    /// How far over the noise floor a signal has to stand. Default 10.
    #[serde(default)]
    pub threshold_db: Option<f32>,
    /// Also return this many levels in dBFS across the range, at most 1024.
    #[serde(default)]
    pub bins: Option<usize>,
    /// Also return a picture of the spectrum.
    #[serde(default)]
    pub image: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct FindSignalsArgs {
    /// The device node to sweep with.
    pub node: String,
    pub from_hz: f64,
    pub to_hz: f64,
    /// Listening time per step, 50 to 5000. Default 200.
    #[serde(default)]
    pub dwell_ms: Option<u64>,
    /// How far over the noise floor a signal has to stand. Default 10.
    #[serde(default)]
    pub threshold_db: Option<f32>,
    /// Band plan region for naming, from search scope "band". Default: the server's.
    #[serde(default)]
    pub region: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct LogArgs {
    /// Text in the station or summary.
    #[serde(default)]
    pub query: Option<String>,
    /// Event kinds, such as "call", "adsb" or "pocsag".
    #[serde(default)]
    pub kinds: Vec<String>,
    /// Ids of the decoder nodes that heard them.
    #[serde(default)]
    pub nodes: Vec<String>,
    /// RFC 3339, or an age such as "15m", "6h" or "2d".
    #[serde(default)]
    pub since: Option<String>,
    /// RFC 3339, or an age.
    #[serde(default)]
    pub until: Option<String>,
    /// Counts instead of rows: one per frequency or per station.
    #[serde(default)]
    pub group_by: Option<LogGroupKey>,
    /// Default 50, at most 1000.
    #[serde(default)]
    pub limit: Option<u32>,
    /// Full event payloads instead of one line each.
    #[serde(default)]
    pub detailed: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ListenArgs {
    /// Only what these decoder nodes hear. Default: all of them.
    #[serde(default)]
    pub nodes: Vec<String>,
    /// Only these event kinds.
    #[serde(default)]
    pub kinds: Vec<String>,
    /// Default 10, at most 50.
    #[serde(default)]
    pub seconds: Option<u64>,
    /// Stop once this many arrived. Default 50, at most 500.
    #[serde(default)]
    pub max: Option<usize>,
    /// Full event payloads instead of one line each.
    #[serde(default)]
    pub detailed: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ReadArgs {
    /// Such as "/api/recordings", ids filled in.
    pub path: String,
    #[serde(default)]
    pub query: BTreeMap<String, Value>,
    /// JSON pointer to the part of the answer you need, such as "/library/codeplugs/0".
    #[serde(default)]
    pub pick: Option<String>,
    /// First item to return when the answer or the picked part is a list.
    #[serde(default)]
    pub offset: usize,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Clone, Copy, Debug, Deserialize, ToSchema)]
#[serde(rename_all = "UPPERCASE")]
pub(super) enum Verb {
    Post,
    Put,
    Patch,
    Delete,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct CallArgs {
    pub method: Verb,
    /// Such as "/api/bookmarks", ids filled in.
    pub path: String,
    #[serde(default)]
    pub query: BTreeMap<String, Value>,
    /// JSON body. "api:POST /api/..." in describe shows its shape.
    #[serde(default)]
    pub body: Option<Value>,
    /// Raw body for uploads, instead of body.
    #[serde(default)]
    pub body_base64: Option<String>,
    /// Content type of `body_base64`.
    #[serde(default)]
    pub content_type: Option<String>,
    /// JSON pointer to the part of the answer you need.
    #[serde(default)]
    pub pick: Option<String>,
}
