use super::*;

fn emitter(seen: u32, looked: u32) -> Emitter {
    Emitter {
        id: 7,
        frequency_hz: 390_412_500.0,
        bandwidth_hz: 25_000.0,
        modulation: Modulation::Psk4,
        protocol: Some("TETRA".to_owned()),
        confirmed: true,
        snr_db: 31.0,
        first_seen: "2026-12-29T12:04:00Z".to_owned(),
        last_seen: "2026-12-29T13:04:00Z".to_owned(),
        rounds_seen: seen,
        rounds_looked: looked,
        ..Emitter::default()
    }
}

#[test]
fn an_emitter_holds_its_own_band_and_no_more() {
    let emitter = emitter(1, 1);
    assert!(emitter.holds(390_412_500.0));
    assert!(emitter.holds(390_425_000.0));
    assert!(!emitter.holds(390_425_001.0));
}

#[test]
fn a_steady_emitter_is_gone_sooner_than_a_bursty_one() {
    let steady = emitter(200, 200).gone_after();
    let bursty = emitter(10, 200).gone_after();
    let rare = emitter(1, 100_000).gone_after();
    assert_eq!(steady, MIN_GONE_ROUNDS);
    assert!(bursty > steady * 10, "{bursty}");
    assert_eq!(rare, MAX_GONE_ROUNDS);
}

#[test]
fn a_short_record_never_reads_as_always_there() {
    let young = emitter(2, 2);
    assert!(young.presence() < 1.0);
    assert!(young.gone_after() > MIN_GONE_ROUNDS);
}

#[test]
fn a_change_says_what_where_and_which_signal() {
    let change = EmitterChange {
        change: Change::Changed,
        emitter: emitter(5, 5),
        detail: Some("25 kHz to 150 kHz".to_owned()),
    };
    assert_eq!(
        change.summary(),
        "changed · 390.4125 MHz · TETRA · 25 kHz to 150 kHz"
    );
    let shown = change.present(&EventKind::EMITTER);
    assert_eq!(shown.summary, change.summary());
    for key in [
        "change",
        "frequency",
        "protocol",
        "on",
        "first_seen",
        "detail",
    ] {
        assert!(shown.field(key).is_some(), "{key}");
    }
}

#[test]
fn an_unnamed_emitter_is_called_by_its_modulation() {
    let unnamed = Emitter {
        protocol: None,
        modulation: Modulation::Fm,
        ..emitter(1, 1)
    };
    assert_eq!(unnamed.name(), "FM");
}

#[test]
fn actions_name_the_emitter_they_act_on() {
    assert_eq!(
        serde_json::to_value(AtlasAction::Clear).expect("json"),
        serde_json::json!("clear")
    );
    assert_eq!(
        serde_json::to_value(AtlasAction::Know { id: 7 }).expect("json"),
        serde_json::json!({"know": {"id": 7}})
    );
    let forget: AtlasAction =
        serde_json::from_value(serde_json::json!({"forget": {"id": 9}})).expect("parsed");
    assert_eq!(forget, AtlasAction::Forget { id: 9 });
}

#[test]
fn a_face_keeps_every_readout_before_anything_arrived() {
    let status = AtlasStatus::default().with_readouts();
    let keys: Vec<&str> = status
        .readouts
        .iter()
        .map(|field| field.key.as_str())
        .collect();
    assert_eq!(keys, ["phase", "round", "emitters", "fresh", "gone"]);
}
