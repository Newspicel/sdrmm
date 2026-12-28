use std::{collections::HashMap, time::Duration};

use sdrmm_wire::{
    ChannelDescriptor, ChannelSettings, NodeBody, NodeKind, PatchApplyReport, PatchEdge,
    PatchGraph, PatchNode, PortDirection, PortRef, PortSpec, Position, Size, StateScope,
    UpdateWorkspaceRequest, WorkspaceDetail, WorkspaceSnapshot,
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use super::{
    args::{ArrangeArgs, CanvasOp, EditArgs, Object},
    layout,
};
use crate::{
    AppState,
    rest::{self, AppError},
};

const ID_BYTES: usize = 4;
const DRAWN_WITHIN: Duration = Duration::from_millis(1_500);

pub(super) fn active(state: &AppState) -> Result<WorkspaceDetail, AppError> {
    state
        .store
        .active_workspace()?
        .ok_or_else(|| AppError::bad_request("no workspace is open; open one with open_workspace"))
}

pub(super) fn unknown(graph: &PatchGraph, id: &str) -> AppError {
    let ids: Vec<&str> = graph.nodes.iter().take(40).map(|n| n.id.as_str()).collect();
    AppError::bad_request(format!(
        "no node {id:?} on the canvas; it has {}",
        if ids.is_empty() {
            "none".to_owned()
        } else {
            ids.join(", ")
        }
    ))
}

#[derive(Clone, Debug, Serialize)]
pub(super) struct Placed {
    pub node: String,
    pub position: Position,
}

#[derive(Debug, Default, Serialize)]
pub(super) struct Edited {
    pub workspace: i64,
    pub dry_run: bool,
    /// The names given in add, and the ids they became.
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    pub ids: HashMap<String, String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub placed: Vec<Placed>,
    /// Settings no node of that kind has, so nothing kept them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ignored: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub report: Option<PatchApplyReport>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<sdrmm_wire::NodeProblem>,
    /// How many history steps undo this.
    pub undo_steps: u32,
}

/// A change before it is kept, with the settings its new decoders open with.
struct Draft {
    workspace: i64,
    snapshot: WorkspaceSnapshot,
    channels: Vec<(String, ChannelSettings)>,
}

struct Applied {
    report: PatchApplyReport,
    changed: bool,
}

fn change<T>(
    state: &AppState,
    dry_run: bool,
    apply: impl FnOnce(&mut Draft) -> Result<T, AppError>,
) -> Result<(T, i64, Option<Applied>), AppError> {
    let _serialized = rest::lock_gate(&state.apply_gate);
    let WorkspaceDetail { info, snapshot, .. } = active(state)?;
    let before = snapshot.graph.clone();
    let mut draft = Draft {
        workspace: info.id,
        snapshot,
        channels: Vec::new(),
    };
    let outcome = apply(&mut draft)?;
    let Draft {
        mut snapshot,
        channels,
        ..
    } = draft;
    let graph = &snapshot.graph;
    snapshot
        .rack
        .slots
        .retain(|slot| graph.node(&slot.node).is_some());
    snapshot
        .graph
        .validate_beside(&state.engine.channel_types(), &[&before])
        .map_err(|err| AppError::bad_request(err.to_string()))?;
    if dry_run {
        return Ok((outcome, info.id, None));
    }
    let after = snapshot.graph.clone();
    let changed = after != before;
    let update = UpdateWorkspaceRequest {
        revision: info.revision,
        name: None,
        snapshot: Some(snapshot),
    };
    state
        .store
        .update_workspace(info.id, &update, Some(super::MCP_AUTHOR))?;
    for (node, settings) in channels {
        rest::hold_channel(state, info.id, &node, settings)?;
    }
    state.engine.emit_scope(StateScope::Workspaces);
    let released = crate::apply::release(state, &before, &after);
    let mut report = crate::apply::bring_up_active(state, info.id)?;
    report.refused.extend(released);
    Ok((outcome, info.id, Some(Applied { report, changed })))
}

pub(super) fn edit(state: &AppState, args: EditArgs) -> Result<Edited, AppError> {
    if args.ops.is_empty() {
        return Err(AppError::bad_request("ops is empty"));
    }
    let dry_run = args.dry_run;
    let (mut edited, workspace, applied) = change(state, dry_run, |draft| {
        let mut run = Run::new(state, &mut draft.snapshot.graph);
        for (at, op) in args.ops.into_iter().enumerate() {
            run.apply(op).map_err(|err| {
                AppError::bad_request(format!("ops[{at}]: {}; nothing changed", err.message()))
            })?;
        }
        draft.channels = std::mem::take(&mut run.channels);
        Ok(run.finish(draft.workspace))
    })?;
    edited.workspace = workspace;
    edited.dry_run = dry_run;
    edited.undo_steps = u32::from(applied.as_ref().is_some_and(|applied| applied.changed));
    edited.report = applied.map(|applied| applied.report);
    Ok(edited)
}

struct Run<'a> {
    state: &'a AppState,
    graph: &'a mut PatchGraph,
    decoders: Vec<ChannelDescriptor>,
    ids: HashMap<String, String>,
    fresh: Vec<String>,
    wishes: HashMap<String, Position>,
    channels: Vec<(String, ChannelSettings)>,
    ignored: Vec<String>,
}

impl<'a> Run<'a> {
    fn new(state: &'a AppState, graph: &'a mut PatchGraph) -> Self {
        Self {
            state,
            graph,
            decoders: state.engine.channel_types(),
            ids: HashMap::new(),
            fresh: Vec::new(),
            wishes: HashMap::new(),
            channels: Vec::new(),
            ignored: Vec::new(),
        }
    }

    fn apply(&mut self, op: CanvasOp) -> Result<(), AppError> {
        match op {
            CanvasOp::Add {
                name,
                kind,
                picks,
                data,
                channel,
                label,
                position,
                size,
            } => {
                let body = self.body(&kind, picks, data)?;
                let id = self.add(body, label, size)?;
                if !channel.is_empty() {
                    self.set_up(&id, channel)?;
                }
                if let Some(position) = position {
                    self.wishes.insert(id.clone(), position);
                }
                if let Some(name) = name {
                    self.name(name, id)?;
                }
                Ok(())
            }
            CanvasOp::Set {
                node,
                data,
                label,
                position,
                size,
            } => self.set(&node, &data, label, (position, size)),
            CanvasOp::Remove { node } => self.remove(&node),
            CanvasOp::Connect { from, to } => self.connect(&from, &to),
            CanvasOp::Disconnect { from, to } => self.disconnect(&from, &to),
        }
    }

    fn name(&mut self, name: String, id: String) -> Result<(), AppError> {
        if self.graph.node(&name).is_some() || self.ids.contains_key(&name) {
            return Err(AppError::bad_request(format!("{name:?} is already a node")));
        }
        self.ids.insert(name, id);
        Ok(())
    }

    fn id(&self, named: &str) -> Result<String, AppError> {
        let id = self.ids.get(named).map_or(named, String::as_str);
        if self.graph.node(id).is_none() {
            return Err(unknown(self.graph, named));
        }
        Ok(id.to_owned())
    }

    fn body(
        &mut self,
        kind: &str,
        picks: Option<String>,
        data: Object,
    ) -> Result<NodeBody, AppError> {
        let parsed = NodeKind::parse(kind).ok_or_else(|| {
            let kinds: Vec<&str> = NodeKind::ALL.iter().map(|kind| kind.as_str()).collect();
            AppError::bad_request(format!(
                "no node kind {kind:?}; there are {}",
                kinds.join(", ")
            ))
        })?;
        let default = NodeBody::default_for(parsed);
        let mut patch = data;
        let field = match &default {
            NodeBody::Channel(_) => Some("channel_type"),
            NodeBody::Encoder(_) => Some("encoder_type"),
            NodeBody::Processor(_) => Some("processor_type"),
            _ => None,
        };
        match (field, picks) {
            (Some(field), Some(picked)) => {
                patch.insert(field.to_owned(), Value::String(picked));
            }
            (None, Some(_)) => {
                return Err(AppError::bad_request(format!(
                    "a {kind} node takes no type"
                )));
            }
            (Some(field), None) if !patch.contains_key(field) => {
                return Err(AppError::bad_request(format!(
                    "a {kind} node needs a type; search lists them"
                )));
            }
            _ => {}
        }
        self.patched(&default, &patch, kind)
    }

    fn patched(&mut self, body: &NodeBody, data: &Object, of: &str) -> Result<NodeBody, AppError> {
        if data.is_empty() {
            return Ok(body.clone());
        }
        if json!(body).get("data").is_none() {
            return Err(AppError::bad_request(format!("{of} has no settings")));
        }
        let (body, ignored) = merged(body, &json!({ "data": data }))?;
        self.ignored.extend(
            ignored
                .into_iter()
                .map(|key| format!("{of}: {}", key.trim_start_matches("data."))),
        );
        Ok(body)
    }

    fn add(
        &mut self,
        body: NodeBody,
        label: Option<String>,
        size: Option<Size>,
    ) -> Result<String, AppError> {
        let id = fresh_id(self.graph, body.kind())?;
        self.graph.nodes.push(PatchNode {
            id: id.clone(),
            body,
            position: Position { x: 0.0, y: 0.0 },
            size,
            label: label.filter(|label| !label.is_empty()),
        });
        self.fresh.push(id.clone());
        Ok(id)
    }

    fn set_up(&mut self, id: &str, channel: Object) -> Result<(), AppError> {
        let Some(NodeBody::Channel(node)) = self.graph.node(id).map(|node| &node.body) else {
            return Err(AppError::bad_request(
                "only a channel node takes channel settings",
            ));
        };
        let defaults = self
            .decoders
            .iter()
            .find(|decoder| decoder.type_id == node.channel_type)
            .and_then(|decoder| decoder.defaults.clone())
            .ok_or_else(|| AppError::bad_request(format!("no decoder {:?}", node.channel_type)))?;
        let (settings, ignored) = channel_settings(&defaults, channel, None)?;
        if settings.params.type_id() != defaults.params.type_id() {
            return Err(AppError::bad_request(format!(
                "channel names another decoder than type, {:?}",
                defaults.params.type_id()
            )));
        }
        self.ignored
            .extend(ignored.into_iter().map(|key| format!("channel: {key}")));
        self.channels.push((id.to_owned(), settings));
        Ok(())
    }

    fn set(
        &mut self,
        named: &str,
        data: &Object,
        label: Option<String>,
        (position, size): (Option<Position>, Option<Size>),
    ) -> Result<(), AppError> {
        let id = self.id(named)?;
        let Some(at) = self.graph.nodes.iter().position(|node| node.id == id) else {
            return Err(unknown(self.graph, named));
        };
        let held = self.graph.nodes[at].body.clone();
        let body = self.patched(&held, data, &id)?;
        let node = &mut self.graph.nodes[at];
        node.body = body;
        if let Some(label) = label {
            node.label = Some(label).filter(|label| !label.is_empty());
        }
        if size.is_some() {
            node.size = size;
        }
        if let Some(position) = position {
            if !self.fresh.contains(&id) {
                self.fresh.push(id.clone());
            }
            self.wishes.insert(id, position);
        }
        Ok(())
    }

    fn remove(&mut self, named: &str) -> Result<(), AppError> {
        let id = self.id(named)?;
        self.graph.nodes.retain(|node| node.id != id);
        self.graph
            .edges
            .retain(|edge| edge.from.node != id && edge.to.node != id);
        self.fresh.retain(|fresh| *fresh != id);
        self.channels.retain(|(node, _)| *node != id);
        self.wishes.remove(&id);
        self.ids.retain(|_, held| *held != id);
        Ok(())
    }

    fn end(&self, text: &str) -> Result<(String, Option<String>), AppError> {
        if let Ok(id) = self.id(text) {
            return Ok((id, None));
        }
        match text.rsplit_once('.') {
            Some((node, port)) => Ok((self.id(node)?, Some(port.to_owned()))),
            None => Err(unknown(self.graph, text)),
        }
    }

    fn ports(&self, id: &str, direction: PortDirection, only: Option<&str>) -> Vec<PortSpec> {
        self.graph
            .node(id)
            .map_or_default(|node| node.body.ports(Some(&self.decoders)))
            .into_iter()
            .filter(|port| port.direction == direction)
            .filter(|port| only.is_none_or(|only| port.name == only))
            .collect()
    }

    fn connect(&mut self, from: &str, to: &str) -> Result<(), AppError> {
        let (source, out) = self.end(from)?;
        let (sink, into) = self.end(to)?;
        let (out, into) = match (out, into) {
            (Some(out), Some(into)) => (out, into),
            (out, into) => self.only_pair((&source, out.as_deref()), (&sink, into.as_deref()))?,
        };
        let edge = PatchEdge {
            from: PortRef {
                node: source,
                port: out,
            },
            to: PortRef {
                node: sink,
                port: into,
            },
        };
        if !self.graph.edges.contains(&edge) {
            self.graph.edges.push(edge);
        }
        Ok(())
    }

    fn only_pair(
        &self,
        (source, out): (&str, Option<&str>),
        (sink, into): (&str, Option<&str>),
    ) -> Result<(String, String), AppError> {
        let outs = self.ports(source, PortDirection::Out, out);
        let ins = self.ports(sink, PortDirection::In, into);
        let pairs: Vec<(&PortSpec, &PortSpec)> = outs
            .iter()
            .flat_map(|out| ins.iter().map(move |into| (out, into)))
            .filter(|(out, into)| into.payload.admits(&out.payload))
            .collect();
        match pairs.as_slice() {
            [(out, into)] => Ok((out.name.clone(), into.name.clone())),
            [] => Err(AppError::bad_request(format!(
                "nothing {source} puts out fits {sink}: outputs {}; inputs {}",
                names(&self.ports(source, PortDirection::Out, None)),
                names(&self.ports(sink, PortDirection::In, None)),
            ))),
            several => Err(AppError::bad_request(format!(
                "several wires fit, name the ports: {}",
                several
                    .iter()
                    .map(|(out, into)| format!("{source}.{} to {sink}.{}", out.name, into.name))
                    .collect::<Vec<_>>()
                    .join(", ")
            ))),
        }
    }

    fn disconnect(&mut self, from: &str, to: &str) -> Result<(), AppError> {
        let (source, out) = self.end(from)?;
        let (sink, into) = self.end(to)?;
        let count = self.graph.edges.len();
        self.graph.edges.retain(|edge| {
            edge.from.node != source
                || edge.to.node != sink
                || out.as_ref().is_some_and(|port| *port != edge.from.port)
                || into.as_ref().is_some_and(|port| *port != edge.to.port)
        });
        if self.graph.edges.len() == count {
            return Err(AppError::bad_request(format!(
                "no wire from {from} to {to}"
            )));
        }
        Ok(())
    }

    fn finish(self, workspace: i64) -> Edited {
        let sizes = self.state.faces.room(workspace, self.graph);
        let at = |id: &String| self.graph.nodes.iter().position(|node| node.id == *id);
        let fresh: Vec<usize> = self.fresh.iter().filter_map(at).collect();
        let wishes = self
            .wishes
            .iter()
            .filter_map(|(id, wish)| Some((at(id)?, *wish)))
            .collect();
        layout::place(self.graph, &sizes, &fresh, &wishes);
        Edited {
            ids: self.ids,
            placed: placed(self.graph, &self.fresh),
            ignored: self.ignored,
            ..Edited::default()
        }
    }
}

fn names(ports: &[PortSpec]) -> String {
    if ports.is_empty() {
        return "none".to_owned();
    }
    let named: Vec<String> = ports
        .iter()
        .map(|port| format!("{} ({})", port.name, port.port_type.as_str()))
        .collect();
    named.join(", ")
}

fn placed(graph: &PatchGraph, nodes: &[String]) -> Vec<Placed> {
    nodes
        .iter()
        .filter_map(|id| graph.node(id))
        .map(|node| Placed {
            node: node.id.clone(),
            position: node.position,
        })
        .collect()
}

fn fresh_id(graph: &PatchGraph, kind: NodeKind) -> Result<String, AppError> {
    loop {
        let mut bytes = [0u8; ID_BYTES];
        getrandom::fill(&mut bytes)
            .map_err(|err| AppError::internal(format!("no randomness for a node id: {err}")))?;
        let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        let id = format!("{kind}:{hex}");
        if graph.node(&id).is_none() {
            return Ok(id);
        }
    }
}

/// `held` with `patch` laid over it, and the settings in `patch` it has no place for.
pub(super) fn merged<T: Serialize + DeserializeOwned>(
    held: &T,
    patch: &Value,
) -> Result<(T, Vec<String>), AppError> {
    let mut value = serde_json::to_value(held)
        .map_err(|err| AppError::internal(format!("settings do not serialize: {err}")))?;
    lay_over(&mut value, patch.clone());
    let read: T = super::parse(&value)
        .map_err(|err| AppError::bad_request(format!("unusable settings: {err}")))?;
    let kept = serde_json::to_value(&read)
        .map_err(|err| AppError::internal(format!("settings do not serialize: {err}")))?;
    let mut ignored = Vec::new();
    lost(patch, &kept, "", &mut ignored);
    Ok((read, ignored))
}

fn lay_over(target: &mut Value, patch: Value) {
    let Value::Object(patch) = patch else {
        *target = patch;
        return;
    };
    if !target.is_object() {
        *target = json!({});
    }
    let Some(target) = target.as_object_mut() else {
        return;
    };
    for (key, value) in patch {
        if value.is_null() {
            target.remove(&key);
        } else {
            lay_over(target.entry(key).or_insert(Value::Null), value);
        }
    }
}

fn lost(patch: &Value, kept: &Value, path: &str, found: &mut Vec<String>) {
    let (Value::Object(patch), Value::Object(kept)) = (patch, kept) else {
        return;
    };
    for (key, value) in patch {
        let path = if path.is_empty() {
            key.clone()
        } else {
            format!("{path}.{key}")
        };
        match kept.get(key) {
            Some(kept) => lost(value, kept, &path, found),
            None if says_nothing(value) => {}
            None => found.push(path),
        }
    }
}

/// Whether a value could be a default that is left out when written.
fn says_nothing(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => true,
        Value::Number(number) => number.as_f64() == Some(0.0),
        Value::String(text) => text.is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.values().all(says_nothing),
        Value::Bool(true) => false,
    }
}

pub(super) fn channel_settings(
    held: &ChannelSettings,
    mut patch: Object,
    freq_hz: Option<f64>,
) -> Result<(ChannelSettings, Vec<String>), AppError> {
    if let Some(decoder) = patch.remove("decoder") {
        patch.insert("params".to_owned(), json!({ "settings": decoder }));
    }
    if let Some(freq_hz) = freq_hz {
        patch.insert("frequency_hz".to_owned(), json!(freq_hz));
    }
    let (settings, ignored) = merged(held, &Value::Object(patch))?;
    sdrmm_decoder::check(&settings).map_err(|err| AppError::bad_request(err.to_string()))?;
    Ok((settings, ignored))
}

#[derive(Debug, Serialize)]
pub(super) struct Arranged {
    pub workspace: i64,
    pub moved: usize,
    pub placed: Vec<Placed>,
    pub undo_steps: u32,
}

pub(super) fn arrange(state: &AppState, args: &ArrangeArgs) -> Result<Arranged, AppError> {
    let ((moved, placed), workspace, _) = change(state, false, |draft| {
        let graph = &mut draft.snapshot.graph;
        let sizes = state.faces.room(draft.workspace, graph);
        let members = members(graph, &args.nodes)?;
        let moved = layout::arrange(graph, &sizes, &members);
        let ids: Vec<String> = members
            .iter()
            .map(|&at| graph.nodes[at].id.clone())
            .collect();
        Ok((moved, placed(graph, &ids)))
    })?;
    Ok(Arranged {
        workspace,
        moved,
        placed,
        undo_steps: u32::from(moved > 0),
    })
}

pub(super) fn members(graph: &PatchGraph, nodes: &[String]) -> Result<Vec<usize>, AppError> {
    if nodes.is_empty() {
        return Ok((0..graph.nodes.len()).collect());
    }
    let mut members = nodes
        .iter()
        .map(|id| {
            graph
                .nodes
                .iter()
                .position(|node| node.id == *id)
                .ok_or_else(|| unknown(graph, id))
        })
        .collect::<Result<Vec<usize>, AppError>>()?;
    members.sort_unstable();
    members.dedup();
    Ok(members)
}

/// Moves those of `nodes` that turned out to cover something once a browser drew them.
pub(super) async fn settle(
    state: &AppState,
    workspace: i64,
    nodes: Vec<Placed>,
) -> Result<Option<Vec<Placed>>, AppError> {
    let ids: Vec<String> = nodes.iter().map(|placed| placed.node.clone()).collect();
    if ids.is_empty() || !state.faces.drawn(workspace, &ids, DRAWN_WITHIN).await {
        return Ok(None);
    }
    let state = state.clone();
    tokio::task::spawn_blocking(move || clear(&state, workspace, &ids)).await?
}

fn covering(state: &AppState, workspace: i64, graph: &PatchGraph, ids: &[String]) -> Vec<String> {
    let sizes = state.faces.sizes(workspace, graph);
    let pairs = layout::overlaps(graph, &sizes);
    ids.iter()
        .filter(|id| pairs.iter().any(|(a, b)| a == *id || b == *id))
        .cloned()
        .collect()
}

fn clear(
    state: &AppState,
    workspace: i64,
    ids: &[String],
) -> Result<Option<Vec<Placed>>, AppError> {
    let detail = active(state)?;
    if detail.info.id != workspace
        || covering(state, workspace, &detail.snapshot.graph, ids).is_empty()
    {
        return Ok(None);
    }
    let (placed, ..) = change(state, false, |draft| {
        let graph = &mut draft.snapshot.graph;
        let moving = covering(state, draft.workspace, graph, ids);
        let sizes = state.faces.room(draft.workspace, graph);
        let fresh: Vec<usize> = (0..graph.nodes.len())
            .filter(|&at| moving.contains(&graph.nodes[at].id))
            .collect();
        let wishes = fresh
            .iter()
            .map(|&at| (at, graph.nodes[at].position))
            .collect();
        layout::place(graph, &sizes, &fresh, &wishes);
        Ok(placed(graph, &moving))
    })?;
    Ok(Some(placed))
}

#[cfg(test)]
mod tests;
