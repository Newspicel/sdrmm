use sdrmm_wire::{ChannelParams, WorkspaceNoticeKind};
use serde::Deserialize;
use serde_json::Value;

/// Holds every stored channel's settings as its decoder shapes what was asked of it, for the
/// channels kept on a node and those version 1 kept under a radio. So what an import, a preset
/// or a history row brings shows what will run before a radio carries it. Settings no
/// installed decoder takes stay as they are.
pub(super) fn shape_settings(state: &mut Value) -> Vec<WorkspaceNoticeKind> {
    shape_channels(state.get_mut("channels"));
    for device in list(state.get_mut("devices")) {
        shape_channels(device.get_mut("channels"));
    }
    Vec::new()
}

fn list(held: Option<&mut Value>) -> impl Iterator<Item = &mut Value> {
    held.and_then(Value::as_array_mut).into_iter().flatten()
}

fn shape_channels(channels: Option<&mut Value>) {
    for channel in list(channels) {
        let stored = channel
            .get_mut("settings")
            .and_then(|settings| settings.get_mut("params"));
        if let Some(stored) = stored
            && let Ok(mut params) = ChannelParams::deserialize(&*stored)
            && shape(&mut params)
            && let Ok(shaped) = serde_json::to_value(&params)
        {
            *stored = shaped;
        }
    }
}

/// Holds `params` as their decoder shapes what was asked of them, and answers whether that
/// moved them. Params no installed decoder takes stay as they are.
pub(in crate::store) fn shape(params: &mut ChannelParams) -> bool {
    super::install_built_ins();
    match sdrmm_decoder::shaped(None, params) {
        Ok(shaped) if shaped != *params => {
            *params = shaped;
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests;
