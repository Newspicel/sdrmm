use sdrmm_engine::Doppler;
use sdrmm_orbit::{Observer, OrbitError, Pass, Satellite, Subpoint, downlink_hz, uplink_hz};
use sdrmm_wire::{
    LatLon, PassPoint, PositionFix, SatelliteGround, SatelliteLook, SatelliteNode, SatellitePass,
    UplinkSteer,
};

const TRACK_POINTS: f64 = 180.0;
const TRACK_BEHIND_ORBITS: f64 = 0.5;
const TRACK_AHEAD_ORBITS: f64 = 1.0;
const SKY_POINTS: f64 = 120.0;
const SKY_MIN_STEP_S: f64 = 5.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Steering {
    pub(super) look: SatelliteLook,
    pub(super) doppler: Option<Doppler>,
    pub(super) uplink: Option<UplinkSteer>,
    pub(super) uplink_hz: Option<f64>,
    pub(super) downlink_hz: Option<f64>,
}

pub(super) fn observer(fix: &PositionFix) -> Observer {
    Observer {
        latitude_deg: fix.latitude,
        longitude_deg: fix.longitude,
        altitude_m: fix.altitude_m.unwrap_or(0.0),
    }
}

pub(super) fn steer(
    satellite: &Satellite,
    observer: &Observer,
    settings: &SatelliteNode,
    now: f64,
) -> Result<Steering, OrbitError> {
    let here = satellite.look(observer, now)?;
    let later = satellite.look(observer, now + 1.0)?;
    let shift = |carrier: f64, heard: fn(f64, f64) -> f64| {
        let shift_hz = heard(carrier, here.range_rate_km_s) - carrier;
        Doppler {
            shift_hz,
            rate_hz_s: heard(carrier, later.range_rate_km_s) - carrier - shift_hz,
        }
    };
    let doppler = settings
        .downlink_hz
        .map(|carrier| shift(carrier, downlink_hz));
    let uplink = settings.uplink_hz.map(|freq_hz| UplinkSteer {
        freq_hz,
        doppler: shift(freq_hz, uplink_hz),
    });
    Ok(Steering {
        look: SatelliteLook {
            azimuth_deg: here.azimuth_deg,
            elevation_deg: here.elevation_deg,
            range_km: here.range_km,
            range_rate_km_s: here.range_rate_km_s,
        },
        doppler,
        uplink,
        uplink_hz: uplink.as_ref().map(UplinkSteer::sent_hz),
        downlink_hz: settings
            .downlink_hz
            .map(|wanted| downlink_hz(wanted, here.range_rate_km_s)),
    })
}

pub(super) fn ground(satellite: &Satellite, now: f64) -> Result<SatelliteGround, OrbitError> {
    let subpoint = satellite.subpoint(now)?;
    Ok(SatelliteGround {
        at: latlon(subpoint),
        altitude_km: subpoint.altitude_km,
        footprint_km: subpoint.footprint_km(),
    })
}

pub(super) fn ground_track(satellite: &Satellite, now: f64) -> Result<Vec<LatLon>, OrbitError> {
    let period = satellite.period_s();
    let from = now - TRACK_BEHIND_ORBITS * period;
    let to = now + TRACK_AHEAD_ORBITS * period;
    let track = satellite.ground_track(from, to, (to - from) / TRACK_POINTS)?;
    Ok(track.into_iter().map(latlon).collect())
}

fn latlon(subpoint: Subpoint) -> LatLon {
    LatLon {
        lat: subpoint.latitude_deg,
        lon: subpoint.longitude_deg,
    }
}

pub(super) fn pass(pass: Pass) -> SatellitePass {
    SatellitePass {
        aos: pass.aos_unix.map(second),
        los: pass.los_unix.map(second),
        max_elevation_deg: pass.max_elevation_deg,
        max_at: second(pass.max_unix),
    }
}

fn second(unix: f64) -> i64 {
    unix.round() as i64
}

pub(super) fn sky(
    satellite: &Satellite,
    observer: &Observer,
    pass: &Pass,
) -> Result<Option<Vec<PassPoint>>, OrbitError> {
    let (Some(aos), Some(los)) = (pass.aos_unix, pass.los_unix) else {
        return Ok(None);
    };
    let step = ((los - aos) / SKY_POINTS).max(SKY_MIN_STEP_S);
    let mut points = Vec::new();
    let mut at = aos;
    loop {
        let look = satellite.look(observer, at)?;
        points.push(PassPoint {
            at: second(at),
            azimuth_deg: look.azimuth_deg,
            elevation_deg: look.elevation_deg.max(0.0),
        });
        if at >= los {
            return Ok(Some(points));
        }
        at = (at + step).min(los);
    }
}

#[cfg(test)]
mod tests {
    use sdrmm_orbit::{Tle, unix_seconds};

    use super::*;

    const ISS: &str = "ISS (ZARYA)
1 25544U 98067A   24001.50000000  .00016717  00000-0  30306-3 0  9999
2 25544  51.6416 247.4627 0006703 130.5360 325.0288 15.50377579432041";

    const BERLIN: Observer = Observer {
        latitude_deg: 52.52,
        longitude_deg: 13.405,
        altitude_m: 40.0,
    };

    fn iss() -> Satellite {
        Satellite::new(Tle::parse(ISS).expect("valid")).expect("usable")
    }

    #[test]
    fn a_pass_sweeps_the_doppler_from_high_to_low() {
        let iss = iss();
        let epoch = unix_seconds(iss.tle.epoch_jd);
        let pass = iss
            .next_pass(&BERLIN, epoch, 86_400.0, 0.0)
            .expect("propagates")
            .expect("passes");
        let settings = SatelliteNode {
            downlink_hz: Some(437_800_000.0),
            uplink_hz: Some(145_990_000.0),
            ..SatelliteNode::default()
        };
        let at = |t| steer(&iss, &BERLIN, &settings, t).expect("steers");
        let rising = at(pass.aos_unix.expect("rises") + 5.0);
        let setting = at(pass.los_unix.expect("sets") - 5.0);
        let (Some(up), Some(down)) = (rising.doppler, setting.doppler) else {
            panic!("a downlink always yields a correction");
        };
        assert!(
            up.shift_hz > 5_000.0 && down.shift_hz < -5_000.0,
            "{up:?} {down:?}"
        );
        assert!(up.rate_hz_s < 0.0 && down.rate_hz_s < 0.0);
        let uplink = rising.uplink_hz.expect("an uplink was set");
        assert!(
            uplink < 145_990_000.0,
            "an approaching satellite is sent low: {uplink}"
        );
        let steer = rising.uplink.expect("an uplink yields a steer");
        assert_eq!(steer.freq_hz, 145_990_000.0);
        assert!((steer.sent_hz() - uplink).abs() < 1e-6);
        assert!(
            steer.doppler.shift_hz < 0.0 && steer.doppler.rate_hz_s > 0.0,
            "an approaching satellite's uplink climbs back up: {steer:?}"
        );
        let next = at(pass.aos_unix.expect("rises") + 6.0)
            .uplink
            .expect("steers");
        let glided = steer.doppler.shift_hz + steer.doppler.rate_hz_s;
        assert!(
            (glided - next.doppler.shift_hz).abs() < 1.0,
            "the rate carries it to the next second: {glided} {next:?}"
        );
        let heard = rising.downlink_hz.expect("a downlink was set");
        assert!(
            (heard - (437_800_000.0 + up.shift_hz)).abs() < 1.0,
            "an approaching satellite is heard high: {heard}"
        );
    }

    #[test]
    fn the_ground_track_spans_one_and_a_half_orbits_around_now() {
        let iss = iss();
        let now = unix_seconds(iss.tle.epoch_jd);
        let track = ground_track(&iss, now).expect("propagates");
        let here = ground(&iss, now).expect("propagates");
        assert_eq!(track.len(), TRACK_POINTS as usize + 1);
        let middle = track[TRACK_POINTS as usize / 3];
        assert!(
            (middle.lat - here.at.lat).abs() < 1e-6 && (middle.lon - here.at.lon).abs() < 1e-6,
            "{middle:?} {here:?}"
        );
        assert!((2_000.0..2_500.0).contains(&here.footprint_km), "{here:?}");
    }

    #[test]
    fn a_pass_is_traced_from_rise_to_set() {
        let iss = iss();
        let epoch = unix_seconds(iss.tle.epoch_jd);
        let found = iss
            .next_pass(&BERLIN, epoch, 86_400.0, 0.0)
            .expect("propagates")
            .expect("passes");
        let traced = sky(&iss, &BERLIN, &found)
            .expect("propagates")
            .expect("rises and sets");
        let (first, last) = (traced[0], traced[traced.len() - 1]);
        assert_eq!(first.at, second(found.aos_unix.expect("rises")));
        assert_eq!(last.at, second(found.los_unix.expect("sets")));
        assert!(traced.len() > 2 && traced.len() <= SKY_POINTS as usize + 1);
        assert!(traced.iter().all(|point| point.elevation_deg >= 0.0));
        let peak = traced
            .iter()
            .map(|point| point.elevation_deg)
            .fold(0.0, f64::max);
        assert!((peak - found.max_elevation_deg).abs() < 3.0, "{peak}");
    }

    #[test]
    fn without_a_downlink_only_the_look_is_known() {
        let iss = iss();
        let now = unix_seconds(iss.tle.epoch_jd);
        let steering = steer(&iss, &BERLIN, &SatelliteNode::default(), now).expect("steers");
        assert_eq!(steering.doppler, None);
        assert_eq!(steering.uplink_hz, None);
        assert_eq!(steering.uplink, None);
        assert!((-90.0..=90.0).contains(&steering.look.elevation_deg));
    }
}
