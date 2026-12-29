use rusqlite::params;
use sdrmm_wire::{
    PatchEdge, PatchError, PatchGraph, PortRef, UpdateWorkspaceRequest, WorkspaceDetail,
    WorkspaceError,
};
use serde_json::{Value, json};

use super::super::{MIGRATIONS, Store, StoreError, parse_workspace_snapshot, steps};

const ME: Option<&str> = Some("me");

fn events_wire(to: &str) -> Value {
    json!({ "from": { "node": "pager", "port": "events" }, "to": { "node": to, "port": "events" } })
}

/// A pager wired to a log, beside a node of `kind`, as this build writes it.
fn pager_beside(kind: &str) -> Value {
    let old = json!({
        "version": sdrmm_wire::WORKSPACE_SNAPSHOT_VERSION,
        "graph": {
            "nodes": [
                { "id": "pager", "kind": "channel", "position": { "x": 0.0, "y": 0.0 },
                  "data": { "channel_type": "pocsag" } },
                { "id": "log", "kind": "decoder_log", "position": { "x": 0.0, "y": 0.0 } },
                { "id": "sink", "kind": kind, "position": { "x": 0.0, "y": 0.0 } }
            ],
            "edges": [events_wire("log")]
        }
    });
    let snapshot = parse_workspace_snapshot(&old.to_string()).expect("parses");
    serde_json::to_value(snapshot).expect("encodes")
}

fn with_sink_wired(mut snapshot: Value) -> Value {
    if let Some(edges) = snapshot["graph"]["edges"].as_array_mut() {
        edges.push(events_wire("sink"));
    }
    snapshot
}

fn current() -> Value {
    with_sink_wired(pager_beside("decoder_log"))
}

fn refused() -> Value {
    with_sink_wired(pager_beside("map"))
}

fn store() -> (Store, i64) {
    let store = Store::open(None).expect("store");
    let id = store
        .active_workspace_id()
        .expect("active")
        .expect("seeded");
    (store, id)
}

fn plant(store: &Store, id: i64, text: &str) {
    store
        .lock()
        .execute(
            "UPDATE workspaces SET snapshot = ?2 WHERE id = ?1",
            params![id, text],
        )
        .expect("plant");
}

fn stamped(store: &Store, id: i64) -> Option<String> {
    store
        .lock()
        .query_row(
            "SELECT upgraded FROM workspaces WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )
        .expect("row")
}

fn stored_edges(store: &Store, id: i64) -> usize {
    let text: String = store
        .lock()
        .query_row(
            "SELECT snapshot FROM workspaces WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )
        .expect("row");
    let value: Value = serde_json::from_str(&text).expect("json");
    value["graph"]["edges"].as_array().map_or(0, Vec::len)
}

fn now() -> String {
    steps::mark().expect("mark").as_str().to_owned()
}

fn read_edges(store: &Store, id: i64) -> usize {
    store
        .workspace(id)
        .expect("opens")
        .snapshot
        .graph
        .edges
        .len()
}

#[test]
fn an_unmarked_current_row_is_marked_on_its_first_read() {
    let (store, id) = store();
    plant(&store, id, &current().to_string());
    assert_eq!(stamped(&store, id), None);
    assert_eq!(read_edges(&store, id), 2);
    assert_eq!(stamped(&store, id), Some(now()));
    assert_eq!(read_edges(&store, id), 2);
}

#[test]
fn a_marked_row_is_read_as_stored_until_it_is_rewritten() {
    let (store, id) = store();
    plant(&store, id, &refused().to_string());
    steps::stamp(&store.lock(), id, &steps::mark().expect("mark")).expect("forge a mark");
    assert_eq!(read_edges(&store, id), 2, "a marked row skips the steps");

    plant(
        &store,
        id,
        &serde_json::to_string_pretty(&refused()).expect("text"),
    );
    assert_eq!(stamped(&store, id), None, "a new text drops the mark");
    assert_eq!(read_edges(&store, id), 1);
}

#[test]
fn a_stored_row_with_refused_edges_drops_them_on_every_read_and_stays_unmarked() {
    let (store, id) = store();
    plant(&store, id, &refused().to_string());
    for _ in 0..2 {
        assert_eq!(read_edges(&store, id), 1);
        assert_eq!(stamped(&store, id), None);
    }
    assert_eq!(stored_edges(&store, id), 2, "a read rewrites nothing");
}

#[test]
fn a_client_write_holding_refused_edges_is_refused_and_leaves_the_mark() {
    let (store, id) = store();
    plant(&store, id, &current().to_string());
    let detail = store.workspace_for(id, ME).expect("opens");
    let mut snapshot = detail.snapshot.clone();
    snapshot.graph.edges[1] = PatchEdge {
        from: PortRef {
            node: "pager".to_owned(),
            port: "events".to_owned(),
        },
        to: PortRef {
            node: "log".to_owned(),
            port: "audio".to_owned(),
        },
    };
    let request = UpdateWorkspaceRequest {
        revision: detail.info.revision,
        name: None,
        snapshot: Some(snapshot),
    };
    assert!(store.update_workspace(id, &request, ME).is_err());
    assert_eq!(stamped(&store, id), Some(now()));
    assert_eq!(read_edges(&store, id), 2);
}

#[test]
fn a_write_is_marked_and_answers_what_a_read_gives() {
    let (store, id) = store();
    let detail = store.workspace_for(id, ME).expect("opens");
    let mut snapshot = detail.snapshot.clone();
    snapshot.graph.nodes[0].position.x += 10.0;
    let request = UpdateWorkspaceRequest {
        revision: detail.info.revision,
        name: None,
        snapshot: Some(snapshot),
    };
    let written = store.update_workspace(id, &request, ME).expect("writes");
    assert_eq!(stamped(&store, id), Some(now()));
    assert_eq!(
        written.snapshot,
        store.workspace(id).expect("opens").snapshot
    );

    let undone = store.undo_workspace(id, ME).expect("undoes");
    assert_eq!(stamped(&store, id), Some(now()));
    assert_eq!(undone.detail.snapshot, detail.snapshot);
}

#[test]
fn a_row_from_before_marks_is_marked_at_startup_and_one_with_refused_edges_on_its_read() {
    let file = tempfile::NamedTempFile::new().expect("temp db");
    let (current_id, refused_id) = {
        let store = Store::open(Some(file.path())).expect("open");
        let current_id = store
            .active_workspace_id()
            .expect("active")
            .expect("seeded");
        let refused_id = store
            .create_workspace("Refused", &sdrmm_wire::WorkspaceSnapshot::starter())
            .expect("created");
        plant(&store, current_id, &current().to_string());
        plant(&store, refused_id, &refused().to_string());
        let marks = MIGRATIONS
            .iter()
            .position(|migration| migration.contains("workspaces_unmark"))
            .expect("the marks migration");
        store
            .lock()
            .execute_batch(&format!(
                "DROP TRIGGER workspaces_unmark;
                 ALTER TABLE workspaces DROP COLUMN upgraded;
                 DROP TRIGGER workspace_history_unmark;
                 ALTER TABLE workspace_history DROP COLUMN upgraded;
                 DROP TRIGGER workspace_state_unmark;
                 ALTER TABLE workspace_state DROP COLUMN upgraded;
                 DROP TABLE atlas_books;
                 DROP TABLE cps_group_radios;
                 DROP TABLE cps_groups;
                 ALTER TABLE cps_devices DROP COLUMN written;
                 ALTER TABLE cps_devices DROP COLUMN written_at;
                 DROP TABLE sky_readings;
                 DROP INDEX decoder_log_node;
                 ALTER TABLE decoder_log DROP COLUMN repeats;
                 PRAGMA user_version = {marks};"
            ))
            .expect("the schema before marks");
        (current_id, refused_id)
    };
    let store = Store::open(Some(file.path())).expect("reopen");
    assert_eq!(stamped(&store, current_id), Some(now()));
    assert_eq!(stamped(&store, refused_id), None);
    assert_eq!(
        stored_edges(&store, refused_id),
        1,
        "startup stores the upgrade"
    );
    assert_eq!(read_edges(&store, refused_id), 1);
    assert_eq!(stamped(&store, refused_id), Some(now()));
}

/// Workspace `id` holding the pager on a decoder no plugin brings now.
fn with_unloaded_decoder(store: &Store, id: i64) -> WorkspaceDetail {
    let mut snapshot = current();
    snapshot["graph"]["nodes"][0]["data"]["channel_type"] = json!("probe_missing");
    plant(store, id, &snapshot.to_string());
    store.workspace_for(id, ME).expect("opens")
}

fn save(
    store: &Store,
    detail: &WorkspaceDetail,
    change: impl FnOnce(&mut PatchGraph),
) -> Result<WorkspaceDetail, StoreError> {
    let mut snapshot = detail.snapshot.clone();
    change(&mut snapshot.graph);
    let request = UpdateWorkspaceRequest {
        revision: detail.info.revision,
        name: None,
        snapshot: Some(snapshot),
    };
    store.update_workspace(detail.info.id, &request, ME)
}

#[test]
fn an_edit_beside_an_unloaded_decoder_saves_and_undoes() {
    let (store, id) = store();
    let before = with_unloaded_decoder(&store, id);
    let moved = save(&store, &before, |graph| graph.nodes[1].position.x += 10.0).expect("moves");
    let merged = save(&store, &before, |graph| graph.nodes[2].position.y += 10.0)
        .expect("an edit from the older revision merges");
    assert_eq!(
        merged.snapshot.graph.nodes[1],
        moved.snapshot.graph.nodes[1]
    );

    let removed = save(&store, &merged, |graph| {
        graph.nodes.remove(0);
        graph.edges.clear();
    })
    .expect("removes");
    assert_eq!(removed.snapshot.graph.nodes.len(), 2);
    let undone = store.undo_workspace(id, ME).expect("undoes");
    assert!(undone.detail.snapshot.graph.node("pager").is_some());
}

#[test]
fn a_new_node_on_an_unloaded_decoder_is_refused() {
    let (store, id) = store();
    let before = with_unloaded_decoder(&store, id);
    let add = |graph: &mut PatchGraph| {
        let mut twin = graph.nodes[0].clone();
        "twin".clone_into(&mut twin.id);
        graph.nodes.push(twin);
    };
    let unknown = |saved: Result<WorkspaceDetail, StoreError>| {
        matches!(
            saved,
            Err(StoreError::WorkspaceLayout(WorkspaceError::Patch(
                PatchError::ChannelType(_)
            )))
        )
    };
    assert!(unknown(save(&store, &before, add)));
    save(&store, &before, |graph| graph.nodes[1].position.x += 10.0).expect("moves");
    assert!(
        unknown(save(&store, &before, add)),
        "from an older revision"
    );
}
