use super::*;

#[test]
fn workspace_history_walks_back_out_of_its_own_edits() {
    let store = Store::open(None).expect("open");
    let id = store.list_workspaces().expect("list").workspaces[0].id;
    let starter = WorkspaceSnapshot::starter();

    let fresh = store.workspace_for(id, ME).expect("read");
    assert_eq!(fresh.history, sdrmm_wire::WorkspaceHistory::default());
    assert!(matches!(
        store.undo_workspace(id, ME),
        Err(StoreError::WorkspaceHistoryEnd { step: "undo", .. })
    ));

    write(&store, id, &without("speaker"));
    write(&store, id, &without("scope"));

    let back = store.undo_workspace(id, ME).expect("undo").detail;
    assert_eq!(back.snapshot, without("speaker"));
    assert!(back.history.can_undo && back.history.can_redo);
    assert!(back.info.revision > 3);
    assert_eq!(back.info.nodes, 2);

    let base = store
        .undo_workspace(id, ME)
        .expect("undo to the start")
        .detail;
    assert_eq!(base.snapshot, starter, "the state the first edit left");
    assert!(!base.history.can_undo && base.history.can_redo);
    assert!(matches!(
        store.undo_workspace(id, ME),
        Err(StoreError::WorkspaceHistoryEnd { step: "undo", .. })
    ));

    assert_eq!(
        store.redo_workspace(id, ME).expect("redo").detail.snapshot,
        without("speaker")
    );
    let forward = store.redo_workspace(id, ME).expect("redo").detail;
    assert_eq!(forward.snapshot, without("scope"));
    assert!(!forward.history.can_redo);
    assert!(matches!(
        store.redo_workspace(id, ME),
        Err(StoreError::WorkspaceHistoryEnd { step: "redo", .. })
    ));
}

#[test]
fn an_edit_after_an_undo_drops_what_redo_would_have_reached() {
    let store = Store::open(None).expect("open");
    let id = store.list_workspaces().expect("list").workspaces[0].id;
    write(&store, id, &without("speaker"));
    write(&store, id, &without("scope"));
    store.undo_workspace(id, ME).expect("undo");

    write(&store, id, &without("device"));
    let now = store.workspace_for(id, ME).expect("read");
    assert_eq!(now.snapshot, without("device"));
    assert!(now.history.can_undo && !now.history.can_redo);
    assert_eq!(
        store.undo_workspace(id, ME).expect("undo").detail.snapshot,
        without("speaker"),
        "the branch it was made from"
    );
}

#[test]
fn a_write_that_changes_nothing_is_not_a_step() {
    let store = Store::open(None).expect("open");
    let id = store.list_workspaces().expect("list").workspaces[0].id;
    write(&store, id, &WorkspaceSnapshot::starter());
    assert!(!store.workspace_for(id, ME).expect("read").history.can_undo);
    write(&store, id, &without("speaker"));
    write(&store, id, &without("speaker"));
    assert_eq!(
        store.undo_workspace(id, ME).expect("undo").detail.snapshot,
        WorkspaceSnapshot::starter()
    );
}

#[test]
fn the_history_forgets_its_oldest_arrangements() {
    let store = Store::open(None).expect("open");
    let id = store.list_workspaces().expect("list").workspaces[0].id;
    let labelled = |at: usize| {
        let mut snapshot = WorkspaceSnapshot::starter();
        snapshot.graph.nodes[1].label = Some(format!("scope {at}"));
        snapshot
    };
    let writes = usize::try_from(history::WORKSPACE_HISTORY_DEPTH).expect("depth fits") + 20;
    for at in 0..writes {
        write(&store, id, &labelled(at));
    }
    let entries: i64 = store
        .lock()
        .query_row(
            "SELECT COUNT(*) FROM workspace_history WHERE workspace_id = ?1",
            params![id],
            |row| row.get(0),
        )
        .expect("count");
    assert_eq!(entries, history::WORKSPACE_HISTORY_DEPTH);

    for at in (writes - usize::try_from(history::WORKSPACE_HISTORY_DEPTH).expect("depth fits")
        ..writes)
        .rev()
        .skip(1)
    {
        assert_eq!(
            store.undo_workspace(id, ME).expect("undo").detail.snapshot,
            labelled(at)
        );
    }
    assert!(matches!(
        store.undo_workspace(id, ME),
        Err(StoreError::WorkspaceHistoryEnd { .. })
    ));
}

fn tuned(node: &str, center_hz: f64) -> WorkspaceState {
    let mut state = WorkspaceState::new();
    state.merge(vec![sdrmm_wire::WorkspaceDevice {
        node: node.to_string(),
        settings: DeviceSettings {
            center_hz: Some(center_hz),
            ..DeviceSettings::default()
        },
    }]);
    state
}

fn dial(store: &Store, id: i64, node: &str, from: f64, to: f64) -> bool {
    let mut live = store.workspace_state(id).expect("state");
    live.merge(tuned(node, to).devices);
    store
        .put_workspace_state(id, &live)
        .expect("the radio moved");
    store
        .record_settings(
            id,
            &SettingsStep {
                node,
                before: &tuned(node, from),
                after: &tuned(node, to),
            },
            ME,
        )
        .expect("record")
}

fn center_of(state: Option<&WorkspaceState>, node: &str) -> Option<f64> {
    state?.device(node)?.settings.center_hz
}

#[test]
fn the_history_walks_back_out_of_a_dial_move() {
    let store = Store::open(None).expect("open");
    let id = store.list_workspaces().expect("list").workspaces[0].id;

    assert!(dial(&store, id, "device", 100e6, 101e6));
    assert!(store.workspace_for(id, ME).expect("read").history.can_undo);

    let back = store.undo_workspace(id, ME).expect("undo");
    assert_eq!(center_of(back.settings.as_ref(), "device"), Some(100e6));
    assert_eq!(
        store
            .workspace_state(id)
            .expect("state")
            .device("device")
            .and_then(|device| device.settings.center_hz),
        Some(100e6),
        "the settings the step reached are the ones a restart would come back to"
    );

    let forward = store.redo_workspace(id, ME).expect("redo");
    assert_eq!(center_of(forward.settings.as_ref(), "device"), Some(101e6));
}

#[test]
fn an_arrangement_step_between_two_dial_moves_leaves_the_dial_alone() {
    let store = Store::open(None).expect("open");
    let id = store.list_workspaces().expect("list").workspaces[0].id;

    assert!(dial(&store, id, "device", 100e6, 101e6));
    write(&store, id, &without("speaker"));
    assert!(dial(&store, id, "device", 101e6, 102e6));

    let to_layout = store.undo_workspace(id, ME).expect("undo");
    assert_eq!(
        center_of(to_layout.settings.as_ref(), "device"),
        Some(101e6)
    );

    let to_first_dial = store.undo_workspace(id, ME).expect("undo");
    assert_eq!(to_first_dial.detail.snapshot, WorkspaceSnapshot::starter());
    assert!(
        to_first_dial.settings.is_none(),
        "an arrangement step moved a radio that had not been touched"
    );

    let to_start = store.undo_workspace(id, ME).expect("undo");
    assert_eq!(center_of(to_start.settings.as_ref(), "device"), Some(100e6));
}

#[test]
fn a_drag_of_one_dial_is_one_step_and_a_second_dial_is_another() {
    let store = Store::open(None).expect("open");
    let id = store.list_workspaces().expect("list").workspaces[0].id;

    assert!(dial(&store, id, "device", 100e6, 100.1e6));
    assert!(
        !dial(&store, id, "device", 100.1e6, 100.2e6),
        "a drag lands a patch a frame and none of them is a step of its own"
    );
    assert!(!dial(&store, id, "device", 100.2e6, 100.3e6));
    assert!(dial(&store, id, "scope", 1e6, 2e6));

    assert_eq!(
        center_of(
            store
                .undo_workspace(id, ME)
                .expect("undo")
                .settings
                .as_ref(),
            "device"
        ),
        Some(100.3e6)
    );
    assert_eq!(
        center_of(
            store
                .undo_workspace(id, ME)
                .expect("undo")
                .settings
                .as_ref(),
            "device"
        ),
        Some(100e6),
        "the whole drag walks back at once"
    );
}

#[test]
fn walking_back_past_the_first_dial_move_leaves_the_radios_alone() {
    let store = Store::open(None).expect("open");
    let id = store.list_workspaces().expect("list").workspaces[0].id;
    write(&store, id, &without("speaker"));
    write(&store, id, &without("scope"));
    assert!(dial(&store, id, "device", 100e6, 101e6));

    let off_the_dial = store.undo_workspace(id, ME).expect("undo");
    assert_eq!(
        center_of(off_the_dial.settings.as_ref(), "device"),
        Some(100e6)
    );
    for _ in 0..2 {
        assert!(
            store
                .undo_workspace(id, ME)
                .expect("undo")
                .settings
                .is_none(),
            "an arrangement older than the first dial move moved a radio"
        );
    }
}

#[test]
fn a_dial_move_that_lands_where_it_started_is_not_a_step() {
    let store = Store::open(None).expect("open");
    let id = store.list_workspaces().expect("list").workspaces[0].id;
    assert!(!dial(&store, id, "device", 100e6, 100e6));
    assert!(!store.workspace_for(id, ME).expect("read").history.can_undo);
}

#[test]
fn a_burst_coalesces_only_while_it_is_still_the_same_gesture() {
    let start = "2026-08-18T10:00:00.000000000Z";
    assert!(history::within_coalesce(
        start,
        "2026-08-18T10:00:00.016000000Z"
    ));
    assert!(history::within_coalesce(
        start,
        "2026-08-18T10:00:01.000000000Z"
    ));
    assert!(!history::within_coalesce(
        start,
        "2026-08-18T10:00:01.500000000Z"
    ));
    assert!(!history::within_coalesce(
        start,
        "2026-08-18T09:59:59.000000000Z"
    ));
    assert!(!history::within_coalesce("not a time", start));
}

#[test]
fn the_history_keeps_a_deleted_nodes_settings_reachable() {
    let store = Store::open(None).expect("open");
    let id = store.list_workspaces().expect("list").workspaces[0].id;
    assert!(store.history_nodes(id).expect("nodes").is_empty());

    write(&store, id, &without("speaker"));
    let nodes = store.history_nodes(id).expect("nodes");
    assert!(nodes.contains("speaker"), "the deleted node is recoverable");
    assert!(nodes.contains("scope"));

    store.delete_workspace(id).expect("delete");
    assert!(store.history_nodes(id).expect("nodes").is_empty());
    let rows: i64 = store
        .lock()
        .query_row("SELECT COUNT(*) FROM workspace_history", [], |row| {
            row.get(0)
        })
        .expect("count");
    assert_eq!(rows, 0, "deleting a workspace takes its history with it");
}

#[test]
fn undo_takes_back_only_the_callers_change() {
    let store = Store::open(None).expect("open");
    let id = store.list_workspaces().expect("list").workspaces[0].id;
    send(&store, id, 1, labelled("scope", "Ann"), "ann");
    let bob = send(
        &store,
        id,
        2,
        {
            let mut both = labelled("scope", "Ann");
            if let Some(speaker) = both
                .graph
                .nodes
                .iter_mut()
                .find(|node| node.id == "speaker")
            {
                speaker.label = Some("Bob".to_owned());
            }
            both
        },
        "bob",
    );
    assert!(bob.history.can_undo);

    let undone = store.undo_workspace(id, Some("ann")).expect("undo").detail;
    let mut wanted = WorkspaceSnapshot::starter();
    if let Some(speaker) = wanted
        .graph
        .nodes
        .iter_mut()
        .find(|node| node.id == "speaker")
    {
        speaker.label = Some("Bob".to_owned());
    }
    assert_eq!(undone.snapshot, wanted, "Bob's label stays");
    assert!(!undone.history.can_undo && undone.history.can_redo);
    assert!(
        store
            .workspace_for(id, Some("bob"))
            .expect("read")
            .history
            .can_undo,
        "Bob can still undo his own"
    );
    assert!(matches!(
        store.undo_workspace(id, Some("eve")),
        Err(StoreError::WorkspaceHistoryEnd { .. })
    ));

    let redone = store.redo_workspace(id, Some("ann")).expect("redo").detail;
    assert_eq!(
        redone
            .snapshot
            .graph
            .node("scope")
            .and_then(|node| node.label.clone()),
        Some("Ann".to_owned())
    );
    assert_eq!(
        redone
            .snapshot
            .graph
            .node("speaker")
            .and_then(|node| node.label.clone()),
        Some("Bob".to_owned())
    );
}

#[test]
fn a_dial_undo_keeps_another_radios_newer_setting() {
    let store = Store::open(None).expect("open");
    let id = store.list_workspaces().expect("list").workspaces[0].id;
    let mut both = tuned("device", 100e6);
    both.merge(tuned("other", 5e6).devices);
    store.put_workspace_state(id, &both).expect("seed");
    let mut moved = both.clone();
    moved.merge(tuned("device", 101e6).devices);
    store
        .record_settings(
            id,
            &SettingsStep {
                node: "device",
                before: &both,
                after: &moved,
            },
            Some("ann"),
        )
        .expect("record");
    let mut later = moved.clone();
    later.merge(tuned("other", 7e6).devices);
    store
        .put_workspace_state(id, &later)
        .expect("bob turns another dial");

    let back = store.undo_workspace(id, Some("ann")).expect("undo");
    assert_eq!(center_of(back.settings.as_ref(), "device"), Some(100e6));
    assert_eq!(center_of(back.settings.as_ref(), "other"), Some(7e6));
}
