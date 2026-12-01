use rusqlite::params;
use sdrmm_wire::{
    ChannelSettings, Control, PRESET_SNAPSHOT_VERSION, PresetDevice, PresetSnapshot, SettingField,
    WORKSPACE_EXPORT_VERSION, WORKSPACE_STATE_VERSION, WorkspaceNoticeKind, WorkspaceSnapshot,
    WorkspaceState,
};
use serde_json::{Value, json};

use super::snap_refused_choices;
use crate::store::{SettingsStep, Store, steps};

const ME: Option<&str> = Some("me");

fn store() -> (Store, i64) {
    let store = Store::open(None).expect("store");
    let id = store
        .active_workspace_id()
        .expect("active")
        .expect("seeded");
    (store, id)
}

/// A number beside the default of an always shown numeric choice, nearer to it than to any
/// other option.
fn off_default(field: &SettingField, defaults: &Value) -> Option<(String, f64)> {
    let Control::Choice { options } = &field.control else {
        return None;
    };
    if !field.when.is_empty() || field.key.contains('.') {
        return None;
    }
    let held = defaults.get(&field.key)?.as_f64()?;
    let gap = options
        .iter()
        .filter_map(|option| option.value.as_f64())
        .map(|value| (value - held).abs())
        .filter(|gap| *gap > 0.0)
        .fold(f64::INFINITY, f64::min);
    gap.is_finite()
        .then(|| (field.key.clone(), held + gap / 4.0))
}

/// One channel of every decoder whose form holds such a choice, stored just off its default,
/// beside the defaults.
fn stale_channels() -> Vec<(Value, ChannelSettings)> {
    sdrmm_decoder::descriptors()
        .into_iter()
        .filter_map(|descriptor| {
            let defaults = descriptor.defaults?;
            let (key, off) = descriptor
                .settings
                .iter()
                .find_map(|field| off_default(field, &defaults.params.settings))?;
            let mut stale = serde_json::to_value(&defaults).ok()?;
            stale["params"]["settings"][key] = off.into();
            Some((stale, defaults))
        })
        .collect()
}

/// The node and field each channel of `stale_state` moves on.
fn moves() -> Vec<(String, Vec<String>)> {
    sdrmm_decoder::descriptors()
        .iter()
        .filter_map(|descriptor| {
            let defaults = &descriptor.defaults.as_ref()?.params.settings;
            let stale = |field: &&SettingField| off_default(field, defaults).is_some();
            Some(descriptor.settings.iter().find(stale)?.label.clone())
        })
        .enumerate()
        .map(|(n, field)| (format!("ch{n}"), vec![field]))
        .collect()
}

fn moves_of(notices: impl IntoIterator<Item = WorkspaceNoticeKind>) -> Vec<(String, Vec<String>)> {
    notices
        .into_iter()
        .filter_map(|notice| match notice {
            WorkspaceNoticeKind::MovedChoices { node, fields } => Some((node, fields)),
            _ => None,
        })
        .collect()
}

fn told(store: &Store, id: i64) -> Vec<(String, Vec<String>)> {
    let detail = store.workspace(id).expect("detail");
    moves_of(detail.notices.into_iter().map(|notice| notice.notice))
}

fn state_of(channels: &[(Value, ChannelSettings)]) -> Value {
    let channels: Vec<Value> = channels
        .iter()
        .enumerate()
        .map(|(n, (stale, _))| json!({ "node": format!("ch{n}"), "settings": stale }))
        .collect();
    json!({ "version": WORKSPACE_STATE_VERSION, "devices": [], "channels": channels })
}

fn stale_state() -> (Value, Vec<ChannelSettings>) {
    let _installed = steps::mark().expect("mark");
    let channels = stale_channels();
    assert!(!channels.is_empty(), "no decoder offers a numeric choice");
    for (stale, _) in &channels {
        assert!(
            sdrmm_decoder::check(&typed(stale)).is_err(),
            "{stale} is offered"
        );
    }
    let defaults = channels.iter().map(|(_, held)| held.clone()).collect();
    (state_of(&channels), defaults)
}

fn typed<T: serde::de::DeserializeOwned>(value: &Value) -> T {
    serde_json::from_value(value.clone()).expect("parses")
}

fn plant(store: &Store, id: i64, state: &str) {
    store
        .lock()
        .execute(
            "INSERT INTO workspace_state (workspace_id, updated_at, state) VALUES (?1, 't', ?2) \
             ON CONFLICT(workspace_id) DO UPDATE SET state = ?2",
            params![id, state],
        )
        .expect("plant");
}

fn stored(store: &Store, id: i64) -> (WorkspaceState, Option<String>) {
    let (state, mark): (String, Option<String>) = store
        .lock()
        .query_row(
            "SELECT state, upgraded FROM workspace_state WHERE workspace_id = ?1",
            params![id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("row");
    (serde_json::from_str(&state).expect("state"), mark)
}

fn now() -> String {
    steps::mark().expect("mark").as_str().to_owned()
}

fn normal(settings: &ChannelSettings) -> sdrmm_wire::ChannelParams {
    sdrmm_decoder::normalize(&settings.params).expect("the decoder takes the settings")
}

fn on_their_defaults<'a>(
    held: impl IntoIterator<Item = &'a ChannelSettings>,
    defaults: &[ChannelSettings],
) -> bool {
    let held: Vec<&ChannelSettings> = held.into_iter().collect();
    held.len() == defaults.len()
        && held.iter().zip(defaults).all(|(held, defaults)| {
            sdrmm_decoder::check(held).is_ok() && normal(held) == normal(defaults)
        })
}

fn channels(state: &WorkspaceState) -> impl Iterator<Item = &ChannelSettings> {
    state.channels.iter().map(|channel| &channel.settings)
}

#[test]
fn a_stored_choice_off_the_form_is_refused_as_stored_and_loads_on_the_nearest_option() {
    let (store, id) = store();
    let (stale, defaults) = stale_state();
    plant(&store, id, &stale.to_string());
    let state = store.workspace_state(id).expect("reads");
    assert!(on_their_defaults(channels(&state), &defaults));
}

#[test]
fn a_choice_moved_on_a_read_is_told_once_with_its_node_and_field() {
    let (store, id) = store();
    let (stale, _) = stale_state();
    plant(&store, id, &stale.to_string());
    store.workspace_state(id).expect("reads");
    assert_eq!(told(&store, id), moves());
    store.workspace_state(id).expect("reads again");
    assert_eq!(
        told(&store, id),
        moves(),
        "a choice that moved was told twice"
    );
}

#[test]
fn a_choice_moved_on_a_write_or_an_import_is_told_too() {
    let (store, id) = store();
    let (stale, defaults) = stale_state();
    store
        .put_workspace_state(id, &typed(&stale))
        .expect("writes");
    assert_eq!(told(&store, id), moves());

    let mut held = WorkspaceState::new();
    held.put_channel("held", defaults[0].clone());
    store.put_workspace_state(id, &held).expect("writes");
    assert_eq!(told(&store, id), moves(), "an offered choice was told");

    let mut export = json!({
        "version": WORKSPACE_EXPORT_VERSION,
        "name": "Imported",
        "snapshot": WorkspaceSnapshot::starter(),
        "state": stale,
    });
    assert_eq!(moves_of(steps::upgrade_import(&mut export)), moves());
}

#[test]
fn stored_settings_are_rewritten_once_then_marked_and_read_as_stored() {
    let (store, id) = store();
    let (stale, defaults) = stale_state();
    plant(&store, id, &stale.to_string());
    store.workspace_state(id).expect("reads");
    let (rewritten, mark) = stored(&store, id);
    assert!(on_their_defaults(channels(&rewritten), &defaults));
    assert_eq!(mark, None, "a new text is unmarked");
    store.workspace_state(id).expect("reads again");
    assert_eq!(stored(&store, id).1, Some(now()));

    plant(&store, id, &stale.to_string());
    assert_eq!(stored(&store, id).1, None, "a new text drops the mark");
    store
        .lock()
        .execute(
            "UPDATE workspace_state SET upgraded = ?2 WHERE workspace_id = ?1",
            params![id, now()],
        )
        .expect("forge a mark");
    let read = store.workspace_state(id).expect("reads");
    assert_eq!(read, typed(&stale), "a marked row skips the steps");
}

#[test]
fn written_settings_are_marked_and_stale_ones_stored_snapped() {
    let (store, id) = store();
    let (stale, defaults) = stale_state();
    let mut state = WorkspaceState::new();
    state.put_channel("held", defaults[0].clone());
    store.put_workspace_state(id, &state).expect("writes");
    assert_eq!(stored(&store, id), (state, Some(now())));

    store
        .put_workspace_state(id, &typed(&stale))
        .expect("writes");
    assert!(on_their_defaults(
        channels(&stored(&store, id).0),
        &defaults
    ));
}

#[test]
fn an_undo_reaches_settings_snapped_and_writes_the_entry_back() {
    let (store, id) = store();
    let (stale, defaults) = stale_state();
    let before: WorkspaceState = typed(&stale);
    let mut after = WorkspaceState::new();
    for (n, held) in defaults.iter().enumerate() {
        let mut moved = held.clone();
        moved.frequency_hz += 1_000.0;
        after.put_channel(&format!("ch{n}"), moved);
    }
    store.put_workspace_state(id, &after).expect("writes");
    let step = SettingsStep {
        node: "ch0",
        before: &before,
        after: &after,
    };
    assert!(store.record_settings(id, &step, ME).expect("records"));

    let back = store.undo_workspace(id, ME).expect("undoes");
    let reached = back.settings.expect("the dial moved back");
    assert!(on_their_defaults(channels(&reached), &defaults));
    assert_eq!(
        reached.channels[0].settings.frequency_hz,
        defaults[0].frequency_hz
    );
    assert_eq!(store.workspace_state(id).expect("reads"), reached);
    let base: String = store
        .lock()
        .query_row(
            "SELECT state FROM workspace_history WHERE workspace_id = ?1 AND seq = 1",
            params![id],
            |row| row.get(0),
        )
        .expect("the base entry");
    let base: WorkspaceState = serde_json::from_str(&base).expect("state");
    assert!(on_their_defaults(channels(&base), &defaults));
}

#[test]
fn an_import_snaps_the_settings_it_carries() {
    let (stale, defaults) = stale_state();
    let mut export = json!({
        "version": WORKSPACE_EXPORT_VERSION,
        "name": "Imported",
        "snapshot": WorkspaceSnapshot::starter(),
        "state": stale,
    });
    steps::upgrade_import(&mut export);
    let state: WorkspaceState = typed(&export["state"]);
    assert!(on_their_defaults(channels(&state), &defaults));
}

#[test]
fn a_preset_loads_its_channels_snapped() {
    let (store, _) = store();
    let (stale, defaults) = stale_state();
    let state: WorkspaceState = typed(&stale);
    let preset = PresetSnapshot {
        version: PRESET_SNAPSHOT_VERSION,
        devices: vec![PresetDevice {
            node: "device".to_owned(),
            device_id: "virtual:band".to_owned(),
            settings: sdrmm_wire::DeviceSettings::default(),
            channels: channels(&state).cloned().collect(),
        }],
    };
    let id = store.create_preset("Stale", &preset).expect("saves");
    let loaded = store.preset_snapshot(id).expect("loads");
    assert!(on_their_defaults(&loaded.devices[0].channels, &defaults));
}

#[test]
fn channels_kept_under_a_radio_are_snapped_where_they_sit() {
    let (stale, defaults) = stale_state();
    let mut state = json!({
        "version": 1,
        "devices": [{
            "node": "radio",
            "settings": { "center_hz": 100_000_000.0 },
            "channels": stale["channels"],
        }],
    });
    let told = snap_refused_choices(&mut state);
    assert_eq!(moves_of(told), moves());
    let nested: Vec<ChannelSettings> = state["devices"][0]["channels"]
        .as_array()
        .expect("channels")
        .iter()
        .map(|channel| typed(&channel["settings"]))
        .collect();
    assert!(on_their_defaults(&nested, &defaults));
}

#[test]
fn settings_of_an_unknown_decoder_and_offered_choices_stay() {
    let (_, defaults) = stale_state();
    let mut state = json!({
        "version": WORKSPACE_STATE_VERSION,
        "channels": [
            { "node": "gone", "settings": { "frequency_hz": 1.0,
              "params": { "type": "no_such_decoder", "settings": { "bandwidth_hz": 1 } } } },
            { "node": "kept", "settings": defaults[0] },
        ],
    });
    let stored = state.clone();
    assert!(snap_refused_choices(&mut state).is_empty());
    assert_eq!(state, stored);
}
