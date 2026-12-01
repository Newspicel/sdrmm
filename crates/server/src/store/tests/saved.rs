use super::*;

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
