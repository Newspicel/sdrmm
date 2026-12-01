use super::*;
use sdrmm_wire::DeviceBackend;

#[tokio::test]
async fn preset_capture_apply_delete_roundtrip() {
    let app = test_router();
    let workspace = store_band_workspace(&app).await;
    apply(&app, workspace).await;
    let ds = get_state(&app).await.device_sets[0].id;

    let (status, _) = patch_node_device(
        &app,
        &radio_at(&app, ds).await,
        r#"{"center_hz":145500000.0,"sample_rate":2400000.0}"#,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let channel = get_state(&app).await.device_sets[0].channels[0].id;
    let (status, _) = request(
        app.clone(),
        "PATCH",
        &format!("/api/workspaces/active/nodes/{}/channel", channel_at(&app, ds, channel).await),
        Some(r#"{"settings":{"frequency_hz":145525000.0,"squelch":{"mode":"manual","level_db":-70.0},"params":{"type":"nfm","settings":{}}}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, body) = request(
        app.clone(),
        "POST",
        "/api/presets",
        Some(r#"{"name":"2m"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let preset = serde_json::from_slice::<CreatedRowId>(&body)
        .expect("json")
        .id;

    let (status, body) = request(app.clone(), "GET", "/api/presets", None).await;
    assert_eq!(status, StatusCode::OK);
    let listed: Vec<PresetInfo> = serde_json::from_slice(&body).expect("json");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, preset);
    assert_eq!(listed[0].name, "2m");
    assert_eq!(listed[0].devices, 1);

    let (status, _) = patch_node_device(
        &app,
        &radio_at(&app, ds).await,
        r#"{"center_hz":100000000.0,"sample_rate":2048000.0}"#,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, body) = request(
        app.clone(),
        "POST",
        &format!("/api/presets/{preset}/apply"),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "{}",
        String::from_utf8_lossy(&body)
    );

    let set = &get_state(&app).await.device_sets[0];
    assert_eq!(set.settings.center_hz, Some(145_500_000.0));
    assert_eq!(set.settings.sample_rate, Some(2_400_000.0));
    let node = format!("preset:{preset}:0:ch0");
    let placed = set
        .channels
        .iter()
        .find(|channel| channel.node.as_deref() == Some(node.as_str()))
        .expect("the preset's decoder opened for its node");
    assert_eq!(placed.settings.frequency_hz, 145_525_000.0);
    assert_eq!(
        placed.settings.squelch,
        sdrmm_wire::Squelch::Manual { level_db: -70.0 }
    );
    let graph = workspace_detail(&app, workspace).await.snapshot.graph;
    assert!(
        graph
            .edges
            .iter()
            .any(|edge| edge.from.node == "device" && edge.to.node == node),
        "the preset's decoder is wired to the radio's node"
    );

    let (status, _) = request(app.clone(), "POST", "/api/presets/999/apply", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _) = request(
        app.clone(),
        "DELETE",
        &format!("/api/presets/{preset}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = request(
        app.clone(),
        "DELETE",
        &format!("/api/presets/{preset}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, body) = request(app, "GET", "/api/presets", None).await;
    let listed: Vec<PresetInfo> = serde_json::from_slice(&body).expect("json");
    assert!(listed.is_empty());
}

#[tokio::test]
async fn a_preset_carries_every_radio_the_workspace_draws() {
    let app = test_router();
    let mut snapshot = virtual_snapshot("band", &[]);
    snapshot.graph.nodes.push(sdrmm_wire::PatchNode {
        id: "second".to_string(),
        body: sdrmm_wire::NodeBody::Device(sdrmm_wire::DeviceNode {
            device: Some(sdrmm_wire::DeviceRef {
                backend: DeviceBackend::VIRTUAL,
                serial: None,
                key: Some("array4".to_string()),
            }),
            ..sdrmm_wire::DeviceNode::default()
        }),
        position: sdrmm_wire::Position { x: 0.0, y: 600.0 },
        size: None,
        label: None,
    });
    let workspace = put_active_workspace(&app, &snapshot).await;
    assert_eq!(apply(&app, workspace).await.opened, 2);

    let tune = async |app: Router, ds: u32, hz: f64| {
        let (status, _) = patch_node_device(
            &app,
            &radio_at(&app, ds).await,
            &format!(r#"{{"center_hz":{hz}}}"#),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    };
    let sets: Vec<u32> = get_state(&app)
        .await
        .device_sets
        .iter()
        .map(|s| s.id)
        .collect();
    tune(app.clone(), sets[0], 145_500_000.0).await;
    tune(app.clone(), sets[1], 433_000_000.0).await;

    let (status, body) = request(
        app.clone(),
        "POST",
        "/api/presets",
        Some(r#"{"name":"the bench"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let preset = serde_json::from_slice::<CreatedRowId>(&body)
        .expect("json")
        .id;
    let (_, body) = request(app.clone(), "GET", "/api/presets", None).await;
    let listed: Vec<PresetInfo> = serde_json::from_slice(&body).expect("json");
    assert_eq!(listed[0].devices, 2);

    tune(app.clone(), sets[0], 100_000_000.0).await;
    tune(app.clone(), sets[1], 100_000_000.0).await;
    let (status, body) = request(
        app.clone(),
        "POST",
        &format!("/api/presets/{preset}/apply"),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "{}",
        String::from_utf8_lossy(&body)
    );

    let state = get_state(&app).await;
    let center = |ds: u32| {
        state
            .device_sets
            .iter()
            .find(|set| set.id == ds)
            .and_then(|set| set.settings.center_hz)
    };
    assert_eq!(center(sets[0]), Some(145_500_000.0));
    assert_eq!(center(sets[1]), Some(433_000_000.0));
}

#[tokio::test]
async fn saving_a_preset_with_no_radio_open_is_refused() {
    let app = test_router();
    let (status, body) = request(
        app.clone(),
        "POST",
        "/api/presets",
        Some(r#"{"name":"empty bench"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let err: ApiError = serde_json::from_slice(&body).expect("ApiError body");
    assert!(err.error.contains("nothing to save"), "{err:?}");

    let (_, body) = request(app, "GET", "/api/presets", None).await;
    let listed: Vec<PresetInfo> = serde_json::from_slice(&body).expect("json");
    assert!(listed.is_empty());
}

#[tokio::test]
async fn a_preset_adds_its_decoders_as_nodes_and_opens_them() {
    let (app, store) = test_router_with_store();
    let workspace = put_active_workspace(&app, &virtual_snapshot("band", &[])).await;
    apply(&app, workspace).await;
    let ds = get_state(&app).await.device_sets[0].id;

    let preset = store
        .create_preset("lowrate", &preset_250k(vec![nfm_at(0.0)]))
        .expect("preset");
    for _ in 0..2 {
        let (status, body) = request(
            app.clone(),
            "POST",
            &format!("/api/presets/{preset}/apply"),
            None,
        )
        .await;
        assert_eq!(
            status,
            StatusCode::NO_CONTENT,
            "apply failed: {}",
            String::from_utf8_lossy(&body)
        );
    }

    let snap = get_state(&app).await;
    let set = snap
        .device_sets
        .iter()
        .find(|s| s.id == ds)
        .expect("device set");
    assert_eq!(set.settings.sample_rate, Some(250_000.0));
    assert_eq!(set.channels.len(), 1, "applying twice keeps one decoder");
    let node = format!("preset:{preset}:0:ch0");
    assert_eq!(set.channels[0].node.as_deref(), Some(node.as_str()));
    assert_eq!(set.channels[0].settings.frequency_hz, 100_000_000.0);
    let graph = workspace_detail(&app, workspace).await.snapshot.graph;
    let added: Vec<&str> = graph
        .nodes
        .iter()
        .map(|node| node.id.as_str())
        .filter(|id| id.starts_with("preset:"))
        .collect();
    assert_eq!(added, vec![node.as_str()]);
}

#[tokio::test]
async fn applying_a_preset_tells_once_of_a_choice_it_moved() {
    let (app, store) = test_router_with_store();
    let workspace = put_active_workspace(&app, &virtual_snapshot("band", &[])).await;
    apply(&app, workspace).await;
    let mut stale = nfm_at(0.0);
    stale.params.settings["bandwidth_hz"] = 13_000.0.into();
    assert!(sdrmm_decoder::check(&stale).is_err(), "13 kHz is offered");
    let preset = store
        .create_preset("stale", &preset_250k(vec![stale]))
        .expect("preset");
    let form = sdrmm_decoder::descriptor("nfm").expect("nfm").settings;
    let width = form.iter().find(|field| field.key == "bandwidth_hz");
    let moved = sdrmm_wire::WorkspaceNoticeKind::MovedChoices {
        node: format!("preset:{preset}:0:ch0"),
        fields: vec![width.expect("nfm has a width").label.clone()],
    };

    for applied in 1..=2 {
        let path = format!("/api/presets/{preset}/apply");
        let (status, body) = request(app.clone(), "POST", &path, None).await;
        assert_eq!(
            status,
            StatusCode::NO_CONTENT,
            "{}",
            String::from_utf8_lossy(&body)
        );
        let detail = workspace_detail(&app, workspace).await;
        let told: Vec<_> = detail.notices.into_iter().map(|told| told.notice).collect();
        assert_eq!(told, vec![moved.clone(); applied]);
        assert!(
            detail
                .snapshot
                .graph
                .node(&format!("preset:{preset}:0:ch0"))
                .is_some()
        );
    }
}

#[tokio::test]
async fn apply_preset_rejected_up_front_leaves_the_set_untouched() {
    let (app, store) = test_router_with_store();
    let workspace =
        put_active_workspace(&app, &virtual_snapshot("band", &[("voice", "nfm", "iq")])).await;
    apply(&app, workspace).await;
    let ds = get_state(&app).await.device_sets[0].id;

    let preset = store
        .create_preset(
            "broken",
            &preset_250k(vec![nfm_with_inversion_at(100_000_000.0, 100.0)]),
        )
        .expect("preset");
    let (status, body) = request(
        app.clone(),
        "POST",
        &format!("/api/presets/{preset}/apply"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let err: ApiError = serde_json::from_slice(&body).expect("ApiError body");
    assert!(
        err.error.contains("inversion_hz"),
        "the rejection must name the problem: {err:?}"
    );
    assert_eq!(
        err.detail.as_deref(),
        Some("0 of 1 radios in the preset were configured"),
        "nothing was applied to this radio, and the report says which radios were: {err:?}"
    );

    let snap = get_state(&app).await;
    let set = snap
        .device_sets
        .iter()
        .find(|s| s.id == ds)
        .expect("device set");
    assert_eq!(set.settings.sample_rate, Some(2_048_000.0));
    assert_eq!(set.channels.len(), 1);
    assert_eq!(set.channels[0].node.as_deref(), Some("voice"));
    let graph = workspace_detail(&app, workspace).await.snapshot.graph;
    assert!(
        !graph
            .nodes
            .iter()
            .any(|node| node.id.starts_with("preset:"))
    );
}

#[tokio::test]
async fn bookmark_crud_over_http() {
    let app = test_router();
    let (status, body) = request(app.clone(), "GET", "/api/bookmarks", None).await;
    assert_eq!(status, StatusCode::OK);
    let listed: Vec<Bookmark> = serde_json::from_slice(&body).expect("json");
    assert!(listed.is_empty());

    let (status, body) = request(
        app.clone(),
        "POST",
        "/api/bookmarks",
        Some(r#"{"label":"tower","freq_hz":118700000.0,"mode":"am","group":"airband"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let id = serde_json::from_slice::<CreatedRowId>(&body)
        .expect("json")
        .id;

    let (_, body) = request(app.clone(), "GET", "/api/bookmarks", None).await;
    let listed: Vec<Bookmark> = serde_json::from_slice(&body).expect("json");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, id);
    assert_eq!(listed[0].label, "tower");
    assert_eq!(listed[0].freq_hz, 118_700_000.0);
    assert_eq!(listed[0].mode.as_deref(), Some("am"));
    assert_eq!(listed[0].group.as_deref(), Some("airband"));

    let (status, _) = request(app.clone(), "DELETE", &format!("/api/bookmarks/{id}"), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = request(app, "DELETE", &format!("/api/bookmarks/{id}"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn saved_radio_crud_over_http() {
    let app = test_router();
    let (status, _) = request(
        app.clone(),
        "POST",
        "/api/saved-radios",
        Some(r#"{"device_id":"rtltcp:10.0.0.5:1234","label":"  "}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, body) = request(
        app.clone(),
        "POST",
        "/api/saved-radios",
        Some(r#"{"device_id":" rtltcp:10.0.0.5:1234 ","label":"roof"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let id = serde_json::from_slice::<CreatedRowId>(&body)
        .expect("json")
        .id;

    let (_, body) = request(app.clone(), "GET", "/api/saved-radios", None).await;
    let listed: Vec<SavedRadio> = serde_json::from_slice(&body).expect("json");
    assert_eq!(
        listed,
        vec![SavedRadio {
            id,
            device_id: "rtltcp:10.0.0.5:1234".to_string(),
            label: "roof".to_string(),
        }]
    );

    let path = format!("/api/saved-radios/{id}");
    let (status, _) = request(app.clone(), "DELETE", &path, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = request(app, "DELETE", &path, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
