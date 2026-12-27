use super::*;

#[tokio::test]
async fn decoder_log_lists_newest_first_and_filters() {
    let (app, store) = test_router_with_store();
    seed_decoder_log(&store);

    let (status, body) = request(app.clone(), "GET", "/api/decoderlog", None).await;
    assert_eq!(status, StatusCode::OK);
    let listed: DecoderLogResponse = serde_json::from_slice(&body).expect("json");
    assert_eq!(listed.total, 3);
    assert_eq!(listed.dropped, 0);
    assert_eq!(listed.entries.len(), 3);
    assert_eq!(listed.entries[0].station.as_deref(), Some("4CA2D4"));
    assert_eq!(listed.entries[2].station.as_deref(), Some("3C6444"));

    let (status, body) = request(
        app.clone(),
        "GET",
        "/api/decoderlog?kind=aprs&device_set=1&limit=1",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let filtered: DecoderLogResponse = serde_json::from_slice(&body).expect("json");
    assert_eq!(filtered.total, 1);
    assert_eq!(filtered.entries[0].kind, "aprs");

    let (status, body) = request(app.clone(), "GET", "/api/decoderlog?since=yesterday", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    serde_json::from_slice::<ApiError>(&body).expect("ApiError body");

    let (status, body) = request(app, "GET", "/api/decoderlog?limit=lots", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let err: ApiError = serde_json::from_slice(&body).expect("ApiError body");
    assert_eq!(err.error, "invalid query parameter");
}

#[tokio::test]
async fn decoder_log_groups_by_station_and_refuses_an_unknown_key() {
    let (app, store) = test_router_with_store();
    seed_decoder_log(&store);

    let (status, body) = request(
        app.clone(),
        "GET",
        "/api/decoderlog/groups/station?kind=adsb",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let grouped: sdrmm_wire::DecoderLogGroupsResponse =
        serde_json::from_slice(&body).expect("json");
    assert_eq!(grouped.total, 2);
    assert_eq!(grouped.groups[0].latest.station.as_deref(), Some("4CA2D4"));
    assert_eq!(grouped.groups[0].count, 1);

    let (status, _) = request(app, "GET", "/api/decoderlog/groups/colour", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn decoder_log_clear_removes_only_the_filtered_rows() {
    let (app, store) = test_router_with_store();
    seed_decoder_log(&store);

    let (status, body) = request(app.clone(), "DELETE", "/api/decoderlog?kind=adsb", None).await;
    assert_eq!(status, StatusCode::OK);
    let deleted: DeletedCount = serde_json::from_slice(&body).expect("json");
    assert_eq!(deleted.deleted, 2);

    let (_, body) = request(app, "GET", "/api/decoderlog", None).await;
    let listed: DecoderLogResponse = serde_json::from_slice(&body).expect("json");
    assert_eq!(listed.total, 1);
    assert_eq!(listed.entries[0].kind, "aprs");
}

#[tokio::test]
async fn decoder_log_clear_emits_the_decoder_log_scope() {
    let mut registry = sdrmm_device::DeviceRegistry::new();
    registry.register(1, Box::new(sdrmm_device_virtual::VirtualDriver::new()));
    let engine = Engine::with_registry(registry, None);
    let store = Arc::new(Store::open(None).expect("in-memory store"));
    seed_decoder_log(&store);
    let mut events = engine.subscribe_events();
    let (app, background) =
        router_with_state(AppState::new(engine, store), &ServerOptions::default());
    background.detach();

    let (status, _) = request(app, "DELETE", "/api/decoderlog?kind=adsb", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        std::iter::from_fn(|| events.try_recv().ok()).any(|event| matches!(
            event,
            sdrmm_wire::ServerEvent::StateChanged {
                scope: sdrmm_wire::StateScope::DecoderLog
            }
        )),
        "scope emitted"
    );
}

#[tokio::test]
async fn a_csv_export_defuses_a_spreadsheet_formula() {
    let (app, store) = test_router_with_store();
    store
        .insert_decoder_events(
            &[formula_record(&recent(30))].map(crate::events::Routed::unattributed),
        )
        .expect("insert");

    let (status, body) = request(app, "GET", "/api/decoderlog/export/csv", None).await;
    assert_eq!(status, StatusCode::OK);
    let csv = String::from_utf8(body.to_vec()).expect("utf-8");
    assert!(csv.contains("'=1+1"), "{csv}");
    assert!(!csv.contains(",=1+1"), "{csv}");
}

#[tokio::test]
async fn decoder_log_exports_csv_and_json() {
    let (app, store) = test_router_with_store();
    seed_decoder_log(&store);

    let (status, body) = request(
        app.clone(),
        "GET",
        "/api/decoderlog/export/csv?limit=1",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let csv = String::from_utf8(body.to_vec()).expect("utf-8");
    let mut lines = csv.split_terminator("\r\n");
    assert_eq!(
        lines.next(),
        Some("at,device_set,channel,kind,freq_hz,station,summary,event")
    );
    assert_eq!(csv.split_terminator("\r\n").count(), 4);
    assert!(
        csv.contains(r#""DL1ABC-9>APRS:hello, ""world""""#),
        "unquoted CSV field: {csv}"
    );

    let (status, body) = request(app, "GET", "/api/decoderlog/export/json", None).await;
    assert_eq!(status, StatusCode::OK);
    let exported: Vec<DecoderLogEntry> = serde_json::from_slice(&body).expect("json");
    assert_eq!(exported.len(), 3);
    assert_eq!(exported[0].station.as_deref(), Some("4CA2D4"));
    assert_eq!(
        exported[1].event,
        awkward_record("2026-08-09T12:00:01Z").event
    );
}

#[tokio::test]
async fn decoder_log_exports_one_text_line_per_frame() {
    let (app, store) = test_router_with_store();
    seed_decoder_log(&store);

    let (status, body) = request(app, "GET", "/api/decoderlog/export/txt", None).await;

    assert_eq!(status, StatusCode::OK);
    let text = String::from_utf8(body.to_vec()).expect("utf-8");
    assert_eq!(text.lines().count(), 3, "{text}");
    assert!(
        text.lines()
            .next()
            .is_some_and(|line| line.contains("4CA2D4")),
        "{text}"
    );
    assert!(text.contains("DL1ABC-9>APRS:hello, \"world\""), "{text}");
}

#[tokio::test]
async fn an_adif_export_holds_contacts_only() {
    let (app, store) = test_router_with_store();
    seed_decoder_log(&store);
    let contact = sdrmm_wire::RadioContact {
        callsign: "W9XYZ".to_owned(),
        mode: "FT8".to_owned(),
        ..Default::default()
    };
    let record = DecodedRecord {
        event: DecoderEvent::of(&contact),
        ..awkward_record(&recent(30))
    };
    store
        .insert_decoder_events(&[record].map(crate::events::Routed::unattributed))
        .expect("insert");
    for filter in ["", "?kind=adsb", "?kinds=adsb,aprs"] {
        let path = format!("/api/decoderlog/export/adif{filter}");
        let (status, body) = request(app.clone(), "GET", &path, None).await;
        assert_eq!(status, StatusCode::OK);
        let adif = String::from_utf8(body.to_vec()).expect("utf-8");
        assert!(adif.starts_with("SDRmm\n<ADIF_VER:5>3.1.5"), "{adif}");
        assert_eq!(adif.matches("<EOR>").count(), 1, "{adif}");
        assert!(adif.contains("<CALL:5>W9XYZ"), "{adif}");
    }
}

#[tokio::test]
async fn decoder_log_export_sets_download_headers() {
    let (app, store) = test_router_with_store();
    seed_decoder_log(&store);
    for (format, content_type) in [
        ("csv", "text/csv; charset=utf-8"),
        ("json", "application/json"),
        ("txt", "text/plain; charset=utf-8"),
        ("adif", "text/plain; charset=utf-8"),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(format!("/api/decoderlog/export/{format}"))
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::OK);
        let headers = response.headers();
        assert_eq!(
            headers
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .expect("content-type"),
            content_type
        );
        let extension = if format == "adif" { "adi" } else { format };
        let disposition = headers
            .get("content-disposition")
            .and_then(|v| v.to_str().ok())
            .expect("content-disposition");
        assert!(
            disposition.starts_with("attachment; filename=\"decoderlog-")
                && disposition.ends_with(&format!(".{extension}\"")),
            "unusable download name: {disposition}"
        );
    }

    let (status, _) = request(app, "GET", "/api/decoderlog/export/xml", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}
