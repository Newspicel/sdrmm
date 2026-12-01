use super::*;

#[test]
fn workspace_crud_roundtrip() {
    let store = Store::open(None).expect("open");
    let seeded = store.list_workspaces().expect("list").workspaces[0].id;

    let snapshot = WorkspaceSnapshot::starter();
    let id = store.create_workspace("Bench", &snapshot).expect("create");
    let listed = store.list_workspaces().expect("list");
    assert_eq!(listed.workspaces.len(), 2);
    assert_eq!(listed.active, Some(seeded), "creating does not activate");

    store.activate_workspace(id).expect("activate");
    assert_eq!(store.list_workspaces().expect("list").active, Some(id));

    let detail = store.workspace(id).expect("read");
    assert_eq!(detail.snapshot, snapshot);
    assert_eq!(detail.info.revision, 1);
    assert_eq!(detail.info.created_at, detail.info.updated_at);

    let mut edited = snapshot;
    edited.graph.nodes.retain(|node| node.id != "speaker");
    let info = store
        .update_workspace(
            id,
            &UpdateWorkspaceRequest {
                revision: 1,
                name: Some("Bench 2".to_string()),
                snapshot: Some(edited.clone()),
            },
            ME,
        )
        .expect("update")
        .info;
    assert_eq!(info.revision, 2);
    assert_eq!(info.name, "Bench 2");
    assert_eq!(info.nodes, 2);
    assert_eq!(store.workspace(id).expect("read").snapshot, edited);

    assert_eq!(store.delete_workspace(id).expect("delete"), Some(seeded));
    assert!(matches!(
        store.delete_workspace(id),
        Err(StoreError::WorkspaceNotFound(_))
    ));
    assert!(matches!(
        store.workspace(id),
        Err(StoreError::WorkspaceNotFound(_))
    ));
    assert!(matches!(
        store.activate_workspace(id),
        Err(StoreError::WorkspaceNotFound(_))
    ));

    assert_eq!(store.delete_workspace(seeded).expect("delete"), None);
    assert_eq!(store.list_workspaces().expect("list").active, None);
    assert!(store.active_workspace().expect("active").is_none());
}

#[test]
fn a_stale_write_lands_on_top_of_what_others_wrote() {
    let store = Store::open(None).expect("open");
    let id = store.list_workspaces().expect("list").workspaces[0].id;
    send(&store, id, 1, without("speaker"), "ann");
    let merged = send(&store, id, 1, labelled("scope", "Mine"), "bob");
    let mut wanted = without("speaker");
    if let Some(scope) = wanted
        .graph
        .nodes
        .iter_mut()
        .find(|node| node.id == "scope")
    {
        scope.label = Some("Mine".to_owned());
    }
    assert_eq!(merged.snapshot, wanted);
    assert_eq!(merged.info.revision, 3);
}

#[test]
fn a_write_against_a_forgotten_revision_is_refused() {
    let store = Store::open(None).expect("open");
    let id = store.list_workspaces().expect("list").workspaces[0].id;
    send(&store, id, 1, without("speaker"), "ann");
    assert!(matches!(
        store.update_workspace(
            id,
            &UpdateWorkspaceRequest {
                revision: 99,
                name: None,
                snapshot: Some(WorkspaceSnapshot::starter()),
            },
            ME,
        ),
        Err(StoreError::WorkspaceConflict {
            sent: 99,
            current: 2,
            ..
        })
    ));
}

#[test]
fn a_write_that_changes_nothing_keeps_the_revision() {
    let store = Store::open(None).expect("open");
    let id = store.list_workspaces().expect("list").workspaces[0].id;
    let same = send(&store, id, 1, WorkspaceSnapshot::starter(), "ann");
    assert_eq!(same.info.revision, 1);
}

#[test]
fn workspace_writes_reject_a_bad_layout_and_a_taken_name() {
    let store = Store::open(None).expect("open");
    let id = store.list_workspaces().expect("list").workspaces[0].id;
    let mut dangling = WorkspaceSnapshot::starter();
    dangling.graph.edges.push(sdrmm_wire::PatchEdge {
        from: sdrmm_wire::PortRef {
            node: "device".to_string(),
            port: "iq".to_string(),
        },
        to: sdrmm_wire::PortRef {
            node: "ghost".to_string(),
            port: "iq".to_string(),
        },
    });
    assert!(matches!(
        store.create_workspace("Broken", &dangling),
        Err(StoreError::WorkspaceLayout(WorkspaceError::Patch(_)))
    ));
    assert!(matches!(
        store.update_workspace(
            id,
            &UpdateWorkspaceRequest {
                revision: 1,
                name: None,
                snapshot: Some(dangling),
            },
            ME,
        ),
        Err(StoreError::WorkspaceLayout(WorkspaceError::Patch(_)))
    ));
    assert_eq!(store.workspace(id).expect("read").info.revision, 1);

    assert!(matches!(
        store.create_workspace("Workspace", &WorkspaceSnapshot::starter()),
        Err(StoreError::WorkspaceNameTaken(_))
    ));
    for blank in [
        "",
        "   ",
        &"x".repeat(sdrmm_wire::workspace::MAX_NAME_LEN + 1),
    ] {
        assert!(matches!(
            store.create_workspace(blank, &WorkspaceSnapshot::starter()),
            Err(StoreError::WorkspaceLayout(WorkspaceError::Name))
        ));
    }
    let other = store
        .create_workspace("Bench", &WorkspaceSnapshot::starter())
        .expect("create");
    assert!(matches!(
        store.update_workspace(
            other,
            &UpdateWorkspaceRequest {
                revision: 1,
                name: Some("Workspace".to_string()),
                snapshot: None,
            },
            ME,
        ),
        Err(StoreError::WorkspaceNameTaken(_))
    ));
}

#[test]
fn importing_the_same_workspace_again_keeps_its_name_within_the_limit() {
    let store = Store::open(None).expect("open");
    let long = "x".repeat(sdrmm_wire::workspace::MAX_NAME_LEN);
    let export = sdrmm_wire::WorkspaceExport::new(
        long.clone(),
        WorkspaceSnapshot::starter(),
        sdrmm_wire::WorkspaceState::new(),
    );

    let first = store.import_workspace(&export, &[]).expect("first import");
    let second = store.import_workspace(&export, &[]).expect("second import");
    let third = store.import_workspace(&export, &[]).expect("third import");

    let name = |id: i64| store.workspace(id).expect("read").info.name;
    assert_eq!(name(first), long);
    assert_eq!(name(second), format!("{} (2)", "x".repeat(long.len() - 4)));
    assert_eq!(name(third), format!("{} (3)", "x".repeat(long.len() - 4)));
    for id in [second, third] {
        assert!(name(id).chars().count() <= sdrmm_wire::workspace::MAX_NAME_LEN);
    }
}

#[test]
fn an_exported_workspace_carries_the_tuning_it_was_left_on() {
    let store = Store::open(None).expect("open");
    let id = store.list_workspaces().expect("list").workspaces[0].id;
    let mut state = sdrmm_wire::WorkspaceState::new();
    state.merge(vec![sdrmm_wire::WorkspaceDevice {
        node: "device".to_string(),
        settings: DeviceSettings {
            center_hz: Some(145_500_000.0),
            ..DeviceSettings::default()
        },
    }]);
    store.put_workspace_state(id, &state).expect("plant");

    let export = store.export_workspace(id).expect("export");

    assert_eq!(export.name, store.workspace(id).expect("read").info.name);
    assert_eq!(export.snapshot, store.workspace(id).expect("read").snapshot);
    assert_eq!(export.state, state);

    let imported = store.import_workspace(&export, &[]).expect("import");
    assert_eq!(
        store.workspace_state(imported).expect("stored state"),
        state,
        "an import that drops the tuning is a workspace that comes up untuned"
    );
}

#[test]
fn forgetting_a_radio_drops_the_settings_it_left_on_the_node() {
    let store = Store::open(None).expect("open");
    let id = store.list_workspaces().expect("list").workspaces[0].id;
    let holding = |device: Option<sdrmm_wire::DeviceRef>| {
        let mut snapshot = WorkspaceSnapshot::starter();
        let node = snapshot
            .graph
            .nodes
            .iter_mut()
            .find(|node| matches!(node.body, sdrmm_wire::NodeBody::Device(_)))
            .expect("a device node");
        node.body = sdrmm_wire::NodeBody::Device(sdrmm_wire::DeviceNode {
            device,
            ..Default::default()
        });
        (node.id.clone(), snapshot)
    };
    let tcp = sdrmm_wire::DeviceRef {
        backend: DeviceBackend::RTLTCP,
        serial: None,
        key: Some("192.168.4.104:1234".to_string()),
    };
    let (node, bound) = holding(Some(tcp));
    let write = |revision, snapshot| {
        store
            .update_workspace(
                id,
                &UpdateWorkspaceRequest {
                    revision,
                    name: None,
                    snapshot: Some(snapshot),
                },
                ME,
            )
            .expect("write")
    };
    write(1, bound.clone());
    let mut state = sdrmm_wire::WorkspaceState::new();
    state.merge(vec![sdrmm_wire::WorkspaceDevice {
        node: node.clone(),
        settings: DeviceSettings {
            ppm: Some(42.0),
            ..DeviceSettings::default()
        },
    }]);
    store.put_workspace_state(id, &state).expect("plant");

    write(2, bound);
    assert!(
        store
            .workspace_state(id)
            .expect("state")
            .device(&node)
            .is_some()
    );

    write(2, holding(None).1);
    assert!(
        store
            .workspace_state(id)
            .expect("state")
            .device(&node)
            .is_none(),
        "the next radio picked here must not inherit the ppm of the last"
    );
}
