use super::*;

fn loose(records: Vec<DecodedRecord>) -> Vec<Routed> {
    records.into_iter().map(Routed::unattributed).collect()
}

fn bound(workspace: i64, node: &str, record: DecodedRecord) -> Routed {
    Routed {
        record,
        source: Some(node.to_owned()),
        workspace: Some(workspace),
        history: true,
    }
}

fn seed(store: &Store) {
    store
        .insert_decoder_events(&loose(vec![
            record("2026-08-09T12:00:00Z", 0, adsb("3C6444", "DLH123")),
            record(
                "2026-08-09T12:00:01Z",
                1,
                aprs("DL1ABC-9", "DL1ABC-9>APRS:hi"),
            ),
            record("2026-08-09T12:00:02Z", 0, adsb("4CA2D4", "RYR9AB")),
        ]))
        .expect("insert");
}

#[test]
fn decoder_log_insert_and_query_newest_first() {
    let store = Store::open(None).expect("open");
    assert_eq!(
        store.insert_decoder_events(&loose(vec![])).expect("empty"),
        0
    );
    seed(&store);

    let (entries, total) = query(&store, &DecoderLogQuery::default());
    assert_eq!(total, 3);
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].summary, "4CA2D4 · RYR9AB");
    assert_eq!(entries[0].kind, "adsb");
    assert_eq!(entries[0].station.as_deref(), Some("4CA2D4"));
    assert_eq!(entries[0].freq_hz, 1_090_000_000.0);
    assert_eq!(entries[0].device_set, 0);
    assert_eq!(entries[0].event, adsb("4CA2D4", "RYR9AB"));
    assert_eq!(entries[1].kind, "aprs");
    assert_eq!(entries[2].station.as_deref(), Some("3C6444"));
    assert_eq!(entries[2].at, "2026-08-09T12:00:00.000000000Z");
}

#[test]
fn a_node_saying_the_same_thing_again_keeps_one_row() {
    let store = Store::open(None).expect("open");
    let beacon = |at: &str| bound(1, "trunk:1", record(at, 0, adsb("3C6444", "DLH123")));
    store
        .insert_decoder_events(&[
            beacon("2026-08-09T12:00:00Z"),
            beacon("2026-08-09T12:00:01Z"),
            beacon("2026-08-09T12:00:02Z"),
        ])
        .expect("insert");

    let (entries, total) = query(&store, &DecoderLogQuery::default());
    assert_eq!(total, 1);
    assert_eq!(entries[0].repeats, 3);
    assert_eq!(entries[0].at, "2026-08-09T12:00:02.000000000Z");

    store
        .insert_decoder_events(&[bound(
            1,
            "trunk:1",
            record("2026-08-09T12:00:03Z", 0, adsb("4CA2D4", "RYR9AB")),
        )])
        .expect("insert");
    let (entries, total) = query(&store, &DecoderLogQuery::default());
    assert_eq!(total, 2, "a line that says something else starts a row");
    assert_eq!(entries[0].repeats, 1);
}

#[test]
fn two_calls_that_read_alike_each_keep_a_row() {
    let store = Store::open(None).expect("open");
    let call = |at: &str| {
        let voice: sdrmm_wire::VoiceCall = serde_json::from_value(serde_json::json!({
            "id": 1, "node": "trunk:1", "started_at": at, "ended_at": at,
            "duration_ms": 4000, "device_set": 0, "channel": 0, "freq_hz": 467_068_750.0,
            "mode": "dmr", "encrypted": false, "emergency": false,
        }))
        .expect("a call");
        bound(1, "trunk:1", record(at, 0, DecoderEvent::of(&voice)))
    };
    store
        .insert_decoder_events(&[call("2026-08-09T12:00:00Z"), call("2026-08-09T12:00:10Z")])
        .expect("insert");

    let (entries, total) = query(&store, &DecoderLogQuery::default());
    assert_eq!(total, 2);
    assert_eq!(entries[0].repeats, 1);
}

#[test]
fn a_line_that_comes_back_between_others_folds_into_its_own_row() {
    let store = Store::open(None).expect("open");
    let beacon = |at: &str| bound(1, "trunk:1", record(at, 0, adsb("3C6444", "DLH123")));
    let other = |at: &str| bound(1, "trunk:1", record(at, 0, adsb("4CA2D4", "RYR9AB")));
    store
        .insert_decoder_events(&[
            beacon("2026-08-09T12:00:00Z"),
            other("2026-08-09T12:00:01Z"),
            beacon("2026-08-09T12:00:02Z"),
        ])
        .expect("insert");

    let (entries, total) = query(&store, &DecoderLogQuery::default());
    assert_eq!(total, 2);
    assert_eq!(entries[0].summary, "3C6444 · DLH123");
    assert_eq!(entries[0].repeats, 2);
}

#[test]
fn a_line_repeated_after_the_window_starts_a_row() {
    let store = Store::open(None).expect("open");
    let beacon = |at: &str| bound(1, "trunk:1", record(at, 0, adsb("3C6444", "DLH123")));
    store
        .insert_decoder_events(&[
            beacon("2026-08-09T12:00:00Z"),
            beacon("2026-08-09T12:10:00Z"),
        ])
        .expect("insert");

    let (entries, total) = query(&store, &DecoderLogQuery::default());
    assert_eq!(total, 2);
    assert_eq!(entries[0].repeats, 1);
}

#[test]
fn the_log_search_finds_what_a_call_said() {
    let store = Store::open(None).expect("open");
    let call: sdrmm_wire::VoiceCall = serde_json::from_value(serde_json::json!({
        "id": 1, "node": "trunk", "started_at": "2026-08-09T12:00:00Z",
        "ended_at": "2026-08-09T12:00:04Z", "duration_ms": 4000, "device_set": 0,
        "channel": 0, "freq_hz": 446_000_000.0, "mode": "dmr", "encrypted": false,
        "emergency": false, "transcript": "Fahrzeug 3 am Einsatzort",
    }))
    .expect("a call");
    store
        .insert_decoder_events(&loose(vec![record(
            "2026-08-09T12:00:04Z",
            0,
            DecoderEvent::of(&call),
        )]))
        .expect("insert");
    let heard = query(
        &store,
        &DecoderLogQuery {
            q: Some("einsatzort".to_owned()),
            ..DecoderLogQuery::default()
        },
    );
    assert_eq!(heard.1, 1);
}

#[test]
fn the_log_search_finds_a_call_by_the_name_of_the_node_that_heard_it() {
    let store = Store::open(None).expect("open");
    let mut snapshot = WorkspaceSnapshot::starter();
    let scope = snapshot
        .graph
        .nodes
        .iter_mut()
        .find(|node| node.id == "scope")
        .expect("the starter has a scope");
    scope.label = Some("PMR 1".to_owned());
    let named = store.create_workspace("named", &snapshot).expect("create");
    store.activate_workspace(named).expect("activate");
    let call: sdrmm_wire::VoiceCall = serde_json::from_value(serde_json::json!({
        "id": 1, "node": "scope", "started_at": "2026-08-09T12:00:00Z",
        "ended_at": "2026-08-09T12:00:04Z", "duration_ms": 4000, "device_set": 0,
        "channel": 0, "freq_hz": 446_006_250.0, "mode": "nfm", "encrypted": false,
        "emergency": false,
    }))
    .expect("a call");
    let heard = |node: &str| {
        bound(
            named,
            node,
            record("2026-08-09T12:00:04Z", 0, DecoderEvent::of(&call)),
        )
    };
    store
        .insert_decoder_events(&[heard("scope"), heard("speaker")])
        .expect("insert");
    let search = |q: &str| {
        query(
            &store,
            &DecoderLogQuery {
                q: Some(q.to_owned()),
                ..DecoderLogQuery::default()
            },
        )
    };
    let (entries, total) = search("pmr 1");
    assert_eq!(total, 1);
    assert_eq!(entries[0].station, None);
    assert_eq!(entries[0].node.as_deref(), Some("scope"));
    assert_eq!(search("pmr 2").1, 0);
}

#[test]
fn decoder_log_filters_compose() {
    let store = Store::open(None).expect("open");
    seed(&store);

    let by_kind = query(
        &store,
        &DecoderLogQuery {
            kind: Some("aprs".to_string()),
            ..DecoderLogQuery::default()
        },
    );
    assert_eq!(by_kind.1, 1);
    assert_eq!(by_kind.0[0].station.as_deref(), Some("DL1ABC-9"));

    let by_set = query(
        &store,
        &DecoderLogQuery {
            device_set: Some(1),
            ..DecoderLogQuery::default()
        },
    );
    assert_eq!(by_set.1, 1);
    assert_eq!(by_set.0[0].kind, "aprs");

    let since = query(
        &store,
        &DecoderLogQuery {
            since: Some("2026-08-09T12:00:01Z".to_string()),
            ..DecoderLogQuery::default()
        },
    );
    assert_eq!(since.1, 2);

    let until = query(
        &store,
        &DecoderLogQuery {
            until: Some("2026-08-09T12:00:00Z".to_string()),
            ..DecoderLogQuery::default()
        },
    );
    assert_eq!(until.1, 1);
    assert_eq!(until.0[0].station.as_deref(), Some("3C6444"));

    let offset = query(
        &store,
        &DecoderLogQuery {
            since: Some("2026-08-09T14:00:01+02:00".to_string()),
            ..DecoderLogQuery::default()
        },
    );
    assert_eq!(offset.1, 2);

    let by_station = query(
        &store,
        &DecoderLogQuery {
            q: Some("dl1abc".to_string()),
            ..DecoderLogQuery::default()
        },
    );
    assert_eq!(by_station.1, 1);
    let by_summary = query(
        &store,
        &DecoderLogQuery {
            q: Some("ryr9".to_string()),
            ..DecoderLogQuery::default()
        },
    );
    assert_eq!(by_summary.1, 1);

    let literal = query(
        &store,
        &DecoderLogQuery {
            q: Some("%".to_string()),
            ..DecoderLogQuery::default()
        },
    );
    assert_eq!(literal.1, 0);

    let combined = query(
        &store,
        &DecoderLogQuery {
            kind: Some("adsb".to_string()),
            device_set: Some(0),
            since: Some("2026-08-09T12:00:01Z".to_string()),
            q: Some("ryr".to_string()),
            ..DecoderLogQuery::default()
        },
    );
    assert_eq!(combined.1, 1);
    assert_eq!(combined.0[0].station.as_deref(), Some("4CA2D4"));

    let contradictory = query(
        &store,
        &DecoderLogQuery {
            kind: Some("adsb".to_string()),
            device_set: Some(1),
            ..DecoderLogQuery::default()
        },
    );
    assert_eq!(contradictory.1, 0);
    assert!(contradictory.0.is_empty());
}

#[test]
fn a_kind_list_narrows_the_log_to_those_kinds() {
    let store = Store::open(None).expect("open");
    seed(&store);

    let none = query(
        &store,
        &DecoderLogQuery {
            kinds: Some(String::new()),
            ..DecoderLogQuery::default()
        },
    );
    assert_eq!(none.1, 3, "an empty list places no restriction");

    let one = query(
        &store,
        &DecoderLogQuery {
            kinds: Some("aprs".to_string()),
            ..DecoderLogQuery::default()
        },
    );
    assert_eq!(one.1, 1);
    assert_eq!(one.0[0].kind, "aprs");

    let both = query(
        &store,
        &DecoderLogQuery {
            kinds: Some("aprs,adsb".to_string()),
            ..DecoderLogQuery::default()
        },
    );
    assert_eq!(both.1, 3);

    let absent = query(
        &store,
        &DecoderLogQuery {
            kinds: Some("call".to_string()),
            ..DecoderLogQuery::default()
        },
    );
    assert_eq!(absent.1, 0, "nothing stored is a call");
}

#[test]
fn decoder_log_sources_filter_names_channels_not_device_sets() {
    let store = Store::open(None).expect("open");
    let now = now_rfc3339();
    let on = |device_set: u32, channel: u32, icao: &str| DecodedRecord {
        origin: None,
        sinks: Vec::new(),
        callsign: None,
        channel,
        ..record(&now, device_set, adsb(icao, "FLIGHT"))
    };
    store
        .insert_decoder_events(&loose(vec![
            on(0, 1, "AAAAAA"),
            on(0, 2, "BBBBBB"),
            on(1, 1, "CCCCCC"),
        ]))
        .expect("insert");
    let stations = |sources: &str| {
        query(
            &store,
            &DecoderLogQuery {
                sources: Some(sources.to_owned()),
                ..DecoderLogQuery::default()
            },
        )
        .0
        .into_iter()
        .filter_map(|entry| entry.station)
        .collect::<Vec<_>>()
    };
    assert_eq!(stations("0:1"), ["AAAAAA"]);
    assert_eq!(stations("1:1"), ["CCCCCC"]);
    assert_eq!(stations("0:2,1:1"), ["CCCCCC", "BBBBBB"]);

    assert!(stations("").is_empty());
    let empty = DecoderLogQuery {
        sources: Some(String::new()),
        ..DecoderLogQuery::default()
    };
    assert_eq!(store.delete_decoder_log(&empty).expect("clear"), 0);
    assert_eq!(query(&store, &DecoderLogQuery::default()).1, 3);

    let malformed = DecoderLogQuery {
        sources: Some("0:1,nonsense".to_owned()),
        ..DecoderLogQuery::default()
    };
    assert!(matches!(
        store.query_decoder_log(&malformed),
        Err(StoreError::Sources(_))
    ));
    assert!(matches!(
        store.delete_decoder_log(&malformed),
        Err(StoreError::Sources(_))
    ));
}

#[test]
fn a_trimmed_fraction_never_outsorts_a_later_timestamp() {
    let trimmed = jiff::Timestamp::from_nanosecond(1_000_000_000_981_200_000).expect("ts");
    let later = jiff::Timestamp::from_nanosecond(1_000_000_000_981_250_000).expect("ts");
    assert!(trimmed < later);
    assert!(rfc3339(trimmed) < rfc3339(later));
    assert_eq!(
        normalize_timestamp(&rfc3339(trimmed)).expect("normalize"),
        rfc3339(trimmed),
        "a stored timestamp and the run start it is compared against must agree"
    );
    assert_eq!(now_rfc3339().len(), rfc3339(trimmed).len());
}

#[test]
fn decoder_log_scope_prefers_the_node_over_the_reused_channel_id() {
    let store = Store::open(None).expect("open");
    let workspace = active(&store);
    let now = now_rfc3339();
    let on = |channel: u32, icao: &str| DecodedRecord {
        origin: None,
        sinks: Vec::new(),
        callsign: None,
        channel,
        ..record(&now, 0, adsb(icao, "FLIGHT"))
    };
    store
        .insert_decoder_events(&[bound(workspace, "channel:old", on(1, "AAAAAA"))])
        .expect("insert");
    store
        .insert_decoder_events(&[bound(workspace, "channel:new", on(1, "BBBBBB"))])
        .expect("insert");
    store
        .insert_decoder_events(&loose(vec![on(1, "LEGACY")]))
        .expect("insert");

    let stations = |nodes: &str, sources: &str| {
        query(
            &store,
            &DecoderLogQuery {
                nodes: Some(nodes.to_owned()),
                sources: Some(sources.to_owned()),
                ..DecoderLogQuery::default()
            },
        )
        .0
        .into_iter()
        .filter_map(|entry| entry.station)
        .collect::<Vec<_>>()
    };

    assert_eq!(stations("channel:new", "0:1"), ["LEGACY", "BBBBBB"]);
    assert_eq!(stations("channel:old", "0:1"), ["LEGACY", "AAAAAA"]);
    assert_eq!(stations("channel:new", ""), ["BBBBBB"]);
    assert_eq!(stations("", "0:1"), ["LEGACY"]);
    assert!(stations("", "").is_empty());

    let entries = query(&store, &DecoderLogQuery::default()).0;
    assert_eq!(entries[0].node, None, "the legacy row carries no node");
    assert_eq!(entries[2].node.as_deref(), Some("channel:old"));
}

#[test]
fn decoder_log_scope_fallback_stops_at_the_start_of_this_run() {
    let store = Store::open(None).expect("open");
    let on = |at: &str, icao: &str| DecodedRecord {
        origin: None,
        sinks: Vec::new(),
        callsign: None,
        channel: 1,
        ..record(at, 0, adsb(icao, "FLIGHT"))
    };
    store
        .insert_decoder_events(&loose(vec![
            on("2026-08-09T12:00:00Z", "LASTRUN"),
            on(&now_rfc3339(), "THISRUN"),
        ]))
        .expect("insert");

    let scoped = query(
        &store,
        &DecoderLogQuery {
            sources: Some("0:1".to_owned()),
            ..DecoderLogQuery::default()
        },
    );
    assert_eq!(
        scoped
            .0
            .into_iter()
            .filter_map(|entry| entry.station)
            .collect::<Vec<_>>(),
        ["THISRUN"]
    );
    assert_eq!(query(&store, &DecoderLogQuery::default()).1, 2);
}

#[test]
fn decoder_log_scope_does_not_cross_workspaces_sharing_a_node_id() {
    let store = Store::open(None).expect("open");
    let first = active(&store);
    let second = store
        .create_workspace("second", &WorkspaceSnapshot::starter())
        .expect("create");
    let now = now_rfc3339();
    let on = |icao: &str| DecodedRecord {
        origin: None,
        sinks: Vec::new(),
        callsign: None,
        channel: 1,
        ..record(&now, 0, adsb(icao, "FLIGHT"))
    };
    store
        .insert_decoder_events(&[bound(first, "ch0", on("FIRSTWS"))])
        .expect("insert");
    store
        .insert_decoder_events(&[bound(second, "ch0", on("SECONDWS"))])
        .expect("insert");

    let stations = || {
        query(
            &store,
            &DecoderLogQuery {
                nodes: Some("ch0".to_owned()),
                ..DecoderLogQuery::default()
            },
        )
        .0
        .into_iter()
        .filter_map(|entry| entry.station)
        .collect::<Vec<_>>()
    };
    assert_eq!(stations(), ["FIRSTWS"]);
    store.activate_workspace(second).expect("activate");
    assert_eq!(stations(), ["SECONDWS"]);
}

#[test]
fn decoder_log_limit_bounds_the_page_but_not_the_total() {
    let store = Store::open(None).expect("open");
    seed(&store);

    let (entries, total) = query(
        &store,
        &DecoderLogQuery {
            limit: Some(1),
            ..DecoderLogQuery::default()
        },
    );
    assert_eq!(entries.len(), 1);
    assert_eq!(total, 3);
    assert_eq!(entries[0].station.as_deref(), Some("4CA2D4"));

    let (entries, _) = query(
        &store,
        &DecoderLogQuery {
            limit: Some(u32::MAX),
            ..DecoderLogQuery::default()
        },
    );
    assert_eq!(entries.len(), 3);
}

#[test]
fn decoder_log_serves_the_largest_page_the_panel_offers() {
    const PANEL_MAX: u32 = 2_000;
    let store = Store::open(None).expect("open");
    let records: Vec<DecodedRecord> = (0..=PANEL_MAX)
        .map(|i| {
            record(
                "2026-08-09T12:00:00Z",
                0,
                adsb("3C6444", &format!("DLH{i:04}")),
            )
        })
        .collect();
    store
        .insert_decoder_events(&loose(records))
        .expect("insert");

    let (entries, total) = query(
        &store,
        &DecoderLogQuery {
            limit: Some(PANEL_MAX),
            ..DecoderLogQuery::default()
        },
    );
    assert_eq!(entries.len(), PANEL_MAX as usize);
    assert_eq!(total, u64::from(PANEL_MAX) + 1);
}

#[test]
fn decoder_log_export_ignores_limit_and_caps() {
    let store = Store::open(None).expect("open");
    seed(&store);
    let exported = store
        .export_decoder_log(&DecoderLogQuery {
            limit: Some(1),
            ..DecoderLogQuery::default()
        })
        .expect("export");
    assert_eq!(exported.len(), 3);
    const { assert!(DECODER_LOG_EXPORT_MAX > DECODER_LOG_LIMIT_MAX) };
}

#[test]
fn decoder_log_delete_applies_the_filter() {
    let store = Store::open(None).expect("open");
    seed(&store);

    let deleted = store
        .delete_decoder_log(&DecoderLogQuery {
            kind: Some("adsb".to_string()),
            ..DecoderLogQuery::default()
        })
        .expect("delete");
    assert_eq!(deleted, 2);
    let (entries, total) = query(&store, &DecoderLogQuery::default());
    assert_eq!(total, 1);
    assert_eq!(entries[0].kind, "aprs");

    assert_eq!(
        store
            .delete_decoder_log(&DecoderLogQuery::default())
            .expect("clear"),
        1
    );
    assert_eq!(query(&store, &DecoderLogQuery::default()).1, 0);
}

#[test]
fn decoder_log_prune_keeps_the_newest_rows() {
    let store = Store::open(None).expect("open");
    let records: Vec<DecodedRecord> = (0..10)
        .map(|i| {
            record(
                &format!("2026-08-09T12:00:{i:02}Z"),
                0,
                adsb(&format!("00000{i}"), "X"),
            )
        })
        .collect();
    assert_eq!(
        store
            .insert_decoder_events(&loose(records))
            .expect("insert"),
        10
    );

    assert_eq!(store.prune_decoder_log(10).expect("prune"), 0);
    assert_eq!(store.prune_decoder_log(4).expect("prune"), 6);
    let (entries, total) = query(&store, &DecoderLogQuery::default());
    assert_eq!(total, 4);
    assert_eq!(entries[0].station.as_deref(), Some("000009"));
    assert_eq!(entries[3].station.as_deref(), Some("000006"));

    assert_eq!(store.prune_decoder_log(0).expect("prune"), 4);
    assert_eq!(query(&store, &DecoderLogQuery::default()).1, 0);
}

#[test]
fn a_contact_outlives_every_prune_and_goes_with_a_clear() {
    let store = Store::open(None).expect("open");
    let contact = sdrmm_wire::RadioContact {
        callsign: "W9XYZ".to_owned(),
        ..Default::default()
    };
    store
        .insert_decoder_events(&loose(vec![
            record("2026-08-09T12:00:00Z", 0, DecoderEvent::of(&contact)),
            record("2026-08-09T12:00:01Z", 0, adsb("3C6444", "DLH123")),
        ]))
        .expect("insert");
    let cutoff = "2026-08-10T12:00:00Z";
    assert_eq!(store.prune_decoder_log_before(cutoff).expect("prune"), 1);
    assert_eq!(store.prune_decoder_log(0).expect("prune"), 0);
    let (entries, total) = query(&store, &DecoderLogQuery::default());
    assert_eq!(total, 1);
    assert_eq!(entries[0].station.as_deref(), Some("W9XYZ"));
    let cleared = store.delete_decoder_log(&DecoderLogQuery::default());
    assert_eq!(cleared.expect("clear"), 1);
}

#[test]
fn a_prune_counts_the_ids_a_clear_left_empty() {
    let store = Store::open(None).expect("open");
    store
        .insert_decoder_events(&loose(
            (0..10)
                .map(|i| {
                    let event = if (4..8).contains(&i) {
                        aprs(&format!("DL{i}ABC-9"), &format!("DL{i}ABC-9>APRS:hi"))
                    } else {
                        adsb(&format!("00000{i}"), "X")
                    };
                    record(&format!("2026-08-09T12:00:{i:02}Z"), 0, event)
                })
                .collect(),
        ))
        .expect("insert");
    let aprs_only = DecoderLogQuery {
        kind: Some("aprs".to_owned()),
        ..DecoderLogQuery::default()
    };
    assert_eq!(store.delete_decoder_log(&aprs_only).expect("clear"), 4);

    assert_eq!(store.prune_decoder_log(5).expect("prune"), 4);
    let (entries, _) = query(&store, &DecoderLogQuery::default());
    let left: Vec<_> = entries.iter().map(|e| e.station.as_deref()).collect();
    assert_eq!(left, [Some("000009"), Some("000008")]);
}

#[test]
fn log_writes_give_the_full_commit_back() {
    let store = Store::open(None).expect("open");
    let level = || -> i64 {
        store
            .hold()
            .query_row("PRAGMA synchronous", [], |row| row.get(0))
            .expect("pragma")
    };
    assert_eq!(level(), 2);
    seed(&store);
    let refused = record("not a time", 0, adsb("4CA2D4", "RYR9AB"));
    assert!(store.insert_decoder_events(&loose(vec![refused])).is_err());
    store.prune_decoder_log(1).expect("prune");
    assert_eq!(level(), 2);
}

#[test]
fn decoder_log_rejects_a_malformed_time_bound() {
    let store = Store::open(None).expect("open");
    seed(&store);
    for filter in [
        DecoderLogQuery {
            since: Some("yesterday".to_string()),
            ..DecoderLogQuery::default()
        },
        DecoderLogQuery {
            until: Some("2026-13-40".to_string()),
            ..DecoderLogQuery::default()
        },
    ] {
        assert!(matches!(
            store.query_decoder_log(&filter),
            Err(StoreError::Timestamp(_))
        ));
        assert!(matches!(
            store.delete_decoder_log(&filter),
            Err(StoreError::Timestamp(_))
        ));
    }
}

#[test]
fn decoder_log_surfaces_an_unparseable_event_blob() {
    let store = Store::open(None).expect("open");
    seed(&store);
    store
        .lock()
        .execute("UPDATE decoder_log SET event = '{\"data\":1}'", [])
        .expect("corrupt");
    assert!(matches!(
        store.query_decoder_log(&DecoderLogQuery::default()),
        Err(StoreError::Corrupt(_))
    ));
}

#[test]
fn decoder_log_preserves_monitor_origin_in_queries_and_exports() {
    let store = Store::open(None).unwrap();
    let mut record = record("2026-08-09T12:00:00Z", 0, adsb("3C6444", "DLH123"));
    record.origin = Some(sdrmm_wire::EventOrigin {
        node: "monitor".to_owned(),
        transmission: 123,
    });
    store
        .insert_decoder_events(&[bound(active(&store), "monitor", record.clone())])
        .unwrap();
    let (entries, _) = query(&store, &DecoderLogQuery::default());
    assert_eq!(entries[0].origin, record.origin);
    let exported = store
        .export_decoder_log(&DecoderLogQuery::default())
        .unwrap();
    assert_eq!(exported[0].origin, record.origin);
    let json = serde_json::to_value(&exported[0]).unwrap();
    assert_eq!(json["origin"]["transmission"], 123);
}

#[test]
fn a_stored_retired_decoder_event_leaves_the_log() {
    let file = tempfile::NamedTempFile::new().expect("temp db");
    {
        let store = Store::open(Some(file.path())).expect("open");
        seed(&store);
        let conn = store.lock();
        conn.execute(
            "INSERT INTO decoder_log (at, device_set, channel, kind, freq_hz, summary, event) \
             VALUES ('2026-08-09T12:00:03Z', 0, 0, 'subghz', 433920000.0, '24 bit', \
             '{\"kind\":\"subghz\",\"data\":{\"bits\":24}}')",
            [],
        )
        .expect("an old row");
        let retiring = MIGRATIONS
            .iter()
            .position(|migration| migration.contains("kind = 'subghz'"))
            .expect("the retiring migration");
        conn.pragma_update(None, "user_version", retiring as i64)
            .expect("rewind");
        conn.execute_batch(
            "DROP TABLE saved_radios; DROP TABLE radio_calibrations; DROP TABLE remote_access; \
             DROP TABLE workspace_notices; DROP TABLE phones; DROP TABLE phone_offers; \
             DROP TABLE server_meta; DROP TABLE array_calibrations; \
             ALTER TABLE recordings DROP COLUMN lanes; \
             ALTER TABLE workspace_history DROP COLUMN revision; \
             ALTER TABLE workspace_history DROP COLUMN author; \
             ALTER TABLE workspace_history DROP COLUMN kind; \
             ALTER TABLE workspace_history DROP COLUMN undone_by; \
             ALTER TABLE workspaces ADD COLUMN history_at INTEGER NOT NULL DEFAULT 0; \
             DROP TABLE nanovna_measurements; DROP TABLE nanovna_antennas; DROP TABLE secrets; \
             DROP TABLE accounts; DROP TABLE sessions; \
             DROP TRIGGER workspaces_unmark; ALTER TABLE workspaces DROP COLUMN upgraded; \
             DROP TRIGGER workspace_history_unmark; DROP TRIGGER workspace_state_unmark; \
             ALTER TABLE workspace_history DROP COLUMN upgraded; \
             ALTER TABLE workspace_state DROP COLUMN upgraded; \
             DROP TABLE atlas_books; DROP TABLE cps_group_radios; DROP TABLE cps_groups; \
             ALTER TABLE cps_devices DROP COLUMN written; \
             ALTER TABLE cps_devices DROP COLUMN written_at; \
             DROP TABLE sky_readings; DROP INDEX decoder_log_node; \
             ALTER TABLE decoder_log DROP COLUMN repeats;",
        )
        .expect("drop the later tables");
    }

    let store = Store::open(Some(file.path())).expect("reopen");
    let (entries, total) = query(&store, &DecoderLogQuery::default());
    assert_eq!(total, 3);
    assert!(entries.iter().all(|entry| entry.kind != "subghz"));
}

#[test]
fn a_stored_broadcast_status_leaves_the_log() {
    let file = tempfile::NamedTempFile::new().expect("temp db");
    {
        let store = Store::open(Some(file.path())).expect("open");
        seed(&store);
        let conn = store.lock();
        conn.execute(
            "INSERT INTO decoder_log (at, device_set, channel, kind, freq_hz, summary, event) \
             VALUES ('2026-08-09T12:00:03Z', 0, 0, 'broadcast', 100000000.0, 'DVB-T', \
             '{\"kind\":\"broadcast\",\"data\":{\"system\":\"dvb_t\"}}')",
            [],
        )
        .expect("an old row");
        let retiring = MIGRATIONS
            .iter()
            .position(|migration| migration.contains("kind = 'broadcast'"))
            .expect("the retiring migration");
        conn.pragma_update(None, "user_version", retiring as i64)
            .expect("rewind");
        conn.execute_batch(
            "ALTER TABLE workspace_history DROP COLUMN revision; \
             ALTER TABLE workspace_history DROP COLUMN author; \
             ALTER TABLE workspace_history DROP COLUMN kind; \
             ALTER TABLE workspace_history DROP COLUMN undone_by; \
             ALTER TABLE workspaces ADD COLUMN history_at INTEGER NOT NULL DEFAULT 0; \
             DROP TABLE nanovna_measurements; DROP TABLE nanovna_antennas; DROP TABLE secrets; \
             DROP TABLE accounts; DROP TABLE sessions; \
             DROP TRIGGER workspaces_unmark; ALTER TABLE workspaces DROP COLUMN upgraded; \
             DROP TRIGGER workspace_history_unmark; DROP TRIGGER workspace_state_unmark; \
             ALTER TABLE workspace_history DROP COLUMN upgraded; \
             ALTER TABLE workspace_state DROP COLUMN upgraded; \
             DROP TABLE atlas_books; DROP TABLE cps_group_radios; DROP TABLE cps_groups; \
             ALTER TABLE cps_devices DROP COLUMN written; \
             ALTER TABLE cps_devices DROP COLUMN written_at; \
             DROP TABLE sky_readings; DROP INDEX decoder_log_node; \
             ALTER TABLE decoder_log DROP COLUMN repeats;",
        )
        .expect("undo the later migrations");
    }

    let store = Store::open(Some(file.path())).expect("reopen");
    let (entries, total) = query(&store, &DecoderLogQuery::default());
    assert_eq!(total, 3);
    assert!(entries.iter().all(|entry| entry.kind != "broadcast"));
}

#[test]
fn an_old_radar_detection_leaves_the_log() {
    let store = Store::open(None).expect("open");
    seed(&store);
    {
        let conn = store.lock();
        conn.execute(
            "INSERT INTO decoder_log (at, device_set, channel, kind, freq_hz, summary, event) \
             VALUES ('2026-08-09T12:00:03Z', 0, 0, 'radar', 98000000.0, 'range bin 4', \
             '{\"kind\":\"radar\",\"data\":{\"range_bin\":4,\"range_km\":1.2,\
             \"doppler_hz\":10.0,\"snr_db\":12.0}}')",
            [],
        )
        .expect("an old row");
        let retiring = MIGRATIONS
            .iter()
            .find(|migration| migration.contains("kind = 'radar'"))
            .expect("the retiring migration");
        conn.execute_batch(retiring).expect("retire");
    }
    let (entries, total) = query(&store, &DecoderLogQuery::default());
    assert_eq!(total, 3);
    assert!(entries.iter().all(|entry| entry.kind != "radar"));
}
