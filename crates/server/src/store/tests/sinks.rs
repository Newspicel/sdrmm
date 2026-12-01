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
