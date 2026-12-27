use super::*;

fn reaching(workspace: i64, sinks: &[&str], record: DecodedRecord) -> Routed {
    Routed {
        record: DecodedRecord {
            origin: None,
            sinks: sinks.iter().map(|sink| (*sink).to_owned()).collect(),
            callsign: None,
            ..record
        },
        source: Some("decoder".to_owned()),
        workspace: Some(workspace),
        history: true,
    }
}

#[test]
fn a_sink_query_returns_what_reached_that_node_newest_first() {
    let store = Store::open(None).expect("open");
    let workspace = active(&store);
    store
        .insert_decoder_events(&[
            reaching(
                workspace,
                &["log", "export"],
                record("2026-08-09T12:00:00Z", 0, adsb("3C6444", "DLH123")),
            ),
            reaching(
                workspace,
                &["export"],
                record("2026-08-09T12:00:01Z", 0, adsb("4CA2D4", "RYR9AB")),
            ),
            reaching(
                workspace,
                &["log"],
                record("2026-08-09T12:00:02Z", 0, adsb("AB1234", "BAW890")),
            ),
            reaching(
                workspace,
                &[],
                record("2026-08-09T12:00:03Z", 0, adsb("000000", "DROPPED")),
            ),
        ])
        .expect("insert");

    let at = |sink: &str| DecoderLogQuery {
        sink: Some(sink.to_owned()),
        ..DecoderLogQuery::default()
    };
    let (entries, total) = query(&store, &at("log"));
    assert_eq!(total, 2);
    let stations: Vec<_> = entries.iter().filter_map(|e| e.station.clone()).collect();
    assert_eq!(stations, ["AB1234", "3C6444"]);
    assert_eq!(query(&store, &at("export")).1, 2);
    assert_eq!(query(&store, &at("nowhere")).1, 0);
    assert_eq!(
        query(&store, &DecoderLogQuery::default()).1,
        4,
        "a row that reached nothing is still logged"
    );
}

#[test]
fn a_sink_query_composes_with_the_text_search_and_the_kind_list() {
    let store = Store::open(None).expect("open");
    let workspace = active(&store);
    store
        .insert_decoder_events(&[
            reaching(
                workspace,
                &["log"],
                record("2026-08-09T12:00:00Z", 0, adsb("3C6444", "DLH123")),
            ),
            reaching(
                workspace,
                &["log"],
                record(
                    "2026-08-09T12:00:01Z",
                    1,
                    aprs("DL1ABC-9", "DL1ABC-9>APRS:hi"),
                ),
            ),
        ])
        .expect("insert");

    let found = query(
        &store,
        &DecoderLogQuery {
            sink: Some("log".to_owned()),
            q: Some("dlh".to_owned()),
            ..DecoderLogQuery::default()
        },
    );
    assert_eq!(found.1, 1);
    assert_eq!(found.0[0].station.as_deref(), Some("3C6444"));
    let kinds = query(
        &store,
        &DecoderLogQuery {
            sink: Some("log".to_owned()),
            kinds: Some("aprs".to_owned()),
            ..DecoderLogQuery::default()
        },
    );
    assert_eq!(kinds.1, 1);
    assert_eq!(kinds.0[0].kind, "aprs");
}

#[test]
fn a_sink_query_stays_inside_the_active_workspace() {
    let store = Store::open(None).expect("open");
    let first = active(&store);
    let second = store
        .create_workspace("second", &WorkspaceSnapshot::starter())
        .expect("create");
    store
        .insert_decoder_events(&[
            reaching(
                first,
                &["log"],
                record("2026-08-09T12:00:00Z", 0, adsb("3C6444", "FIRSTWS")),
            ),
            reaching(
                second,
                &["log"],
                record("2026-08-09T12:00:01Z", 0, adsb("4CA2D4", "SECONDWS")),
            ),
        ])
        .expect("insert");
    let at_log = || {
        query(
            &store,
            &DecoderLogQuery {
                sink: Some("log".to_owned()),
                ..DecoderLogQuery::default()
            },
        )
    };

    assert_eq!(at_log().0[0].summary, "3C6444 · FIRSTWS");
    assert_eq!(at_log().1, 1);
    store.activate_workspace(second).expect("activate");
    assert_eq!(at_log().0[0].summary, "4CA2D4 · SECONDWS");
}

#[test]
fn deleting_and_pruning_rows_drops_their_sink_marks_too() {
    let store = Store::open(None).expect("open");
    let workspace = active(&store);
    store
        .insert_decoder_events(&[
            reaching(
                workspace,
                &["log"],
                record("2026-08-09T12:00:00Z", 0, adsb("3C6444", "DLH123")),
            ),
            reaching(
                workspace,
                &["log"],
                record("2026-08-09T12:00:01Z", 0, adsb("4CA2D4", "RYR9AB")),
            ),
        ])
        .expect("insert");
    let marks = || -> i64 {
        store
            .lock()
            .query_row("SELECT COUNT(*) FROM decoder_log_sinks", [], |row| {
                row.get(0)
            })
            .expect("count")
    };
    assert_eq!(marks(), 2);

    let deleted = store
        .delete_decoder_log(&DecoderLogQuery {
            sink: Some("log".to_owned()),
            q: Some("DLH".to_owned()),
            ..DecoderLogQuery::default()
        })
        .expect("delete");
    assert_eq!(deleted, 1);
    assert_eq!(marks(), 1);
    assert_eq!(
        query(&store, &DecoderLogQuery::default()).1,
        1,
        "a row no sink holds any more is gone"
    );

    store.prune_decoder_log(0).expect("prune");
    assert_eq!(marks(), 0);
}

#[test]
fn clearing_one_sink_keeps_the_rows_other_sinks_hold() {
    let store = Store::open(None).expect("open");
    let workspace = active(&store);
    store
        .insert_decoder_events(&[reaching(
            workspace,
            &["log", "export"],
            record("2026-08-09T12:00:00Z", 0, adsb("3C6444", "DLH123")),
        )])
        .expect("insert");
    let at = |sink: &str| {
        query(
            &store,
            &DecoderLogQuery {
                sink: Some(sink.to_owned()),
                ..DecoderLogQuery::default()
            },
        )
        .1
    };

    let removed = store
        .delete_decoder_log(&DecoderLogQuery {
            sink: Some("log".to_owned()),
            q: Some("DLH".to_owned()),
            ..DecoderLogQuery::default()
        })
        .expect("delete");

    assert_eq!(removed, 1);
    assert_eq!(at("log"), 0);
    assert_eq!(at("export"), 1);
}

#[test]
fn an_oversized_sink_id_is_refused() {
    let store = Store::open(None).expect("open");
    let err = store
        .query_decoder_log(&DecoderLogQuery {
            sink: Some("x".repeat(65)),
            ..DecoderLogQuery::default()
        })
        .expect_err("refused");
    assert!(matches!(err, StoreError::Sources(_)), "{err}");
}

fn contact(callsign: &str) -> DecodedRecord {
    let contact = sdrmm_wire::RadioContact {
        callsign: callsign.to_owned(),
        ..Default::default()
    };
    record("2026-08-09T12:00:00Z", 0, DecoderEvent::of(&contact))
}

fn at(sink: &str) -> DecoderLogQuery {
    DecoderLogQuery {
        sink: Some(sink.to_owned()),
        ..DecoderLogQuery::default()
    }
}

/// A workspace whose graph holds the Decoder logs `logs`.
fn logging(store: &Store, logs: &[&str]) -> i64 {
    let mut snapshot = WorkspaceSnapshot::starter();
    let position = snapshot.graph.nodes[0].position;
    snapshot
        .graph
        .nodes
        .extend(logs.iter().map(|id| sdrmm_wire::PatchNode {
            id: (*id).to_owned(),
            body: sdrmm_wire::NodeBody::DecoderLog(Default::default()),
            position,
            size: None,
            label: None,
        }));
    let id = store.create_workspace("logs", &snapshot).expect("create");
    store.activate_workspace(id).expect("activate");
    id
}

#[test]
fn a_cleared_contact_stays_only_where_another_decoder_log_holds_it() {
    let store = Store::open(None).expect("open");
    let workspace = logging(&store, &["contacts", "second"]);
    store
        .insert_decoder_events(&[
            reaching(workspace, &["contacts", "mail"], contact("W9XYZ")),
            reaching(workspace, &["contacts", "second"], contact("G4ABC")),
        ])
        .expect("insert");

    let cleared = store.delete_decoder_log(&at("contacts")).expect("clear");
    assert_eq!(cleared, 2);
    let (left, _) = query(&store, &DecoderLogQuery::default());
    let calls: Vec<_> = left.iter().filter_map(|e| e.station.as_deref()).collect();
    assert_eq!(calls, ["G4ABC"]);

    store.delete_decoder_log(&at("second")).expect("clear");
    assert_eq!(query(&store, &DecoderLogQuery::default()).1, 0);
}

#[test]
fn a_new_workspace_never_shows_a_deleted_ones_contacts() {
    let store = Store::open(None).expect("open");
    let kept = active(&store);
    let first = logging(&store, &["contacts"]);
    store
        .insert_decoder_events(&[
            reaching(first, &["contacts"], contact("W9XYZ")),
            reaching(kept, &["contacts"], contact("G4ABC")),
        ])
        .expect("insert");
    assert_eq!(query(&store, &at("contacts")).1, 1);
    store.delete_workspace(first).expect("delete");
    assert_eq!(logging(&store, &["contacts"]), first, "the id is reused");
    assert_eq!(query(&store, &at("contacts")).1, 0);
    assert_eq!(query(&store, &DecoderLogQuery::default()).1, 1);
}
