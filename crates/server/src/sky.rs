use sdrmm_orbit::{Equatorial, Horizontal, Observer, julian_date};
use sdrmm_wire::{PositionFix, SkyPointing};

const MILLIS_PER_SECOND: f64 = 1_000.0;

pub(crate) fn observer(fix: &PositionFix) -> Observer {
    Observer {
        latitude_deg: fix.latitude,
        longitude_deg: fix.longitude,
        altitude_m: fix.altitude_m.unwrap_or(0.0),
    }
}

pub(crate) fn julian_of(at: jiff::Timestamp) -> f64 {
    julian_date(at.as_millisecond() as f64 / MILLIS_PER_SECOND)
}

pub(crate) fn julian_now() -> f64 {
    julian_of(jiff::Timestamp::now())
}

pub(crate) fn timestamp_of(julian: f64) -> Option<jiff::Timestamp> {
    let millis = sdrmm_orbit::unix_seconds(julian) * MILLIS_PER_SECOND;
    jiff::Timestamp::from_millisecond(millis.round() as i64).ok()
}

/// One direction in every frame a face shows it in.
pub(crate) fn pointing(horizon: Horizontal, target: Equatorial) -> SkyPointing {
    let galactic = target.galactic();
    SkyPointing {
        azimuth_deg: horizon.azimuth_deg,
        elevation_deg: horizon.elevation_deg,
        ra_deg: target.ra_deg,
        dec_deg: target.dec_deg,
        longitude_deg: galactic.longitude_deg,
        latitude_deg: galactic.latitude_deg,
    }
}

/// Where `target` stands over the horizon of `site`.
pub(crate) fn pointing_at(site: &Observer, target: Equatorial, julian: f64) -> SkyPointing {
    pointing(target.horizontal(site, julian), target)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BERLIN: Observer = Observer {
        latitude_deg: 52.52,
        longitude_deg: 13.405,
        altitude_m: 34.0,
    };
    const WINTER_NIGHT: f64 = 2_461_388.625;

    #[test]
    fn a_pointing_reads_the_same_from_either_frame() {
        let cas_a = Equatorial {
            ra_deg: 350.85,
            dec_deg: 58.815,
        };
        let seen = pointing_at(&BERLIN, cas_a, WINTER_NIGHT);
        assert!((seen.longitude_deg - 111.73).abs() < 0.05, "{seen:?}");
        assert!((seen.latitude_deg + 2.13).abs() < 0.05, "{seen:?}");
        let horizon = Horizontal {
            azimuth_deg: seen.azimuth_deg,
            elevation_deg: seen.elevation_deg,
        };
        let back = pointing(horizon, horizon.equatorial(&BERLIN, WINTER_NIGHT));
        assert!((back.ra_deg - cas_a.ra_deg).abs() < 1e-6, "{back:?}");
        assert!((back.dec_deg - cas_a.dec_deg).abs() < 1e-6, "{back:?}");
    }

    #[test]
    fn julian_dates_and_timestamps_round_trip() {
        let at: jiff::Timestamp = "2026-12-14T03:00:00Z".parse().expect("a time");
        let back = timestamp_of(julian_of(at)).expect("in range");
        assert_eq!(back, at);
    }
}
