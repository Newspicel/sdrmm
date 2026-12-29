use sdrmm_array::descriptor;
use sdrmm_engine::EngineError;
use sdrmm_wire::{ControlAck, NodeActed, NodeAction, ProcessorAction};

use super::{ApiError, AppError, AppState, Author, Json, Path, State};
use crate::encoders::takes_no_such_action;

mod capture;
mod retype;
mod tune;

pub(crate) use tune::{Tuner, tune as tune_node};

const NOT_RUNNING: &str = "Not running";

#[utoipa::path(
    post, path = "/api/workspaces/active/nodes/{node}/actions",
    params(("node" = String, Path, description = "Node of the active workspace")),
    request_body = NodeAction,
    responses(
        (status = 200, description = "What the action did. A control action lists one ack per \
                                      wired target; a failed target carries `error`",
         body = NodeActed),
        (status = 400, description = "The node takes no such action, is locked, or is not wired",
         body = ApiError),
        (status = 404, description = "No such node", body = ApiError),
        (status = 422, description = "Malformed request body", body = ApiError),
    ),
)]
pub(super) async fn node_action(
    State(state): State<AppState>,
    Path(node): Path<String>,
    author: Author,
    Json(action): Json<NodeAction>,
) -> Result<Json<NodeActed>, AppError> {
    let acted = tokio::task::spawn_blocking(move || act(&state, &node, action, author.as_deref()))
        .await??;
    Ok(Json(acted))
}

pub(crate) fn act(
    state: &AppState,
    node: &str,
    action: NodeAction,
    author: Option<&str>,
) -> Result<NodeActed, AppError> {
    match action {
        NodeAction::Tune { freq_hz } => {
            let tuner = Tuner {
                author,
                actor: None,
            };
            tune_node(state, node, freq_hz, tuner).map(|()| NodeActed::Tuned)
        }
        NodeAction::Retype { channel_type } => retype::retype(state, node, &channel_type, author)
            .map(|dropped| NodeActed::Retyped { dropped }),
        NodeAction::Playback(request) => {
            capture::playback(state, node, &request).map(NodeActed::Playback)
        }
        NodeAction::NetworkExport(action) => {
            capture::network_export(state, node, action).map(NodeActed::NetworkExport)
        }
        NodeAction::Scan(_) | NodeAction::Hunt(_) => {
            control(state, node, action, author).map(NodeActed::Controlled)
        }
        NodeAction::Transmit(sdrmm_wire::TransmitAction::Arm) => {
            node_of(&state.resolved.current(), node)?;
            crate::transmit::arm(state, node).map(|armed| NodeActed::Armed(Box::new(armed)))
        }
        NodeAction::Transmit(sdrmm_wire::TransmitAction::Disarm) => {
            crate::transmit::disarm(state, node).map(|()| NodeActed::Disarmed)
        }
        NodeAction::TransmitArray(sdrmm_wire::TransmitArrayAction::Calibrate) => {
            node_of(&state.resolved.current(), node)?;
            crate::transmit::calibrate(state, node).map(|()| NodeActed::Calibrating)
        }
        NodeAction::Send(sent) => {
            crate::encoders::send(state, node, &sent.message).map(|()| NodeActed::Sent)
        }
        NodeAction::Answer(record) => crate::exchanges::answer(state, node, &record)
            .map(|message| NodeActed::Answered { message }),
        NodeAction::Processor(action) => {
            processor(state, node, action).map(|()| NodeActed::Processed)
        }
        NodeAction::Spectrometer(action) => {
            state.spectrometers.act(state, node, action)?;
            Ok(NodeActed::Done)
        }
        NodeAction::SkyMap(action) => {
            state.sky_maps.act(state, node, action)?;
            Ok(NodeActed::Done)
        }
        NodeAction::Atlas(action) => {
            state.atlas.act(state, node, action)?;
            Ok(NodeActed::Done)
        }
    }
}

fn processor(state: &AppState, node: &str, action: ProcessorAction) -> Result<(), AppError> {
    let resolved = state.resolved.current();
    let takes = node_of(&resolved, node)?
        .body
        .processor_params()
        .and_then(|params| descriptor(params.type_id()))
        .is_some_and(|descriptor| descriptor.takes(action));
    if !takes {
        return Err(takes_no_such_action(node));
    }
    state
        .engine
        .processor_action(node, action)
        .map_err(|error| match error {
            EngineError::ProcessorNotFound(_) => AppError::conflict(NOT_RUNNING),
            other => AppError::conflict(other.to_string()),
        })?;
    state.reports.act(node, action);
    Ok(())
}

fn control(
    state: &AppState,
    node: &str,
    action: NodeAction,
    author: Option<&str>,
) -> Result<Vec<ControlAck>, AppError> {
    let _held = state.sweeps.hold();
    let resolved = state.resolved.current();
    let body = &node_of(&resolved, node)?.body;
    let command = crate::sweeps::command(action, body).ok_or_else(|| takes_no_such_action(node))?;
    let acks = state
        .control
        .deliver(&state.engine, &resolved.patch, node, &command);
    crate::sweeps::remember(state, node, &command, &acks, author)?;
    if acks.is_empty() {
        return Err(AppError::bad_request("Wire control to a decoder"));
    }
    Ok(acks)
}

fn node_of<'a>(
    resolved: &'a crate::resolved::Resolved,
    node: &str,
) -> Result<&'a sdrmm_wire::PatchNode, AppError> {
    resolved
        .graph
        .node(node)
        .ok_or_else(|| AppError::not_found(format!("No node {node}")))
}

pub(crate) fn controlled(acted: NodeActed) -> Result<Vec<ControlAck>, AppError> {
    let NodeActed::Controlled(acks) = acted else {
        return Err(AppError::internal(
            "a control action acted on nothing".to_owned(),
        ));
    };
    match acks.iter().find_map(|ack| ack.error.as_ref()) {
        Some(error) => Err(AppError::bad_request(error.clone())),
        None => Ok(acks),
    }
}
