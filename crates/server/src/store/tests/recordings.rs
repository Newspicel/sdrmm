use super::*;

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
fn a_library_past_the_sql_variable_limit_still_prunes() {
    let store = Store::open(None).expect("open");
    for stem in ["take_7", "gone"] {
        store
            .upsert_recording(&recording_row(stem, 1))
            .expect("upsert");
    }
    let kept: Vec<String> = (0..40_000).map(|n| format!("take_{n}")).collect();
    store.prune_recordings(&kept).expect("prune");
    let listed = store.list_recordings().expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].file, "take_7");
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
