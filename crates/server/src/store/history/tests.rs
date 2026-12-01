use rusqlite::params;
use sdrmm_wire::{UpdateWorkspaceRequest, WorkspaceSnapshot};
use serde_json::{Value, json};

use super::entry;
use crate::store::{Store, steps};

const ME: Option<&str> = Some("me");

fn store() -> (Store, i64) {
    let store = Store::open(None).expect("store");
    let id = store
        .active_workspace_id()
        .expect("active")
        .expect("seeded");
    (store, id)
}

fn nudge(store: &Store, id: i64) {
    let detail = store.workspace_for(id, ME).expect("opens");
    let mut snapshot = detail.snapshot.clone();
    snapshot.graph.nodes[0].position.x += 10.0;
    let request = UpdateWorkspaceRequest {
        revision: detail.info.revision,
        name: None,
        snapshot: Some(snapshot),
    };
    store.update_workspace(id, &request, ME).expect("writes");
}

/// The starter with a filter holding a kind the steps drop.
fn stale() -> String {
    let mut snapshot = serde_json::to_value(WorkspaceSnapshot::starter()).expect("encodes");
    let Some(nodes) = snapshot["graph"]["nodes"].as_array_mut() else {
        panic!("the starter has nodes");
    };
    nodes.push(json!({
        "id": "only", "kind": "event_filter", "position": { "x": 0.0, "y": 0.0 },
        "data": { "mode": "keep", "kinds": [7, "probe_text"] }
    }));
    snapshot.to_string()
}

fn kinds(snapshot: &str) -> Value {
    let snapshot: Value = serde_json::from_str(snapshot).expect("json");
    snapshot["graph"]["nodes"]
        .as_array()
        .and_then(|nodes| nodes.last())
        .map(|node| node["data"]["kinds"].clone())
        .expect("the filter")
}

fn plant(store: &Store, id: i64, seq: i64, snapshot: &str) {
    store
        .lock()
        .execute(
            "UPDATE workspace_history SET snapshot = ?3 WHERE workspace_id = ?1 AND seq = ?2",
            params![id, seq, snapshot],
        )
        .expect("plant");
}

fn stored(store: &Store, id: i64) -> Vec<(String, Option<String>)> {
    let conn = store.lock();
    let mut rows = conn
        .prepare(
            "SELECT snapshot, upgraded FROM workspace_history WHERE workspace_id = ?1 \
             ORDER BY seq",
        )
        .expect("query");
    rows.query_map(params![id], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("rows")
        .collect::<Result<_, _>>()
        .expect("read")
}

fn marks(store: &Store, id: i64) -> Vec<Option<String>> {
    stored(store, id)
        .into_iter()
        .map(|(_, mark)| mark)
        .collect()
}

fn now() -> String {
    steps::mark().expect("mark").as_str().to_owned()
}

fn read(store: &Store, id: i64, seq: i64) -> String {
    entry(&store.lock(), id, seq).expect("reads").snapshot
}

#[test]
fn an_edit_and_its_undo_are_recorded_marked() {
    let (store, id) = store();
    nudge(&store, id);
    assert_eq!(marks(&store, id), vec![Some(now()), Some(now())]);
    store.undo_workspace(id, ME).expect("undoes");
    assert_eq!(
        marks(&store, id),
        vec![Some(now()), Some(now()), Some(now())]
    );
}

#[test]
fn an_unmarked_entry_runs_the_steps_once_and_is_written_back() {
    let (store, id) = store();
    nudge(&store, id);
    plant(&store, id, 1, &stale());
    assert_eq!(marks(&store, id)[0], None, "a new text drops the mark");

    assert_eq!(kinds(&read(&store, id, 1)), json!(["probe_text"]));
    let (rewritten, mark) = stored(&store, id).remove(0);
    assert_eq!(kinds(&rewritten), json!(["probe_text"]));
    assert_eq!(mark, None);

    assert_eq!(read(&store, id, 1), rewritten);
    assert_eq!(stored(&store, id).remove(0), (rewritten, Some(now())));
}

#[test]
fn a_marked_entry_is_read_as_stored() {
    let (store, id) = store();
    nudge(&store, id);
    plant(&store, id, 1, &stale());
    store
        .lock()
        .execute(
            "UPDATE workspace_history SET upgraded = ?2 WHERE workspace_id = ?1 AND seq = 1",
            params![id, now()],
        )
        .expect("forge a mark");
    assert_eq!(
        read(&store, id, 1),
        stale(),
        "a marked entry skips the steps"
    );
}

#[test]
fn an_undo_reads_a_planted_entry_through_the_steps() {
    let (store, id) = store();
    nudge(&store, id);
    let (base, _) = stored(&store, id).remove(0);
    plant(
        &store,
        id,
        1,
        &serde_json::to_string_pretty(&serde_json::from_str::<Value>(&base).expect("json"))
            .expect("text"),
    );
    let start = store
        .undo_workspace(id, ME)
        .expect("undoes")
        .detail
        .snapshot;
    assert_eq!(
        start,
        serde_json::from_str::<WorkspaceSnapshot>(&base).expect("the base")
    );
    assert_eq!(
        marks(&store, id),
        vec![Some(now()), Some(now()), Some(now())]
    );
}
