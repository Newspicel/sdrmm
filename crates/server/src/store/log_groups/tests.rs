use std::{
    sync::{Arc, mpsc},
    time::Duration,
};

use sdrmm_channels::AdsbMessage;
use sdrmm_wire::{DecodedRecord, DecoderEvent, VoiceCall};

use super::*;
use crate::{events::Routed, supervise};

const PATIENCE: Duration = Duration::from_secs(10);

fn call(freq_hz: f64, duration_ms: u64) -> DecoderEvent {
    DecoderEvent::of(&VoiceCall {
        id: 1,
        node: "nfm".to_owned(),
        started_at: "2026-10-05T10:00:00Z".to_owned(),
        ended_at: "2026-10-05T10:00:05Z".to_owned(),
        duration_ms,
        device_set: 0,
        channel: 0,
        freq_hz,
        mode: "nfm".to_owned(),
        slot: None,
        color_code: None,
        source: None,
        destination: None,
        group_call: None,
        encrypted: false,
        emergency: false,
        audio: None,
        audio_error: None,
        talker_alias: None,
        talkgroup_name: None,
        source_name: None,
        destination_name: None,
        key_id: None,
        transcript: None,
        voice_ms: None,
    })
}

fn adsb(icao: &str) -> DecoderEvent {
    DecoderEvent::of(&AdsbMessage {
        icao: icao.to_owned(),
        df: Some(17),
        raw: "8D3C6444".to_owned(),
        ..AdsbMessage::default()
    })
}

fn heard(at: &str, freq_hz: f64, event: DecoderEvent) -> Routed {
    Routed::unattributed(DecodedRecord {
        origin: None,
        sinks: Vec::new(),
        callsign: None,
        device_set: 0,
        channel: 0,
        at: at.to_owned(),
        freq_hz,
        event,
        view: None,
    })
}

fn scanned() -> Store {
    let store = Store::open(None).expect("open");
    store
        .insert_decoder_events(&[
            heard(
                "2026-10-05T10:00:00Z",
                145_500_000.0,
                call(145_500_000.0, 4_000),
            ),
            heard(
                "2026-10-05T10:00:10Z",
                145_600_000.0,
                call(145_600_000.0, 2_000),
            ),
            heard(
                "2026-10-05T10:00:20Z",
                145_500_020.0,
                call(145_500_020.0, 3_000),
            ),
            heard("2026-10-05T10:00:30Z", 1_090_000_000.0, adsb("3C6444")),
            heard("2026-10-05T10:00:31Z", 1_090_000_000.0, adsb("4CA2D4")),
            heard("2026-10-05T10:00:32Z", 1_090_000_000.0, adsb("3C6444")),
        ])
        .expect("insert");
    store
}

#[test]
fn a_scan_reads_back_one_row_per_frequency_newest_first() {
    let (groups, total) = scanned()
        .group_decoder_log(&DecoderLogQuery::default(), LogGroupKey::Frequency)
        .expect("group");
    assert_eq!(total, 3);
    let rows: Vec<(f64, u64, Option<u64>)> = groups
        .iter()
        .map(|group| (group.latest.freq_hz, group.count, group.airtime_ms))
        .collect();
    assert_eq!(
        rows,
        vec![
            (1_090_000_000.0, 3, None),
            (145_500_020.0, 2, Some(7_000)),
            (145_600_000.0, 1, Some(2_000)),
        ]
    );
    assert_eq!(groups[1].first_at, "2026-10-05T10:00:00.000000000Z");
    assert_eq!(groups[1].last_at, "2026-10-05T10:00:20.000000000Z");
}

#[test]
fn planes_group_by_their_address() {
    let filter = DecoderLogQuery {
        kind: Some("adsb".to_owned()),
        ..DecoderLogQuery::default()
    };
    let (groups, total) = scanned()
        .group_decoder_log(&filter, LogGroupKey::Station)
        .expect("group");
    assert_eq!(total, 2);
    let rows: Vec<(Option<&str>, u64)> = groups
        .iter()
        .map(|group| (group.latest.station.as_deref(), group.count))
        .collect();
    assert_eq!(rows, vec![(Some("3C6444"), 2), (Some("4CA2D4"), 1)]);
}

#[test]
fn calls_naming_no_station_group_by_the_node_that_heard_them() {
    let store = Store::open(None).expect("open");
    let on = |node: &str, at: &str| Routed {
        source: Some(node.to_owned()),
        workspace: None,
        history: true,
        ..heard(at, 446_006_250.0, call(446_006_250.0, 1_000))
    };
    store
        .insert_decoder_events(&[
            on("pmr1", "2026-10-05T10:00:00Z"),
            on("pmr2", "2026-10-05T10:00:01Z"),
            on("pmr1", "2026-10-05T10:00:02Z"),
        ])
        .expect("insert");
    let (groups, total) = store
        .group_decoder_log(&DecoderLogQuery::default(), LogGroupKey::Station)
        .expect("group");
    assert_eq!(total, 2);
    let rows: Vec<(Option<&str>, u64)> = groups
        .iter()
        .map(|group| (group.latest.node.as_deref(), group.count))
        .collect();
    assert_eq!(rows, vec![(Some("pmr1"), 2), (Some("pmr2"), 1)]);
}

#[test]
fn the_limit_bounds_the_rows_but_not_the_total() {
    let filter = DecoderLogQuery {
        limit: Some(1),
        ..DecoderLogQuery::default()
    };
    let (groups, total) = scanned()
        .group_decoder_log(&filter, LogGroupKey::Station)
        .expect("group");
    assert_eq!(groups.len(), 1);
    assert_eq!(total, 3);
}

#[test]
fn no_rows_asked_for_still_tells_the_total() {
    let filter = DecoderLogQuery {
        limit: Some(0),
        ..DecoderLogQuery::default()
    };
    let (groups, total) = scanned()
        .group_decoder_log(&filter, LogGroupKey::Station)
        .expect("group");
    assert!(groups.is_empty());
    assert_eq!(total, 3);
}

#[test]
fn a_long_read_of_the_log_holds_up_nothing_else() {
    let dir = tempfile::tempdir().expect("dir");
    let store = Arc::new(Store::open(Some(&dir.path().join("sdrmm.db"))).expect("open"));
    let reading = store.lock_log();

    let (told, written) = mpsc::channel();
    let writer = store.clone();
    let writing = supervise::thread("writer", move || {
        let row = heard("2026-10-05T10:00:00Z", 446e6, call(446e6, 1_000));
        let _ = told.send(writer.insert_decoder_events(&[row]).map(drop));
    })
    .expect("thread");
    written
        .recv_timeout(PATIENCE)
        .expect("a read of the log held up a write")
        .expect("insert");
    writing.join();

    let (told, grouped) = mpsc::channel();
    let reader = store.clone();
    let grouping = supervise::thread("reader", move || {
        let filter = DecoderLogQuery::default();
        let _ = told.send(reader.group_decoder_log(&filter, LogGroupKey::Station));
    })
    .expect("thread");
    assert!(
        grouped.recv_timeout(Duration::from_millis(100)).is_err(),
        "the groups were not read on the log's own connection"
    );
    drop(reading);
    let (groups, total) = grouped
        .recv_timeout(PATIENCE)
        .expect("the groups came")
        .expect("group");
    assert_eq!((groups.len(), total), (1, 1));
    grouping.join();
}
