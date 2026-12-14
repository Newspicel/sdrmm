use super::*;

#[test]
fn commands_name_their_verb_and_keep_the_doppler_rate() {
    let doppler = ControlCommand::Doppler(DopplerSteer {
        shift_hz: -1_200.0,
        rate_hz_s: 8.5,
    });
    assert_eq!(doppler.verb(), Some(ControlVerb::Doppler));
    assert_eq!(ControlCommand::Release.verb(), None);
    let json = serde_json::to_value(&doppler).expect("json");
    assert_eq!(json["command"], "doppler");
    assert_eq!(json["with"]["rate_hz_s"], 8.5);
    assert_eq!(
        serde_json::from_value::<ControlCommand>(json).expect("back"),
        doppler
    );
}

#[test]
fn an_uplink_names_its_verb_and_a_release_carries_nothing() {
    let steer = UplinkSteer {
        freq_hz: 145_990_000.0,
        doppler: DopplerSteer {
            shift_hz: 3_000.0,
            rate_hz_s: -40.0,
        },
    };
    assert_eq!(steer.sent_hz(), 145_993_000.0);
    let uplink = ControlCommand::Uplink(Some(steer));
    assert_eq!(uplink.verb(), Some(ControlVerb::Uplink));
    let json = serde_json::to_value(&uplink).expect("json");
    assert_eq!(json["command"], "uplink");
    assert_eq!(json["with"]["doppler"]["rate_hz_s"], -40.0);
    assert_eq!(
        serde_json::from_value::<ControlCommand>(json).expect("back"),
        uplink
    );
    let released = serde_json::to_value(ControlCommand::Uplink(None)).expect("json");
    assert_eq!(released["with"], serde_json::Value::Null);
}

#[test]
fn a_sweep_job_is_tagged_by_job() {
    let sweep = ControlCommand::Sweep(SweepJob::Hunt {
        params: HuntSweepParams::default(),
        action: HuntAction::Start,
    });
    let json = serde_json::to_value(&sweep).expect("json");
    assert_eq!(json["with"]["job"], "hunt");
    assert_eq!(json["with"]["action"], "start");
}
