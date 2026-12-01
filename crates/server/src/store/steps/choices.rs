use serde_json::Value;

/// Moves every stored choice its decoder's form does not offer onto one it does, for the
/// channels kept on a node and those version 1 kept under a radio. Settings of a decoder not
/// installed stay as they are.
pub(super) fn snap_refused_choices(state: &mut Value) {
    snap_channels(state.get_mut("channels"));
    for device in list(state.get_mut("devices")) {
        snap_channels(device.get_mut("channels"));
    }
}

fn list(held: Option<&mut Value>) -> impl Iterator<Item = &mut Value> {
    held.and_then(Value::as_array_mut).into_iter().flatten()
}

fn snap_channels(channels: Option<&mut Value>) {
    for channel in list(channels) {
        let Some(params) = channel
            .get_mut("settings")
            .and_then(|settings| settings.get_mut("params"))
        else {
            continue;
        };
        let Some(type_id) = params
            .get("type")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            continue;
        };
        if let Some(settings) = params.get_mut("settings") {
            snap(&type_id, settings);
        }
    }
}

/// Moves the choices in a `type_id` decoder's `settings` onto ones its form offers, and
/// answers whether any moved.
pub(in crate::store) fn snap(type_id: &str, settings: &mut Value) -> bool {
    super::install_built_ins();
    sdrmm_decoder::registry()
        .find(type_id)
        .is_some_and(|decoder| decoder.descriptor().snap_choices(settings))
}

#[cfg(test)]
mod tests;
