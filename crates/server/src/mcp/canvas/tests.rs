use sdrmm_wire::DeviceSettings;

use super::*;

#[test]
fn a_patch_changes_what_it_names_and_reports_what_did_not_stick() {
    let held = DeviceSettings {
        center_hz: Some(100e6),
        sample_rate: Some(2.4e6),
        ..DeviceSettings::default()
    };
    let (read, ignored) =
        merged(&held, &json!({ "center_hz": 101e6, "centre_hz": 5.0 })).expect("usable");
    assert_eq!(read.center_hz, Some(101e6));
    assert_eq!(read.sample_rate, Some(2.4e6));
    assert_eq!(ignored, ["centre_hz"]);
}

#[test]
fn null_takes_a_setting_back_and_a_wrong_type_is_refused() {
    let held = DeviceSettings {
        center_hz: Some(100e6),
        ..DeviceSettings::default()
    };
    let (read, ignored) = merged(&held, &json!({ "center_hz": null })).expect("usable");
    assert_eq!(read.center_hz, None);
    assert!(ignored.is_empty());
    let err = merged(&held, &json!({ "center_hz": "high" })).expect_err("no number");
    assert!(err.message().contains("center_hz"), "{}", err.message());
}
