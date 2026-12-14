use sdrmm_wire::Attitude;

use super::*;

const WINTER_NIGHT: f64 = 2_461_388.625;

fn berlin() -> PositionFix {
    PositionFix {
        latitude: 52.52,
        longitude: 13.405,
        altitude_m: Some(34.0),
        accuracy_m: None,
        speed_mps: None,
        track_deg: None,
        time: String::new(),
        time_synced: false,
        attitude: Attitude::default(),
    }
}

fn wiring(target: SkyTarget) -> Wiring {
    Wiring {
        node: "tracker".to_owned(),
        settings: StarTrackerParams {
            target,
            ..StarTrackerParams::default()
        },
        position: Some("gps".to_owned()),
    }
}

#[test]
fn a_source_over_the_horizon_is_pointed_at() {
    let (status, sky) = track(&wiring(SkyTarget::CasA), Some(&berlin()), WINTER_NIGHT);
    let pointing = status.pointing.expect("a pointing");
    assert!(status.visible);
    assert_eq!(status.name.as_deref(), Some("Cassiopeia A"));
    assert_eq!(status.crossing, None);
    assert!((pointing.azimuth_deg - 343.6).abs() < 0.1, "{pointing:?}");
    assert!((pointing.elevation_deg - 24.1).abs() < 0.1, "{pointing:?}");
    let sky = sky.expect("a track");
    assert!(sky.visible);
    assert_eq!(sky.look.azimuth_deg, pointing.azimuth_deg);
    assert_eq!(sky.look.elevation_deg, pointing.elevation_deg);
    assert_eq!(sky.next_pass, None);
}

#[test]
fn a_source_below_the_horizon_is_left_alone_and_says_when_it_rises() {
    let (status, sky) = track(&wiring(SkyTarget::Sun), Some(&berlin()), WINTER_NIGHT);
    assert!(!status.visible);
    assert_eq!(sky, None);
    let rises: jiff::Timestamp = status
        .crossing
        .expect("the sun rises")
        .parse()
        .expect("a time");
    let hours = (sky::julian_of(rises) - WINTER_NIGHT) * 24.0;
    assert!(hours > 0.0 && hours < 24.0, "{hours}");
}

#[test]
fn typed_positions_are_followed_in_either_frame() {
    let site = sky::observer(&berlin());
    let equatorial = StarTrackerParams {
        target: SkyTarget::Equatorial,
        ra_deg: 83.633,
        dec_deg: 22.014,
        ..StarTrackerParams::default()
    };
    let at = target(&equatorial, &site, WINTER_NIGHT);
    assert_eq!((at.ra_deg, at.dec_deg), (83.633, 22.014));
    let centre = StarTrackerParams {
        target: SkyTarget::Galactic,
        ..StarTrackerParams::default()
    };
    let at = target(&centre, &site, WINTER_NIGHT);
    assert!((at.ra_deg - 266.405).abs() < 0.01, "{at:?}");
    assert!((at.dec_deg + 28.936).abs() < 0.01, "{at:?}");
}

#[test]
fn the_moon_and_the_sun_move_between_days() {
    let site = sky::observer(&berlin());
    for moving in [SkyTarget::Sun, SkyTarget::Moon] {
        let settings = wiring(moving).settings;
        let today = target(&settings, &site, WINTER_NIGHT);
        let tomorrow = target(&settings, &site, WINTER_NIGHT + 1.0);
        assert!((today.ra_deg - tomorrow.ra_deg).abs() > 0.5, "{moving:?}");
    }
}

#[test]
fn without_a_fix_it_waits_and_points_nowhere() {
    let (status, sky) = track(&wiring(SkyTarget::CasA), None, WINTER_NIGHT);
    assert_eq!(status.waiting.as_deref(), Some(WAITING_FOR_FIX));
    assert_eq!((status.pointing, sky), (None, None));
    let unwired = Wiring {
        position: None,
        ..wiring(SkyTarget::CasA)
    };
    let (status, sky) = track(&unwired, None, WINTER_NIGHT);
    assert_eq!((status.waiting, status.error, sky), (None, None, None));
}
