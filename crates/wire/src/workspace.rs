use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    channel::ChannelDescriptor,
    patch::{
        DeviceRef, Multi, NodeBody, PatchError, PatchGraph, PatchNode, PortDirection, Position,
        RackLayout,
    },
    workspace_state::{WORKSPACE_STATE_VERSION, WorkspaceState},
};

pub const WORKSPACE_SNAPSHOT_VERSION: u32 = 4;

pub const WORKSPACE_EXPORT_VERSION: u32 = 2;

pub const MAX_NAME_LEN: usize = 64;

const MERGE_GAP: f32 = 120.0;

const NATURAL_NODE_H: f32 = 380.0;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct WorkspaceSnapshot {
    pub version: u32,
    pub graph: PatchGraph,
    #[serde(default)]
    pub rack: RackLayout,
    #[serde(default)]
    pub settings: WorkspaceSettings,
}

pub const MAX_REGION_ID_LEN: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WorkspaceSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub band_region: Option<String>,
    #[serde(default = "default_band_ruler")]
    pub band_ruler: bool,
}

const fn default_band_ruler() -> bool {
    true
}

impl Default for WorkspaceSettings {
    fn default() -> Self {
        Self {
            band_region: None,
            band_ruler: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceError {
    Version(u32),
    ExportVersion(u32),
    StateVersion(u32),
    Patch(PatchError),
    Name,
    Region,
    State(String),
}

impl std::fmt::Display for WorkspaceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Version(v) => write!(
                f,
                "unsupported workspace snapshot version {v} (this build writes \
                 {WORKSPACE_SNAPSHOT_VERSION})"
            ),
            Self::ExportVersion(v) => write!(
                f,
                "unsupported workspace export version {v} (this build reads \
                 {WORKSPACE_EXPORT_VERSION})"
            ),
            Self::StateVersion(v) => write!(
                f,
                "unsupported workspace state version {v} (this build reads \
                 {WORKSPACE_STATE_VERSION})"
            ),
            Self::Patch(err) => write!(f, "{err}"),
            Self::Name => write!(f, "name must be 1..={MAX_NAME_LEN} characters"),
            Self::Region => write!(
                f,
                "band region id must be 1..={MAX_REGION_ID_LEN} characters"
            ),
            Self::State(reason) => write!(f, "workspace state: {reason}"),
        }
    }
}

impl std::error::Error for WorkspaceError {}

impl From<PatchError> for WorkspaceError {
    fn from(err: PatchError) -> Self {
        Self::Patch(err)
    }
}

impl WorkspaceSnapshot {
    #[must_use]
    pub fn new(graph: PatchGraph, rack: RackLayout) -> Self {
        Self {
            version: WORKSPACE_SNAPSHOT_VERSION,
            graph,
            rack,
            settings: WorkspaceSettings::default(),
        }
    }

    pub fn validate(&self) -> Result<(), WorkspaceError> {
        self.check(PatchGraph::validate)
    }

    pub fn validate_against(&self, channels: &[ChannelDescriptor]) -> Result<(), WorkspaceError> {
        self.validate_beside(channels, &[])
    }

    /// `validate_against` for an edit of a stored workspace: a channel `known` already holds
    /// passes while its decoder is not loaded.
    pub fn validate_beside(
        &self,
        channels: &[ChannelDescriptor],
        known: &[&PatchGraph],
    ) -> Result<(), WorkspaceError> {
        self.check(|graph| graph.validate_beside(channels, known))
    }

    fn check(
        &self,
        judge: impl FnOnce(&PatchGraph) -> Result<(), PatchError>,
    ) -> Result<(), WorkspaceError> {
        if self.version != WORKSPACE_SNAPSHOT_VERSION {
            return Err(WorkspaceError::Version(self.version));
        }
        judge(&self.graph)?;
        self.rack.validate(&self.graph)?;
        if let Some(region) = &self.settings.band_region
            && (region.is_empty() || region.len() > MAX_REGION_ID_LEN)
        {
            return Err(WorkspaceError::Region);
        }
        Ok(())
    }

    #[must_use]
    pub fn empty() -> Self {
        Self::new(PatchGraph::default(), RackLayout::default())
    }

    pub fn drop_dangling(&mut self) {
        let ids: Vec<String> = self
            .graph
            .nodes
            .iter()
            .map(|node| node.id.clone())
            .collect();
        let known = |id: &String| ids.contains(id);
        let mut wires = Vec::with_capacity(self.graph.edges.len());
        for edge in std::mem::take(&mut self.graph.edges) {
            if known(&edge.from.node) && known(&edge.to.node) && !wires.contains(&edge) {
                wires.push(edge);
            }
        }
        self.graph.edges = wires;
        let mut slots: Vec<crate::patch::RackSlot> = Vec::with_capacity(self.rack.slots.len());
        for slot in std::mem::take(&mut self.rack.slots) {
            if known(&slot.node)
                && slots
                    .iter()
                    .all(|kept| kept.node != slot.node && !kept.cell.overlaps(slot.cell))
            {
                slots.push(slot);
            }
        }
        self.rack.slots = slots;
    }

    #[must_use]
    pub fn starter() -> Self {
        let node = |id: &str, body: NodeBody, x: f32, y: f32| PatchNode {
            id: id.to_owned(),
            body,
            position: Position { x, y },
            size: None,
            label: None,
        };
        let graph = PatchGraph {
            nodes: vec![
                node(
                    "device",
                    NodeBody::Device(crate::patch::DeviceNode::default()),
                    0.0,
                    0.0,
                ),
                node("scope", NodeBody::Scope, 500.0, 0.0),
                node(
                    "speaker",
                    NodeBody::Speaker(crate::SpeakerNode::default()),
                    500.0,
                    380.0,
                ),
            ],
            edges: vec![crate::patch::PatchEdge {
                from: crate::patch::PortRef {
                    node: "device".to_owned(),
                    port: crate::patch::IQ_PORT.to_owned(),
                },
                to: crate::patch::PortRef {
                    node: "scope".to_owned(),
                    port: crate::patch::IQ_PORT.to_owned(),
                },
            }],
        };
        Self::new(graph, RackLayout::default())
    }

    pub fn merge_patch(&mut self, patch: &PatchGraph, prefix: &str, device: Option<&DeviceRef>) {
        let kept = Kept::of(&self.graph, prefix);
        let at = self.remove_prefixed(prefix);
        self.place(patch, prefix, device, at);
        kept.restore(&mut self.graph);
    }

    fn place(
        &mut self,
        patch: &PatchGraph,
        prefix: &str,
        device: Option<&DeviceRef>,
        at: Option<usize>,
    ) {
        let existing_device = device.and_then(|want| {
            self.graph
                .device_nodes()
                .find(|node| match &node.body {
                    NodeBody::Device(d) => d.device.as_ref() == Some(want),
                    _ => false,
                })
                .map(|node| node.id.clone())
        });
        let offset = self.merge_offset();

        let base = at.unwrap_or(self.graph.nodes.len());
        let mut mapped: Vec<(String, String)> = Vec::with_capacity(patch.nodes.len());
        let mut added = 0;
        for node in &patch.nodes {
            let is_device = matches!(node.body, NodeBody::Device(_));
            if is_device && let Some(reuse) = &existing_device {
                mapped.push((node.id.clone(), reuse.clone()));
                continue;
            }
            let id = format!("{prefix}{}", node.id);
            mapped.push((node.id.clone(), id.clone()));
            if self.graph.node(&id).is_some() {
                continue;
            }
            let body = match (&node.body, device) {
                (NodeBody::Device(d), Some(want)) if d.device.is_none() => {
                    NodeBody::Device(crate::patch::DeviceNode {
                        device: Some(want.clone()),
                        ..d.clone()
                    })
                }
                (body, _) => body.clone(),
            };
            let placed = PatchNode {
                id,
                body,
                position: Position {
                    x: node.position.x,
                    y: node.position.y + offset,
                },
                size: node.size,
                label: node.label.clone(),
            };
            self.graph
                .nodes
                .insert((base + added).min(self.graph.nodes.len()), placed);
            added += 1;
        }

        let remap = |id: &str| -> Option<String> {
            mapped
                .iter()
                .find(|(from, _)| from == id)
                .map(|(_, to)| to.clone())
        };
        for edge in &patch.edges {
            let (Some(from), Some(to)) = (remap(&edge.from.node), remap(&edge.to.node)) else {
                continue;
            };
            let mapped_edge = crate::patch::PatchEdge {
                from: crate::patch::PortRef {
                    node: from,
                    port: edge.from.port.clone(),
                },
                to: crate::patch::PortRef {
                    node: to,
                    port: edge.to.port.clone(),
                },
            };
            if !self.graph.edges.contains(&mapped_edge) {
                self.graph.edges.push(mapped_edge);
            }
        }
    }

    fn remove_prefixed(&mut self, prefix: &str) -> Option<usize> {
        let shared: Vec<String> = self
            .graph
            .nodes
            .iter()
            .filter(|node| node.id.starts_with(prefix) && matches!(node.body, NodeBody::Device(_)))
            .filter(|node| {
                self.graph.edges.iter().any(|edge| {
                    (edge.from.node == node.id && !edge.to.node.starts_with(prefix))
                        || (edge.to.node == node.id && !edge.from.node.starts_with(prefix))
                })
            })
            .map(|node| node.id.clone())
            .collect();
        let dropped = |id: &str| id.starts_with(prefix) && !shared.iter().any(|kept| kept == id);
        let at = self.graph.nodes.iter().position(|node| dropped(&node.id));
        self.graph.nodes.retain(|node| !dropped(&node.id));
        self.graph
            .edges
            .retain(|edge| !dropped(&edge.from.node) && !dropped(&edge.to.node));
        self.rack.slots.retain(|slot| !dropped(&slot.node));
        at
    }

    fn merge_offset(&self) -> f32 {
        self.graph
            .nodes
            .iter()
            .map(|node| node.position.y + node.size.map_or(NATURAL_NODE_H, |s| s.h))
            .fold(f32::NEG_INFINITY, f32::max)
            .max(0.0)
            + MERGE_GAP
    }
}

struct Kept {
    prefix: String,
    locked: Vec<String>,
    wires: Vec<crate::patch::PatchEdge>,
}

impl Kept {
    fn of(graph: &PatchGraph, prefix: &str) -> Self {
        let ours = |id: &str| id.starts_with(prefix);
        Self {
            prefix: prefix.to_owned(),
            locked: graph
                .nodes
                .iter()
                .filter(|node| ours(&node.id))
                .filter(|node| matches!(&node.body, NodeBody::Channel(channel) if channel.tuning_locked))
                .map(|node| node.id.clone())
                .collect(),
            wires: graph
                .edges
                .iter()
                .filter(|edge| ours(&edge.from.node) != ours(&edge.to.node))
                .cloned()
                .collect(),
        }
    }

    fn restore(self, graph: &mut PatchGraph) {
        for node in &mut graph.nodes {
            if let NodeBody::Channel(channel) = &mut node.body
                && self.locked.contains(&node.id)
            {
                channel.tuning_locked = true;
            }
        }
        for wire in self.wires {
            let ends = graph.node(&wire.from.node).is_some() && graph.node(&wire.to.node).is_some();
            let taken = wire.to.node.starts_with(&self.prefix)
                && !takes_many(graph, &wire.to)
                && graph.edges.iter().any(|edge| edge.to == wire.to);
            if ends && !taken && !graph.edges.contains(&wire) {
                graph.edges.push(wire);
            }
        }
    }
}

/// Whether the operator's wire fits beside the template's on `input`. An input that takes lanes
/// does not count, or a template applied on another radio would keep its old one.
fn takes_many(graph: &PatchGraph, input: &crate::patch::PortRef) -> bool {
    graph.node(&input.node).is_some_and(|node| {
        node.body.ports(None).iter().any(|port| {
            port.direction == PortDirection::In
                && port.name == input.port
                && port.multi == Multi::Many
        })
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WorkspaceInfo {
    pub id: i64,
    pub name: String,
    pub created_at: String,
    pub updated_at: String,
    pub revision: u64,
    pub nodes: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WorkspacesResponse {
    pub workspaces: Vec<WorkspaceInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<i64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WorkspaceHistory {
    pub can_undo: bool,
    pub can_redo: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DroppedNode {
    pub id: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct NoticeWire {
    pub from: crate::patch::PortRef,
    pub to: crate::patch::PortRef,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum WorkspaceNoticeKind {
    DroppedNodes {
        nodes: Vec<DroppedNode>,
    },
    ClearedGps {
        nodes: Vec<String>,
    },
    ClearedDevices {
        nodes: Vec<String>,
    },
    ClearedAccounts {
        nodes: Vec<String>,
    },
    DroppedFilterKinds {
        node: String,
        kinds: Vec<String>,
    },
    DroppedWires {
        wires: Vec<NoticeWire>,
    },
    AddedWires {
        wires: Vec<NoticeWire>,
    },
    AddedNodes {
        nodes: Vec<DroppedNode>,
    },
    /// Stored choices of `node` its form no longer offers, moved onto ones it does.
    MovedChoices {
        node: String,
        fields: Vec<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WorkspaceNotice {
    pub id: i64,
    pub at: String,
    #[serde(flatten)]
    pub notice: WorkspaceNoticeKind,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct WorkspaceDetail {
    #[serde(flatten)]
    pub info: WorkspaceInfo,
    pub snapshot: WorkspaceSnapshot,
    #[serde(default)]
    pub history: WorkspaceHistory,
    #[serde(default = "WorkspaceState::new")]
    pub state: WorkspaceState,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<WorkspaceNotice>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct WorkspaceExport {
    pub version: u32,
    pub name: String,
    pub snapshot: WorkspaceSnapshot,
    #[serde(default = "WorkspaceState::new")]
    pub state: WorkspaceState,
}

impl WorkspaceExport {
    #[must_use]
    pub fn new(name: String, snapshot: WorkspaceSnapshot, state: WorkspaceState) -> Self {
        Self {
            version: WORKSPACE_EXPORT_VERSION,
            name,
            snapshot,
            state,
        }
    }

    pub fn validate(&self) -> Result<(), WorkspaceError> {
        self.check_envelope()?;
        self.snapshot.validate()
    }

    pub fn validate_against(&self, channels: &[ChannelDescriptor]) -> Result<(), WorkspaceError> {
        self.check_envelope()?;
        self.snapshot.validate_against(channels)
    }

    fn check_envelope(&self) -> Result<(), WorkspaceError> {
        if self.version != WORKSPACE_EXPORT_VERSION {
            return Err(WorkspaceError::ExportVersion(self.version));
        }
        if self.state.version != WORKSPACE_STATE_VERSION {
            return Err(WorkspaceError::StateVersion(self.state.version));
        }
        if self.name.trim().is_empty() || self.name.chars().count() > MAX_NAME_LEN {
            return Err(WorkspaceError::Name);
        }
        self.state.validate().map_err(WorkspaceError::State)
    }

    pub fn forget_absent_nodes(&mut self) {
        let graph = &self.snapshot.graph;
        self.state
            .retain_nodes(|node| graph.nodes.iter().any(|drawn| drawn.id == node));
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct CreateWorkspaceRequest {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<WorkspaceSnapshot>,
}

const fn default_test_scale() -> f32 {
    1.0
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct CreateTestWorkspacesRequest {
    #[serde(default = "default_test_scale")]
    pub scale: f32,
}

impl Default for CreateTestWorkspacesRequest {
    fn default() -> Self {
        Self {
            scale: default_test_scale(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct UpdateWorkspaceRequest {
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<WorkspaceSnapshot>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PatchBinding {
    pub node: String,
    pub device_set: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PlacementCoverage {
    pub heard: u32,
    pub upper_bound: u32,
}

impl PlacementCoverage {
    #[must_use]
    pub fn optimal(&self) -> bool {
        self.heard == self.upper_bound
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PatchApplyReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<PlacementCoverage>,
    pub bound: Vec<PatchBinding>,
    pub opened: u32,
    pub created: u32,
    #[serde(default)]
    pub closed: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub absent: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refused: Vec<PatchRefusal>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PatchRefusal {
    pub node: String,
    pub reason: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        device::DeviceBackend,
        patch::{
            ChannelNode, DeviceNode, IQ_PORT, NodeKind, PatchEdge, PortRef, RackCell, RackSlot,
            port_stream, resolve,
        },
    };

    fn channels_on(graph: &PatchGraph, device: &str) -> Vec<(String, u32)> {
        let patch = resolve::compile(graph, &resolve::ResolveCtx::default()).expect("compiles");
        patch
            .nodes_of(NodeKind::Channel)
            .flat_map(|node| {
                patch
                    .feeds(&node.id, IQ_PORT)
                    .iter()
                    .filter(|feed| feed.source == device)
                    .filter_map(|feed| Some((node.id.clone(), port_stream(IQ_PORT, &feed.port)?)))
            })
            .collect()
    }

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

    fn rtlsdr() -> DeviceRef {
        DeviceRef {
            backend: DeviceBackend::RTLSDR,
            serial: Some("00000001".to_owned()),
            key: None,
        }
    }

    fn template() -> PatchGraph {
        PatchGraph {
            nodes: vec![
                node("dev", NodeBody::Device(DeviceNode::default())),
                node(
                    "ch",
                    NodeBody::Channel(ChannelNode {
                        channel_type: "am".to_owned(),
                        tuning_locked: false,
                        audio: Default::default(),
                    }),
                ),
                node("spk", NodeBody::Speaker(crate::SpeakerNode::default())),
            ],
            edges: vec![
                wire(("dev", "iq"), ("ch", "iq")),
                wire(("ch", "audio"), ("spk", "audio")),
            ],
        }
    }

    #[test]
    fn starter_validates_and_is_a_receiver_with_a_scope() {
        let snap = WorkspaceSnapshot::starter();
        snap.validate().expect("the default is valid");
        assert_eq!(snap.version, WORKSPACE_SNAPSHOT_VERSION);
        assert_eq!(snap.graph.nodes.len(), 3);
        assert!(snap.rack.slots.is_empty());
        assert_eq!(snap.graph.device_nodes().count(), 1);
        let patch =
            resolve::compile(&snap.graph, &resolve::ResolveCtx::default()).expect("compiles");
        let reached: Vec<&str> = patch
            .reaches("device", IQ_PORT)
            .iter()
            .map(|reach| reach.sink.as_str())
            .collect();
        assert_eq!(reached, vec!["scope"]);
    }

    #[test]
    fn snapshot_roundtrips_through_json_and_omits_an_empty_rack_body() {
        let snap = WorkspaceSnapshot::starter();
        let json = serde_json::to_value(&snap).unwrap();
        assert_eq!(json["version"], WORKSPACE_SNAPSHOT_VERSION);
        assert_eq!(json["graph"]["nodes"][0]["kind"], "device");
        assert!(
            json["graph"]["nodes"][0]["data"].get("device").is_none(),
            "an unbound device names no radio"
        );
        assert_eq!(json["rack"]["slots"].as_array().map(Vec::len), Some(0));
        let back: WorkspaceSnapshot = serde_json::from_value(json).unwrap();
        assert_eq!(back, snap);

        let bare: WorkspaceSnapshot =
            serde_json::from_str(r#"{"version":4,"graph":{"nodes":[]}}"#).unwrap();
        assert!(bare.rack.slots.is_empty());
        assert!(bare.graph.edges.is_empty());
        assert_eq!(bare.settings.band_region, None);
        assert!(bare.settings.band_ruler);
    }

    #[test]
    fn validate_bounds_the_band_region_id() {
        let mut snap = WorkspaceSnapshot::starter();
        snap.settings.band_region = Some("itu1".to_owned());
        snap.validate().expect("a region id the server hands out");

        snap.settings.band_region = Some(String::new());
        assert_eq!(snap.validate(), Err(WorkspaceError::Region));

        snap.settings.band_region = Some("x".repeat(MAX_REGION_ID_LEN + 1));
        assert_eq!(snap.validate(), Err(WorkspaceError::Region));
    }

    #[test]
    fn validate_refuses_a_version_this_build_did_not_write() {
        let mut snap = WorkspaceSnapshot::starter();
        snap.version = 2;
        assert_eq!(snap.validate(), Err(WorkspaceError::Version(2)));
    }

    #[test]
    fn validate_refuses_a_version_3_snapshot() {
        let mut snap = WorkspaceSnapshot::starter();
        snap.version = 3;
        assert_eq!(snap.validate(), Err(WorkspaceError::Version(3)));
    }

    #[test]
    fn a_notice_carries_its_kind_and_data_beside_its_id() {
        let notice = WorkspaceNotice {
            id: 7,
            at: "2026-09-28T12:00:00Z".to_owned(),
            notice: WorkspaceNoticeKind::DroppedNodes {
                nodes: vec![
                    DroppedNode {
                        id: "df1".to_owned(),
                        kind: "df".to_owned(),
                        label: Some("Roof".to_owned()),
                    },
                    DroppedNode {
                        id: "arr".to_owned(),
                        kind: "array".to_owned(),
                        label: None,
                    },
                ],
            },
        };
        let json = serde_json::to_value(&notice).unwrap();
        assert_eq!(json["id"], 7);
        assert_eq!(json["at"], "2026-09-28T12:00:00Z");
        assert_eq!(json["kind"], "dropped_nodes");
        assert_eq!(json["data"]["nodes"][0]["label"], "Roof");
        assert!(json["data"]["nodes"][1].get("label").is_none());
        let back: WorkspaceNotice = serde_json::from_value(json).unwrap();
        assert_eq!(back, notice);

        let cleared: WorkspaceNotice = serde_json::from_str(
            r#"{"id":8,"at":"t","kind":"cleared_gps","data":{"nodes":["gps1"]}}"#,
        )
        .unwrap();
        assert_eq!(
            cleared.notice,
            WorkspaceNoticeKind::ClearedGps {
                nodes: vec!["gps1".to_owned()]
            }
        );

        let moved = WorkspaceNoticeKind::MovedChoices {
            node: "ch".to_owned(),
            fields: vec!["BW".to_owned()],
        };
        assert_eq!(
            serde_json::to_value(&moved).unwrap(),
            serde_json::json!({"kind": "moved_choices", "data": {"node": "ch", "fields": ["BW"]}})
        );
    }

    #[test]
    fn a_detail_without_notices_leaves_them_out() {
        let detail = WorkspaceDetail {
            info: WorkspaceInfo {
                id: 1,
                name: "Desk".to_owned(),
                created_at: "t".to_owned(),
                updated_at: "t".to_owned(),
                revision: 1,
                nodes: 3,
            },
            snapshot: WorkspaceSnapshot::starter(),
            history: WorkspaceHistory::default(),
            state: WorkspaceState::new(),
            notices: Vec::new(),
        };
        let json = serde_json::to_value(&detail).unwrap();
        assert!(json.get("notices").is_none());
        let back: WorkspaceDetail = serde_json::from_value(json).unwrap();
        assert_eq!(back, detail);
    }

    #[test]
    fn validate_surfaces_the_graph_and_rack_reasons() {
        let mut broken = WorkspaceSnapshot::starter();
        broken
            .graph
            .edges
            .push(wire(("device", "iq"), ("ghost", "iq")));
        assert_eq!(
            broken.validate(),
            Err(WorkspaceError::Patch(PatchError::UnknownNode(
                "ghost".to_owned()
            )))
        );

        let mut pinned_ghost = WorkspaceSnapshot::starter();
        pinned_ghost.rack.slots.push(RackSlot {
            node: "ghost".to_owned(),
            cell: RackCell {
                x: 0,
                y: 0,
                w: 2,
                h: 2,
            },
        });
        assert!(matches!(
            pinned_ghost.validate(),
            Err(WorkspaceError::Patch(PatchError::UnknownNode(_)))
        ));
    }

    #[test]
    fn dropping_dangling_parts_leaves_a_valid_snapshot() {
        let mut snapshot = WorkspaceSnapshot::starter();
        let kept = snapshot.graph.edges[0].clone();
        snapshot.graph.edges.push(kept.clone());
        snapshot
            .graph
            .edges
            .push(wire(("device", "iq"), ("ghost", "iq")));
        let cell = RackCell {
            x: 0,
            y: 0,
            w: 2,
            h: 2,
        };
        for node in ["ghost", "scope", "speaker"] {
            snapshot.rack.slots.push(RackSlot {
                node: node.to_owned(),
                cell,
            });
        }
        snapshot.drop_dangling();
        assert_eq!(snapshot.validate(), Ok(()));
        assert_eq!(
            snapshot
                .graph
                .edges
                .iter()
                .filter(|edge| **edge == kept)
                .count(),
            1
        );
        assert_eq!(
            snapshot.rack.slots.len(),
            1,
            "overlapping pins keep the first"
        );
        assert_eq!(snapshot.rack.slots[0].node, "scope");
    }

    #[test]
    fn merging_a_template_namespaces_it_binds_the_radio_and_lands_below() {
        let mut snap = WorkspaceSnapshot::starter();
        snap.merge_patch(&template(), "template:airband:", Some(&rtlsdr()));
        snap.validate().expect("still valid after a merge");

        let ids: Vec<&str> = snap.graph.nodes.iter().map(|n| n.id.as_str()).collect();
        assert!(ids.contains(&"template:airband:ch"));
        assert!(ids.contains(&"template:airband:dev"));
        let merged = snap.graph.node("template:airband:dev").unwrap();
        assert_eq!(
            merged.body,
            NodeBody::Device(DeviceNode {
                device: Some(rtlsdr()),
                locked_streams: Vec::new(),
                split_tuning: false,
                stopped: false,
                radio_use: crate::RadioUse::Receive,
                waiting: false,
            })
        );
        assert!(
            merged.position.y >= MERGE_GAP,
            "a merged patch lands under the workspace, not on it"
        );
        assert_eq!(
            channels_on(&snap.graph, "template:airband:dev"),
            vec![("template:airband:ch".to_owned(), 0)]
        );
    }

    #[test]
    fn binding_a_radio_into_a_template_keeps_the_node_s_frequency_lock() {
        let mut locked = template();
        locked.nodes[0].body = NodeBody::Device(DeviceNode {
            device: None,
            locked_streams: vec![0],
            split_tuning: false,
            stopped: false,
            radio_use: crate::RadioUse::Receive,
            waiting: false,
        });
        let mut snap = WorkspaceSnapshot::starter();
        snap.merge_patch(&locked, "held:", Some(&rtlsdr()));
        assert_eq!(
            snap.graph.node("held:dev").unwrap().body,
            NodeBody::Device(DeviceNode {
                device: Some(rtlsdr()),
                locked_streams: vec![0],
                split_tuning: false,
                stopped: false,
                radio_use: crate::RadioUse::Receive,
                waiting: false,
            })
        );
    }

    #[test]
    fn re_applying_a_template_keeps_a_decoder_s_lock_and_outside_wires() {
        let mut snap = WorkspaceSnapshot::starter();
        snap.merge_patch(&template(), "template:airband:", Some(&rtlsdr()));
        snap.graph.nodes.push(PatchNode {
            id: "scan".to_owned(),
            body: NodeBody::Scanner(crate::patch::ScannerNode::default()),
            position: Position { x: 0.0, y: 0.0 },
            size: None,
            label: None,
        });
        let control = wire(("scan", "control"), ("template:airband:ch", "control"));
        snap.graph.edges.push(control.clone());
        if let Some(NodeBody::Channel(channel)) = snap
            .graph
            .nodes
            .iter_mut()
            .find(|node| node.id == "template:airband:ch")
            .map(|node| &mut node.body)
        {
            channel.tuning_locked = true;
        }

        snap.merge_patch(&template(), "template:airband:", Some(&rtlsdr()));
        assert!(snap.graph.edges.contains(&control));
        assert!(matches!(
            snap.graph.node("template:airband:ch").map(|node| &node.body),
            Some(NodeBody::Channel(channel)) if channel.tuning_locked
        ));
    }

    #[test]
    fn re_applying_a_template_keeps_an_outside_decoder_in_its_speaker() {
        let mut snap = WorkspaceSnapshot::starter();
        snap.merge_patch(&template(), "template:airband:", Some(&rtlsdr()));
        snap.graph.nodes.push(PatchNode {
            id: "mine".to_owned(),
            ..template().nodes[1].clone()
        });
        let heard = wire(("mine", "audio"), ("template:airband:spk", "audio"));
        snap.graph.edges.push(heard.clone());

        snap.merge_patch(&template(), "template:airband:", Some(&rtlsdr()));
        snap.validate().expect("valid after the re-apply");
        assert!(snap.graph.edges.contains(&heard));
        assert!(snap.graph.edges.contains(&wire(
            ("template:airband:ch", "audio"),
            ("template:airband:spk", "audio")
        )));
    }

    #[test]
    fn re_applying_a_template_on_another_radio_leaves_the_first() {
        let mut snap = WorkspaceSnapshot::starter();
        let NodeBody::Device(device) = &mut snap.graph.nodes[0].body else {
            unreachable!("the default workspace opens with a device node")
        };
        device.device = Some(rtlsdr());
        snap.merge_patch(&template(), "template:airband:", Some(&rtlsdr()));
        let other = DeviceRef {
            serial: Some("00000002".to_owned()),
            ..rtlsdr()
        };
        snap.merge_patch(&template(), "template:airband:", Some(&other));
        assert!(channels_on(&snap.graph, "device").is_empty());
        assert_eq!(channels_on(&snap.graph, "template:airband:dev").len(), 1);
    }

    #[test]
    fn re_applying_a_template_keeps_a_receiver_another_template_is_using() {
        let mut snap = WorkspaceSnapshot::starter();
        snap.merge_patch(&template(), "template:airband:", Some(&rtlsdr()));
        snap.merge_patch(&template(), "template:marine:", Some(&rtlsdr()));
        assert!(snap.graph.node("template:marine:dev").is_none());
        assert_eq!(
            channels_on(&snap.graph, "template:airband:dev")
                .into_iter()
                .map(|(id, _)| id)
                .collect::<Vec<_>>(),
            vec!["template:airband:ch", "template:marine:ch"]
        );

        snap.merge_patch(&template(), "template:airband:", Some(&rtlsdr()));
        snap.validate().expect("valid after the re-apply");
        assert!(
            snap.graph.node("template:airband:dev").is_some(),
            "the shared device survives its own template's re-apply"
        );
        assert_eq!(
            channels_on(&snap.graph, "template:airband:dev")
                .into_iter()
                .map(|(id, _)| id)
                .collect::<Vec<_>>(),
            vec!["template:airband:ch", "template:marine:ch"],
            "the other template's channel keeps its radio"
        );
    }

    #[test]
    fn re_applying_keeps_one_copy_of_a_device_node_the_user_wired() {
        let mut snap = WorkspaceSnapshot::starter();
        snap.merge_patch(&template(), "template:airband:", None);
        snap.graph.edges.retain(|edge| edge.to.node != "scope");
        snap.graph
            .edges
            .push(wire(("template:airband:dev", "iq"), ("scope", "iq")));
        snap.merge_patch(&template(), "template:airband:", None);
        snap.validate().expect("valid after the re-apply");
        assert_eq!(
            snap.graph
                .nodes
                .iter()
                .filter(|node| node.id == "template:airband:dev")
                .count(),
            1
        );
    }

    #[test]
    fn merge_offset_clears_a_node_that_has_never_been_resized() {
        let mut snap = WorkspaceSnapshot::starter();
        let lowest = snap
            .graph
            .nodes
            .iter()
            .map(|node| node.position.y)
            .fold(f32::NEG_INFINITY, f32::max);
        snap.merge_patch(&template(), "template:airband:", None);
        let merged = snap
            .graph
            .nodes
            .iter()
            .filter(|node| node.id.starts_with("template:"))
            .map(|node| node.position.y)
            .fold(f32::INFINITY, f32::min);
        assert!(
            merged >= lowest + NATURAL_NODE_H,
            "merged at {merged}, which overlaps a face at {lowest}"
        );
    }

    #[test]
    fn re_applying_a_template_replaces_its_own_block() {
        let mut snap = WorkspaceSnapshot::starter();
        snap.merge_patch(&template(), "template:airband:", Some(&rtlsdr()));
        let after_first = snap.graph.nodes.len();
        let edges_first = snap.graph.edges.len();
        snap.merge_patch(&template(), "template:airband:", Some(&rtlsdr()));
        assert_eq!(snap.graph.nodes.len(), after_first, "re-apply must replace");
        assert_eq!(snap.graph.edges.len(), edges_first);
        snap.validate().expect("valid after a re-apply");
    }

    #[test]
    fn merging_reuses_a_device_node_that_already_names_the_radio() {
        let mut snap = WorkspaceSnapshot::starter();
        let NodeBody::Device(device) = &mut snap.graph.nodes[0].body else {
            unreachable!("the default workspace opens with a device node")
        };
        device.device = Some(rtlsdr());

        snap.merge_patch(&template(), "template:airband:", Some(&rtlsdr()));
        snap.validate().expect("valid");
        assert_eq!(snap.graph.device_nodes().count(), 1, "one radio, one node");
        assert!(snap.graph.node("template:airband:dev").is_none());
        assert_eq!(
            channels_on(&snap.graph, "device")
                .into_iter()
                .map(|(id, _)| id)
                .collect::<Vec<_>>(),
            vec!["template:airband:ch"]
        );
    }

    fn saved_state() -> WorkspaceState {
        let mut state = WorkspaceState::new();
        state.merge(vec![crate::WorkspaceDevice {
            node: "device".to_owned(),
            settings: crate::DeviceSettings {
                center_hz: Some(145_500_000.0),
                ..crate::DeviceSettings::default()
            },
        }]);
        state
    }

    #[test]
    fn an_export_carries_the_name_the_layout_and_the_tuning() {
        let export = WorkspaceExport::new(
            "Airband".to_owned(),
            WorkspaceSnapshot::starter(),
            saved_state(),
        );
        export.validate().expect("a freshly written export");

        let json = serde_json::to_value(&export).unwrap();
        assert_eq!(json["version"], WORKSPACE_EXPORT_VERSION);
        assert_eq!(json["name"], "Airband");
        assert_eq!(json["snapshot"]["version"], WORKSPACE_SNAPSHOT_VERSION);
        assert_eq!(json["state"]["devices"][0]["node"], "device");

        let back: WorkspaceExport = serde_json::from_value(json).unwrap();
        assert_eq!(back, export);
    }

    #[test]
    fn an_export_without_tuning_reads_as_an_empty_state() {
        let json = format!(
            r#"{{"version":{WORKSPACE_EXPORT_VERSION},"name":"Bare","snapshot":{}}}"#,
            serde_json::to_string(&WorkspaceSnapshot::starter()).unwrap()
        );
        let export: WorkspaceExport = serde_json::from_str(&json).unwrap();
        export
            .validate()
            .expect("a hand-trimmed export still imports");
        assert_eq!(export.state.version, WORKSPACE_STATE_VERSION);
        assert!(export.state.devices.is_empty());
    }

    #[test]
    fn validate_refuses_an_export_this_build_cannot_read() {
        let mut export = WorkspaceExport::new(
            "Airband".to_owned(),
            WorkspaceSnapshot::starter(),
            WorkspaceState::new(),
        );
        export.version = WORKSPACE_EXPORT_VERSION + 1;
        assert_eq!(
            export.validate(),
            Err(WorkspaceError::ExportVersion(WORKSPACE_EXPORT_VERSION + 1))
        );

        export.version = WORKSPACE_EXPORT_VERSION;
        export.state.version = WORKSPACE_STATE_VERSION + 1;
        assert_eq!(
            export.validate(),
            Err(WorkspaceError::StateVersion(WORKSPACE_STATE_VERSION + 1)),
            "tuning this build cannot read is refused, not silently dropped"
        );
    }

    #[test]
    fn validate_refuses_an_export_without_a_usable_name_or_layout() {
        let mut export = WorkspaceExport::new(
            "   ".to_owned(),
            WorkspaceSnapshot::starter(),
            WorkspaceState::new(),
        );
        assert_eq!(export.validate(), Err(WorkspaceError::Name));

        export.name = "x".repeat(MAX_NAME_LEN + 1);
        assert_eq!(export.validate(), Err(WorkspaceError::Name));

        export.name = "Airband".to_owned();
        export
            .snapshot
            .graph
            .edges
            .push(wire(("device", "iq"), ("ghost", "iq")));
        assert_eq!(
            export.validate(),
            Err(WorkspaceError::Patch(PatchError::UnknownNode(
                "ghost".to_owned()
            )))
        );
    }

    #[test]
    fn validate_refuses_an_export_whose_tuning_a_patch_would_refuse() {
        let mut export = WorkspaceExport::new(
            "Airband".to_owned(),
            WorkspaceSnapshot::starter(),
            saved_state(),
        );
        export.state.trunks.push(crate::WorkspaceTrunk {
            node: "device".to_owned(),
            color_code: None,
            channels: vec![crate::patch::TrunkChannelEntry { lcn: 1, freq_hz: 0 }],
        });
        assert!(matches!(export.validate(), Err(WorkspaceError::State(_))));
        assert!(matches!(
            export.validate_against(&[]),
            Err(WorkspaceError::State(_))
        ));
    }

    #[test]
    fn an_export_drops_tuning_for_a_node_its_layout_never_draws() {
        let mut export = WorkspaceExport::new(
            "Airband".to_owned(),
            WorkspaceSnapshot::starter(),
            saved_state(),
        );
        export.state.merge(vec![crate::WorkspaceDevice {
            node: "gone".to_owned(),
            settings: crate::DeviceSettings::default(),
        }]);

        export.forget_absent_nodes();

        assert_eq!(export.state.devices.len(), 1);
        assert_eq!(export.state.devices[0].node, "device");
    }

    #[test]
    fn apply_report_omits_the_quiet_fields() {
        let json = serde_json::to_value(PatchApplyReport {
            bound: vec![PatchBinding {
                node: "device".to_owned(),
                device_set: 1,
            }],
            opened: 1,
            created: 2,
            ..PatchApplyReport::default()
        })
        .unwrap();
        assert_eq!(json["bound"][0]["device_set"], 1);
        assert_eq!(json["opened"], 1);
        assert!(json.get("absent").is_none());
        assert!(json.get("refused").is_none());
    }

    #[test]
    fn allocation_coverage_distinguishes_a_proof_from_a_partial_search() {
        let report = PatchApplyReport {
            placement: Some(PlacementCoverage {
                heard: 30,
                upper_bound: 32,
            }),
            ..Default::default()
        };
        let json = serde_json::to_string(&report).unwrap();
        let restored: PatchApplyReport = serde_json::from_str(&json).unwrap();
        let coverage = restored.placement.unwrap();
        assert_eq!(coverage.heard, 30);
        assert!(!coverage.optimal());
        assert!(
            PlacementCoverage {
                heard: 30,
                upper_bound: 30
            }
            .optimal()
        );
        let old: PatchApplyReport =
            serde_json::from_str(r#"{"bound":[],"opened":0,"created":0}"#).unwrap();
        assert!(old.placement.is_none());
    }
}
