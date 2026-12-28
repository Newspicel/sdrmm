use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    channel::{ChannelDescriptor, ChannelSettings},
    decode::DecoderEvent,
    device::{DeviceInfo, DeviceSettings},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct EventAudio {
    pub url: String,
    pub media_type: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct VoiceCall {
    pub id: u64,
    pub node: String,
    pub started_at: String,
    pub ended_at: String,
    pub duration_ms: u64,
    pub device_set: u32,
    pub channel: u32,
    pub freq_hz: f64,
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_code: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_call: Option<bool>,
    pub encrypted: bool,
    pub emergency: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<EventAudio>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub talker_alias: Option<String>,
    /// The name the trunk node gives the called talkgroup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub talkgroup_name: Option<String>,
    /// The name the trunk node gives the calling radio.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_name: Option<String>,
    /// The name the trunk node gives the called radio, on a call to one radio.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_id: Option<u16>,
    /// What a transcriber heard in the clip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript: Option<String>,
    /// How much speech the kept clip carries, as the voice detector hears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_ms: Option<u64>,
}

impl VoiceCall {
    #[must_use]
    /// The mode as a decoder labels it, or its type id in capitals when it has no label.
    pub fn mode_label(&self) -> String {
        if self.mode.chars().any(char::is_uppercase) {
            self.mode.clone()
        } else {
            self.mode.to_uppercase()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct EventImage {
    pub url: String,
    pub media_type: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct CapturedImage {
    pub id: u64,
    pub node: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sinks: Vec<String>,
    pub device_set: u32,
    pub channel: u32,
    pub at: String,
    pub freq_hz: f64,
    pub source: String,
    pub mode: String,
    pub width: u16,
    pub height: u16,
    pub lines: u16,
    pub complete: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<EventImage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_error: Option<String>,
}

#[derive(
    Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema, utoipa::IntoParams,
)]
#[into_params(parameter_in = Query)]
pub struct CapturedImagesQuery {
    pub sink: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct CapturedImagesResponse {
    pub images: Vec<CapturedImage>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DevicesResponse {
    pub devices: Vec<DeviceInfo>,
    /// Every backend this server drives, built-in or plugin, for labels, reach and address hints.
    #[serde(default)]
    pub backends: Vec<crate::BackendSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub claims: Vec<DeviceClaim>,
    /// Ids of the radios added by address, which `DELETE /api/devices/network` removes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub adopted: Vec<String>,
    pub synthetic: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unreached: Vec<UnreachedRadio>,
}

/// A USB radio on the bus whose driver cannot reach it, with the failing check that says why.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct UnreachedRadio {
    pub backend: crate::DeviceBackend,
    pub name: String,
    pub check: crate::DoctorCheck,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DeviceClaim {
    pub device: String,
    pub node: String,
}

#[must_use]
pub fn device_claims(graph: &crate::PatchGraph, devices: &[DeviceInfo]) -> Vec<DeviceClaim> {
    let mut claims: Vec<DeviceClaim> = Vec::new();
    for node in graph.device_nodes() {
        let Some(reference) = node.body.device_ref(&node.id) else {
            continue;
        };
        let free = devices.iter().find(|device| {
            reference.matches(device) && !claims.iter().any(|claim| claim.device == device.id())
        });
        if let Some(device) = free {
            claims.push(DeviceClaim {
                device: device.id(),
                node: node.id.clone(),
            });
        }
    }
    claims
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct WriteSerialRequest {
    pub device_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct WrittenSerial {
    pub serial: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct PatchChannelRequest {
    pub settings: ChannelSettings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<ChannelSettings>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ChannelTypesResponse {
    pub types: Vec<ChannelDescriptor>,
}

pub const PRESET_SNAPSHOT_VERSION: u32 = 2;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct PresetSnapshot {
    pub version: u32,
    #[serde(default)]
    pub devices: Vec<PresetDevice>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct PresetDevice {
    pub node: String,
    pub device_id: String,
    pub settings: DeviceSettings,
    #[serde(deserialize_with = "crate::channel::current_channel_settings")]
    pub channels: Vec<ChannelSettings>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct PresetInfo {
    pub id: i64,
    pub name: String,
    pub created_at: String,
    pub devices: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct CreatePresetRequest {
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Bookmark {
    pub id: i64,
    pub label: String,
    pub freq_hz: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct CreateBookmarkRequest {
    pub label: String,
    pub freq_hz: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SavedRadio {
    pub id: i64,
    pub device_id: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SaveRadioRequest {
    pub device_id: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct RecordingInfo {
    pub id: i64,
    pub file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub device_id: String,
    pub device_label: String,
    pub center_hz: f64,
    pub sample_rate: f64,
    pub samples: u64,
    pub bytes: u64,
    pub duration_s: f64,
    pub created_at: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default = "one_lane")]
    pub lanes: u32,
}

const fn one_lane() -> u32 {
    1
}

pub const MAX_RECORDING_UPLOAD_BYTES: u64 = 16 * 1024 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RecordingUpload {
    #[schema(value_type = String, format = Binary)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<String>,
    #[schema(value_type = String, format = Binary)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<String>,
    #[schema(value_type = String, format = Binary)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct AudioRecordingUpload {
    #[schema(value_type = String, format = Binary)]
    pub file: String,
}

pub const MAX_RECORDING_TAGS: usize = 32;
pub const MAX_RECORDING_TAG_LEN: usize = 48;
pub const MAX_RECORDING_NOTE_LEN: usize = 4_000;
pub const MAX_RECORDING_NAME_LEN: usize = 120;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RecordingAnnotation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnnotationError {
    TagCount(usize),
    TagLen(usize),
    NoteLen(usize),
    NameLen(usize),
}

impl std::fmt::Display for AnnotationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TagCount(n) => {
                write!(
                    f,
                    "{n} tags is more than the {MAX_RECORDING_TAGS} a recording holds"
                )
            }
            Self::TagLen(n) => write!(
                f,
                "a {n}-character tag is longer than the {MAX_RECORDING_TAG_LEN} a tag holds"
            ),
            Self::NoteLen(n) => write!(
                f,
                "a {n}-character note is longer than the {MAX_RECORDING_NOTE_LEN} a note holds"
            ),
            Self::NameLen(n) => write!(
                f,
                "a {n}-character name is longer than the {MAX_RECORDING_NAME_LEN} a name holds"
            ),
        }
    }
}

impl std::error::Error for AnnotationError {}

impl RecordingAnnotation {
    pub fn normalized(&self) -> Result<Self, AnnotationError> {
        let mut tags: Vec<String> = Vec::new();
        for tag in &self.tags {
            let tag = tag.trim();
            if tag.is_empty() {
                continue;
            }
            if tag.chars().count() > MAX_RECORDING_TAG_LEN {
                return Err(AnnotationError::TagLen(tag.chars().count()));
            }
            if !tags.iter().any(|kept| kept.eq_ignore_ascii_case(tag)) {
                tags.push(tag.to_owned());
            }
        }
        if tags.len() > MAX_RECORDING_TAGS {
            return Err(AnnotationError::TagCount(tags.len()));
        }
        let note = self
            .note
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty());
        if let Some(note) = note
            && note.chars().count() > MAX_RECORDING_NOTE_LEN
        {
            return Err(AnnotationError::NoteLen(note.chars().count()));
        }
        let name = self
            .name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty());
        if let Some(name) = name
            && name.chars().count() > MAX_RECORDING_NAME_LEN
        {
            return Err(AnnotationError::NameLen(name.chars().count()));
        }
        Ok(Self {
            name: name.map(str::to_owned),
            tags,
            note: note.map(str::to_owned),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct RecordingsResponse {
    pub recordings: Vec<RecordingInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct AudioRecordingInfo {
    pub file: String,
    pub channels: u8,
    pub sample_rate: u32,
    pub frames: u64,
    pub bytes: u64,
    pub duration_s: f64,
    pub created_at: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct AudioRecordingsResponse {
    pub recordings: Vec<AudioRecordingInfo>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PlaybackRequest {
    pub action: PlaybackAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position_samples: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackAction {
    Play,
    Pause,
    Stop,
    Seek,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RecordingFormat {
    #[default]
    Sigmf,
    Wav,
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::IntoParams,
)]
#[into_params(parameter_in = Query)]
pub struct RecordingDownloadQuery {
    #[serde(default)]
    pub format: RecordingFormat,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DecoderLogEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<crate::EventOrigin>,
    pub id: i64,
    pub at: String,
    pub device_set: u32,
    pub channel: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    pub kind: String,
    pub freq_hz: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub station: Option<String>,
    pub summary: String,
    /// How many times in a row the same line arrived from the same node, so a site that
    /// announces itself several times a second keeps one row.
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub repeats: u32,
    pub event: DecoderEvent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<crate::present::Presentation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callsign: Option<crate::Callsign>,
}

const fn one() -> u32 {
    1
}

#[cfg_attr(
    target_pointer_width = "64",
    expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde skip_serializing_if takes a reference"
    )
)]
const fn is_one(count: &u32) -> bool {
    *count == 1
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DecoderLogResponse {
    pub entries: Vec<DecoderLogEntry>,
    pub total: u64,
    pub dropped: u64,
}

/// What a grouped decoder log keeps one row for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LogGroupKey {
    /// One row per frequency, to the nearest 100 Hz.
    Frequency,
    /// One row per station and kind: a plane's ICAO address, a ship's MMSI, a callsign.
    Station,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DecoderLogGroup {
    pub count: u64,
    pub first_at: String,
    pub last_at: String,
    /// Summed length of the calls and transmissions in the group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub airtime_ms: Option<u64>,
    pub latest: DecoderLogEntry,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DecoderLogGroupsResponse {
    pub groups: Vec<DecoderLogGroup>,
    pub total: u64,
    pub dropped: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    #[default]
    Csv,
    Json,
    Txt,
    Adif,
}

#[derive(
    Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema, utoipa::IntoParams,
)]
#[into_params(parameter_in = Query)]
pub struct DecoderLogQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kinds: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_set: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nodes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sources: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sink: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub q: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// The most rows one decoder-log page returns. An export is not bound by it.
pub const MAX_DECODER_LOG_ROWS: u32 = 5_000;
pub const MAX_LOG_SOURCES: usize = crate::patch::MAX_EDGES;
pub const MAX_LOG_KIND_LEN: usize = 32;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LogScope {
    pub nodes: Vec<String>,
    pub channels: Vec<(u32, u32)>,
}

impl LogScope {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty() && self.channels.is_empty()
    }
}

impl DecoderLogQuery {
    pub fn kind_list(&self) -> Result<Vec<String>, &str> {
        parse_list(self.kinds.as_deref(), |kind| {
            if kind.is_empty() || kind.len() > MAX_LOG_KIND_LEN {
                Err(kind)
            } else {
                Ok(kind.to_owned())
            }
        })
    }

    pub fn scope(&self) -> Result<Option<LogScope>, &str> {
        if self.nodes.is_none() && self.sources.is_none() {
            return Ok(None);
        }
        Ok(Some(LogScope {
            nodes: parse_list(self.nodes.as_deref(), |id| {
                if id.is_empty() || id.len() > crate::patch::MAX_NODE_ID_LEN {
                    Err(id)
                } else {
                    Ok(id.to_owned())
                }
            })?,
            channels: parse_list(self.sources.as_deref(), |source| {
                let (set, channel) = source.split_once(':').ok_or(source)?;
                Ok((
                    set.parse().map_err(|_| source)?,
                    channel.parse().map_err(|_| source)?,
                ))
            })?,
        }))
    }
}

fn parse_list<T>(
    list: Option<&str>,
    item: impl Fn(&str) -> Result<T, &str>,
) -> Result<Vec<T>, &str> {
    let Some(list) = list.filter(|list| !list.is_empty()) else {
        return Ok(Vec::new());
    };
    let fragments: Vec<&str> = list.split(',').collect();
    if fragments.len() > MAX_LOG_SOURCES {
        return Err(list);
    }
    fragments.into_iter().map(item).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DeletedCount {
    pub deleted: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct TemplateInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub explainer: String,
    pub center_hz: f64,
    pub sample_rate: f64,
    pub channels: Vec<ChannelSettings>,
    pub min_freq_hz: f64,
    pub max_freq_hz: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch: Option<crate::patch::PatchGraph>,
    #[serde(default = "receive")]
    pub direction: crate::device::Direction,
    #[serde(default)]
    pub supported_devices: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ExampleNeeds {
    pub radios: u32,
    pub lanes: u32,
    pub recordings: u32,
    pub min_freq_hz: f64,
    pub max_freq_hz: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ExampleInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub needs: ExampleNeeds,
    pub node_kinds: Vec<crate::patch::NodeKind>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ExamplesResponse {
    pub examples: Vec<ExampleInfo>,
}

impl ExampleNeeds {
    #[must_use]
    pub fn of(graph: &crate::patch::PatchGraph, state: &crate::WorkspaceState) -> Self {
        let counted = |pick: fn(&crate::patch::NodeBody) -> bool| {
            u32::try_from(graph.nodes.iter().filter(|node| pick(&node.body)).count())
                .unwrap_or(u32::MAX)
        };
        let lanes = graph
            .nodes
            .iter()
            .filter(|node| node.body.kind() == crate::patch::NodeKind::Array)
            .map(|node| graph.wired_lanes(&node.id))
            .max()
            .unwrap_or(0);
        let (min_freq_hz, max_freq_hz) = span(state);
        Self {
            radios: counted(opens_radio),
            lanes: u32::try_from(lanes).unwrap_or(u32::MAX),
            recordings: counted(plays_a_recording),
            min_freq_hz,
            max_freq_hz,
        }
    }
}

/// A node that needs the operator to supply a radio: one pinned to hardware, or one pinned to
/// nothing yet. A recording or a generator needs none.
fn opens_radio(body: &crate::patch::NodeBody) -> bool {
    match body {
        crate::patch::NodeBody::Device(device) => device
            .device
            .as_ref()
            .is_none_or(|pinned| !pinned.is_recording() && !pinned.is_generator()),
        _ => false,
    }
}

fn plays_a_recording(body: &crate::patch::NodeBody) -> bool {
    pinned(body).is_some_and(crate::patch::DeviceRef::is_recording)
}

fn pinned(body: &crate::patch::NodeBody) -> Option<&crate::patch::DeviceRef> {
    match body {
        crate::patch::NodeBody::Device(device) => device.device.as_ref(),
        _ => None,
    }
}

fn span(state: &crate::WorkspaceState) -> (f64, f64) {
    let mut tuned: Vec<f64> = state
        .channels
        .iter()
        .map(|channel| channel.settings.frequency_hz)
        .collect();
    if tuned.is_empty() {
        tuned = state
            .devices
            .iter()
            .filter_map(|device| device.settings.center_hz)
            .collect();
    }
    tuned
        .iter()
        .fold(None, |bounds: Option<(f64, f64)>, hz| {
            Some(bounds.map_or((*hz, *hz), |(lo, hi)| (lo.min(*hz), hi.max(*hz))))
        })
        .unwrap_or((0.0, 0.0))
}

#[must_use]
pub fn kinds_in(graph: &crate::patch::PatchGraph) -> Vec<crate::patch::NodeKind> {
    let mut kinds: Vec<crate::patch::NodeKind> =
        graph.nodes.iter().map(|node| node.body.kind()).collect();
    kinds.sort_unstable();
    kinds.dedup();
    kinds
}

const fn receive() -> crate::device::Direction {
    crate::device::Direction::Rx
}

impl TemplateInfo {
    #[must_use]
    pub fn rate_on(&self, profile: &crate::device::DeviceProfile) -> Option<f64> {
        profile.rate_for(self.sample_rate)
    }

    #[must_use]
    pub fn unmet_by(&self, profile: &crate::device::DeviceProfile) -> Option<String> {
        if !profile.duplex.supports(self.direction) {
            return Some(format!("this radio does not {}", self.direction));
        }
        if !profile.reaches(self.min_freq_hz) || !profile.reaches(self.max_freq_hz) {
            let span = if self.min_freq_hz == self.max_freq_hz {
                crate::units::hertz(self.min_freq_hz)
            } else {
                format!(
                    "{}–{}",
                    crate::units::hertz(self.min_freq_hz),
                    crate::units::hertz(self.max_freq_hz)
                )
            };
            return Some(format!("needs {span}, outside this radio's tuning range"));
        }
        None
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct TemplatesResponse {
    pub templates: Vec<TemplateInfo>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ApplyTemplateRequest {
    pub node: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ClientsResponse {
    pub clients: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct AuthInfo {
    pub token_required: bool,
    /// The server offers sign-in with an identity provider.
    #[serde(default)]
    pub sign_in: bool,
}

/// What a caller may do. Each role holds every right of the roles before it.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum UserRole {
    Viewer,
    Operator,
    Admin,
}

impl UserRole {
    pub const ALL: [Self; 3] = [Self::Viewer, Self::Operator, Self::Admin];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Viewer => "viewer",
            Self::Operator => "operator",
            Self::Admin => "admin",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|role| role.as_str() == text)
    }
}

/// Who the caller is. `name` is set for a signed-in user only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Me {
    pub name: Option<String>,
    pub email: Option<String>,
    pub role: UserRole,
    pub signed_in: bool,
}

/// Where the browser goes after signing out: the identity provider's logout page, if it has one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SignedOut {
    pub redirect: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TransportInfo {
    pub webtransport: Option<WebTransportInfo>,
    /// A short-lived, single-use key a signed-in browser puts in the WebTransport URL, which
    /// carries no cookie.
    pub ticket: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WebTransportInfo {
    pub port: u16,
    /// Hex SHA-256 of the session certificate, which a browser pins in
    /// `serverCertificateHashes`. It changes as the certificate rotates, so read it before
    /// every connection.
    pub certificate_sha256: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ServerStatus {
    pub version: String,
    pub platform: String,
    pub uptime_secs: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct CreatedRowId {
    pub id: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(description = "Which part of the server refused. Stable, unlike the wording in `error`.")]
pub enum ErrorCode {
    Request,
    NotFound,
    Conflict,
    Unavailable,
    Engine,
    Storage,
    Tool,
    Forbidden,
    Internal,
    Auth,
    RateLimited,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ApiError {
    pub error: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<ErrorCode>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::{
        Capabilities, DcArtifact, DeviceBackend, DeviceProfile, Duplex, Range, StreamScope,
    };
    use crate::patch::{
        ARRAY_LANE_PORT, IQ_PORT, NodeBody, NodeKind, PatchEdge, PatchGraph, PatchNode, PortRef,
        Position,
    };

    fn scoped(nodes: Option<&str>, sources: Option<&str>) -> DecoderLogQuery {
        DecoderLogQuery {
            nodes: nodes.map(str::to_owned),
            sources: sources.map(str::to_owned),
            ..DecoderLogQuery::default()
        }
    }

    #[test]
    fn each_radio_is_claimed_once_by_the_first_node_naming_it() {
        let device = |key: &str| DeviceInfo {
            driver: DeviceBackend::RTLSDR,
            key: key.to_owned(),
            label: key.to_owned(),
            serial: None,
            profile: None,
        };
        let radio = |id: &str, key: Option<&str>| crate::PatchNode {
            id: id.to_owned(),
            body: crate::NodeBody::Device(crate::DeviceNode {
                device: Some(crate::DeviceRef {
                    backend: DeviceBackend::RTLSDR,
                    serial: None,
                    key: key.map(str::to_owned),
                }),
                ..crate::DeviceNode::default()
            }),
            position: crate::Position { x: 0.0, y: 0.0 },
            size: None,
            label: None,
        };
        let graph = crate::PatchGraph {
            nodes: vec![
                radio("a", Some("0")),
                radio("b", Some("0")),
                radio("c", None),
            ],
            edges: Vec::new(),
        };
        let claims = device_claims(&graph, &[device("0"), device("1")]);
        assert_eq!(
            claims,
            [
                DeviceClaim {
                    device: "rtlsdr:0".to_owned(),
                    node: "a".to_owned(),
                },
                DeviceClaim {
                    device: "rtlsdr:1".to_owned(),
                    node: "c".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn a_wire_scope_reads_both_lists_and_refuses_anything_else() {
        assert_eq!(scoped(None, None).scope(), Ok(None));
        assert_eq!(
            scoped(Some(""), Some("")).scope(),
            Ok(Some(LogScope::default()))
        );
        assert!(
            scoped(Some(""), Some(""))
                .scope()
                .unwrap()
                .unwrap()
                .is_empty()
        );

        assert_eq!(
            scoped(Some("channel:a1,ch0"), Some("0:1,2:13")).scope(),
            Ok(Some(LogScope {
                nodes: vec!["channel:a1".to_owned(), "ch0".to_owned()],
                channels: vec![(0, 1), (2, 13)],
            }))
        );
        assert_eq!(
            scoped(Some("ch0"), None).scope(),
            Ok(Some(LogScope {
                nodes: vec!["ch0".to_owned()],
                channels: Vec::new(),
            }))
        );

        for bad in ["0", "0:", ":1", "0:1,", "a:1", "0:-1", "0:1:2"] {
            assert!(scoped(None, Some(bad)).scope().is_err(), "{bad}");
        }
        assert!(scoped(Some("a,,b"), None).scope().is_err());
        assert!(
            scoped(Some(&"n".repeat(crate::patch::MAX_NODE_ID_LEN + 1)), None)
                .scope()
                .is_err()
        );

        let outsize = |item: fn(usize) -> String| {
            (0..=MAX_LOG_SOURCES)
                .map(item)
                .collect::<Vec<_>>()
                .join(",")
        };
        assert!(
            scoped(None, Some(&outsize(|n| format!("0:{n}"))))
                .scope()
                .is_err()
        );
        assert!(
            scoped(Some(&outsize(|n| format!("ch{n}"))), None)
                .scope()
                .is_err()
        );
    }

    fn profile(freq: Vec<Range>, rates: Vec<f64>, duplex: Duplex) -> DeviceProfile {
        Capabilities {
            freq_ranges: freq,
            sample_rates: rates,
            sample_rate_ranges: Vec::new(),
            gains: Vec::new(),
            antennas: Vec::new(),
            bandwidths: Vec::new(),
            bandwidth_ranges: Vec::new(),
            bandwidth_auto: false,
            bias_tee: false,
            agc: crate::device::Agc::None,
            extra: Vec::new(),
            ppm: false,
            duplex,
            rx_streams: 1,
            tx_streams: 0,
            per_stream: StreamScope::default(),
            directional: None,
            dc_artifact: DcArtifact::Operator,
            hardware_sweep: false,
            coherence: crate::device::Coherence::None,
            noise_source: crate::device::NoiseSource::None,
            retune_keeps_phase: false,
            rx_inputs: Vec::new(),
            clean_fraction: None,
            bank: None,
        }
        .profile()
    }

    fn range(min: f64, max: f64) -> Range {
        Range {
            min,
            max,
            step: None,
        }
    }

    fn template(min_freq_hz: f64, max_freq_hz: f64, sample_rate: f64) -> TemplateInfo {
        TemplateInfo {
            id: "t".to_string(),
            name: "T".to_string(),
            description: String::new(),
            explainer: String::new(),
            center_hz: min_freq_hz,
            sample_rate,
            channels: Vec::new(),
            min_freq_hz,
            max_freq_hz,
            patch: None,
            direction: crate::device::Direction::Rx,
            supported_devices: Vec::new(),
        }
    }

    #[test]
    fn a_template_out_of_a_radios_tuning_range_is_refused_with_the_span() {
        let adsb = template(1_090e6, 1_090e6, 2e6);
        let dongle = profile(vec![range(24e6, 1.766e9)], vec![2e6, 2.4e6], Duplex::RxOnly);
        assert_eq!(adsb.unmet_by(&dongle), None);

        let hf = profile(vec![range(0.0, 30e6)], vec![2e6], Duplex::RxOnly);
        let reason = adsb.unmet_by(&hf).expect("out of range");
        assert!(reason.contains("1.09 GHz"), "{reason}");
    }

    #[test]
    fn a_template_lands_on_the_nearest_rate_the_radio_offers() {
        let dongle = profile(vec![range(24e6, 1.766e9)], vec![2.048e6], Duplex::RxOnly);
        let gnss = template(1_575e6, 1_575e6, 2e6);
        assert_eq!(gnss.unmet_by(&dongle), None);
        assert_eq!(gnss.rate_on(&dongle), Some(2.048e6));

        let transceiver = {
            let mut profile = profile(vec![range(70e6, 6e9)], Vec::new(), Duplex::Full);
            profile.sample_rate_ranges = vec![range(2.1e6, 61.44e6)];
            profile
        };
        let pager = template(169e6, 169e6, 250e3);
        assert_eq!(pager.unmet_by(&transceiver), None);
        assert_eq!(pager.rate_on(&transceiver), Some(2.1e6));

        let narrow = profile(vec![range(24e6, 1.766e9)], vec![250e3, 1e6], Duplex::RxOnly);
        assert_eq!(gnss.unmet_by(&narrow), None);
        assert_eq!(gnss.rate_on(&narrow), Some(1e6), "the widest it has");
    }

    #[test]
    fn a_transmit_template_is_refused_on_a_receiver() {
        let mut beacon = template(144e6, 144e6, 1e6);
        beacon.direction = crate::device::Direction::Tx;

        let receiver = profile(vec![range(24e6, 1.766e9)], vec![1e6], Duplex::RxOnly);
        let reason = beacon.unmet_by(&receiver).expect("a receiver cannot send");
        assert!(reason.contains("transmitting"), "{reason}");

        let transceiver = profile(vec![range(1e6, 6e9)], vec![1e6], Duplex::Half);
        assert_eq!(beacon.unmet_by(&transceiver), None);
    }

    #[test]
    fn a_radio_that_advertises_nothing_is_not_refused() {
        let unknown = profile(Vec::new(), Vec::new(), Duplex::RxOnly);
        assert_eq!(template(1_090e6, 1_090e6, 2e6).unmet_by(&unknown), None);
    }

    #[test]
    fn a_v1_preset_is_not_a_workspace_preset() {
        let v1 = serde_json::json!({
            "version": 1,
            "device_id": "virtual:band",
            "settings": {},
            "channels": [],
        });
        let parsed: PresetSnapshot = serde_json::from_value(v1).expect("the shape still parses");
        assert_ne!(parsed.version, PRESET_SNAPSHOT_VERSION);
        assert!(parsed.devices.is_empty());
    }

    #[test]
    fn a_preset_drops_a_retired_decoder() {
        let stored = serde_json::json!({
            "version": PRESET_SNAPSHOT_VERSION,
            "devices": [{
                "node": "radio",
                "device_id": "virtual:band",
                "settings": {},
                "channels": [
                    { "frequency_hz": 433_920_000.0, "params": { "type": "subghz", "settings": {} } },
                    { "frequency_hz": 145_500_000.0, "params": { "type": "nfm", "settings": {} } },
                ],
            }],
        });
        let parsed: PresetSnapshot = serde_json::from_value(stored).expect("loads");
        let channels = &parsed.devices[0].channels;
        assert_eq!(channels.len(), 1);
        assert_eq!(channels[0].params.type_id(), "nfm");
    }

    #[test]
    fn an_older_template_payload_reads_as_receive() {
        let parsed: TemplateInfo = serde_json::from_str(
            r#"{"id":"t","name":"T","description":"","explainer":"","center_hz":98e6,
                "sample_rate":2.4e6,"channels":[],"min_freq_hz":98e6,"max_freq_hz":98e6}"#,
        )
        .expect("a template from before the direction field");
        assert_eq!(parsed.direction, crate::device::Direction::Rx);
        assert!(parsed.supported_devices.is_empty());
    }

    fn graph_with(nodes: &[(&str, NodeBody)], lanes: &[(&str, &str, &str)]) -> PatchGraph {
        PatchGraph {
            nodes: nodes
                .iter()
                .map(|(id, body)| PatchNode {
                    id: (*id).to_owned(),
                    body: body.clone(),
                    position: Position { x: 0.0, y: 0.0 },
                    size: None,
                    label: None,
                })
                .collect(),
            edges: lanes
                .iter()
                .map(|(from, to, lane_port)| PatchEdge {
                    from: PortRef {
                        node: (*from).to_owned(),
                        port: IQ_PORT.to_owned(),
                    },
                    to: PortRef {
                        node: (*to).to_owned(),
                        port: (*lane_port).to_owned(),
                    },
                })
                .collect(),
        }
    }

    fn tuned(channels: &[(&str, f64)], devices: &[(&str, f64)]) -> crate::WorkspaceState {
        crate::WorkspaceState {
            channels: channels
                .iter()
                .map(|(node, frequency_hz)| crate::WorkspaceChannel {
                    node: (*node).to_owned(),
                    settings: ChannelSettings::new(
                        *frequency_hz,
                        crate::ChannelParams::bare("probe"),
                    ),
                })
                .collect(),
            devices: devices
                .iter()
                .map(|(node, center_hz)| crate::WorkspaceDevice {
                    node: (*node).to_owned(),
                    settings: crate::DeviceSettings {
                        center_hz: Some(*center_hz),
                        ..crate::DeviceSettings::default()
                    },
                })
                .collect(),
            ..crate::WorkspaceState::new()
        }
    }

    fn pinned(backend: crate::DeviceBackend, key: &str) -> NodeBody {
        NodeBody::Device(crate::DeviceNode {
            device: Some(crate::DeviceRef {
                backend,
                serial: None,
                key: Some(key.to_owned()),
            }),
            ..crate::DeviceNode::default()
        })
    }

    fn recording(stem: &str) -> NodeBody {
        pinned(crate::DeviceBackend::RECORDING, stem)
    }

    #[test]
    fn needs_counts_sources_and_lanes() {
        let graph = graph_with(
            &[
                ("dev", NodeBody::Device(crate::DeviceNode::default())),
                ("rec", recording("take")),
                ("arr", NodeBody::Array(crate::ArrayNode::default())),
            ],
            &[("dev", "arr", ARRAY_LANE_PORT), ("rec", "arr", "lane2")],
        );
        let needs = ExampleNeeds::of(&graph, &crate::WorkspaceState::new());
        assert_eq!(needs.radios, 1);
        assert_eq!(needs.recordings, 1);
        assert_eq!(needs.lanes, 2);
    }

    #[test]
    fn needs_of_a_graph_without_sources_is_zero() {
        let graph = graph_with(
            &[("gen", pinned(crate::DeviceBackend::VIRTUAL, "gen-"))],
            &[],
        );
        let needs = ExampleNeeds::of(&graph, &crate::WorkspaceState::new());
        assert_eq!(needs.radios, 0);
        assert_eq!(needs.recordings, 0);
        assert_eq!(needs.lanes, 0);
    }

    #[test]
    fn a_single_lane_array_needs_one_lane() {
        let graph = graph_with(
            &[
                ("dev", NodeBody::Device(crate::DeviceNode::default())),
                ("arr", NodeBody::Array(crate::ArrayNode::default())),
            ],
            &[("dev", "arr", ARRAY_LANE_PORT)],
        );
        assert_eq!(
            ExampleNeeds::of(&graph, &crate::WorkspaceState::new()).lanes,
            1
        );
    }

    #[test]
    fn needs_span_the_tuned_channels() {
        let graph = graph_with(
            &[("dev", NodeBody::Device(crate::DeviceNode::default()))],
            &[],
        );
        let needs = ExampleNeeds::of(
            &graph,
            &tuned(&[("a", 131_550_000.0), ("b", 131_725_000.0)], &[]),
        );
        assert_eq!(needs.min_freq_hz, 131_550_000.0);
        assert_eq!(needs.max_freq_hz, 131_725_000.0);
    }

    #[test]
    fn needs_fall_back_to_the_device_center_without_channels() {
        let graph = graph_with(
            &[("dev", NodeBody::Device(crate::DeviceNode::default()))],
            &[],
        );
        let needs = ExampleNeeds::of(&graph, &tuned(&[], &[("dev", 98_000_000.0)]));
        assert_eq!(needs.min_freq_hz, 98_000_000.0);
        assert_eq!(needs.max_freq_hz, 98_000_000.0);
    }

    #[test]
    fn needs_without_any_tuning_are_zero() {
        let graph = graph_with(&[], &[]);
        let needs = ExampleNeeds::of(&graph, &crate::WorkspaceState::new());
        assert_eq!(needs.min_freq_hz, 0.0);
        assert_eq!(needs.max_freq_hz, 0.0);
    }

    #[test]
    fn kinds_in_is_sorted_and_deduplicated() {
        let graph = graph_with(
            &[
                ("s", NodeBody::Speaker(crate::SpeakerNode::default())),
                ("d", NodeBody::Device(crate::DeviceNode::default())),
                ("s2", NodeBody::Speaker(crate::SpeakerNode::default())),
            ],
            &[],
        );
        assert_eq!(kinds_in(&graph), vec![NodeKind::Device, NodeKind::Speaker]);
    }

    #[test]
    fn error_codes_name_auth_and_rate_limits() {
        for (code, text) in [
            (ErrorCode::Auth, "auth"),
            (ErrorCode::RateLimited, "rate_limited"),
        ] {
            assert_eq!(serde_json::to_value(code).unwrap(), text);
            assert_eq!(
                serde_json::from_value::<ErrorCode>(serde_json::json!(text)).unwrap(),
                code
            );
        }
    }
}
