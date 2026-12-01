use sdrmm_channels::AdsbMessage;
use sdrmm_channels::AprsPacket;
use sdrmm_channels::NfmParams;
use sdrmm_wire::{
    ChannelParams, ChannelSettings, DecodedRecord, DecoderEvent, DeviceBackend, DeviceSettings,
    PRESET_SNAPSHOT_VERSION, PresetDevice,
};

use super::*;

const ME: Option<&str> = Some("me");

fn snapshot() -> PresetSnapshot {
    PresetSnapshot {
        version: PRESET_SNAPSHOT_VERSION,
        devices: vec![PresetDevice {
            node: "device".to_string(),
            device_id: "virtual:band".to_string(),
            settings: DeviceSettings {
                center_hz: Some(100_000_000.0),
                sample_rate: Some(2_048_000.0),
                ..DeviceSettings::default()
            },
            channels: vec![ChannelSettings {
                frequency_hz: 100_100_000.0,
                squelch: sdrmm_wire::Squelch::Manual { level_db: -60.0 },
                params: ChannelParams::new("nfm", &NfmParams::default()).expect("nfm settings"),
                blanker: Default::default(),
                if_filter: Default::default(),
            }],
        }],
    }
}

#[test]
fn migration_is_idempotent() {
    let conn = Connection::open_in_memory().expect("open");
    migrate(&conn).expect("first migrate");
    migrate(&conn).expect("second migrate");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("version");
    assert_eq!(version, MIGRATIONS.len() as i64);
}

#[test]
fn a_file_database_waits_for_other_writers_and_keeps_a_write_ahead_log() {
    let file = tempfile::NamedTempFile::new().expect("temp db");
    let store = Store::open(Some(file.path())).expect("open");
    let number = |name: &str| -> i64 {
        store
            .hold()
            .query_row(&format!("PRAGMA {name}"), [], |row| row.get(0))
            .expect("pragma")
    };
    let journal: String = store
        .hold()
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .expect("pragma");
    assert_eq!(journal, "wal");
    assert_eq!(
        number("busy_timeout"),
        i64::try_from(BUSY_TIMEOUT.as_millis()).expect("millis")
    );
    assert_eq!(number("foreign_keys"), 1);
    let second = Store::open(Some(file.path())).expect("a second process opens it too");
    second
        .create_preset("from elsewhere", &snapshot())
        .expect("a second connection writes");
}

#[test]
fn a_deleted_operator_leaves_no_radio_pointing_at_them() {
    let store = Store::open(None).expect("in-memory store");
    let user = store
        .create_cps_user(&sdrmm_wire::cps::CpsUserRequest {
            name: "Ada".to_owned(),
            callsign: None,
            dmr_id: None,
            note: None,
        })
        .expect("operator");
    let device = store
        .create_cps_device(&sdrmm_wire::cps::CpsDeviceRequest {
            name: "handheld".to_owned(),
            model_id: "anytone-d890uv".to_owned(),
            port: None,
            serial_number: None,
            firmware: None,
            owner_id: Some(user),
            note: None,
        })
        .expect("radio");
    store.delete_cps_user(user).expect("delete");
    assert_eq!(store.cps_device(device).expect("radio").owner_id, None);
}

fn cps_radio(name: &str, owner_id: Option<i64>) -> sdrmm_wire::cps::CpsDeviceRequest {
    sdrmm_wire::cps::CpsDeviceRequest {
        name: name.to_owned(),
        model_id: "anytone-d890uv".to_owned(),
        port: None,
        serial_number: None,
        firmware: None,
        owner_id,
        note: None,
    }
}

fn cps_codeplug(
    device_id: Option<i64>,
    user_id: Option<i64>,
) -> sdrmm_wire::cps::CpsCodeplugRequest {
    sdrmm_wire::cps::CpsCodeplugRequest {
        name: "club".to_owned(),
        model_id: "anytone-d890uv".to_owned(),
        device_id,
        user_id,
        codeplug: sdrmm_wire::cps::Codeplug::default(),
    }
}

#[test]
fn a_radio_owned_by_nobody_known_is_a_bad_field_not_a_name_clash() {
    let store = Store::open(None).expect("in-memory store");
    assert!(matches!(
        store.create_cps_device(&cps_radio("handheld", Some(404))),
        Err(StoreError::CpsField("owner"))
    ));
    let device = store
        .create_cps_device(&cps_radio("handheld", None))
        .expect("radio");
    assert!(matches!(
        store.update_cps_device(device, &cps_radio("handheld", Some(404))),
        Err(StoreError::CpsField("owner"))
    ));
    assert!(matches!(
        store.create_cps_device(&cps_radio("handheld", None)),
        Err(StoreError::CpsNameTaken)
    ));
}

#[test]
fn a_codeplug_for_an_unknown_radio_or_operator_is_a_bad_field() {
    let store = Store::open(None).expect("in-memory store");
    assert!(matches!(
        store.store_cps_codeplug(&cps_codeplug(Some(404), None), None),
        Err(StoreError::CpsField("radio"))
    ));
    assert!(matches!(
        store.store_cps_codeplug(&cps_codeplug(None, Some(404)), None),
        Err(StoreError::CpsField("operator"))
    ));
    let codeplug = store
        .store_cps_codeplug(&cps_codeplug(None, None), None)
        .expect("codeplug");
    assert!(matches!(
        store.update_cps_codeplug(codeplug, &cps_codeplug(Some(404), None)),
        Err(StoreError::CpsField("radio"))
    ));
}

#[test]
fn server_id_is_stable_across_opens() {
    let file = tempfile::NamedTempFile::new().expect("temp db");
    let first = Store::open(Some(file.path())).expect("first open");
    let id = first.server_id();
    drop(first);
    let again = Store::open(Some(file.path())).expect("second open");
    assert_eq!(again.server_id(), id);
    assert_eq!(id.len(), 32);
    assert!(
        id.chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
    );
    let other = Store::open(None).expect("in memory");
    assert_ne!(other.server_id(), id);
}

#[test]
fn the_kinds_the_snapshot_migrations_retire_are_no_longer_node_kinds() {
    for legacy in [LEGACY_CHAT_OUTPUT, LEGACY_CALL_BUFFER, LEGACY_SIGNAL_FINDER] {
        assert!(NodeKind::parse(legacy).is_none(), "{legacy} is live again");
    }
}

#[test]
fn a_newer_schema_is_refused() {
    let conn = Connection::open_in_memory().expect("open");
    migrate(&conn).expect("migrate");
    let newer = MIGRATIONS.len() + 1;
    conn.execute_batch(&format!("PRAGMA user_version = {newer};"))
        .expect("bump");
    let err = migrate(&conn).expect_err("newer schema");
    assert!(matches!(
        err,
        StoreError::NewerSchema { found, known } if found == newer as i64 && known == MIGRATIONS.len()
    ));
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
            sdrmm_wire::NodeBody::SpectrumMonitor(sdrmm_wire::SpectrumMonitorNode::default())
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
fn preset_crud_roundtrip() {
    let store = Store::open(None).expect("open");
    assert!(store.list_presets().expect("list").is_empty());

    let snap = snapshot();
    let id = store.create_preset("fm broadcast", &snap).expect("create");
    let listed = store.list_presets().expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, id);
    assert_eq!(listed[0].name, "fm broadcast");
    assert_eq!(listed[0].devices, 1);
    assert!(
        listed[0].created_at.ends_with('Z'),
        "{}",
        listed[0].created_at
    );
    listed[0]
        .created_at
        .parse::<jiff::Timestamp>()
        .expect("rfc3339 timestamp");

    assert_eq!(store.preset_snapshot(id).expect("snapshot"), snap);

    store.delete_preset(id).expect("delete");
    assert!(store.list_presets().expect("list").is_empty());
    assert!(matches!(
        store.delete_preset(id),
        Err(StoreError::PresetNotFound(_))
    ));
    assert!(matches!(
        store.preset_snapshot(id),
        Err(StoreError::PresetNotFound(_))
    ));
}

#[test]
fn bookmark_crud_roundtrip() {
    let store = Store::open(None).expect("open");
    assert!(store.list_bookmarks().expect("list").is_empty());

    let id = store
        .create_bookmark(&CreateBookmarkRequest {
            label: "tower".to_string(),
            freq_hz: 118_700_000.0,
            mode: Some("am".to_string()),
            group: Some("airband".to_string()),
        })
        .expect("create");
    let bare_id = store
        .create_bookmark(&CreateBookmarkRequest {
            label: "repeater".to_string(),
            freq_hz: 439_000_000.0,
            mode: None,
            group: None,
        })
        .expect("create");

    let listed = store.list_bookmarks().expect("list");
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].id, id);
    assert_eq!(listed[0].label, "tower");
    assert_eq!(listed[0].freq_hz, 118_700_000.0);
    assert_eq!(listed[0].mode.as_deref(), Some("am"));
    assert_eq!(listed[0].group.as_deref(), Some("airband"));
    assert_eq!(listed[1].mode, None);
    assert_eq!(listed[1].group, None);

    store.delete_bookmark(id).expect("delete");
    assert_eq!(store.list_bookmarks().expect("list").len(), 1);
    assert!(matches!(
        store.delete_bookmark(id),
        Err(StoreError::BookmarkNotFound(_))
    ));
    store.delete_bookmark(bare_id).expect("delete");
}

#[test]
fn saving_a_radio_twice_relabels_it() {
    let store = Store::open(None).expect("open");
    let save = |device_id: &str, label: &str| {
        store
            .save_radio(&SaveRadioRequest {
                device_id: device_id.to_string(),
                label: label.to_string(),
            })
            .expect("save")
    };
    let kiwi = save("kiwisdr:kiwi.example.org:8073", "Kiwi");
    let spy = save("spyserver:spy.local:5555", "attic");
    assert_eq!(save("kiwisdr:kiwi.example.org:8073", "Twente"), kiwi);

    let listed = store.list_saved_radios().expect("list");
    assert_eq!(
        listed,
        vec![
            SavedRadio {
                id: spy,
                device_id: "spyserver:spy.local:5555".to_string(),
                label: "attic".to_string(),
            },
            SavedRadio {
                id: kiwi,
                device_id: "kiwisdr:kiwi.example.org:8073".to_string(),
                label: "Twente".to_string(),
            },
        ]
    );

    store.delete_saved_radio(kiwi).expect("delete");
    assert!(matches!(
        store.delete_saved_radio(kiwi),
        Err(StoreError::SavedRadioNotFound(_))
    ));
    assert_eq!(store.list_saved_radios().expect("list").len(), 1);
}

#[test]
fn a_radio_calibration_is_kept_per_radio() {
    let store = Store::open(None).expect("open");
    assert_eq!(
        store.radio_calibration("rtlsdr:1").expect("read"),
        DeviceSettings::default()
    );
    let calibration = DeviceSettings {
        ppm: Some(-3.0),
        offset_hz: Some(-125e6),
        ..DeviceSettings::default()
    };
    store
        .put_radio_calibration("rtlsdr:1", &calibration)
        .expect("put");
    store
        .put_radio_calibration(
            "rtlsdr:2",
            &DeviceSettings {
                ppm: Some(7.0),
                ..DeviceSettings::default()
            },
        )
        .expect("put");
    assert_eq!(
        store.radio_calibration("rtlsdr:1").expect("read"),
        calibration
    );
    store
        .put_radio_calibration(
            "rtlsdr:1",
            &DeviceSettings {
                ppm: Some(2.0),
                ..DeviceSettings::default()
            },
        )
        .expect("put");
    assert_eq!(
        store.radio_calibration("rtlsdr:1").expect("read").offset_hz,
        None
    );
}

fn recording_row(stem: &str, samples: u64) -> RecordingRow {
    RecordingRow {
        stem: stem.to_string(),
        name: None,
        created_at: "2026-08-09T12:00:00Z".to_string(),
        device_label: "Test band (virtual)".to_string(),
        center_hz: 100_000_000.0,
        sample_rate: 2_048_000.0,
        samples,
        bytes: samples * 8,
        tags: Vec::new(),
        note: None,
        lanes: 1,
    }
}

#[test]
fn a_collection_row_keeps_its_lane_count() {
    let store = Store::open(None).expect("open");
    store
        .upsert_recording(&recording_row("single", 8))
        .expect("upsert");
    store
        .upsert_recording(&RecordingRow {
            lanes: 5,
            ..recording_row("take", 8)
        })
        .expect("upsert");
    let lanes: Vec<(String, u32)> = store
        .list_recordings()
        .expect("list")
        .into_iter()
        .map(|recording| (recording.file, recording.lanes))
        .collect();
    assert_eq!(lanes, [("single".to_owned(), 1), ("take".to_owned(), 5)]);
}

#[test]
fn recording_index_upsert_list_prune_roundtrip() {
    let store = Store::open(None).expect("open");
    assert!(store.list_recordings().expect("list").is_empty());

    store
        .upsert_recording(&recording_row("rec_1_a", 2_048_000))
        .expect("upsert");
    store
        .upsert_recording(&recording_row("rec_1_b", 1_024_000))
        .expect("upsert");
    let listed = store.list_recordings().expect("list");
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].file, "rec_1_a");
    assert_eq!(listed[0].device_id, "recording:rec_1_a");
    assert_eq!(listed[0].duration_s, 1.0);
    assert_eq!(listed[0].bytes, 2_048_000 * 8);
    let id = listed[0].id;
    assert_eq!(store.recording_stem(id).expect("stem"), "rec_1_a");

    store
        .upsert_recording(&recording_row("rec_1_a", 4_096_000))
        .expect("upsert");
    let listed = store.list_recordings().expect("list");
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].id, id);
    assert_eq!(listed[0].samples, 4_096_000);

    store
        .prune_recordings(&["rec_1_a".to_string()])
        .expect("prune");
    let listed = store.list_recordings().expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].file, "rec_1_a");

    store.delete_recording(id).expect("delete");
    assert!(matches!(
        store.delete_recording(id),
        Err(StoreError::RecordingNotFound(_))
    ));
    assert!(matches!(
        store.recording_stem(id),
        Err(StoreError::RecordingNotFound(_))
    ));

    store
        .upsert_recording(&recording_row("rec_1_c", 1))
        .expect("upsert");
    store.prune_recordings(&[]).expect("prune all");
    assert!(store.list_recordings().expect("list").is_empty());
}

#[test]
fn an_upserted_recording_carries_the_annotation_disk_last_reported() {
    let store = Store::open(None).expect("open");
    let annotated = RecordingRow {
        name: Some("Tower watch".to_string()),
        tags: vec!["airband".to_string(), "tower".to_string()],
        note: Some("EDDF ground".to_string()),
        ..recording_row("rec_1_a", 48_000)
    };
    store.upsert_recording(&annotated).expect("upsert");
    let listed = store.list_recordings().expect("list");
    assert_eq!(listed[0].tags, ["airband", "tower"]);
    assert_eq!(listed[0].note.as_deref(), Some("EDDF ground"));
    assert_eq!(listed[0].name.as_deref(), Some("Tower watch"));

    store
        .upsert_recording(&recording_row("rec_1_a", 48_000))
        .expect("upsert");
    let listed = store.list_recordings().expect("list");
    assert!(listed[0].tags.is_empty());
    assert_eq!(listed[0].note, None);
    assert_eq!(listed[0].name, None);
}

fn adsb(icao: &str, callsign: &str) -> DecoderEvent {
    DecoderEvent::of(&AdsbMessage {
        icao: icao.to_string(),
        df: Some(17),
        callsign: Some(callsign.to_string()),
        raw: "8D3C6444".to_string(),
        ..AdsbMessage::default()
    })
}

fn aprs(source: &str, tnc2: &str) -> DecoderEvent {
    DecoderEvent::of(&AprsPacket {
        source: source.to_string(),
        destination: "APRS".to_string(),
        tnc2: tnc2.to_string(),
        ..AprsPacket::default()
    })
}

fn record(at: &str, device_set: u32, event: DecoderEvent) -> DecodedRecord {
    DecodedRecord {
        origin: None,
        sinks: Vec::new(),
        callsign: None,
        device_set,
        channel: 0,
        at: at.to_string(),
        freq_hz: 1_090_000_000.0,
        event,
        view: None,
    }
}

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

fn active(store: &Store) -> i64 {
    store
        .active_workspace_id()
        .expect("read the active workspace")
        .expect("open seeds and activates one")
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

fn query(store: &Store, filter: &DecoderLogQuery) -> (Vec<DecoderLogEntry>, u64) {
    store.query_decoder_log(filter).expect("query")
}

#[test]
fn decoder_log_insert_and_query_newest_first() {
    let store = Store::open(None).expect("open");
    assert_eq!(store.insert_decoder_events(&[]).expect("empty"), 0);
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
fn a_fresh_database_is_seeded_with_one_active_workspace() {
    let store = Store::open(None).expect("open");
    let listed = store.list_workspaces().expect("list");
    assert_eq!(listed.workspaces.len(), 1);
    assert_eq!(listed.workspaces[0].name, "Workspace");
    assert_eq!(listed.workspaces[0].revision, 1);
    assert_eq!(listed.workspaces[0].nodes, 3);
    assert_eq!(listed.active, Some(listed.workspaces[0].id));

    let active = store.active_workspace().expect("active").expect("seeded");
    assert_eq!(active.snapshot, WorkspaceSnapshot::starter());

    drop(store);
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

#[test]
fn adding_the_origin_columns_keeps_the_rows_already_logged() {
    let file = tempfile::NamedTempFile::new().expect("temp db");
    {
        let conn = Connection::open(file.path()).expect("open");
        let created = MIGRATIONS
            .iter()
            .position(|migration| migration.contains("CREATE TABLE decoder_log"))
            .expect("the log has a migration");
        for (i, migration) in MIGRATIONS.iter().take(created + 1).enumerate() {
            conn.execute_batch(&format!(
                "BEGIN;\n{migration}\nPRAGMA user_version = {};\nCOMMIT;",
                i + 1
            ))
            .expect("migrate");
        }
        conn.execute(
            "INSERT INTO decoder_log (at, device_set, channel, kind, freq_hz, station, \
                 summary, event) VALUES ('2026-08-09T12:00:00.000000000Z', 0, 1, 'adsb', \
                 1090000000.0, 'LEGACY', 'LEGACY', '{\"kind\":\"adsb\",\"data\":{\"icao\":\
                 \"LEGACY\",\"df\":17,\"raw\":\"8d\"}}')",
            [],
        )
        .expect("a row from before the columns");
    }

    let store = Store::open(Some(file.path())).expect("reopen");
    let (entries, total) = query(&store, &DecoderLogQuery::default());
    assert_eq!(total, 1, "the upgrade kept the row");
    assert_eq!(entries[0].node, None);
    assert_eq!(
        store
            .export_decoder_log(&DecoderLogQuery::default())
            .expect("export")
            .len(),
        1,
        "and the export still reaches it"
    );

    let scoped = |nodes: &str, sources: &str| {
        query(
            &store,
            &DecoderLogQuery {
                nodes: Some(nodes.to_owned()),
                sources: Some(sources.to_owned()),
                ..DecoderLogQuery::default()
            },
        )
        .1
    };
    assert_eq!(scoped("channel:whatever", "0:1"), 0);
    assert_eq!(scoped("channel:whatever", ""), 0);
}

#[test]
fn the_canvas_migration_clears_m6_workspaces_and_re_seeds() {
    let file = tempfile::NamedTempFile::new().expect("temp db");
    {
        let conn = Connection::open(file.path()).expect("open");
        for (i, migration) in MIGRATIONS.iter().take(4).enumerate() {
            conn.execute_batch(&format!(
                "BEGIN;\n{migration}\nPRAGMA user_version = {};\nCOMMIT;",
                i + 1
            ))
            .expect("migrate");
        }
        conn.execute(
            "INSERT INTO workspaces (name, created_at, updated_at, revision, tabs, snapshot) \
                 VALUES ('Old', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', 7, 2, \
                 '{\"version\":1,\"tabs\":[]}')",
            [],
        )
        .expect("an M6 row");
        conn.execute("UPDATE active_workspace SET workspace_id = 1", [])
            .expect("active");
    }

    let store = Store::open(Some(file.path())).expect("reopen");
    let listed = store.list_workspaces().expect("list");
    assert_eq!(listed.workspaces.len(), 1, "the M6 row is gone");
    assert_eq!(listed.workspaces[0].name, "Workspace");
    assert_eq!(listed.active, Some(listed.workspaces[0].id));
    assert_eq!(
        store
            .active_workspace()
            .expect("active")
            .expect("seeded")
            .snapshot,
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

fn without(node: &str) -> WorkspaceSnapshot {
    let mut snapshot = WorkspaceSnapshot::starter();
    snapshot.graph.nodes.retain(|held| held.id != node);
    snapshot
        .graph
        .edges
        .retain(|edge| edge.from.node != node && edge.to.node != node);
    snapshot
}

fn write(store: &Store, id: i64, snapshot: &WorkspaceSnapshot) -> u64 {
    let revision = store.workspace(id).expect("read").info.revision;
    store
        .update_workspace(
            id,
            &UpdateWorkspaceRequest {
                revision,
                name: None,
                snapshot: Some(snapshot.clone()),
            },
            ME,
        )
        .expect("update")
        .info
        .revision
}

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

fn labelled(node: &str, label: &str) -> WorkspaceSnapshot {
    let mut snapshot = WorkspaceSnapshot::starter();
    if let Some(held) = snapshot.graph.nodes.iter_mut().find(|held| held.id == node) {
        held.label = Some(label.to_owned());
    }
    snapshot
}

fn send(
    store: &Store,
    id: i64,
    revision: u64,
    snapshot: WorkspaceSnapshot,
    author: &str,
) -> WorkspaceDetail {
    store
        .update_workspace(
            id,
            &UpdateWorkspaceRequest {
                revision,
                name: None,
                snapshot: Some(snapshot),
            },
            Some(author),
        )
        .expect("write")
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
             ALTER TABLE workspace_state DROP COLUMN upgraded;",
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
             ALTER TABLE workspace_state DROP COLUMN upgraded;",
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

#[test]
fn the_author_migration_keeps_the_head_and_drops_the_redo_tail() {
    let file = tempfile::NamedTempFile::new().expect("temp db");
    let id;
    {
        let store = Store::open(Some(file.path())).expect("open");
        id = store.list_workspaces().expect("list").workspaces[0].id;
        let conn = store.lock();
        let migration = MIGRATIONS
            .iter()
            .position(|migration| migration.contains("ADD COLUMN undone_by"))
            .expect("the author migration");
        conn.execute_batch(
            "DELETE FROM workspace_history; \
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
             ALTER TABLE workspace_state DROP COLUMN upgraded;",
        )
        .expect("back to the shared history");
        let starter = serde_json::to_string(&WorkspaceSnapshot::starter()).expect("json");
        for seq in 1..=3 {
            conn.execute(
                "INSERT INTO workspace_history (workspace_id, seq, created_at, snapshot) \
                 VALUES (?1, ?2, 't', ?3)",
                params![id, seq, starter],
            )
            .expect("an old entry");
        }
        conn.execute(
            "UPDATE workspaces SET history_at = 2 WHERE id = ?1",
            params![id],
        )
        .expect("one step undone");
        conn.pragma_update(None, "user_version", migration as i64)
            .expect("rewind");
    }

    let store = Store::open(Some(file.path())).expect("reopen");
    let rows: Vec<(i64, String, Option<i64>)> = {
        let conn = store.lock();
        let mut stmt = conn
            .prepare("SELECT seq, kind, revision FROM workspace_history ORDER BY seq")
            .expect("query");
        stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .expect("rows")
            .collect::<Result<_, _>>()
            .expect("read")
    };
    assert_eq!(
        rows,
        vec![
            (1, "edit".to_owned(), None),
            (2, "base".to_owned(), Some(1))
        ]
    );
    assert!(!store.workspace_for(id, ME).expect("read").history.can_undo);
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
