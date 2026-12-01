use rusqlite::params;
use sdrmm_channels::{Fst4Params, Fst4Period};
use sdrmm_wire::{
    ChannelParams, ChannelSettings, Control, PRESET_SNAPSHOT_VERSION, PresetDevice, PresetSnapshot,
    SettingField, WORKSPACE_EXPORT_VERSION, WORKSPACE_STATE_VERSION, WorkspaceSnapshot,
    WorkspaceState,
};
use serde_json::{Value, json};

use super::shape_settings;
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

/// Every value a form field offers at its edges: a choice's options and a number's bounds.
fn offered(field: &SettingField) -> Vec<Value> {
    match &field.control {
        Control::Choice { options } => options.iter().map(|option| option.value.clone()).collect(),
        Control::Number(spec) => [spec.min, spec.max]
            .into_iter()
            .flatten()
            .map(Value::from)
            .collect(),
        _ => Vec::new(),
    }
}

fn shaped(settings: &ChannelSettings) -> Option<ChannelParams> {
    sdrmm_decoder::shaped(None, &settings.params).ok()
}

/// Settings a decoder shapes: its defaults with one field on another value its form offers,
/// the first such of every decoder that has one.
fn asked_channels() -> Vec<ChannelSettings> {
    sdrmm_decoder::descriptors()
        .into_iter()
        .filter_map(|descriptor| {
            let defaults = descriptor.defaults?;
            descriptor
                .settings
                .iter()
                .filter(|field| !field.key.contains('.'))
                .flat_map(|field| offered(field).into_iter().map(|value| (&field.key, value)))
                .find_map(|(key, value)| {
                    let mut asked = defaults.clone();
                    asked.params.settings[key.as_str()] = value;
                    shaped(&asked)?.asked.map(|_| asked)
                })
        })
        .collect()
}

/// A state of channels as asked, beside the params their decoders shape them into.
fn asked_state() -> (WorkspaceState, Vec<ChannelParams>) {
    let _installed = steps::mark().expect("mark");
    let asked = asked_channels();
    assert!(
        !asked.is_empty(),
        "no decoder shapes a setting its form offers"
    );
    let mut state = WorkspaceState::new();
    for (n, settings) in asked.iter().enumerate() {
        state.put_channel(&format!("ch{n}"), settings.clone());
    }
    (state, asked.iter().filter_map(shaped).collect())
}

fn held(channels: &[ChannelSettings]) -> Vec<ChannelParams> {
    channels.iter().map(|held| held.params.clone()).collect()
}

fn kept(state: &WorkspaceState) -> Vec<ChannelParams> {
    state
        .channels
        .iter()
        .map(|channel| channel.settings.params.clone())
        .collect()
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

#[test]
fn written_settings_are_stored_shaped_beside_what_was_asked() {
    let (store, id) = store();
    let (asked, shaped) = asked_state();
    store.put_workspace_state(id, &asked).expect("writes");
    let read = store.workspace_state(id).expect("reads");
    assert_eq!(kept(&read), shaped);
    for (held, asked) in kept(&read).iter().zip(kept(&asked)) {
        assert_ne!(
            held.settings, asked.settings,
            "{} is not shaped",
            held.type_id
        );
        assert_eq!(held.asked, Some(asked.settings));
    }

    store.put_workspace_state(id, &read).expect("writes again");
    let mark = steps::mark().expect("mark").as_str().to_owned();
    assert_eq!(stored(&store, id), (read, Some(mark)));
}

#[test]
fn settings_stored_as_asked_are_shaped_on_a_read() {
    let (store, id) = store();
    let (asked, shaped) = asked_state();
    let text = serde_json::to_string(&asked).expect("state");
    store
        .lock()
        .execute(
            "INSERT INTO workspace_state (workspace_id, updated_at, state) VALUES (?1, 't', ?2) \
             ON CONFLICT(workspace_id) DO UPDATE SET state = ?2",
            params![id, text],
        )
        .expect("plant");
    assert_eq!(kept(&store.workspace_state(id).expect("reads")), shaped);
    assert_eq!(kept(&stored(&store, id).0), shaped);
}

#[test]
fn an_import_shapes_the_settings_it_carries() {
    let (asked, shaped) = asked_state();
    let mut export = json!({
        "version": WORKSPACE_EXPORT_VERSION,
        "name": "Imported",
        "snapshot": WorkspaceSnapshot::starter(),
        "state": asked,
    });
    steps::upgrade_import(&mut export);
    let state: WorkspaceState = serde_json::from_value(export["state"].take()).expect("state");
    assert_eq!(kept(&state), shaped);
}

#[test]
fn a_preset_loads_its_channels_shaped() {
    let (store, _) = store();
    let (asked, shaped) = asked_state();
    let preset = PresetSnapshot {
        version: PRESET_SNAPSHOT_VERSION,
        devices: vec![PresetDevice {
            node: "device".to_owned(),
            device_id: "virtual:band".to_owned(),
            settings: sdrmm_wire::DeviceSettings::default(),
            channels: asked
                .channels
                .iter()
                .map(|held| held.settings.clone())
                .collect(),
        }],
    };
    let id = store.create_preset("Asked", &preset).expect("saves");
    let loaded = store.preset_snapshot(id).expect("loads");
    assert_eq!(held(&loaded.devices[0].channels), shaped);
}

#[test]
fn an_undo_writes_the_settings_it_reaches_shaped() {
    let (store, id) = store();
    let (before, shaped) = asked_state();
    let mut after = before.clone();
    for channel in &mut after.channels {
        channel.settings.frequency_hz += 1_000.0;
    }
    store.put_workspace_state(id, &after).expect("writes");
    let step = SettingsStep {
        node: "ch0",
        before: &before,
        after: &after,
    };
    assert!(store.record_settings(id, &step, ME).expect("records"));

    let handed = store.undo_workspace(id, ME).expect("undoes").settings;
    let reached = store.workspace_state(id).expect("reads");
    assert_eq!(kept(&reached), shaped);
    assert_eq!(
        reached.channels[0].settings.frequency_hz,
        before.channels[0].settings.frequency_hz
    );
    assert_eq!(
        handed.as_ref(),
        Some(&reached),
        "the engine is handed another state"
    );
    let entry: String = store
        .lock()
        .query_row(
            "SELECT state FROM workspace_history WHERE workspace_id = ?1 ORDER BY seq DESC LIMIT 1",
            params![id],
            |row| row.get(0),
        )
        .expect("the undo entry");
    let entry: WorkspaceState = serde_json::from_str(&entry).expect("state");
    assert_eq!(entry, reached, "the history holds another state");
}

fn fst4(params: &Fst4Params) -> WorkspaceState {
    let mut state = WorkspaceState::new();
    let params = ChannelParams::of(params).expect("fst4 settings");
    state.put_channel("digi", ChannelSettings::new(1.0, params));
    state
}

/// Stores `after` as `author`'s edit of `before` and answers it as stored.
fn edited(
    store: &Store,
    id: i64,
    before: &WorkspaceState,
    after: &WorkspaceState,
    author: Option<&str>,
) -> WorkspaceState {
    store.put_workspace_state(id, after).expect("writes");
    let stored = store.workspace_state(id).expect("reads");
    let step = SettingsStep {
        node: "digi",
        before,
        after: &stored,
    };
    assert!(store.record_settings(id, &step, author).expect("records"));
    stored
}

#[test]
fn a_redo_into_shaped_settings_keeps_what_another_author_set_since() {
    let (store, id) = store();
    let plain = Fst4Params::default();
    let long = Fst4Params {
        period: Fst4Period::S300,
        ..plain
    };
    store
        .put_workspace_state(id, &fst4(&plain))
        .expect("writes");
    let start = store.workspace_state(id).expect("reads");
    let shaped = edited(&store, id, &start, &fst4(&long), ME);
    assert!(
        kept(&shaped)[0].asked.is_some(),
        "a long period shapes nothing"
    );

    store.undo_workspace(id, ME).expect("undoes");
    let undone = store.workspace_state(id).expect("reads");
    assert_eq!(kept(&undone), kept(&start));
    let fewer = plain.max_candidates / 2;
    let theirs = Fst4Params {
        max_candidates: fewer,
        ..plain
    };
    edited(&store, id, &undone, &fst4(&theirs), Some("other"));

    let redone = store.redo_workspace(id, ME).expect("redoes").settings;
    let both = Fst4Params {
        max_candidates: fewer,
        ..long
    };
    let both = ChannelParams::of(&both).expect("fst4 settings");
    assert_eq!(
        redone.as_ref().map(kept),
        Some(vec![sdrmm_decoder::shaped(None, &both).expect("shapes")])
    );
}

#[test]
fn channels_kept_under_a_radio_are_shaped_where_they_sit() {
    let (asked, shaped) = asked_state();
    let channels = serde_json::to_value(&asked.channels).expect("channels");
    let mut state = json!({
        "version": 1,
        "devices": [{
            "node": "radio",
            "settings": { "center_hz": 100_000_000.0 },
            "channels": channels,
        }],
    });
    assert!(shape_settings(&mut state).is_empty());
    let nested: Vec<ChannelParams> = state["devices"][0]["channels"]
        .as_array()
        .expect("channels")
        .iter()
        .map(|channel| {
            serde_json::from_value(channel["settings"]["params"].clone()).expect("params")
        })
        .collect();
    assert_eq!(nested, shaped);
}

#[test]
fn settings_of_an_unknown_decoder_and_settings_already_shaped_stay() {
    let (_, shaped) = asked_state();
    let mut state = json!({
        "version": WORKSPACE_STATE_VERSION,
        "channels": [
            { "node": "gone", "settings": { "frequency_hz": 1.0,
              "params": { "type": "no_such_decoder", "settings": { "bandwidth_hz": 1 } } } },
            { "node": "kept", "settings": { "frequency_hz": 1.0, "params": shaped[0] } },
        ],
    });
    let stored = state.clone();
    shape_settings(&mut state);
    assert_eq!(state, stored);
}
