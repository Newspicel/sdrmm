use super::*;

fn row(stem: &str, samples: u64) -> RecordingRow {
    RecordingRow {
        stem: stem.to_string(),
        name: None,
        created_at: "2026-01-01T00:00:00Z".to_string(),
        device_label: "rtl".to_string(),
        center_hz: 100_000_000.0,
        sample_rate: 2_048_000.0,
        samples,
        bytes: samples * 8,
        tags: vec!["air".to_string()],
        note: None,
        lanes: 1,
    }
}

fn changes(store: &Store) -> u64 {
    store.hold().total_changes()
}

#[test]
fn a_repeated_sync_writes_no_row() {
    let store = Store::open(None).expect("open");
    let rows = [row("rec_a", 8), row("rec_b", 16)];
    store.sync_recordings(&rows).expect("sync");
    let before = changes(&store);
    store.sync_recordings(&rows).expect("sync");
    assert_eq!(changes(&store), before);
}

#[test]
fn a_sync_rewrites_changed_rows_and_drops_missing_stems() {
    let store = Store::open(None).expect("open");
    store
        .sync_recordings(&[row("rec_a", 8), row("rec_b", 16)])
        .expect("sync");
    let id = store.list_recordings().expect("list")[0].id;
    let before = changes(&store);
    let renamed = RecordingRow {
        name: Some("Tower".to_string()),
        ..row("rec_a", 8)
    };
    store.sync_recordings(&[renamed]).expect("sync");
    assert_eq!(changes(&store), before + 2);
    let listed = store.list_recordings().expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, id);
    assert_eq!(listed[0].name.as_deref(), Some("Tower"));
}

#[test]
fn a_sync_of_nothing_empties_the_index() {
    let store = Store::open(None).expect("open");
    store.sync_recordings(&[row("rec_a", 8)]).expect("sync");
    store.sync_recordings(&[]).expect("sync");
    assert!(store.list_recordings().expect("list").is_empty());
}
