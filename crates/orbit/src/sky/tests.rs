use super::*;

const BERLIN: Observer = Observer {
    latitude_deg: 52.52,
    longitude_deg: 13.405,
    altitude_m: 34.0,
};
const HYDROGEN_LINE_HZ: f64 = 1_420_405_751.768;
const WINTER_NIGHT: f64 = 2_461_388.625;
const MARCH_NOON: f64 = 2_461_120.0;
const SUMMER_EVENING: f64 = 2_460_848.437_5;

const CAS_A: Equatorial = Equatorial {
    ra_deg: 350.85,
    dec_deg: 58.815,
};
const CYG_A: Equatorial = Equatorial {
    ra_deg: 299.868_2,
    dec_deg: 40.733_9,
};
const SGR_A: Equatorial = Equatorial {
    ra_deg: 266.416_8,
    dec_deg: -29.007_8,
};
const ANTICENTRE: Equatorial = Equatorial {
    ra_deg: 83.0,
    dec_deg: 22.0,
};

fn apart(a: Horizontal, azimuth_deg: f64, elevation_deg: f64) -> f64 {
    let turned = (a.azimuth_deg - azimuth_deg).rem_euclid(TURN_DEG);
    let across = turned.min(TURN_DEG - turned) * elevation_deg.to_radians().cos();
    across.hypot(a.elevation_deg - elevation_deg)
}

#[test]
fn sources_stand_where_astropy_puts_them() {
    for (target, julian_date, azimuth_deg, elevation_deg) in [
        (CAS_A, WINTER_NIGHT, 343.628_1, 24.091_5),
        (CYG_A, WINTER_NIGHT, 15.886_9, 5.106_8),
        (SGR_A, WINTER_NIGHT, 81.273_7, -44.021_7),
        (ANTICENTRE, WINTER_NIGHT, 258.196_4, 36.738_1),
        (CAS_A, MARCH_NOON, 307.547_6, 76.955_3),
        (CYG_A, MARCH_NOON, 285.987_1, 41.746_6),
        (SGR_A, SUMMER_EVENING, 175.093_5, 8.316_7),
        (ANTICENTRE, SUMMER_EVENING, 357.977_7, -15.438_5),
    ] {
        let seen = target.horizontal(&BERLIN, julian_date);
        let off = apart(seen, azimuth_deg, elevation_deg);
        assert!(
            off < 0.02,
            "{target:?} at {julian_date}: {seen:?} is {off}° off"
        );
    }
}

#[test]
fn a_horizon_direction_reads_back_as_its_sky_position() {
    for target in [CAS_A, CYG_A, SGR_A, ANTICENTRE] {
        let back = target
            .horizontal(&BERLIN, MARCH_NOON)
            .equatorial(&BERLIN, MARCH_NOON);
        assert!((back.ra_deg - target.ra_deg).abs() < 1e-9, "{back:?}");
        assert!((back.dec_deg - target.dec_deg).abs() < 1e-9, "{back:?}");
    }
}

#[test]
fn galactic_landmarks_fall_on_their_coordinates() {
    let pole = Equatorial {
        ra_deg: 192.859_48,
        dec_deg: 27.128_25,
    }
    .galactic();
    assert!(pole.latitude_deg > 89.999, "{pole:?}");
    let centre = Galactic {
        longitude_deg: 0.0,
        latitude_deg: 0.0,
    }
    .equatorial();
    assert!((centre.ra_deg - 266.404_99).abs() < 1e-4, "{centre:?}");
    assert!((centre.dec_deg + 28.936_17).abs() < 1e-4, "{centre:?}");
    let source = CAS_A.galactic();
    assert!(
        (source.longitude_deg - 111.734_8).abs() < 1e-3,
        "{source:?}"
    );
    assert!((source.latitude_deg + 2.129_6).abs() < 1e-3, "{source:?}");
}

#[test]
fn galactic_coordinates_round_trip() {
    let back = CYG_A.galactic().equatorial();
    assert!((back.ra_deg - CYG_A.ra_deg).abs() < 1e-9, "{back:?}");
    assert!((back.dec_deg - CYG_A.dec_deg).abs() < 1e-9, "{back:?}");
}

#[test]
fn precession_carries_theta_persei_to_2028() {
    let start = unit(41.054_063, 49.227_750);
    let (ra_deg, dec_deg) = angles(rotate(&precession(2_462_088.69), start));
    assert!((ra_deg - 41.547_214).abs() < 1e-4, "{ra_deg}");
    assert!((dec_deg - 49.348_483).abs() < 1e-4, "{dec_deg}");
}

#[test]
fn the_sun_stands_where_astropy_puts_it() {
    for (julian_date, azimuth_deg, elevation_deg) in [
        (WINTER_NIGHT, 80.896_2, -36.448_8),
        (MARCH_NOON, 194.427_8, 36.549_2),
        (SUMMER_EVENING, 350.959, -13.586_6),
    ] {
        let seen = sun(julian_date).horizontal(&BERLIN, julian_date);
        let off = apart(seen, azimuth_deg, elevation_deg);
        assert!(off < 0.03, "{julian_date}: {seen:?} is {off}° off");
    }
}

#[test]
fn the_moon_stands_within_half_a_degree_of_astropy() {
    for (julian_date, azimuth_deg, elevation_deg) in [
        (WINTER_NIGHT, 2.269_3, -54.089_1),
        (MARCH_NOON, 173.163_1, 47.144_5),
        (SUMMER_EVENING, 40.207_4, -10.293_6),
    ] {
        let seen = moon(&BERLIN, julian_date).horizontal(&BERLIN, julian_date);
        let off = apart(seen, azimuth_deg, elevation_deg);
        assert!(off < 0.5, "{julian_date}: {seen:?} is {off}° off");
    }
}

#[test]
fn the_lsr_correction_matches_astropy() {
    for (target, julian_date, km_s) in [
        (CAS_A, WINTER_NIGHT, -30.839),
        (CYG_A, WINTER_NIGHT, -28.314_3),
        (SGR_A, WINTER_NIGHT, -1.991_6),
        (ANTICENTRE, WINTER_NIGHT, 0.423_3),
        (CAS_A, MARCH_NOON, -24.884),
        (SGR_A, MARCH_NOON, 29.824_2),
        (ANTICENTRE, MARCH_NOON, -29.643_2),
        (CYG_A, SUMMER_EVENING, -4.490_6),
    ] {
        let correction = lsr_correction_km_s(target, &BERLIN, julian_date);
        assert!(
            (correction - km_s).abs() < 0.03,
            "{target:?} at {julian_date}: {correction}"
        );
    }
}

#[test]
fn hydrogen_heard_low_recedes() {
    let velocity = radio_velocity_km_s(HYDROGEN_LINE_HZ, HYDROGEN_LINE_HZ - 100_000.0);
    assert!((velocity - 21.106).abs() < 1e-3, "{velocity}");
    assert_eq!(radio_velocity_km_s(HYDROGEN_LINE_HZ, HYDROGEN_LINE_HZ), 0.0);
    let heard = radio_frequency_hz(HYDROGEN_LINE_HZ, velocity);
    assert!(
        (heard - (HYDROGEN_LINE_HZ - 100_000.0)).abs() < 1e-3,
        "{heard}"
    );
}

#[test]
fn the_sun_sets_then_rises() {
    let sets = horizon_crossing(sun, &BERLIN, MARCH_NOON).expect("the sun sets");
    assert!(sets > MARCH_NOON && sets - MARCH_NOON < 0.5, "{sets}");
    let grazing = sun(sets).horizontal(&BERLIN, sets).elevation_deg;
    assert!(grazing.abs() < 0.01, "{grazing}");
    assert!(
        sun(sets - 0.01)
            .horizontal(&BERLIN, sets - 0.01)
            .elevation_deg
            > 0.0
    );
    let rises = horizon_crossing(sun, &BERLIN, sets + 0.01).expect("the sun rises");
    assert!(rises - sets > 0.3 && rises - sets < 0.7, "{}", rises - sets);
    assert!(
        sun(rises + 0.01)
            .horizontal(&BERLIN, rises + 0.01)
            .elevation_deg
            > 0.0
    );
}

#[test]
fn a_circumpolar_source_never_crosses() {
    assert_eq!(horizon_crossing(|_| CAS_A, &BERLIN, WINTER_NIGHT), None);
}

#[test]
fn the_galactic_centre_crosses_the_berlin_horizon() {
    let crossing = horizon_crossing(|_| SGR_A, &BERLIN, WINTER_NIGHT).expect("it crosses");
    let grazing = SGR_A.horizontal(&BERLIN, crossing).elevation_deg;
    assert!(grazing.abs() < 0.01, "{grazing}");
}

#[test]
fn separation_is_the_great_circle_angle() {
    assert!((separation_deg((0.0, 0.0), (90.0, 0.0)) - 90.0).abs() < 1e-9);
    assert!((separation_deg((10.0, 89.0), (190.0, 89.0)) - 2.0).abs() < 1e-9);
    assert!(separation_deg((123.4, -45.6), (123.4, -45.6)).abs() < 1e-6);
}
