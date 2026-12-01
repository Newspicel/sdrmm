use sdrmm_wire::WorkspaceNoticeKind;
use serde_json::Value;

/// Moves every stored choice its decoder's form does not offer onto one it does, for the
/// channels kept on a node and those version 1 kept under a radio, and names each node and
/// field it moved. Settings of a decoder not installed stay as they are.
pub(super) fn snap_refused_choices(state: &mut Value) -> Vec<WorkspaceNoticeKind> {
    let mut moved = snap_channels(state.get_mut("channels"));
    for device in list(state.get_mut("devices")) {
        moved.extend(snap_channels(device.get_mut("channels")));
    }
    moved
}

fn list(held: Option<&mut Value>) -> impl Iterator<Item = &mut Value> {
    held.and_then(Value::as_array_mut).into_iter().flatten()
}

fn snap_channels(channels: Option<&mut Value>) -> Vec<WorkspaceNoticeKind> {
    list(channels).filter_map(snap_channel).collect()
}

fn snap_channel(channel: &mut Value) -> Option<WorkspaceNoticeKind> {
    let node = channel.get("node").and_then(Value::as_str);
    let node = node.unwrap_or_default().to_owned();
    let params = channel.get_mut("settings")?.get_mut("params")?;
    let type_id = params.get("type")?.as_str()?.to_owned();
    let fields = snap(&type_id, params.get_mut("settings")?);
    (!fields.is_empty()).then_some(WorkspaceNoticeKind::MovedChoices { node, fields })
}

/// Moves the choices in a `type_id` decoder's `settings` onto ones its form offers, and
/// answers the label of each field that moved.
pub(in crate::store) fn snap(type_id: &str, settings: &mut Value) -> Vec<String> {
    super::install_built_ins();
    sdrmm_decoder::registry()
        .find(type_id)
        .map_or_default(|decoder| decoder.descriptor().snap_choices(settings))
}

#[cfg(test)]
mod tests;
