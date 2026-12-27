use rusqlite::{Connection, OptionalExtension, params};
use sdrmm_wire::{WORKSPACE_EXPORT_VERSION, WorkspaceNoticeKind};
use serde_json::Value;

use super::{StoreError, coherent_break};

mod audio_fx;
mod backends;
mod banks;
mod baseband_recorders;
mod baseband_scopes;
mod bearing_fixes;
mod choices;
mod clip_wires;
mod encoders;
mod filter_kinds;
mod generators;
mod mark;
mod pictures;
mod place;
mod preroll;
mod processors;
mod radio_use;
mod refused;
mod shaped;
mod silent_events;
mod sources;
mod speakers;
mod steer;
mod truth;
mod tx;
mod watched_lanes;
mod wires;

type Step = fn(&mut Value) -> Vec<WorkspaceNoticeKind>;

/// Every read of a row not marked current runs these, in order. A step that changes what it
/// does takes a new name, so the mark of rows it already passed no longer holds.
const STEPS: &[(&str, Step)] = &[
    (
        "speakers_nest_their_output",
        speakers::speakers_nest_their_output,
    ),
    (
        "modulators_become_encoders",
        encoders::modulators_become_encoders,
    ),
    (
        "drop_baseband_scopes",
        baseband_scopes::drop_baseband_scopes,
    ),
    (
        "drop_unknown_filter_kinds",
        filter_kinds::drop_unknown_filter_kinds,
    ),
    (
        "sources_become_device_nodes",
        sources::sources_become_device_nodes,
    ),
    (
        "time_machines_become_recorders",
        preroll::time_machines_become_recorders,
    ),
    (
        "baseband_recorders_become_recorders",
        baseband_recorders::baseband_recorders_become_recorders,
    ),
    (
        "bearing_fixes_become_triangulations",
        bearing_fixes::bearing_fixes_become_triangulations,
    ),
    (
        "generators_join_the_virtual_backend",
        generators::generators_join_the_virtual_backend,
    ),
    ("clear_unknown_backends", backends::clear_unknown_backends),
    ("steer_from_bearing", steer::steer_from_bearing),
    ("truth_from_adsb", truth::truth_from_adsb),
    ("drop_tx_wires", tx::drop_tx_wires),
    ("drop_clip_wires", clip_wires::drop_clip_wires),
    (
        "drop_silent_event_wires",
        silent_events::drop_silent_event_wires,
    ),
    (
        "processors_become_processor_nodes",
        processors::processors_become_processor_nodes,
    ),
    ("audio_fx_joins_decoders", audio_fx::audio_fx_joins_decoders),
    (
        "drop_refused_and_crowded_edges",
        refused::drop_refused_edges,
    ),
];

const ONCE: &[(&str, Step)] = &[
    ("step:wire_watched_lanes", watched_lanes::wire_watched_lanes),
    ("step:wire_pictures", pictures::wire_pictures),
    ("step:split_kraken_banks", banks::split_kraken_banks),
    (
        "step:keep_transmitting_radios",
        radio_use::keep_transmitting_radios,
    ),
];

/// Every read of stored settings not marked current runs these, in order. They are named as
/// the snapshot steps are, so a changed one takes a new name.
const STATE_STEPS: &[(&str, Step)] = &[
    ("snap_refused_choices", choices::snap_refused_choices),
    ("shape_settings", shaped::shape_settings),
];

/// Installs the built-in decoders and processors first, so a step only drops an event kind no
/// decoder offers or a wire no processor port takes.
pub(super) fn run(snapshot: &mut Value) -> Vec<WorkspaceNoticeKind> {
    install_built_ins();
    STEPS.iter().flat_map(|(_, step)| step(snapshot)).collect()
}

fn install_built_ins() {
    sdrmm_channels::builtin::install();
    sdrmm_array::builtin::install();
}

pub(super) fn upgrade_state(state: &mut Value) -> Vec<WorkspaceNoticeKind> {
    install_built_ins();
    STATE_STEPS
        .iter()
        .flat_map(|(_, step)| step(state))
        .collect()
}

fn names() -> Vec<&'static str> {
    let snapshot = STEPS.iter().map(|(name, _)| *name);
    snapshot
        .chain(STATE_STEPS.iter().map(|(name, _)| *name))
        .collect()
}

pub(super) use mark::{Mark, now as mark};

/// A stored text after the steps of now: what they made of it, their mark when they left it
/// as it was, and what they changed for the operator to hear of.
pub(super) struct Stepped {
    pub(super) value: Value,
    pub(super) mark: Option<Mark>,
    pub(super) notices: Vec<WorkspaceNoticeKind>,
}

/// Runs the steps of now over the snapshot `stored`. The mark is taken before and after, so a
/// plugin loaded meanwhile stamps nothing.
pub(super) fn upgrade_marked(stored: &Value) -> Result<Stepped, StoreError> {
    marked(stored, upgrade)
}

/// What `upgrade_marked` answers for a snapshot, for stored settings.
pub(super) fn upgrade_state_marked(stored: &Value) -> Result<Stepped, StoreError> {
    marked(stored, upgrade_state)
}

fn marked(
    stored: &Value,
    upgrade: impl Fn(&mut Value) -> Vec<WorkspaceNoticeKind>,
) -> Result<Stepped, StoreError> {
    let before = mark()?;
    let mut value = stored.clone();
    let notices = upgrade(&mut value);
    let current = value == *stored && mark()? == before;
    Ok(Stepped {
        value,
        mark: current.then_some(before),
        notices,
    })
}

/// Marks workspace `id` current for `mark`. Any later change to its text clears the mark: the
/// `workspaces_unmark` trigger sees to that for every writer.
pub(super) fn stamp(conn: &Connection, id: i64, mark: &Mark) -> Result<(), StoreError> {
    conn.execute(
        "UPDATE workspaces SET upgraded = ?2 WHERE id = ?1",
        params![id, mark.as_str()],
    )?;
    Ok(())
}

pub(super) fn upgrade(snapshot: &mut Value) -> Vec<WorkspaceNoticeKind> {
    upgrade_with(snapshot, &[])
}

fn upgrade_with(snapshot: &mut Value, once: &[Step]) -> Vec<WorkspaceNoticeKind> {
    super::migrate_legacy(snapshot);
    let mut notices: Vec<WorkspaceNoticeKind> =
        once.iter().flat_map(|step| step(snapshot)).collect();
    notices.extend(run(snapshot));
    notices
}

pub(super) use baseband_scopes::RETIRED_BASEBAND_SCOPE;
pub(super) use choices::snap as snap_choices;
pub(super) use generators::migrated_generator_device_id;
pub(super) use shaped::shape as shape_params;

pub(crate) fn upgrade_import(export: &mut Value) -> Vec<WorkspaceNoticeKind> {
    let mut notices = coherent_break::upgrade_export(export).notices();
    let version = export.get("version").and_then(Value::as_u64).unwrap_or(0);
    let old = version < u64::from(WORKSPACE_EXPORT_VERSION);
    let once: Vec<Step> = if old {
        ONCE.iter().map(|(_, step)| *step).collect()
    } else {
        Vec::new()
    };
    if let Some(snapshot) = export.get_mut("snapshot") {
        notices.extend(upgrade_with(snapshot, &once));
    }
    if let Some(state) = export.get_mut("state") {
        notices.extend(upgrade_state(state));
    }
    if old && let Some(fields) = export.as_object_mut() {
        fields.insert("version".to_owned(), WORKSPACE_EXPORT_VERSION.into());
    }
    notices
}

pub(super) fn upgrade_stored(conn: &Connection) -> Result<(), StoreError> {
    let pending = pending_once(conn)?;
    let once: Vec<Step> = pending.iter().map(|(_, step)| *step).collect();
    let current = mark()?;
    let rows: Vec<(i64, Option<String>, Option<String>)> = conn
        .prepare("SELECT id, snapshot, upgraded FROM workspaces ORDER BY id")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1).ok(), row.get(2)?)))?
        .collect::<Result<_, _>>()?;
    for (id, json, upgraded) in rows {
        if once.is_empty() && upgraded.as_deref() == Some(current.as_str()) {
            continue;
        }
        let Some(stored) = coherent_break::stored_layout(id, json.as_deref()) else {
            continue;
        };
        let mut snapshot = stored.clone();
        let notices = upgrade_with(&mut snapshot, &once);
        if snapshot == stored {
            if once.is_empty() && mark()? == current {
                stamp(conn, id, &current)?;
            }
            continue;
        }
        let nodes = snapshot
            .get("graph")
            .and_then(|graph| graph.get("nodes"))
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let tx = conn.unchecked_transaction()?;
        tx.execute(
            "UPDATE workspaces SET snapshot = ?2, nodes = ?3 WHERE id = ?1",
            params![id, serde_json::to_string(&snapshot)?, nodes as i64],
        )?;
        coherent_break::insert_notices(&tx, id, &notices)?;
        tx.commit()?;
    }
    for (key, _) in pending {
        conn.execute(
            "INSERT OR IGNORE INTO server_meta (key, value) VALUES (?1, 'done')",
            params![key],
        )?;
    }
    Ok(())
}

fn pending_once(conn: &Connection) -> Result<Vec<(&'static str, Step)>, StoreError> {
    let mut pending = Vec::new();
    for (key, step) in ONCE {
        let done: Option<String> = conn
            .query_row(
                "SELECT value FROM server_meta WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()?;
        if done.is_none() {
            pending.push((*key, *step));
        }
    }
    Ok(pending)
}

fn list(held: Option<&mut Value>) -> impl Iterator<Item = &mut Value> {
    held.and_then(Value::as_array_mut).into_iter().flatten()
}

/// Hands `visit` every channel stored settings hold: those kept on a node, then those
/// version 1 kept under a radio.
fn each_channel(state: &mut Value, mut visit: impl FnMut(&mut Value)) {
    list(state.get_mut("channels")).for_each(&mut visit);
    for device in list(state.get_mut("devices")) {
        list(device.get_mut("channels")).for_each(&mut visit);
    }
}

pub(super) fn graph_nodes(snapshot: &mut Value) -> impl Iterator<Item = &mut Value> {
    snapshot
        .get_mut("graph")
        .and_then(|graph| graph.get_mut("nodes"))
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
}

#[cfg(test)]
mod tests;
