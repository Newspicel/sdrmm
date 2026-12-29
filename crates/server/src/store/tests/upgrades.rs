use super::*;

#[test]
fn the_kinds_the_snapshot_migrations_retire_are_no_longer_node_kinds() {
    for legacy in [LEGACY_CHAT_OUTPUT, LEGACY_CALL_BUFFER, LEGACY_SIGNAL_FINDER] {
        assert!(NodeKind::parse(legacy).is_none(), "{legacy} is live again");
    }
}

fn signal_finder_snapshot() -> serde_json::Value {
    let mut snapshot = serde_json::to_value(WorkspaceSnapshot::starter()).unwrap();
    snapshot["graph"]["nodes"].as_array_mut().unwrap().extend([
        serde_json::json!({
            "id": "finder", "kind": "signal_finder", "label": "Monitor",
            "position": {"x": 532.0, "y": 128.5},
            "data": {
                "step_hz": 12500.0, "margin_db": 12.0, "hang_ms": 1500,
                "dwell_ms": 2000, "max_call_s": 180, "receivers": 8, "record": true
            }
        }),
        serde_json::json!({
            "id": "log", "kind": "decoder_log", "position": {"x": 900.0, "y": 0.0}
        }),
    ]);
    snapshot["graph"]["edges"].as_array_mut().unwrap().extend([
        serde_json::json!({
            "from": {"node": "device", "port": "iq"},
            "to": {"node": "finder", "port": "iq"}
        }),
        serde_json::json!({
            "from": {"node": "finder", "port": "events"},
            "to": {"node": "log", "port": "events"}
        }),
    ]);
    snapshot
}

#[test]
fn stored_signal_finders_keep_wiring_and_audio_preferences() {
    for record in [None, Some(false), Some(true)] {
        let mut value = signal_finder_snapshot();
        let data = value["graph"]["nodes"][3]["data"].as_object_mut().unwrap();
        data.remove("record");
        if let Some(record) = record {
            data.insert("record".to_owned(), serde_json::json!(record));
        }
        let migrated = parse_workspace_snapshot(&value.to_string()).unwrap();
        migrated.validate().unwrap();
        let node = migrated.graph.node("finder").unwrap();
        assert_eq!(node.label.as_deref(), Some("Monitor"));
        assert_eq!(node.position, sdrmm_wire::Position { x: 532.0, y: 128.5 });
        assert_eq!(
            node.body,
            sdrmm_wire::NodeBody::SpectrumMonitor(sdrmm_wire::SpectrumMonitorNode::default()),
            "the finder's own dwell is not the monitor's"
        );
        let encoded = serde_json::to_value(&migrated).unwrap();
        assert_eq!(encoded["graph"]["edges"], value["graph"]["edges"]);
        assert_eq!(encoded["graph"]["nodes"][3]["kind"], "spectrum_monitor");
        assert_eq!(
            parse_workspace_snapshot(&encoded.to_string()).unwrap(),
            migrated
        );
    }
}

#[test]
fn a_signal_finder_keeps_no_audio_switch() {
    let mut value = signal_finder_snapshot();
    value["graph"]["nodes"][3]["data"]["record_audio"] = serde_json::json!(false);
    let migrated = parse_workspace_snapshot(&value.to_string()).unwrap();
    let encoded = serde_json::to_value(migrated).unwrap();
    assert!(
        encoded["graph"]["nodes"][3]["data"]
            .get("record_audio")
            .is_none()
    );
}

#[test]
fn signal_finders_load_from_active_workspaces_exports_and_undo_history() {
    let store = Store::open(None).unwrap();
    let id = active(&store);
    let json = signal_finder_snapshot().to_string();
    store
        .lock()
        .execute(
            "UPDATE workspaces SET snapshot = ?1 WHERE id = ?2",
            params![json, id],
        )
        .unwrap();
    let migrated = store.active_workspace().unwrap().unwrap().snapshot;
    migrated.validate().unwrap();
    assert_eq!(store.export_workspace(id).unwrap().snapshot, migrated);
    write(&store, id, &WorkspaceSnapshot::starter());
    let undone = store.undo_workspace(id, ME).unwrap().detail.snapshot;
    assert_eq!(undone, migrated);
    let saved: String = store
        .lock()
        .query_row(
            "SELECT snapshot FROM workspaces WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!saved.contains("signal_finder"));
    assert_eq!(
        store.redo_workspace(id, ME).unwrap().detail.snapshot,
        WorkspaceSnapshot::starter()
    );
}

#[test]
fn a_stored_call_buffer_is_folded_into_its_dmr_system() {
    let mut value = serde_json::to_value(WorkspaceSnapshot::starter()).expect("snapshot");
    let graph = value
        .get_mut("graph")
        .and_then(serde_json::Value::as_object_mut)
        .expect("graph");
    let nodes = graph
        .get_mut("nodes")
        .and_then(serde_json::Value::as_array_mut)
        .expect("nodes");
    nodes.extend([
        serde_json::json!({
            "id": "carrier",
            "position": { "x": 0.0, "y": 0.0 },
            "kind": "channel",
            "data": { "channel_type": "dmr" }
        }),
        serde_json::json!({
            "id": "system",
            "position": { "x": 100.0, "y": 0.0 },
            "kind": "dmr_trunk",
            "data": { "protocol": "auto" }
        }),
        serde_json::json!({
            "id": "buffer",
            "position": { "x": 200.0, "y": 0.0 },
            "kind": "call_buffer",
            "data": { "record_audio": false, "retention_seconds": 900 }
        }),
    ]);
    let edges = graph
        .get_mut("edges")
        .and_then(serde_json::Value::as_array_mut)
        .expect("edges");
    edges.extend([
        serde_json::json!({
            "from": { "node": "carrier", "port": "events" },
            "to": { "node": "system", "port": "carriers" }
        }),
        serde_json::json!({
            "from": { "node": "system", "port": "trunk_events" },
            "to": { "node": "buffer", "port": "trunk_events" }
        }),
        serde_json::json!({
            "from": { "node": "system", "port": "trunk_audio" },
            "to": { "node": "buffer", "port": "trunk_audio" }
        }),
    ]);

    let migrated = parse_workspace_snapshot(&value.to_string()).expect("migrated");
    migrated.validate().expect("valid");
    assert!(migrated.graph.node("buffer").is_none());
    let system = migrated.graph.node("system").expect("system");
    assert!(matches!(system.body, sdrmm_wire::NodeBody::Trunk(_)));
    assert!(
        !migrated
            .graph
            .edges
            .iter()
            .any(|edge| edge.to.node == "system"),
        "a wire into a system that decodes for itself survived"
    );
}

#[test]
fn a_stored_scanner_wired_into_a_radio_now_drives_that_radios_decoder() {
    let mut value = serde_json::to_value(WorkspaceSnapshot::starter()).expect("snapshot");
    let graph = value
        .get_mut("graph")
        .and_then(serde_json::Value::as_object_mut)
        .expect("graph");
    let nodes = graph
        .get_mut("nodes")
        .and_then(serde_json::Value::as_array_mut)
        .expect("nodes");
    nodes.extend([
        serde_json::json!({
            "id": "nfm",
            "position": { "x": 0.0, "y": 0.0 },
            "kind": "channel",
            "data": { "channel_type": "nfm" }
        }),
        serde_json::json!({
            "id": "scan",
            "position": { "x": 100.0, "y": 0.0 },
            "kind": "scanner"
        }),
        serde_json::json!({
            "id": "walk",
            "position": { "x": 200.0, "y": 0.0 },
            "kind": "hunt",
            "data": { "settings": { "freq_hz": 433920000.0, "bw_hz": 12500.0 }, "clicks": false }
        }),
        serde_json::json!({
            "id": "spare",
            "position": { "x": 300.0, "y": 0.0 },
            "kind": "device",
            "data": {}
        }),
        serde_json::json!({
            "id": "lost",
            "position": { "x": 400.0, "y": 0.0 },
            "kind": "scanner"
        }),
    ]);
    let edges = graph
        .get_mut("edges")
        .and_then(serde_json::Value::as_array_mut)
        .expect("edges");
    edges.extend([
        serde_json::json!({
            "from": { "node": "device", "port": "iq" },
            "to": { "node": "nfm", "port": "iq" }
        }),
        serde_json::json!({
            "from": { "node": "scan", "port": "control" },
            "to": { "node": "device", "port": "control" }
        }),
        serde_json::json!({
            "from": { "node": "walk", "port": "control" },
            "to": { "node": "device", "port": "control" }
        }),
        serde_json::json!({
            "from": { "node": "lost", "port": "control" },
            "to": { "node": "spare", "port": "control" }
        }),
    ]);

    let migrated = parse_workspace_snapshot(&value.to_string()).expect("migrated");
    migrated.validate().expect("valid");
    let controls: Vec<(&str, &str)> = migrated
        .graph
        .edges
        .iter()
        .filter(|edge| edge.to.port == "control")
        .map(|edge| (edge.from.node.as_str(), edge.to.node.as_str()))
        .collect();
    assert_eq!(
        controls,
        vec![("scan", "nfm")],
        "the first tool moves onto the decoder, a second tool and a radio feeding no decoder \
         are left unwired"
    );
    let walk = migrated.graph.node("walk").expect("hunt");
    let sdrmm_wire::NodeBody::Hunt(settings) = &walk.body else {
        panic!("hunt");
    };
    assert!(!settings.clicks, "a hunt keeps its click setting");
}

#[test]
fn a_radio_locked_before_streams_were_held_apart_keeps_its_first_stream_held() {
    let mut value = serde_json::to_value(WorkspaceSnapshot::starter()).expect("snapshot");
    let nodes = value
        .get_mut("graph")
        .and_then(|graph| graph.get_mut("nodes"))
        .and_then(serde_json::Value::as_array_mut)
        .expect("nodes");
    nodes.extend([
        serde_json::json!({
            "id": "held",
            "position": { "x": 0.0, "y": 0.0 },
            "kind": "device",
            "data": { "tuning_locked": true }
        }),
        serde_json::json!({
            "id": "free",
            "position": { "x": 100.0, "y": 0.0 },
            "kind": "device",
            "data": { "tuning_locked": false }
        }),
    ]);

    let migrated = parse_workspace_snapshot(&value.to_string()).expect("migrated");
    migrated.validate().expect("valid");
    let lock = |id: &str| match &migrated.graph.node(id).expect("device").body {
        sdrmm_wire::NodeBody::Device(device) => device.locked_streams.clone(),
        _ => panic!("device"),
    };
    assert_eq!(lock("held"), vec![0]);
    assert!(lock("free").is_empty());
}

#[test]
fn a_stored_discord_output_reopens_as_a_webhook_in_the_discord_format() {
    let mut value = serde_json::to_value(WorkspaceSnapshot::starter()).expect("snapshot");
    let nodes = value
        .get_mut("graph")
        .and_then(|graph| graph.get_mut("nodes"))
        .and_then(serde_json::Value::as_array_mut)
        .expect("nodes");
    nodes.extend([
        serde_json::json!({
            "id": "discord",
            "position": { "x": 0.0, "y": 0.0 },
            "kind": "chat_output",
            "data": { "target": {
                "service": "discord",
                "webhook_url": "https://discord.com/api/webhooks/1/token"
            }}
        }),
        serde_json::json!({
            "id": "matrix",
            "position": { "x": 100.0, "y": 0.0 },
            "kind": "chat_output",
            "data": { "target": {
                "service": "matrix",
                "homeserver_url": "https://matrix.example",
                "room_id": "!radio:matrix.example",
                "access_token": "matrix-secret"
            }}
        }),
    ]);

    let migrated = parse_workspace_snapshot(&value.to_string()).expect("migrated");
    migrated.validate().expect("valid");

    let sdrmm_wire::NodeBody::EventOutput(discord) =
        &migrated.graph.node("discord").expect("discord").body
    else {
        panic!("event output");
    };
    assert_eq!(
        discord.target,
        sdrmm_wire::EventOutputTarget::Webhook {
            account: String::new(),
            format: sdrmm_wire::WebhookFormat::Discord,
        }
    );
    let sdrmm_wire::NodeBody::EventOutput(matrix) =
        &migrated.graph.node("matrix").expect("matrix").body
    else {
        panic!("event output");
    };
    assert_eq!(
        matrix.target,
        sdrmm_wire::EventOutputTarget::Matrix {
            account: String::new(),
            room_id: "!radio:matrix.example".to_owned(),
        },
        "the room stays; the login moves into an account when the database opens"
    );
}

#[test]
fn a_stored_recording_device_reopens_as_a_recording_node() {
    let mut value = serde_json::to_value(WorkspaceSnapshot::starter()).expect("snapshot");
    let nodes = value
        .get_mut("graph")
        .and_then(|graph| graph.get_mut("nodes"))
        .and_then(serde_json::Value::as_array_mut)
        .expect("nodes");
    nodes.extend([
        serde_json::json!({
            "id": "played",
            "position": { "x": 0.0, "y": 0.0 },
            "kind": "device",
            "data": { "device": { "backend": "virtual", "key": "file:/var/lib/sdrmm/take-1" } }
        }),
        serde_json::json!({
            "id": "radio",
            "position": { "x": 100.0, "y": 0.0 },
            "kind": "device",
            "data": { "device": { "backend": "rtlsdr", "serial": "00000001" } }
        }),
        serde_json::json!({
            "id": "instrument",
            "position": { "x": 200.0, "y": 0.0 },
            "kind": "device",
            "data": { "device": { "backend": "virtual", "key": "band" } }
        }),
    ]);

    let migrated = parse_workspace_snapshot(&value.to_string()).expect("migrated");
    migrated.validate().expect("valid");

    let played = migrated.graph.node("played").expect("played");
    let sdrmm_wire::NodeBody::Device(device) = &played.body else {
        panic!("a played recording is a Device node");
    };
    let pinned = device.device.as_ref().expect("a pinned recording");
    assert_eq!(pinned.backend, DeviceBackend::RECORDING);
    assert_eq!(pinned.key.as_deref(), Some("take-1"));
    assert_eq!(
        played
            .body
            .device_ref("played")
            .and_then(|reference| reference.key),
        Some("take-1".to_owned())
    );

    assert!(matches!(
        migrated.graph.node("radio").expect("radio").body,
        sdrmm_wire::NodeBody::Device(_)
    ));
    assert!(matches!(
        migrated.graph.node("instrument").expect("instrument").body,
        sdrmm_wire::NodeBody::Device(_)
    ));
}

fn tapped_scope_snapshot(fed: bool) -> serde_json::Value {
    let mut snapshot = serde_json::to_value(WorkspaceSnapshot::starter()).unwrap();
    snapshot["graph"]["nodes"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "id": "nfm", "kind": "channel", "position": {"x": 200.0, "y": 0.0},
            "data": {"channel_type": "nfm"}
        }));
    let edges = snapshot["graph"]["edges"].as_array_mut().unwrap();
    if !fed {
        edges.retain(|edge| edge["to"]["node"] != "scope");
    }
    edges.extend([
        serde_json::json!({
            "from": {"node": "device", "port": "iq"},
            "to": {"node": "nfm", "port": "iq"}
        }),
        serde_json::json!({
            "from": {"node": "nfm", "port": "baseband"},
            "to": {"node": "scope", "port": "baseband"}
        }),
    ]);
    snapshot
}

#[test]
fn a_scope_wired_only_to_baseband_retires_with_the_baseband_scopes() {
    let migrated = parse_workspace_snapshot(&tapped_scope_snapshot(false).to_string()).unwrap();
    migrated.validate().unwrap();
    assert!(migrated.graph.node("scope").is_none());
    assert!(
        migrated
            .graph
            .edges
            .iter()
            .all(|edge| edge.to.node != "scope")
    );
}

#[test]
fn a_scope_wired_to_both_keeps_its_iq_and_loses_the_baseband_wire() {
    let migrated = parse_workspace_snapshot(&tapped_scope_snapshot(true).to_string()).unwrap();
    migrated.validate().unwrap();
    assert_eq!(
        migrated.graph.node("scope").unwrap().body,
        sdrmm_wire::NodeBody::Scope
    );
    let into_scope: Vec<&str> = migrated
        .graph
        .edges
        .iter()
        .filter(|edge| edge.to.node == "scope")
        .map(|edge| edge.to.port.as_str())
        .collect();
    assert_eq!(into_scope, vec!["iq"]);
    let again = serde_json::to_string(&migrated).unwrap();
    assert_eq!(parse_workspace_snapshot(&again).unwrap(), migrated);
}

#[test]
fn a_recorder_saved_before_it_had_a_switch_opens_idle() {
    let mut value = serde_json::to_value(WorkspaceSnapshot::empty()).expect("encode");
    value["graph"]["nodes"] = serde_json::json!([
        { "id": "iq", "kind": "recorder", "position": { "x": 0.0, "y": 0.0 } },
        { "id": "audio", "kind": "audio_recorder", "position": { "x": 0.0, "y": 0.0 } },
        { "id": "base", "kind": "baseband_recorder", "position": { "x": 0.0, "y": 0.0 } }
    ]);
    let migrated = parse_workspace_snapshot(&value.to_string()).expect("migrated");
    let off = sdrmm_wire::RecorderNode::default();
    let bodies: Vec<_> = migrated
        .graph
        .nodes
        .into_iter()
        .map(|node| node.body)
        .collect();
    assert_eq!(
        bodies,
        vec![
            sdrmm_wire::NodeBody::Recorder(off),
            sdrmm_wire::NodeBody::AudioRecorder(sdrmm_wire::AudioRecorderNode::default()),
            sdrmm_wire::NodeBody::Recorder(off),
        ]
    );
}

#[test]
fn a_bearing_fix_opens_as_a_triangulation_crossing_lines() {
    let mut value = serde_json::to_value(WorkspaceSnapshot::empty()).expect("encode");
    value["graph"]["nodes"] = serde_json::json!([
        { "id": "fix", "kind": "bearing_fix", "position": { "x": 0.0, "y": 0.0 } },
        { "id": "map", "kind": "map", "position": { "x": 0.0, "y": 0.0 } }
    ]);
    value["graph"]["edges"] = serde_json::json!([{
        "from": { "node": "fix", "port": "events" },
        "to": { "node": "map", "port": "events" }
    }]);
    let migrated = parse_workspace_snapshot(&value.to_string()).expect("migrated");
    let lines = sdrmm_wire::TriangulationParams {
        method: sdrmm_wire::FixMethod::Lines,
        ..sdrmm_wire::TriangulationParams::default()
    };
    assert_eq!(
        migrated.graph.nodes[0].body,
        sdrmm_wire::NodeBody::Triangulation(sdrmm_wire::TriangulationNode { settings: lines })
    );
    assert_eq!(migrated.graph.edges.len(), 1, "the wire to the map holds");
}

#[test]
fn a_scanner_saved_before_it_kept_settings_opens_with_the_defaults() {
    let mut value = serde_json::to_value(WorkspaceSnapshot::empty()).expect("encode");
    value["graph"]["nodes"] = serde_json::json!([
        { "id": "scan", "kind": "scanner", "position": { "x": 0.0, "y": 0.0 } }
    ]);
    let migrated = parse_workspace_snapshot(&value.to_string()).expect("migrated");
    assert_eq!(
        migrated.graph.nodes[0].body,
        sdrmm_wire::NodeBody::Scanner(sdrmm_wire::ScannerNode::default())
    );
}

#[test]
fn a_decoder_log_saved_before_it_grouped_opens_as_a_list() {
    let mut value = serde_json::to_value(WorkspaceSnapshot::empty()).expect("encode");
    value["graph"]["nodes"] = serde_json::json!([
        { "id": "log", "kind": "decoder_log", "position": { "x": 0.0, "y": 0.0 } }
    ]);
    let migrated = parse_workspace_snapshot(&value.to_string()).expect("migrated");
    assert_eq!(
        migrated.graph.nodes[0].body,
        sdrmm_wire::NodeBody::DecoderLog(sdrmm_wire::DecoderLogNode::default())
    );
}

#[test]
fn a_stored_retired_decoder_leaves_the_workspace_and_its_wires() {
    let mut value = serde_json::to_value(WorkspaceSnapshot::starter()).expect("snapshot");
    value["graph"]["nodes"]
        .as_array_mut()
        .expect("nodes")
        .push(serde_json::json!({
            "id": "remote", "kind": "channel", "position": {"x": 400.0, "y": 0.0},
            "data": {"channel_type": "subghz"}
        }));
    value["graph"]["edges"]
        .as_array_mut()
        .expect("edges")
        .push(serde_json::json!({
            "from": {"node": "device", "port": "iq"},
            "to": {"node": "remote", "port": "iq"}
        }));
    value["rack"] =
        serde_json::json!({"slots": [{"node": "remote", "x": 0, "y": 0, "w": 4, "h": 2}]});

    let migrated = parse_workspace_snapshot(&value.to_string()).expect("loads");
    let starter = WorkspaceSnapshot::starter();
    migrated.validate().expect("valid");
    assert!(migrated.graph.node("remote").is_none());
    assert_eq!(migrated.graph.edges, starter.graph.edges);
    assert!(migrated.rack.slots.iter().all(|slot| slot.node != "remote"));
}

#[test]
fn a_run_wire_into_a_radio_survives_the_old_control_wire_move() {
    let mut snapshot = sdrmm_wire::WorkspaceSnapshot::starter();
    snapshot.graph.nodes.push(sdrmm_wire::PatchNode {
        id: "clock".to_owned(),
        body: sdrmm_wire::NodeBody::Schedule(sdrmm_wire::ScheduleNode::default()),
        position: sdrmm_wire::Position { x: 0.0, y: 300.0 },
        size: None,
        label: None,
    });
    let run = sdrmm_wire::PatchEdge {
        from: sdrmm_wire::PortRef {
            node: "clock".to_owned(),
            port: "control".to_owned(),
        },
        to: sdrmm_wire::PortRef {
            node: "device".to_owned(),
            port: "control".to_owned(),
        },
    };
    snapshot.graph.edges.push(run.clone());
    let json = serde_json::to_string(&snapshot).expect("json");
    let parsed = super::parse_workspace_snapshot(&json).expect("parses");
    assert!(parsed.graph.edges.contains(&run));
}
