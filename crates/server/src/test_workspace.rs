//! Builds development test workspaces containing every node kind, decoder, encoder and array
//! processor in unwired, stopped and running states, wired strictly through the server's resolver.

use std::collections::{HashMap, HashSet};

use sdrmm_wire::{
    ArrayTuningMode, ChannelDescriptor, ChannelNode, DeviceBackend, DeviceNode, DeviceRef,
    EncoderDescriptor, EncoderNode, GpsNode, MAX_EDGES, MAX_NODES, Multi, NodeBody, NodeTypeInfo,
    NoteNode, PatchCatalog, PatchEdge, PatchGraph, PatchNode, Picks, PortDirection, PortRef,
    PortRepeat, PortSpec, Position, PositionSource, ProcessorNode, RackLayout, Role, Size,
    WorkspaceSnapshot,
    patch::resolve::{self, ResolveCtx},
    stream_port,
};

const GENERATOR_KEY: &str = "gen-test";
const LANES_KEY: &str = "kraken5";
const LANES_STREAMS: u32 = 5;
const SPREAD_KEYS: [&str; 2] = ["dongle1", "dongle2"];
const SPREAD_SUFFIX: &str = "-spread";
const BASE_NAME: &str = "Test workspace";
const FEEDER_DEPTH: usize = 3;
const LARGE: f32 = 1.6;
const GAP: f32 = 48.0;
const SECTION_GAP: f32 = 160.0;
const BAND_H: f32 = 12_000.0;
const MAX_BANDS: usize = 8;
const COLUMNS: [Column; 3] = [Column::Unwired, Column::Stopped, Column::Running];
const LABELS_HELD: usize = 1 + COLUMNS.len() * MAX_BANDS;
const ROW_W: f32 = 8_400.0;
const LABEL_W: f32 = 240.0;
const LABEL_H: f32 = 120.0;
const ROOM_H_DIAL: f32 = 240.0;
const ROOM_H_PLAIN: f32 = 440.0;
const FIXED_LAT: f64 = 52.52;
const FIXED_LON: f64 = 13.405;

pub(crate) struct TestWorkspace {
    pub name: String,
    pub snapshot: WorkspaceSnapshot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Section {
    Sources,
    Unwired,
    Stopped,
    Running,
}

impl Section {
    const fn prefix(self) -> &'static str {
        match self {
            Self::Sources => "sources",
            Self::Unwired => "unwired",
            Self::Stopped => "stopped",
            Self::Running => "running",
        }
    }

    const fn heading(self) -> &'static str {
        match self {
            Self::Sources => "## Sources",
            Self::Unwired => "## Unwired",
            Self::Stopped => "## Stopped",
            Self::Running => "## Running",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Column {
    Unwired,
    Stopped,
    Running,
}

impl Column {
    const fn section(self) -> Section {
        match self {
            Self::Unwired => Section::Unwired,
            Self::Stopped => Section::Stopped,
            Self::Running => Section::Running,
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::Unwired => 0,
            Self::Stopped => 1,
            Self::Running => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Stopped,
    Running,
}

impl State {
    const ALL: [Self; 2] = [Self::Stopped, Self::Running];

    const fn section(self) -> Section {
        match self {
            Self::Stopped => Section::Stopped,
            Self::Running => Section::Running,
        }
    }
}

#[derive(Clone)]
struct Template {
    id: String,
    body: NodeBody,
    radio: bool,
    picked: bool,
    ports: Vec<PortSpec>,
}

#[derive(Clone)]
struct PlacedMeta {
    section: Section,
    key: String,
}

struct Full;

struct BuildContext<'a> {
    channels: &'a [ChannelDescriptor],
    providers: Vec<Template>,
    radio_index: Option<usize>,
    spread_processors: HashSet<String>,
}

/// Builds test workspaces covering every node kind, decoder, encoder and processor in `catalog`.
pub(crate) fn build(
    catalog: &PatchCatalog,
    channels: &[ChannelDescriptor],
    encoders: &[EncoderDescriptor],
    scale: f32,
) -> Result<Vec<TestWorkspace>, &'static str> {
    let scale = if scale.is_finite() {
        scale.clamp(0.5, 2.0)
    } else {
        1.0
    };
    let providers = templates_of(catalog, channels, encoders);
    let radio_index = providers.iter().position(|template| template.radio);
    let spread_processors = catalog
        .processors
        .iter()
        .filter(|processor| processor.facets.tuning == Some(ArrayTuningMode::Spread))
        .map(|processor| processor.type_id.clone())
        .collect();
    let ctx = BuildContext {
        channels,
        providers,
        radio_index,
        spread_processors,
    };

    let mut drafts: Vec<Draft> = Vec::new();
    let mut draft = Draft::new();
    for subject in subjects_of(&ctx.providers) {
        if draft.try_add(&ctx, &subject).is_ok() {
            continue;
        }
        if draft.is_empty() {
            return Err("a single node exceeds the workspace limits");
        }
        drafts.push(draft);
        draft = Draft::new();
        if draft.try_add(&ctx, &subject).is_err() {
            return Err("a single node exceeds the workspace limits");
        }
    }
    if !draft.is_empty() {
        drafts.push(draft);
    }

    let total = drafts.len();
    Ok(drafts
        .into_iter()
        .enumerate()
        .map(|(index, done)| TestWorkspace {
            name: if total == 1 {
                BASE_NAME.to_owned()
            } else {
                format!("{BASE_NAME} {}/{total}", index + 1)
            },
            snapshot: done.snapshot(catalog, scale),
        })
        .collect())
}

fn templates_of(
    catalog: &PatchCatalog,
    channels: &[ChannelDescriptor],
    encoders: &[EncoderDescriptor],
) -> Vec<Template> {
    catalog
        .nodes
        .iter()
        .flat_map(|entry| kind_templates(catalog, channels, encoders, entry))
        .collect()
}

fn subjects_of(templates: &[Template]) -> Vec<Template> {
    templates
        .iter()
        .filter(|template| !template.picked)
        .chain(templates.iter().filter(|template| template.picked))
        .cloned()
        .collect()
}

fn kind_templates(
    catalog: &PatchCatalog,
    channels: &[ChannelDescriptor],
    encoders: &[EncoderDescriptor],
    entry: &NodeTypeInfo,
) -> Vec<Template> {
    let picked = picked_types(catalog, channels, encoders, entry);
    let radio = entry.role == Role::OpensRadio;
    if let Some(types) = picked {
        types
            .into_iter()
            .filter_map(|type_id| {
                let body = body_for(entry, Some(&type_id))?;
                let id = format!("{}-{type_id}", entry.kind);
                let ports = body.ports(Some(channels));
                Some(Template {
                    id,
                    body,
                    radio,
                    picked: true,
                    ports,
                })
            })
            .collect()
    } else {
        let Some(body) = body_for(entry, None) else {
            return Vec::new();
        };
        let id = entry.kind.as_str().to_owned();
        let ports = body.ports(Some(channels));
        vec![Template {
            id,
            body,
            radio,
            picked: false,
            ports,
        }]
    }
}

fn picked_types(
    catalog: &PatchCatalog,
    channels: &[ChannelDescriptor],
    encoders: &[EncoderDescriptor],
    entry: &NodeTypeInfo,
) -> Option<Vec<String>> {
    match entry.picks? {
        Picks::Decoder => Some(channels.iter().map(|ch| ch.type_id.clone()).collect()),
        Picks::Encoder => Some(encoders.iter().map(|enc| enc.type_id.clone()).collect()),
        Picks::Processor => Some(
            catalog
                .processors
                .iter()
                .map(|proc| proc.type_id.clone())
                .collect(),
        ),
    }
}

fn body_for(entry: &NodeTypeInfo, type_id: Option<&str>) -> Option<NodeBody> {
    match (&entry.default_body, type_id) {
        (NodeBody::Channel(base), Some(id)) => Some(NodeBody::Channel(ChannelNode {
            channel_type: id.to_owned(),
            ..base.clone()
        })),
        (NodeBody::Encoder(base), Some(id)) => Some(NodeBody::Encoder(EncoderNode {
            encoder_type: id.to_owned(),
            ..base.clone()
        })),
        (NodeBody::Processor(base), Some(id)) => Some(NodeBody::Processor(ProcessorNode {
            processor_type: id.to_owned(),
            ..base.clone()
        })),
        (NodeBody::Gps(_), None) => Some(NodeBody::Gps(GpsNode {
            source: Some(PositionSource::Fixed {
                lat: FIXED_LAT,
                lon: FIXED_LON,
                altitude_m: None,
            }),
        })),
        (body, None) => Some(body.clone()),
        _ => None,
    }
}

fn radio_body(body: &NodeBody, key: &str, stopped: bool) -> NodeBody {
    match body {
        NodeBody::Device(device) => NodeBody::Device(DeviceNode {
            device: Some(DeviceRef {
                backend: DeviceBackend::VIRTUAL,
                serial: None,
                key: Some(key.to_owned()),
            }),
            stopped,
            ..device.clone()
        }),
        other => other.clone(),
    }
}

fn placed(id: String, body: NodeBody) -> PatchNode {
    PatchNode {
        id,
        body,
        position: Position { x: 0.0, y: 0.0 },
        size: None,
        label: None,
    }
}

fn typed(out: &PortSpec, input: &PortSpec) -> bool {
    out.direction == PortDirection::Out && out.port_type == input.port_type
}

fn rivals(port: &PortSpec, input: &PortSpec) -> bool {
    port.name == input.name || (input.group.is_some() && port.group == input.group)
}

fn inputs_of(ports: &[PortSpec]) -> Vec<PortSpec> {
    ports
        .iter()
        .filter(|port| port.direction == PortDirection::In)
        .cloned()
        .collect()
}

fn home_of(template: &Template, state: State) -> Section {
    if !template.radio
        && !template
            .ports
            .iter()
            .any(|port| port.direction == PortDirection::In)
    {
        Section::Sources
    } else {
        state.section()
    }
}

struct Draft {
    nodes: Vec<PatchNode>,
    wires: Vec<PatchEdge>,
    ports: HashMap<String, Vec<PortSpec>>,
    meta: HashMap<String, PlacedMeta>,
}

impl Draft {
    fn new() -> Self {
        Self {
            nodes: Vec::new(),
            wires: Vec::new(),
            ports: HashMap::new(),
            meta: HashMap::new(),
        }
    }

    fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    fn try_add(&mut self, ctx: &BuildContext<'_>, subject: &Template) -> Result<(), Full> {
        let nodes_len = self.nodes.len();
        let wires_len = self.wires.len();
        if let Err(Full) = self.add(ctx, subject) {
            self.wires.truncate(wires_len);
            for node in self.nodes.drain(nodes_len..) {
                self.ports.remove(&node.id);
                self.meta.remove(&node.id);
            }
            return Err(Full);
        }
        Ok(())
    }

    fn add(&mut self, ctx: &BuildContext<'_>, subject: &Template) -> Result<(), Full> {
        if subject.radio {
            self.place(ctx, Section::Unwired, subject)?;
            return Ok(());
        }
        if inputs_of(&subject.ports).is_empty() {
            self.place(ctx, Section::Sources, subject)?;
            return Ok(());
        }
        self.place(ctx, Section::Unwired, subject)?;
        for state in State::ALL {
            let node = self.place(ctx, state.section(), subject)?;
            self.feed(ctx, &node, state, 0)?;
        }
        Ok(())
    }

    fn node(&self, id: &str) -> Option<&PatchNode> {
        self.nodes.iter().find(|node| node.id == id)
    }

    fn place(
        &mut self,
        ctx: &BuildContext<'_>,
        section: Section,
        template: &Template,
    ) -> Result<PatchNode, Full> {
        match section {
            Section::Stopped => {
                self.root_of(ctx, State::Stopped, GENERATOR_KEY, "")?;
            }
            Section::Running => {
                self.root_of(ctx, State::Running, GENERATOR_KEY, "")?;
            }
            Section::Sources | Section::Unwired => {}
        }
        let id = format!("{}-{}", section.prefix(), template.id);
        self.put(
            id,
            section,
            template.id.clone(),
            template.body.clone(),
            template.ports.clone(),
        )
    }

    fn put(
        &mut self,
        id: String,
        section: Section,
        key: String,
        body: NodeBody,
        ports: Vec<PortSpec>,
    ) -> Result<PatchNode, Full> {
        if let Some(held) = self.node(&id) {
            return Ok(held.clone());
        }
        let node = placed(id.clone(), body);
        self.nodes.push(node.clone());
        self.ports.insert(id.clone(), ports);
        self.meta.insert(id, PlacedMeta { section, key });
        if self.nodes.len() + LABELS_HELD > MAX_NODES {
            return Err(Full);
        }
        Ok(node)
    }

    fn wire(&mut self, from: PortRef, to: PortRef) -> Result<(), Full> {
        self.wires.push(PatchEdge { from, to });
        if self.wires.len() > MAX_EDGES {
            return Err(Full);
        }
        Ok(())
    }

    fn root_of(
        &mut self,
        ctx: &BuildContext<'_>,
        state: State,
        key: &str,
        suffix: &str,
    ) -> Result<Option<PatchNode>, Full> {
        let Some(index) = ctx.radio_index else {
            return Ok(None);
        };
        let radio = &ctx.providers[index];
        let row_key = format!("{}{suffix}", radio.id);
        let section = state.section();
        let id = format!("{}-{row_key}", section.prefix());
        if let Some(held) = self.node(&id) {
            return Ok(Some(held.clone()));
        }
        let body = radio_body(&radio.body, key, state == State::Stopped);
        self.put(id, section, row_key, body, radio.ports.clone())
            .map(Some)
    }

    fn feed(
        &mut self,
        ctx: &BuildContext<'_>,
        node: &PatchNode,
        state: State,
        depth: usize,
    ) -> Result<(), Full> {
        let ports = self
            .ports
            .get(&node.id)
            .map_or_default(|list| inputs_of(list));
        for input in &ports {
            if ports
                .iter()
                .any(|port| rivals(port, input) && self.holds(&node.id, &port.name))
            {
                continue;
            }
            if input.repeat == PortRepeat::PerLane {
                self.feed_lanes(ctx, node, input, state)?;
                continue;
            }
            if let Some(from) = self.provider(ctx, node, input, state, depth)? {
                self.wire(
                    from,
                    PortRef {
                        node: node.id.clone(),
                        port: input.name.clone(),
                    },
                )?;
            }
        }
        Ok(())
    }

    fn holds(&self, node: &str, port: &str) -> bool {
        self.wires
            .iter()
            .any(|edge| edge.to.node == node && edge.to.port == port)
    }

    fn feed_lanes(
        &mut self,
        ctx: &BuildContext<'_>,
        node: &PatchNode,
        input: &PortSpec,
        state: State,
    ) -> Result<(), Full> {
        if node.id.ends_with(SPREAD_SUFFIX) {
            return self.feed_spread_lanes(ctx, node, input, state);
        }
        let Some(radio) = self.root_of(ctx, state, LANES_KEY, "-lanes")? else {
            return Ok(());
        };
        let out_name = self
            .ports
            .get(&radio.id)
            .and_then(|ports| {
                ports
                    .iter()
                    .find(|port| port.repeat == PortRepeat::PerRxStream && typed(port, input))
            })
            .map(|port| port.name.clone());
        let Some(out_name) = out_name else {
            return Ok(());
        };
        for lane in 0..LANES_STREAMS {
            self.wire(
                PortRef {
                    node: radio.id.clone(),
                    port: stream_port(&out_name, lane),
                },
                PortRef {
                    node: node.id.clone(),
                    port: stream_port(&input.name, lane),
                },
            )?;
        }
        Ok(())
    }

    fn feed_spread_lanes(
        &mut self,
        ctx: &BuildContext<'_>,
        node: &PatchNode,
        input: &PortSpec,
        state: State,
    ) -> Result<(), Full> {
        for (lane, key) in SPREAD_KEYS.iter().enumerate() {
            let Some(radio) = self.root_of(ctx, state, key, &format!("-{key}"))? else {
                continue;
            };
            let out_name = self
                .ports
                .get(&radio.id)
                .and_then(|ports| {
                    ports
                        .iter()
                        .find(|port| port.repeat == PortRepeat::PerRxStream && typed(port, input))
                })
                .map(|port| port.name.clone());
            if let Some(out_name) = out_name {
                self.wire(
                    PortRef {
                        node: radio.id,
                        port: stream_port(&out_name, 0),
                    },
                    PortRef {
                        node: node.id.clone(),
                        port: stream_port(&input.name, lane as u32),
                    },
                )?;
            }
        }
        Ok(())
    }

    fn provider(
        &mut self,
        ctx: &BuildContext<'_>,
        target: &PatchNode,
        input: &PortSpec,
        state: State,
        depth: usize,
    ) -> Result<Option<PortRef>, Full> {
        let able: Vec<usize> = ctx
            .providers
            .iter()
            .enumerate()
            .filter(|(_, template)| template.ports.iter().any(|port| typed(port, input)))
            .map(|(index, _)| index)
            .collect();
        if wants_spread(ctx, target)
            && let Some(&spread_index) = able
                .iter()
                .find(|&&index| matches!(ctx.providers[index].body, NodeBody::Array(_)))
        {
            return self.spread_array(ctx, spread_index, target, input, state, depth);
        }
        if let Some(found) = self.held_output(ctx, &able, target, input, state) {
            return Ok(Some(found));
        }
        if let Some(found) = self.spare_radio(ctx, &able, target, input, state)? {
            return Ok(Some(found));
        }
        self.feeder_output(ctx, &able, target, input, state, depth)
    }

    fn spread_array(
        &mut self,
        ctx: &BuildContext<'_>,
        template_index: usize,
        target: &PatchNode,
        input: &PortSpec,
        state: State,
        depth: usize,
    ) -> Result<Option<PortRef>, Full> {
        let template = &ctx.providers[template_index];
        let NodeBody::Array(base) = &template.body else {
            return Ok(None);
        };
        let section = home_of(template, state);
        let row_key = format!("{}{SPREAD_SUFFIX}", template.id);
        let id = format!("{}-{row_key}", section.prefix());
        if let Some(held) = self.node(&id).cloned() {
            return Ok(self
                .free_output(ctx, &held, input, target)
                .map(|port| PortRef {
                    node: held.id,
                    port,
                }));
        }
        let mut spread_data = base.clone();
        spread_data.tuning = ArrayTuningMode::Spread;
        let body = NodeBody::Array(spread_data);
        let probe = placed(id.clone(), body.clone());
        let Some(port) = self.admitted_port(ctx, &probe, &template.ports, input, target) else {
            return Ok(None);
        };
        let array = self.put(id, section, row_key, body, template.ports.clone())?;
        self.feed(ctx, &array, state, depth + 1)?;
        Ok(Some(PortRef {
            node: array.id,
            port,
        }))
    }

    fn drawn(&self, ctx: &BuildContext<'_>, template_index: usize, state: State) -> Vec<PatchNode> {
        let template = &ctx.providers[template_index];
        let base = format!("{}-{}", home_of(template, state).prefix(), template.id);
        let mut copies = Vec::new();
        let mut next = self.node(&base).cloned();
        while let Some(held) = next {
            copies.push(held);
            next = if ctx.radio_index == Some(template_index) {
                self.node(&format!("{base}-{}", copies.len() + 1)).cloned()
            } else {
                None
            };
        }
        copies
    }

    fn spare_radio(
        &mut self,
        ctx: &BuildContext<'_>,
        able: &[usize],
        target: &PatchNode,
        input: &PortSpec,
        state: State,
    ) -> Result<Option<PortRef>, Full> {
        let Some(radio_index) = ctx.radio_index else {
            return Ok(None);
        };
        if !able.contains(&radio_index) {
            return Ok(None);
        }
        let drawn = self.drawn(ctx, radio_index, state);
        if drawn.is_empty() {
            return Ok(None);
        }
        let radio = &ctx.providers[radio_index];
        let suffix = format!("-{}", drawn.len() + 1);
        let body = radio_body(&radio.body, GENERATOR_KEY, state == State::Stopped);
        let probe = placed(
            format!("{}-{}{suffix}", state.section().prefix(), radio.id),
            body,
        );
        let Some(port) = self.admitted_port(ctx, &probe, &radio.ports, input, target) else {
            return Ok(None);
        };
        let spare = self.root_of(ctx, state, GENERATOR_KEY, &suffix)?;
        Ok(spare.map(|node| PortRef {
            node: node.id,
            port,
        }))
    }

    fn held_output(
        &mut self,
        ctx: &BuildContext<'_>,
        able: &[usize],
        target: &PatchNode,
        input: &PortSpec,
        state: State,
    ) -> Option<PortRef> {
        for &template_index in able {
            for held in self.drawn(ctx, template_index, state) {
                if let Some(port) = self.free_output(ctx, &held, input, target) {
                    return Some(PortRef {
                        node: held.id,
                        port,
                    });
                }
            }
        }
        None
    }

    fn feeder_output(
        &mut self,
        ctx: &BuildContext<'_>,
        able: &[usize],
        target: &PatchNode,
        input: &PortSpec,
        state: State,
        depth: usize,
    ) -> Result<Option<PortRef>, Full> {
        for &template_index in able {
            let template = &ctx.providers[template_index];
            let home = home_of(template, state);
            let id = format!("{}-{}", home.prefix(), template.id);
            if template.radio || depth >= FEEDER_DEPTH || self.node(&id).is_some() {
                continue;
            }
            let probe = placed(id, template.body.clone());
            let Some(port) = self.admitted_port(ctx, &probe, &template.ports, input, target) else {
                continue;
            };
            let feeder = self.place(ctx, home, template)?;
            if home != Section::Sources {
                self.feed(ctx, &feeder, state, depth + 1)?;
            }
            return Ok(Some(PortRef {
                node: feeder.id,
                port,
            }));
        }
        Ok(None)
    }

    fn free_output(
        &mut self,
        ctx: &BuildContext<'_>,
        source: &PatchNode,
        input: &PortSpec,
        target: &PatchNode,
    ) -> Option<String> {
        if source.id == target.id || self.reaches(&target.id, &source.id) {
            return None;
        }
        let free: Vec<PortSpec> = self
            .ports
            .get(&source.id)
            .into_iter()
            .flatten()
            .filter(|port| {
                port.multi != Multi::One
                    || !self
                        .wires
                        .iter()
                        .any(|edge| edge.from.node == source.id && edge.from.port == port.name)
            })
            .cloned()
            .collect();
        self.admitted_port(ctx, source, &free, input, target)
    }

    fn admitted_port(
        &mut self,
        ctx: &BuildContext<'_>,
        source: &PatchNode,
        ports: &[PortSpec],
        input: &PortSpec,
        target: &PatchNode,
    ) -> Option<String> {
        let to = PortRef {
            node: target.id.clone(),
            port: input.name.clone(),
        };
        for port in ports.iter().filter(|candidate| typed(candidate, input)) {
            let from = PortRef {
                node: source.id.clone(),
                port: port.name.clone(),
            };
            if self.refusal(ctx, &from, &to, source).is_none() {
                return Some(port.name.clone());
            }
        }
        None
    }

    fn refusal(
        &self,
        ctx: &BuildContext<'_>,
        from: &PortRef,
        to: &PortRef,
        source: &PatchNode,
    ) -> Option<String> {
        let graph = self.subgraph_for(source, &to.node);
        let edge = PatchEdge {
            from: from.clone(),
            to: to.clone(),
        };
        let resolve_ctx = ResolveCtx {
            descriptors: Some(ctx.channels),
            live: None,
        };
        resolve::wire_refusal(&graph, &edge, &resolve_ctx)
    }

    fn subgraph_for(&self, source: &PatchNode, target_id: &str) -> PatchGraph {
        let mut seen: HashSet<&str> = HashSet::new();
        let mut stack = vec![source.id.as_str(), target_id];
        while let Some(at) = stack.pop() {
            if !seen.insert(at) {
                continue;
            }
            for edge in &self.wires {
                if edge.from.node == at {
                    stack.push(edge.to.node.as_str());
                } else if edge.to.node == at {
                    stack.push(edge.from.node.as_str());
                }
            }
        }
        let mut nodes: Vec<PatchNode> = self
            .nodes
            .iter()
            .filter(|node| seen.contains(node.id.as_str()))
            .cloned()
            .collect();
        if self.node(&source.id).is_none() {
            nodes.push(source.clone());
        }
        let edges: Vec<PatchEdge> = self
            .wires
            .iter()
            .filter(|edge| seen.contains(edge.from.node.as_str()))
            .cloned()
            .collect();
        PatchGraph { nodes, edges }
    }

    fn reaches(&self, from: &str, to: &str) -> bool {
        let mut seen = HashSet::new();
        let mut stack = vec![from];
        while let Some(at) = stack.pop() {
            if at == to {
                return true;
            }
            if seen.insert(at) {
                for edge in &self.wires {
                    if edge.from.node == at {
                        stack.push(edge.to.node.as_str());
                    }
                }
            }
        }
        false
    }

    fn snapshot(self, catalog: &PatchCatalog, scale: f32) -> WorkspaceSnapshot {
        let sized = self.sized(catalog, scale);
        let nodes = laid_out(catalog, &sized, &self.meta, scale);
        WorkspaceSnapshot::new(
            PatchGraph {
                nodes,
                edges: self.wires,
            },
            RackLayout::default(),
        )
    }

    fn sized(&self, catalog: &PatchCatalog, scale: f32) -> Vec<PatchNode> {
        self.nodes
            .iter()
            .map(|node| {
                let face = face_of(catalog, node);
                if !face.resizable() {
                    return node.clone();
                }
                let grow = if self.ports.get(&node.id).is_some_and(|p| !p.is_empty()) {
                    LARGE
                } else {
                    1.0
                };
                let w = (f32::from(face.width) * scale * grow).round();
                let h = (f32::from(face.height.unwrap_or(0)) * scale * grow).round();
                PatchNode {
                    size: Some(Size { w, h }),
                    ..node.clone()
                }
            })
            .collect()
    }
}

fn wants_spread(ctx: &BuildContext<'_>, target: &PatchNode) -> bool {
    match &target.body {
        NodeBody::Processor(node) => ctx.spread_processors.contains(&node.processor_type),
        _ => false,
    }
}

fn face_of(catalog: &PatchCatalog, node: &PatchNode) -> sdrmm_wire::Face {
    if let NodeBody::Processor(proc) = &node.body
        && let Some(found) = catalog
            .processors
            .iter()
            .find(|entry| entry.type_id == proc.processor_type)
    {
        return found.face;
    }
    node.body.face()
}

fn footprint(catalog: &PatchCatalog, node: &PatchNode, scale: f32) -> Size {
    if let Some(size) = node.size {
        return size;
    }
    let face = face_of(catalog, node);
    let room = if face.dial { ROOM_H_DIAL } else { ROOM_H_PLAIN };
    Size {
        w: (f32::from(face.width) * scale).round(),
        h: face
            .height
            .map_or((room * scale).round(), |h| (f32::from(h) * scale).round()),
    }
}

fn column_of(section: Section) -> Option<Column> {
    match section {
        Section::Unwired => Some(Column::Unwired),
        Section::Stopped => Some(Column::Stopped),
        Section::Running => Some(Column::Running),
        Section::Sources => None,
    }
}

fn label_node(section: Section, id: String, x: f32, y: f32, scale: f32) -> PatchNode {
    PatchNode {
        id,
        body: NodeBody::Note(NoteNode {
            text: section.heading().to_owned(),
        }),
        position: Position { x, y },
        size: Some(Size {
            w: (LABEL_W * scale).round(),
            h: (LABEL_H * scale).round(),
        }),
        label: None,
    }
}

fn laid_out(
    catalog: &PatchCatalog,
    nodes: &[PatchNode],
    meta: &HashMap<String, PlacedMeta>,
    scale: f32,
) -> Vec<PatchNode> {
    let mut out = Vec::new();
    let mut top = 0.0;
    let mut sources: Vec<PatchNode> = nodes
        .iter()
        .filter(|node| {
            meta.get(&node.id)
                .is_some_and(|m| m.section == Section::Sources)
        })
        .cloned()
        .collect();
    sources.sort_by(|a, b| {
        footprint(catalog, b, scale)
            .h
            .total_cmp(&footprint(catalog, a, scale).h)
    });
    if !sources.is_empty() {
        out.push(label_node(
            Section::Sources,
            "sources-label".to_owned(),
            0.0,
            top,
            scale,
        ));
        let (shelved_nodes, bottom) = shelved(
            catalog,
            &sources,
            top + ((LABEL_H + GAP) * scale).round(),
            scale,
        );
        out.extend(shelved_nodes);
        top = bottom + (SECTION_GAP * scale).round();
    }
    out.extend(grid(catalog, &rows_of(nodes, meta), top, scale));
    out
}

fn shelved(
    catalog: &PatchCatalog,
    nodes: &[PatchNode],
    top: f32,
    scale: f32,
) -> (Vec<PatchNode>, f32) {
    let gap = (GAP * scale).round();
    let mut out = Vec::with_capacity(nodes.len());
    let mut x = 0.0;
    let mut y = top;
    let mut row = 0.0f32;
    for node in nodes {
        let box_size = footprint(catalog, node, scale);
        if x > 0.0 && x + box_size.w > ROW_W * scale {
            x = 0.0;
            y += row + gap;
            row = 0.0;
        }
        out.push(PatchNode {
            position: Position { x, y },
            ..node.clone()
        });
        x += box_size.w + gap;
        row = row.max(box_size.h);
    }
    (out, y + row)
}

fn rows_of(nodes: &[PatchNode], meta: &HashMap<String, PlacedMeta>) -> Vec<[Option<PatchNode>; 3]> {
    let mut order: Vec<String> = Vec::new();
    let mut rows: HashMap<String, [Option<PatchNode>; 3]> = HashMap::new();
    for node in nodes {
        let Some(placed_meta) = meta.get(&node.id) else {
            continue;
        };
        let Some(column) = column_of(placed_meta.section) else {
            continue;
        };
        if !rows.contains_key(&placed_meta.key) {
            order.push(placed_meta.key.clone());
        }
        let slot = rows.entry(placed_meta.key.clone()).or_default();
        slot[column.index()] = Some(node.clone());
    }
    order
        .into_iter()
        .filter_map(|key| rows.remove(&key))
        .collect()
}

fn box_of(catalog: &PatchCatalog, node: Option<&PatchNode>, scale: f32) -> Size {
    node.map_or(Size { w: 0.0, h: 0.0 }, |present| {
        footprint(catalog, present, scale)
    })
}

fn grid(
    catalog: &PatchCatalog,
    rows: &[[Option<PatchNode>; 3]],
    top: f32,
    scale: f32,
) -> Vec<PatchNode> {
    let gap = (GAP * scale).round();
    let mut widths = [(LABEL_W * scale).round(); 3];
    for row in rows {
        for column in COLUMNS {
            let idx = column.index();
            widths[idx] = widths[idx].max(box_of(catalog, row[idx].as_ref(), scale).w);
        }
    }
    let lefts = [0.0, widths[0] + gap, widths[0] + gap + widths[1] + gap];
    let band_w = lefts[2] + widths[2] + (SECTION_GAP * scale).round();
    let heights: Vec<f32> = rows
        .iter()
        .map(|row| {
            COLUMNS
                .iter()
                .map(|column| box_of(catalog, row[column.index()].as_ref(), scale).h)
                .fold(0.0f32, f32::max)
        })
        .collect();
    let total: f32 = heights.iter().map(|h| *h + gap).sum();
    let bands = ((total / (BAND_H * scale)).ceil() as usize).clamp(1, MAX_BANDS);
    let head = ((LABEL_H + GAP) * scale).round();
    let mut out = Vec::new();
    let mut band: Option<usize> = None;
    let mut y = 0.0;
    for (index, row) in rows.iter().enumerate() {
        let full = band
            .is_some_and(|current| y - top - head > total / bands as f32 && current + 1 < bands);
        let current_band = if band.is_none() || full {
            let next = band.map_or(0, |current| current + 1);
            band = Some(next);
            for column in COLUMNS {
                let x = next as f32 * band_w + lefts[column.index()];
                out.push(label_node(
                    column.section(),
                    format!("{}-label-{next}", column.section().prefix()),
                    x,
                    top,
                    scale,
                ));
            }
            y = top + head;
            next
        } else {
            band.unwrap_or(0)
        };
        for column in COLUMNS {
            if let Some(node) = &row[column.index()] {
                out.push(PatchNode {
                    position: Position {
                        x: current_band as f32 * band_w + lefts[column.index()],
                        y,
                    },
                    ..node.clone()
                });
            }
        }
        y += heights[index] + gap;
    }
    out
}

#[cfg(test)]
mod tests {
    use sdrmm_wire::{MAX_CHANNELS_PER_RADIO, NodeKind, patch::MAX_COORD};

    use super::*;

    fn type_id_of(node: &PatchNode) -> &str {
        match &node.body {
            NodeBody::Channel(ch) => &ch.channel_type,
            NodeBody::Encoder(enc) => &enc.encoder_type,
            NodeBody::Processor(proc) => &proc.processor_type,
            _ => "",
        }
    }

    #[test]
    fn builds_valid_non_overlapping_test_workspaces_for_the_real_catalog() {
        let channels = sdrmm_decoder::descriptors();
        let encoders = sdrmm_decoder::encoder::encoders();
        let catalog = PatchCatalog::build().with_families_of(&channels);
        let workspaces = build(&catalog, &channels, &encoders, 1.0).expect("builds");
        assert!(!workspaces.is_empty());

        let mut drawn: HashSet<String> = HashSet::new();
        for workspace in &workspaces {
            workspace
                .snapshot
                .validate_against(&channels)
                .expect("valid snapshot");
            let graph = &workspace.snapshot.graph;
            let resolved = resolve::compile(
                graph,
                &ResolveCtx {
                    descriptors: Some(&channels),
                    live: None,
                },
            )
            .expect("resolves without refused edges");
            assert_eq!(resolved.edges.len(), graph.edges.len());
            assert!(graph.nodes.len() <= MAX_NODES);
            assert!(graph.edges.len() <= MAX_EDGES);

            let unwired: HashSet<&str> = graph
                .nodes
                .iter()
                .filter(|node| node.id.starts_with("unwired-"))
                .map(|node| node.id.as_str())
                .collect();
            for edge in &graph.edges {
                assert!(!unwired.contains(edge.from.node.as_str()));
                assert!(!unwired.contains(edge.to.node.as_str()));
            }

            let boxes: Vec<(f32, f32, f32, f32)> = graph
                .nodes
                .iter()
                .map(|node| {
                    let size = footprint(&catalog, node, 1.0);
                    (node.position.x, node.position.y, size.w, size.h)
                })
                .collect();
            for (index, &(ax, ay, aw, ah)) in boxes.iter().enumerate() {
                assert!(ax + aw < MAX_COORD);
                assert!(ay + ah < MAX_COORD);
                for &(bx, by, bw, bh) in &boxes[index + 1..] {
                    let apart = ax + aw <= bx || bx + bw <= ax || ay + ah <= by || by + bh <= ay;
                    assert!(apart, "overlap between boxes");
                }
            }

            for node in &graph.nodes {
                drawn.insert(format!("{}:{}", node.body.kind(), type_id_of(node)));
            }
        }

        for entry in &catalog.nodes {
            if entry.picks.is_none() {
                assert!(
                    drawn.contains(&format!("{}:", entry.kind)),
                    "missing {}",
                    entry.kind
                );
            }
        }
        for channel in &channels {
            assert!(
                drawn.contains(&format!("channel:{}", channel.type_id)),
                "missing channel {}",
                channel.type_id
            );
        }
        for encoder in &encoders {
            assert!(
                drawn.contains(&format!("encoder:{}", encoder.type_id)),
                "missing encoder {}",
                encoder.type_id
            );
        }
        for processor in &catalog.processors {
            assert!(
                drawn.contains(&format!("processor:{}", processor.type_id)),
                "missing processor {}",
                processor.type_id
            );
        }
    }

    #[test]
    fn opens_virtual_radios_and_keeps_copies_side_by_side() {
        let channels = sdrmm_decoder::descriptors();
        let encoders = sdrmm_decoder::encoder::encoders();
        let catalog = PatchCatalog::build().with_families_of(&channels);
        let workspaces = build(&catalog, &channels, &encoders, 1.0).expect("builds");
        let sections = ["unwired-", "stopped-", "running-"];
        for workspace in &workspaces {
            let graph = &workspace.snapshot.graph;
            for node in &graph.nodes {
                if let NodeBody::Device(device) = &node.body
                    && !node.id.starts_with("unwired-")
                {
                    let backend = device.device.as_ref().map(|picked| picked.backend);
                    assert_eq!(backend, Some(DeviceBackend::VIRTUAL), "{}", node.id);
                    assert_eq!(
                        device.stopped,
                        node.id.starts_with("stopped-"),
                        "{}",
                        node.id
                    );
                }
            }
            let mut rows: HashMap<&str, Vec<&PatchNode>> = HashMap::new();
            for node in &graph.nodes {
                if node.id.contains("-label") {
                    continue;
                }
                if let Some(prefix) = sections.iter().find(|prefix| node.id.starts_with(*prefix)) {
                    rows.entry(&node.id[prefix.len()..]).or_default().push(node);
                }
            }
            for (key, copies) in rows {
                let ys: HashSet<u32> = copies
                    .iter()
                    .map(|node| node.position.y.to_bits())
                    .collect();
                assert_eq!(ys.len(), 1, "{key} copies sit on one row");
            }
            let heads: HashSet<&str> = graph
                .nodes
                .iter()
                .filter_map(|node| match &node.body {
                    NodeBody::Note(note) => Some(note.text.as_str()),
                    _ => None,
                })
                .collect();
            for heading in ["## Unwired", "## Stopped", "## Running"] {
                assert!(heads.contains(heading), "missing {heading}");
            }
        }
    }

    #[test]
    fn seeds_gps_and_respects_channel_cap_per_radio() {
        let channels = sdrmm_decoder::descriptors();
        let encoders = sdrmm_decoder::encoder::encoders();
        let catalog = PatchCatalog::build().with_families_of(&channels);
        let workspaces = build(&catalog, &channels, &encoders, 1.0).expect("builds");

        let gps = workspaces
            .iter()
            .flat_map(|workspace| &workspace.snapshot.graph.nodes)
            .find(|node| node.id == "sources-gps")
            .expect("sources-gps");
        assert!(matches!(
            gps.body,
            NodeBody::Gps(GpsNode {
                source: Some(PositionSource::Fixed { .. })
            })
        ));

        for workspace in &workspaces {
            let graph = &workspace.snapshot.graph;
            let kinds: HashMap<&str, NodeKind> = graph
                .nodes
                .iter()
                .map(|node| (node.id.as_str(), node.body.kind()))
                .collect();
            let mut per_radio: HashMap<&str, usize> = HashMap::new();
            for edge in &graph.edges {
                if kinds.get(edge.from.node.as_str()) == Some(&NodeKind::Device)
                    && kinds.get(edge.to.node.as_str()) == Some(&NodeKind::Channel)
                {
                    *per_radio.entry(edge.from.node.as_str()).or_default() += 1;
                }
            }
            for (radio, count) in per_radio {
                assert!(
                    count <= MAX_CHANNELS_PER_RADIO,
                    "{radio} holds {count} channels"
                );
            }
        }
    }
}
