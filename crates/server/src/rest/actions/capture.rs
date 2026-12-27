use sdrmm_wire::{
    BASEBAND_PORT, DeviceRef, DeviceSet, IQ_PORT, NetworkExportAction, NetworkExportSettings,
    NetworkExportStatus, NodeBody, PlaybackRequest, PlaybackStatus, Tap,
};

use super::{node_of, takes_no_such_action};
use crate::{AppState, resolved::Resolved, rest::AppError};

fn plays_a_recording(body: &NodeBody) -> bool {
    match body {
        NodeBody::Device(device) => device.device.as_ref().is_some_and(DeviceRef::is_recording),
        _ => false,
    }
}

fn fed_lane(resolved: &Resolved, node: &str) -> Option<(u32, u32)> {
    resolved
        .patch
        .first_feed(node, IQ_PORT)?
        .tap
        .as_ref()?
        .lane()
}

pub(super) fn network_export(
    state: &AppState,
    node: &str,
    action: NetworkExportAction,
) -> Result<NetworkExportStatus, AppError> {
    let resolved = state.resolved.current();
    let NodeBody::NetworkExport(body) = &node_of(&resolved, node)?.body else {
        return Err(takes_no_such_action(node));
    };
    match action {
        NetworkExportAction::Start => start_export(state, &resolved, node, body.settings.clone()),
        NetworkExportAction::Stop => stop_export(state, node),
    }
}

fn start_export(
    state: &AppState,
    resolved: &Resolved,
    node: &str,
    settings: NetworkExportSettings,
) -> Result<NetworkExportStatus, AppError> {
    let engine = &state.engine;
    if let Some((set, stream)) = fed_lane(resolved, node) {
        return Ok(engine.start_network_export(set, node, stream, &settings)?);
    }
    let tap = resolved
        .patch
        .feeds(node, BASEBAND_PORT)
        .iter()
        .find_map(|feed| feed.tap.as_ref())
        .ok_or_else(|| AppError::bad_request("Nothing wired is running"))?;
    if let Tap::Node { node: encoder, .. } = tap {
        return Ok(engine.start_encoder_network_export(encoder, node.to_owned(), settings)?);
    }
    let channel = tap
        .channels()
        .into_iter()
        .next()
        .ok_or_else(|| AppError::bad_request("Nothing wired is running"))?;
    Ok(engine.start_channel_network_export(
        channel.device_set,
        channel.channel,
        node.to_owned(),
        settings,
    )?)
}

fn stop_export(state: &AppState, node: &str) -> Result<NetworkExportStatus, AppError> {
    let live = state.engine.snapshot();
    let exports = |set: &DeviceSet| {
        set.network_export
            .as_ref()
            .is_some_and(|export| export.node == node)
    };
    if let Some(set) = live.device_sets.iter().find(|set| exports(set)) {
        return Ok(state.engine.stop_network_export(set.id, node)?);
    }
    let encoder = live.node_streams.iter().find(|stream| {
        stream
            .network_export
            .as_ref()
            .is_some_and(|export| export.node == node)
    });
    if let Some(encoder) = encoder {
        return Ok(state
            .engine
            .stop_encoder_network_export(&encoder.node, node)?);
    }
    let channel = live.device_sets.iter().find_map(|set| {
        set.channels
            .iter()
            .find(|channel| {
                channel
                    .network_export
                    .as_ref()
                    .is_some_and(|export| export.node == node)
            })
            .map(|channel| (set.id, channel.id))
    });
    let (set, channel) = channel.ok_or_else(|| AppError::bad_request("Not exporting"))?;
    Ok(state
        .engine
        .stop_channel_network_export(set, channel, node)?)
}

pub(super) fn playback(
    state: &AppState,
    node: &str,
    request: &PlaybackRequest,
) -> Result<PlaybackStatus, AppError> {
    let resolved = state.resolved.current();
    let body = &node_of(&resolved, node)?.body;
    if matches!(body, NodeBody::AudioFile(_)) {
        return state
            .audio_files
            .act(state, node, request)
            .map_err(AppError::bad_request);
    }
    if !plays_a_recording(body) {
        return Err(takes_no_such_action(node));
    }
    let set = resolved
        .patch
        .device_set(node)
        .ok_or_else(|| AppError::bad_request(format!("{node} has no recording open")))?;
    Ok(state.engine.control_playback(set, request)?)
}
