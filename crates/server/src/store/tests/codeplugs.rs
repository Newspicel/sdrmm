use super::*;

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
