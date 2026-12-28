use sdrmm_wire::{NodeBody, PatchNode, ResolvedPatch, Runs, StateSnapshot};
use serde_json::{Value, json};

use super::{Refused, args::OverviewArgs, canvas, layout};
use crate::{AppState, rest::AppError, workspace};

const LISTED: usize = 100;
const MAX_INSPECTED: usize = 20;
const MAX_OVERLAPS: usize = 40;

pub(super) fn overview(state: &AppState, args: &OverviewArgs) -> Result<Value, AppError> {
    let stored = state.store.list_workspaces()?;
    let workspaces: Vec<Value> = stored
        .workspaces
        .iter()
        .map(|info| json!({ "id": info.id, "name": info.name, "nodes": info.nodes }))
        .collect();
    if stored.active.is_none() {
        return Ok(json!({ "workspace": null, "workspaces": workspaces }));
    }
    let detail = canvas::active(state)?;
    let graph = &detail.snapshot.graph;
    let live = state.engine.snapshot();
    let patch = workspace::resolve(graph, &live);
    let sizes = state.faces.sizes(detail.info.id, graph);
    let limit = args.limit.unwrap_or(LISTED).max(1);
    let shown = |id: &str| {
        graph
            .nodes
            .iter()
            .skip(args.offset)
            .take(limit)
            .any(|node| node.id == id)
    };
    let nodes: Vec<Value> = graph
        .nodes
        .iter()
        .zip(&sizes)
        .skip(args.offset)
        .take(limit)
        .map(|(node, size)| {
            json!({
                "id": node.id,
                "kind": node.body.kind().as_str(),
                "type": picked(&node.body),
                "label": title(node),
                "state": running(&patch, &live, node),
                "freq_hz": frequency(&patch, &live, &detail, node),
                "box": [node.position.x, node.position.y, size.w, size.h],
            })
        })
        .map(without_nulls)
        .collect();
    let wires: Vec<String> = graph
        .edges
        .iter()
        .filter(|edge| shown(&edge.from.node) || shown(&edge.to.node))
        .map(|edge| {
            format!(
                "{}.{} > {}.{}",
                edge.from.node, edge.from.port, edge.to.node, edge.to.port
            )
        })
        .collect();
    let overlaps = layout::overlaps(graph, &sizes);
    Ok(json!({
        "workspace": { "id": detail.info.id, "name": detail.info.name },
        "problems": state.problems.all(),
        "overlap_count": overlaps.len(),
        "overlaps": overlaps.iter().take(MAX_OVERLAPS).collect::<Vec<_>>(),
        "node_count": graph.nodes.len(),
        "nodes": nodes,
        "wires": wires,
        "can_undo": detail.history.can_undo || state.store
            .workspace_for(detail.info.id, Some(super::MCP_AUTHOR))?.history.can_undo,
        "workspaces": workspaces,
        "people": state.presence.peers().iter().map(|peer| peer.name.clone()).collect::<Vec<_>>(),
    }))
}

fn without_nulls(mut value: Value) -> Value {
    if let Some(fields) = value.as_object_mut() {
        fields.retain(|_, field| !field.is_null());
    }
    value
}

/// What a node is called: its label, or what it is.
pub(super) fn title(node: &PatchNode) -> String {
    let kind = || match picked(&node.body) {
        Some(picked) => format!("{} {picked}", node.body.name()),
        None => node.body.name(),
    };
    node.label.clone().unwrap_or_else(kind)
}

pub(super) fn picked(body: &NodeBody) -> Option<&str> {
    match body {
        NodeBody::Channel(channel) => Some(&channel.channel_type),
        NodeBody::Encoder(encoder) => Some(&encoder.encoder_type),
        NodeBody::Processor(processor) => Some(&processor.processor_type),
        _ => None,
    }
}

fn running(patch: &ResolvedPatch, live: &StateSnapshot, node: &PatchNode) -> Option<String> {
    match patch.runs(&node.id)? {
        Runs::Unbound { reason } => Some(reason.text().to_owned()),
        Runs::Radio { device_set } => {
            let set = live.device_sets.iter().find(|set| set.id == *device_set)?;
            Some(set.error.clone().unwrap_or_else(|| "running".to_owned()))
        }
        Runs::Channel {
            device_set,
            channel,
            ..
        } => {
            let heard = live
                .device_sets
                .iter()
                .find(|set| set.id == *device_set)?
                .channels
                .iter()
                .find(|held| held.id == *channel)?;
            Some(if heard.out_of_band.is_some() {
                "out of its radio's band".to_owned()
            } else {
                "running".to_owned()
            })
        }
        Runs::Trunk { followers, .. } => Some(format!("following {} channels", followers.len())),
        Runs::Engine | Runs::Server => None,
    }
}

fn frequency(
    patch: &ResolvedPatch,
    live: &StateSnapshot,
    detail: &sdrmm_wire::WorkspaceDetail,
    node: &PatchNode,
) -> Option<f64> {
    if let Some(id) = patch.device_set(&node.id) {
        let set = live.device_sets.iter().find(|set| set.id == id)?;
        return set.settings.center_hz;
    }
    live.device_sets
        .iter()
        .flat_map(|set| &set.channels)
        .find(|channel| channel.node.as_deref() == Some(node.id.as_str()))
        .map(|channel| channel.settings.frequency_hz)
        .or_else(|| {
            detail
                .state
                .channel(&node.id)
                .map(|channel| channel.settings.frequency_hz)
        })
}

pub(super) fn inspect(state: &AppState, nodes: &[String]) -> Result<Value, Refused> {
    if nodes.is_empty() || nodes.len() > MAX_INSPECTED {
        return Err(Refused::new(format!("name 1 to {MAX_INSPECTED} nodes")));
    }
    let detail = canvas::active(state)?;
    let live = state.engine.snapshot();
    let patch = workspace::resolve(&detail.snapshot.graph, &live);
    let seen = nodes
        .iter()
        .map(|id| inspected(state, &detail, (&live, &patch), id))
        .collect::<Result<Vec<Value>, Refused>>()?;
    Ok(json!({ "nodes": seen }))
}

fn inspected(
    state: &AppState,
    detail: &sdrmm_wire::WorkspaceDetail,
    (live, patch): (&StateSnapshot, &ResolvedPatch),
    id: &str,
) -> Result<Value, Refused> {
    let graph = &detail.snapshot.graph;
    let node = graph.node(id).ok_or_else(|| canvas::unknown(graph, id))?;
    let ports: Vec<Value> = node
        .body
        .ports(Some(&state.engine.channel_types()))
        .iter()
        .map(|port| {
            let wired: Vec<String> = graph
                .edges
                .iter()
                .filter_map(|edge| {
                    if edge.from.node == id && edge.from.port == port.name {
                        Some(format!("{}.{}", edge.to.node, edge.to.port))
                    } else if edge.to.node == id && edge.to.port == port.name {
                        Some(format!("{}.{}", edge.from.node, edge.from.port))
                    } else {
                        None
                    }
                })
                .collect();
            json!({
                "name": port.name,
                "direction": port.direction,
                "type": port.port_type,
                "wired_to": wired,
            })
        })
        .collect();
    let radio = patch
        .device_set(id)
        .and_then(|held| live.device_sets.iter().find(|set| set.id == held));
    let channels = || live.device_sets.iter().flat_map(|set| &set.channels);
    let decoder = channels().find(|channel| channel.node.as_deref() == Some(id));
    let scan = live
        .device_sets
        .iter()
        .flat_map(|set| &set.scanners)
        .find(|scanner| scanner.settings.node.as_deref() == Some(id));
    let array = state
        .engine
        .array_statuses()
        .into_iter()
        .find(|status| status.node == id);
    Ok(without_nulls(json!({
        "node": node,
        "state": running(patch, live, node),
        "problems": Some(state.problems.of(id)).filter(|found| !found.is_empty()),
        "ports": ports,
        "radio": radio.map(radio_view),
        "channel": decoder,
        "saved_channel": detail.state.channel(id).map(|channel| &channel.settings),
        "scan": scan,
        "array": array,
    })))
}

fn radio_view(set: &sdrmm_wire::DeviceSet) -> Value {
    let mut view = json!(set);
    let carried: Vec<&str> = set
        .channels
        .iter()
        .filter_map(|channel| channel.node.as_deref())
        .collect();
    view["channels"] = json!(carried);
    view
}
