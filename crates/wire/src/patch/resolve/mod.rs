use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{
    CONTROL_PORT, NodeBody, NodeKind, PatchEdge, PatchError, PatchGraph, PatchNode, PortDirection,
    PortRef, PortSpec, Role,
};
use crate::{
    audio::AudioRoute,
    channel::ChannelDescriptor,
    control::ControlVerb,
    decode::{EventKind, KindSet},
    device::{Capabilities, Coherence},
    patch::{Keeps, Payload},
    state::StateSnapshot,
};

mod bind;
mod checks;
mod feeds;
mod offer;
mod paths;
mod ports;
mod wiring;

pub use bind::{bind, bound_devices};
pub use wiring::{WireVerdict, WiringRequest, wire_refusal, wiring};

#[derive(Clone, Copy, Debug, Default)]
pub struct ResolveCtx<'a> {
    pub descriptors: Option<&'a [ChannelDescriptor]>,
    pub live: Option<&'a StateSnapshot>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ResolvedPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<i64>,
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub epoch: u64,
    pub nodes: Vec<ResolvedNode>,
    pub edges: Vec<ResolvedEdge>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ResolvedNode {
    pub id: String,
    pub kind: NodeKind,
    pub label: String,
    pub ports: Vec<ResolvedPort>,
    pub runs: Runs,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub array_offer: Option<ArrayOffer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<Held>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "by", rename_all = "snake_case")]
pub enum Held {
    Hand,
    Wire { node: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "offer", rename_all = "snake_case")]
pub enum ArrayOffer {
    Ready { wires: Vec<LaneWire> },
    Refused { reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LaneWire {
    pub from: String,
    pub to: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ResolvedPort {
    #[serde(flatten)]
    pub spec: PortSpec,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub feeds: Vec<Feed>,
    #[serde(default, skip_serializing_if = "no_kinds")]
    pub ignored: KindSet,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reaches: Vec<Reach>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept: Vec<Keeps>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Feed {
    pub source: String,
    pub port: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub via: Vec<String>,
    pub payload: Payload,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tap: Option<Tap>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drives: Option<ControlVerb>,
}

impl Feed {
    /// The audio this feed carries: each channel it taps through the source's audio chain, or
    /// the voice the source speaks. The one place a wire's audio is found.
    #[must_use]
    pub fn audio_routes(&self, graph: &PatchGraph) -> Vec<AudioRoute> {
        if self.payload.port_type() != super::PortType::Audio {
            return Vec::new();
        }
        match &self.tap {
            Some(Tap::Node { node }) => vec![AudioRoute::voice(node)],
            Some(tap) => tap
                .channels()
                .into_iter()
                .map(|addr| {
                    AudioRoute::channel(addr.device_set, addr.channel)
                        .through(graph.audio_fx(&self.source))
                })
                .collect(),
            None => Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
pub struct ChannelAddr {
    pub device_set: u32,
    pub channel: u32,
}

/// The stream a wire carries, as the resolver found it. Only the resolver makes one: every
/// variant is `non_exhaustive`, so no crate beside this one can name a stream no wire carries.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "tap", rename_all = "snake_case")]
pub enum Tap {
    #[non_exhaustive]
    Lane { device_set: u32, stream: u32 },
    #[non_exhaustive]
    Channel { device_set: u32, channel: u32 },
    #[non_exhaustive]
    Channels { channels: Vec<ChannelAddr> },
    /// A stream the source node makes itself, carried under its id: a voice, an encoder's
    /// baseband.
    #[non_exhaustive]
    Node { node: String },
}

#[cfg(any(test, feature = "testing"))]
impl Tap {
    #[must_use]
    pub const fn test_lane(device_set: u32, stream: u32) -> Self {
        Self::Lane { device_set, stream }
    }

    #[must_use]
    pub const fn test_channel(device_set: u32, channel: u32) -> Self {
        Self::Channel {
            device_set,
            channel,
        }
    }

    #[must_use]
    pub const fn test_channels(channels: Vec<ChannelAddr>) -> Self {
        Self::Channels { channels }
    }
}

impl Tap {
    #[must_use]
    pub fn lane(&self) -> Option<(u32, u32)> {
        match self {
            Self::Lane { device_set, stream } => Some((*device_set, *stream)),
            Self::Channel { .. } | Self::Channels { .. } | Self::Node { .. } => None,
        }
    }

    #[must_use]
    pub fn channels(&self) -> Vec<ChannelAddr> {
        match self {
            Self::Lane { .. } | Self::Node { .. } => Vec::new(),
            Self::Channel {
                device_set,
                channel,
            } => vec![ChannelAddr {
                device_set: *device_set,
                channel: *channel,
            }],
            Self::Channels { channels } => channels.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Reach {
    pub sink: String,
    pub port: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub via: Vec<String>,
    #[serde(default, skip_serializing_if = "no_kinds")]
    pub kinds: KindSet,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_runs: Option<Runs>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RefusedEdge {
    pub edge: PatchEdge,
    pub reason: String,
}

impl From<(PatchEdge, PatchError)> for RefusedEdge {
    fn from((edge, error): (PatchEdge, PatchError)) -> Self {
        Self {
            edge,
            reason: error.to_string(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum UnboundReason {
    NotWired,
    NoRadio,
    RadioAbsent,
    RadioClosed,
    NotPlaced,
    NotRunning,
    Stopped,
    Waiting,
    SendOnly,
}

impl UnboundReason {
    #[must_use]
    pub const fn text(self) -> &'static str {
        match self {
            Self::NotWired => "No radio wired",
            Self::NoRadio => "No radio named",
            Self::RadioAbsent => "Radio not connected",
            Self::RadioClosed => "Radio not open",
            Self::NotPlaced => "Not placed on its radio",
            Self::NotRunning => "Not running",
            Self::Stopped => "Radio stopped",
            Self::Waiting => "Waiting for its controller",
            Self::SendOnly => "Radio set to send only",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "runs", rename_all = "snake_case")]
pub enum Runs {
    Unbound {
        reason: UnboundReason,
    },
    Radio {
        device_set: u32,
    },
    Channel {
        device_set: u32,
        channel: u32,
        stream: u32,
    },
    Trunk {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        control: Option<ChannelAddr>,
        followers: Vec<ChannelAddr>,
    },
    Engine,
    Server,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ResolvedEdge {
    pub from: PortRef,
    pub to: PortRef,
    #[serde(default)]
    pub retunes_source: bool,
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, ToSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ProblemSource {
    Bind,
    Position,
    Monitor,
    Apply,
    Calls,
    Recorder,
    Encoder,
    Transmit,
    Speaker,
    VoiceChat,
    Sweep,
    ArrayRecorder,
    Placement,
    Triangulation,
    AudioFx,
    Survey,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct NodeProblem {
    pub node: String,
    pub source: ProblemSource,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ResolvedState {
    pub patch: ResolvedPatch,
    pub problems: Vec<NodeProblem>,
}

fn no_kinds(kinds: &KindSet) -> bool {
    kinds.is_empty()
}

pub fn compile(graph: &PatchGraph, ctx: &ResolveCtx<'_>) -> Result<ResolvedPatch, PatchError> {
    compile_beside(graph, ctx, &[])
}

/// `compile`, letting a channel of a type not loaded pass where a graph in `known` already
/// holds that node on that type: its plugin may load later. A wire on a processor not loaded
/// passes where a graph in `known` holds it, and anywhere when none is known.
pub(super) fn compile_beside(
    graph: &PatchGraph,
    ctx: &ResolveCtx<'_>,
    known: &[&PatchGraph],
) -> Result<ResolvedPatch, PatchError> {
    checks::structure(graph, ctx.descriptors, known)?;
    let (patch, refused) = draft(graph, ctx);
    let held = |edge: &PatchEdge| {
        known.is_empty() || known.iter().any(|before| before.edges.contains(edge))
    };
    let passes = |wire: &(PatchEdge, PatchError)| awaits_plugin(graph, wire) && held(&wire.0);
    match refused.into_iter().find(|wire| !passes(wire)) {
        Some((_, error)) => Err(error),
        None => Ok(patch),
    }
}

/// The wires to drop from `graph`. A wire on a port of a processor not loaded carries nothing
/// but is not among them: its plugin may load later.
#[must_use]
pub fn refused(graph: &PatchGraph, ctx: &ResolveCtx<'_>) -> Vec<RefusedEdge> {
    let (_, refused) = draft(graph, ctx);
    refused
        .into_iter()
        .filter(|wire| !awaits_plugin(graph, wire))
        .map(RefusedEdge::from)
        .collect()
}

fn awaits_plugin(graph: &PatchGraph, (edge, error): &(PatchEdge, PatchError)) -> bool {
    let (PatchError::UnknownPort(port) | PatchError::Direction(port)) = error else {
        return false;
    };
    let drawn = |end: &PortRef| graph.node(&end.node).is_some();
    drawn(&edge.from)
        && drawn(&edge.to)
        && graph
            .node(&port.node)
            .is_some_and(|node| node.body.awaits_processor())
}

#[must_use]
pub fn compile_draft(
    graph: &PatchGraph,
    ctx: &ResolveCtx<'_>,
) -> (ResolvedPatch, Vec<RefusedEdge>) {
    let (patch, refused) = draft(graph, ctx);
    (patch, refused.into_iter().map(RefusedEdge::from).collect())
}

fn draft(
    graph: &PatchGraph,
    ctx: &ResolveCtx<'_>,
) -> (ResolvedPatch, Vec<(PatchEdge, PatchError)>) {
    let mut net = Net::new(graph, ctx);
    let refused = checks::wire(&mut net);
    (assemble(&net), refused)
}

pub(super) struct Net<'a> {
    graph: &'a PatchGraph,
    /// Each node id to its first place in `graph.nodes`, so a lookup per wire stays constant.
    index: HashMap<&'a str, usize>,
    edges: Vec<&'a PatchEdge>,
    /// The kept wires by the node they land on, in the order they were kept.
    landing: HashMap<&'a str, Vec<&'a PatchEdge>>,
    /// The kept wires by the node they leave, in the order they were kept.
    leaving: HashMap<&'a str, Vec<&'a PatchEdge>>,
    ports: Vec<Vec<PortSpec>>,
    coherence: Vec<Option<Coherence>>,
}

impl<'a> Net<'a> {
    fn new(graph: &'a PatchGraph, ctx: &ResolveCtx<'_>) -> Self {
        let devices = ctx.live.map_or_default(|live| bound_devices(graph, live));
        let caps = |node: &PatchNode| -> Option<&Capabilities> {
            let (_, set) = devices.iter().find(|(id, _)| *id == node.id)?;
            ctx.live?
                .device_sets
                .iter()
                .find(|open| open.id == *set)
                .map(|open| &open.capabilities)
        };
        let mut index = HashMap::with_capacity(graph.nodes.len());
        for (at, node) in graph.nodes.iter().enumerate() {
            index.entry(node.id.as_str()).or_insert(at);
        }
        Self {
            graph,
            index,
            edges: Vec::with_capacity(graph.edges.len()),
            landing: HashMap::with_capacity(graph.nodes.len()),
            leaving: HashMap::with_capacity(graph.nodes.len()),
            ports: graph
                .nodes
                .iter()
                .map(|node| ports::concrete(graph, node, ctx.descriptors, caps(node)))
                .collect(),
            coherence: graph
                .nodes
                .iter()
                .map(|node| caps(node).map(|caps| caps.coherence))
                .collect(),
        }
    }

    fn index_of(&self, id: &str) -> Option<usize> {
        self.index.get(id).copied()
    }

    fn keep(&mut self, edge: &'a PatchEdge) {
        self.edges.push(edge);
        self.landing
            .entry(edge.to.node.as_str())
            .or_default()
            .push(edge);
        self.leaving
            .entry(edge.from.node.as_str())
            .or_default()
            .push(edge);
    }

    /// Takes back the wire `keep` added last.
    fn unkeep(&mut self) {
        let Some(edge) = self.edges.pop() else {
            return;
        };
        if let Some(landed) = self.landing.get_mut(edge.to.node.as_str()) {
            landed.pop();
        }
        if let Some(left) = self.leaving.get_mut(edge.from.node.as_str()) {
            left.pop();
        }
    }

    fn wires_into(&self, node: &str) -> &[&'a PatchEdge] {
        self.landing.get(node).map_or(&[], Vec::as_slice)
    }

    fn wires_from(&self, node: &str) -> &[&'a PatchEdge] {
        self.leaving.get(node).map_or(&[], Vec::as_slice)
    }

    fn node(&self, id: &str) -> Option<(&'a PatchNode, &[PortSpec])> {
        let index = self.index_of(id)?;
        Some((&self.graph.nodes[index], &self.ports[index]))
    }

    fn ports_of(&self, id: &str) -> &[PortSpec] {
        self.node(id).map_or(&[], |(_, ports)| ports)
    }

    fn spec(&self, reference: &PortRef, direction: PortDirection) -> Option<&PortSpec> {
        ports::find(self.ports_of(&reference.node), reference, direction).ok()
    }

    fn label(&self, id: &str) -> String {
        self.node(id).map_or_else(
            || id.to_owned(),
            |(node, _)| node.label.clone().unwrap_or_else(|| node.body.name()),
        )
    }
}

fn assemble(net: &Net<'_>) -> ResolvedPatch {
    let nodes = net
        .graph
        .nodes
        .iter()
        .zip(&net.ports)
        .map(|(node, specs)| {
            let ports: Vec<ResolvedPort> = specs
                .iter()
                .map(|spec| feeds::resolve_port(net, &node.id, spec.clone()))
                .collect();
            ResolvedNode {
                id: node.id.clone(),
                kind: node.body.kind(),
                label: net.label(&node.id),
                held: held(&node.body, &ports),
                ports,
                runs: initial_runs(&node.body),
                array_offer: None,
            }
        })
        .collect();
    ResolvedPatch {
        nodes,
        edges: net
            .edges
            .iter()
            .map(|edge| ResolvedEdge {
                from: edge.from.clone(),
                to: edge.to.clone(),
                retunes_source: false,
            })
            .collect(),
        ..ResolvedPatch::default()
    }
}

fn held(body: &NodeBody, ports: &[ResolvedPort]) -> Option<Held> {
    let NodeBody::Channel(channel) = body else {
        return None;
    };
    if channel.tuning_locked {
        return Some(Held::Hand);
    }
    ports
        .iter()
        .filter(|port| port.spec.direction == PortDirection::In && port.spec.name == CONTROL_PORT)
        .flat_map(|port| &port.feeds)
        .next()
        .map(|feed| Held::Wire {
            node: feed.source.clone(),
        })
}

fn initial_runs(body: &NodeBody) -> Runs {
    match body.role() {
        Role::OpensRadio => Runs::Unbound {
            reason: UnboundReason::NoRadio,
        },
        Role::Processor => Runs::Engine,
        Role::Pass(_) | Role::Plain => match body {
            NodeBody::Array(_) => Runs::Engine,
            NodeBody::Channel(_) | NodeBody::Trunk(_) => Runs::Unbound {
                reason: UnboundReason::NotWired,
            },
            _ => Runs::Server,
        },
    }
}

impl ResolvedPatch {
    #[must_use]
    pub fn node(&self, id: &str) -> Option<&ResolvedNode> {
        self.nodes.iter().find(|node| node.id == id)
    }

    pub fn nodes_of(&self, kind: NodeKind) -> impl Iterator<Item = &ResolvedNode> {
        self.nodes.iter().filter(move |node| node.kind == kind)
    }

    #[must_use]
    pub fn feeds(&self, node: &str, port: &str) -> &[Feed] {
        self.node(node)
            .and_then(|found| found.input(port))
            .map_or(&[], |found| found.feeds.as_slice())
    }

    #[must_use]
    pub fn reaches(&self, node: &str, port: &str) -> &[Reach] {
        self.node(node)
            .and_then(|found| found.output(port))
            .map_or(&[], |found| found.reaches.as_slice())
    }

    #[must_use]
    pub fn keeps(&self, node: &str, port: &str, keeps: Keeps) -> bool {
        self.node(node)
            .and_then(|found| found.output(port))
            .is_some_and(|found| found.kept.contains(&keeps))
    }

    #[must_use]
    pub fn takes_kept(&self, node: &str, port: &str, keeps: Keeps) -> bool {
        self.node(node)
            .and_then(|found| found.input(port))
            .is_some_and(|found| found.spec.keeps.contains(&keeps))
    }

    #[must_use]
    pub fn delivers(&self, node: &str, port: &str, kind: &EventKind) -> bool {
        self.reaches(node, port)
            .iter()
            .any(|reach| reach.kinds.contains(kind))
    }

    #[must_use]
    pub fn retunes_source(&self, node: &str, port: &str) -> bool {
        self.edges
            .iter()
            .any(|edge| edge.to.node == node && edge.to.port == port && edge.retunes_source)
    }

    #[must_use]
    pub fn first_feed(&self, node: &str, port: &str) -> Option<&Feed> {
        self.feeds(node, port).first()
    }

    #[must_use]
    pub fn runs(&self, node: &str) -> Option<&Runs> {
        self.node(node).map(|found| &found.runs)
    }

    #[must_use]
    pub fn device_set(&self, node: &str) -> Option<u32> {
        match self.runs(node)? {
            Runs::Radio { device_set } => Some(*device_set),
            _ => None,
        }
    }

    #[must_use]
    pub fn channel(&self, node: &str) -> Option<ChannelAddr> {
        match self.runs(node)? {
            Runs::Channel {
                device_set,
                channel,
                ..
            } => Some(ChannelAddr {
                device_set: *device_set,
                channel: *channel,
            }),
            _ => None,
        }
    }

    #[must_use]
    pub fn radios(&self) -> Vec<(String, u32)> {
        self.nodes
            .iter()
            .filter_map(|node| Some((node.id.clone(), self.device_set(&node.id)?)))
            .collect()
    }

    #[must_use]
    pub fn channels(&self) -> Vec<(String, ChannelAddr)> {
        self.nodes
            .iter()
            .filter_map(|node| Some((node.id.clone(), self.channel(&node.id)?)))
            .collect()
    }

    #[must_use]
    pub fn owner_of(&self, addr: ChannelAddr) -> Option<&str> {
        self.nodes
            .iter()
            .find(|node| match &node.runs {
                Runs::Channel {
                    device_set,
                    channel,
                    ..
                } => addr.device_set == *device_set && addr.channel == *channel,
                Runs::Trunk { control, followers } => {
                    *control == Some(addr) || followers.contains(&addr)
                }
                _ => false,
            })
            .map(|node| node.id.as_str())
    }

    #[must_use]
    pub fn held(&self, node: &str) -> Option<&Held> {
        self.node(node).and_then(|found| found.held.as_ref())
    }

    pub fn may_tune(&self, node: &str, actor: Option<&str>) -> Result<(), String> {
        match self.held(node) {
            None => Ok(()),
            Some(Held::Wire { node: by }) if actor == Some(by.as_str()) => Ok(()),
            Some(Held::Hand) => Err("Tuning locked".to_owned()),
            Some(Held::Wire { node: by }) => Err(format!(
                "Tuned by {}",
                self.node(by)
                    .map_or(by.as_str(), |found| found.label.as_str())
            )),
        }
    }

    #[must_use]
    pub fn same_binding(&self, other: &Self) -> bool {
        self.workspace == other.workspace
            && self.revision == other.revision
            && self.nodes == other.nodes
            && self.edges == other.edges
    }
}

impl ResolvedNode {
    #[must_use]
    pub fn input(&self, name: &str) -> Option<&ResolvedPort> {
        self.port(name, PortDirection::In)
    }

    #[must_use]
    pub fn output(&self, name: &str) -> Option<&ResolvedPort> {
        self.port(name, PortDirection::Out)
    }

    fn port(&self, name: &str, direction: PortDirection) -> Option<&ResolvedPort> {
        self.ports
            .iter()
            .find(|port| port.spec.direction == direction && port.spec.name == name)
    }

    pub fn inputs(&self) -> impl Iterator<Item = &ResolvedPort> {
        self.ports
            .iter()
            .filter(|port| port.spec.direction == PortDirection::In)
    }

    pub fn outputs(&self) -> impl Iterator<Item = &ResolvedPort> {
        self.ports
            .iter()
            .filter(|port| port.spec.direction == PortDirection::Out)
    }
}

#[cfg(test)]
mod tests;
