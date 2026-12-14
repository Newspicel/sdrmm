use sdrmm_dsp::math::geodesy::WGS84_A_M;

use crate::{
    Observer,
    doppler::SPEED_OF_LIGHT_KM_S,
    observer::{EARTH_ROTATION_RAD_S, METRES_PER_KM},
    time::sidereal_angle,
};

const J2000_JD: f64 = 2_451_545.0;
const DAYS_PER_CENTURY: f64 = 36_525.0;
const ARCSECONDS_PER_DEGREE: f64 = 3_600.0;
const TURN_DEG: f64 = 360.0;
const MEAN_ORBITAL_SPEED_KM_S: f64 = 29.784_7;
const CROSSING_STEP_DAYS: f64 = 10.0 / 1_440.0;
const CROSSING_SPAN_DAYS: f64 = 25.0 / 24.0;
const CROSSING_HALVINGS: usize = 12;

type Vec3 = [f64; 3];
type Mat3 = [Vec3; 3];

/// Rotates J2000 equatorial axes onto the galactic ones (Hipparcos, ESA SP-1200).
const TO_GALACTIC: Mat3 = [
    [
        -0.054_875_560_416_2,
        -0.873_437_090_234_9,
        -0.483_835_015_548_7,
    ],
    [
        0.494_109_427_875_6,
        -0.444_829_629_960_0,
        0.746_982_244_497_2,
    ],
    [
        -0.867_666_149_019_0,
        -0.198_076_373_431_2,
        0.455_983_776_175_1,
    ],
];

/// The Sun's 20 km/s toward 18h +30° (B1900) in galactic U, V, W: the kinematic local standard
/// of rest that radio velocities are quoted in.
const SOLAR_MOTION_KM_S: Vec3 = [0.289_997_068_39, -17.317_264_789_72, 10.001_411_995_47];

/// A direction on the J2000 equator and equinox.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Equatorial {
    pub ra_deg: f64,
    pub dec_deg: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Galactic {
    pub longitude_deg: f64,
    pub latitude_deg: f64,
}

/// A direction over the observer's horizon, azimuth east of true north, without refraction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Horizontal {
    pub azimuth_deg: f64,
    pub elevation_deg: f64,
}

impl Equatorial {
    #[must_use]
    pub fn galactic(self) -> Galactic {
        let (longitude_deg, latitude_deg) = angles(rotate(&TO_GALACTIC, self.vector()));
        Galactic {
            longitude_deg,
            latitude_deg,
        }
    }

    #[must_use]
    pub fn horizontal(self, observer: &Observer, julian_date: f64) -> Horizontal {
        let of_date = rotate(&precession(julian_date), self.vector());
        let [east, north, up] = rotate(&horizon(observer, julian_date), of_date);
        Horizontal {
            azimuth_deg: east.atan2(north).to_degrees().rem_euclid(TURN_DEG),
            elevation_deg: up.clamp(-1.0, 1.0).asin().to_degrees(),
        }
    }

    fn vector(self) -> Vec3 {
        unit(self.ra_deg, self.dec_deg)
    }

    fn along(vector: Vec3) -> Self {
        let (ra_deg, dec_deg) = angles(vector);
        Self { ra_deg, dec_deg }
    }

    fn of_date(vector: Vec3, julian_date: f64) -> Self {
        Self::along(unrotate(&precession(julian_date), vector))
    }
}

impl Galactic {
    #[must_use]
    pub fn equatorial(self) -> Equatorial {
        Equatorial::along(unrotate(
            &TO_GALACTIC,
            unit(self.longitude_deg, self.latitude_deg),
        ))
    }
}

impl Horizontal {
    #[must_use]
    pub fn equatorial(self, observer: &Observer, julian_date: f64) -> Equatorial {
        let (sin_az, cos_az) = self.azimuth_deg.to_radians().sin_cos();
        let (sin_el, cos_el) = self.elevation_deg.to_radians().sin_cos();
        let local = [cos_el * sin_az, cos_el * cos_az, sin_el];
        Equatorial::of_date(
            unrotate(&horizon(observer, julian_date), local),
            julian_date,
        )
    }
}

#[must_use]
pub fn sun(julian_date: f64) -> Equatorial {
    let orbit = SolarOrbit::at(julian_date);
    let of_date = from_ecliptic(orbit.apparent_longitude_deg, 0.0, orbit.obliquity_deg);
    Equatorial::of_date(of_date, julian_date)
}

/// The Moon as the observer sees it: it stands close enough that the site shifts it by up to a
/// degree against the stars.
#[must_use]
pub fn moon(observer: &Observer, julian_date: f64) -> Equatorial {
    let centuries = centuries(julian_date);
    let longitude = 218.32 + 481_267.881 * centuries + series(&MOON_LONGITUDE, centuries, f64::sin);
    let latitude = series(&MOON_LATITUDE, centuries, f64::sin);
    let parallax = 0.950_8 + series(&MOON_PARALLAX, centuries, f64::cos);
    let earth_radii = 1.0 / parallax.to_radians().sin();
    let centre = from_ecliptic(longitude, latitude, obliquity_deg(centuries));
    let site = site_of_date(observer, julian_date).map(|km| km * METRES_PER_KM / WGS84_A_M);
    let seen = [0, 1, 2].map(|axis| centre[axis] * earth_radii - site[axis]);
    Equatorial::of_date(normalized(seen), julian_date)
}

/// What to add to a velocity measured at the observer to refer it to the local standard of
/// rest: the observer's own speed toward the target from the Earth's spin, its orbit and the
/// Sun's motion.
#[must_use]
pub fn lsr_correction_km_s(target: Equatorial, observer: &Observer, julian_date: f64) -> f64 {
    let moving = [
        spin_velocity(observer, julian_date),
        SolarOrbit::at(julian_date).earth_velocity(),
    ];
    let of_date = [0, 1, 2].map(|axis| moving[0][axis] + moving[1][axis]);
    let earth = unrotate(&precession(julian_date), of_date);
    let sun = unrotate(&TO_GALACTIC, SOLAR_MOTION_KM_S);
    let toward = target.vector();
    dot(earth, toward) + dot(sun, toward)
}

/// When what `target` gives next crosses the observer's horizon: its setting while it is up, its
/// rising while it is down. None for what stays up or down for the next day.
#[must_use]
pub fn horizon_crossing(
    target: impl Fn(f64) -> Equatorial,
    observer: &Observer,
    julian_date: f64,
) -> Option<f64> {
    let elevation = |at: f64| target(at).horizontal(observer, at).elevation_deg;
    let up = elevation(julian_date) > 0.0;
    let steps = (CROSSING_SPAN_DAYS / CROSSING_STEP_DAYS).ceil() as usize;
    let crossed = (1..=steps)
        .map(|step| julian_date + step as f64 * CROSSING_STEP_DAYS)
        .find(|&at| (elevation(at) > 0.0) != up)?;
    let (mut before, mut after) = (crossed - CROSSING_STEP_DAYS, crossed);
    for _ in 0..CROSSING_HALVINGS {
        let middle = f64::midpoint(before, after);
        if (elevation(middle) > 0.0) == up {
            before = middle;
        } else {
            after = middle;
        }
    }
    Some(after)
}

/// The angle between two directions given as longitude and latitude on one sphere.
#[must_use]
pub fn separation_deg(a: (f64, f64), b: (f64, f64)) -> f64 {
    dot(unit(a.0, a.1), unit(b.0, b.1))
        .clamp(-1.0, 1.0)
        .acos()
        .to_degrees()
}

/// How fast a line recedes, in the radio convention: linear in the frequency it is heard at.
#[must_use]
pub fn radio_velocity_km_s(rest_hz: f64, observed_hz: f64) -> f64 {
    SPEED_OF_LIGHT_KM_S * (rest_hz - observed_hz) / rest_hz
}

/// Where a line receding at `velocity_km_s` is heard, in the radio convention.
#[must_use]
pub fn radio_frequency_hz(rest_hz: f64, velocity_km_s: f64) -> f64 {
    rest_hz * (1.0 - velocity_km_s / SPEED_OF_LIGHT_KM_S)
}

/// Amplitude in degrees, phase in degrees and rate in degrees per century of one term of the
/// Astronomical Almanac's low precision Moon, good to a third of a degree.
type Term = (f64, f64, f64);

const MOON_LONGITUDE: [Term; 6] = [
    (6.29, 135.0, 477_198.87),
    (-1.27, 259.3, -413_335.36),
    (0.66, 235.7, 890_534.22),
    (0.21, 269.9, 954_397.74),
    (-0.19, 357.5, 35_999.05),
    (-0.11, 186.5, 966_404.03),
];

const MOON_LATITUDE: [Term; 4] = [
    (5.13, 93.3, 483_202.02),
    (0.28, 228.2, 960_400.89),
    (-0.28, 318.3, 6_003.15),
    (-0.17, 217.6, -407_332.21),
];

const MOON_PARALLAX: [Term; 4] = [
    (0.051_8, 135.0, 477_198.87),
    (0.009_5, 259.3, -413_335.36),
    (0.007_8, 235.7, 890_534.22),
    (0.002_8, 269.9, 954_397.74),
];

fn series(terms: &[Term], centuries: f64, wave: fn(f64) -> f64) -> f64 {
    terms
        .iter()
        .map(|(amplitude, phase, rate)| amplitude * wave((phase + rate * centuries).to_radians()))
        .sum()
}

/// The Sun's place on the ecliptic of date and the Earth's orbit under it (Meeus, chapter 25).
struct SolarOrbit {
    true_longitude_deg: f64,
    apparent_longitude_deg: f64,
    true_anomaly_deg: f64,
    eccentricity: f64,
    obliquity_deg: f64,
}

impl SolarOrbit {
    fn at(julian_date: f64) -> Self {
        let t = centuries(julian_date);
        let mean_longitude = 280.466_46 + (36_000.769_83 + 0.000_303_2 * t) * t;
        let mean_anomaly = 357.529_11 + (35_999.050_29 - 0.000_153_7 * t) * t;
        let anomaly = mean_anomaly.to_radians();
        let centre = (1.914_602 - (0.004_817 + 0.000_014 * t) * t) * anomaly.sin()
            + (0.019_993 - 0.000_101 * t) * (2.0 * anomaly).sin()
            + 0.000_289 * (3.0 * anomaly).sin();
        let node = (125.04 - 1_934.136 * t).to_radians();
        let true_longitude_deg = mean_longitude + centre;
        Self {
            true_longitude_deg,
            apparent_longitude_deg: true_longitude_deg - 0.005_69 - 0.004_78 * node.sin(),
            true_anomaly_deg: mean_anomaly + centre,
            eccentricity: 0.016_708_634 - (0.000_042_037 + 0.000_000_126_7 * t) * t,
            obliquity_deg: obliquity_deg(t) + 0.002_56 * node.cos(),
        }
    }

    /// The Earth's velocity round the Sun on the equator of date, in km/s.
    fn earth_velocity(&self) -> Vec3 {
        let longitude = (self.true_longitude_deg + TURN_DEG / 2.0).to_radians();
        let perihelion = longitude - self.true_anomaly_deg.to_radians();
        let speed = MEAN_ORBITAL_SPEED_KM_S / (1.0 - self.eccentricity.powi(2)).sqrt();
        let along = -speed * (longitude.sin() + self.eccentricity * perihelion.sin());
        let across = speed * (longitude.cos() + self.eccentricity * perihelion.cos());
        let (sin, cos) = self.obliquity_deg.to_radians().sin_cos();
        [along, across * cos, across * sin]
    }
}

fn centuries(julian_date: f64) -> f64 {
    (julian_date - J2000_JD) / DAYS_PER_CENTURY
}

fn obliquity_deg(centuries: f64) -> f64 {
    23.439_291_1
        - (46.815 + (0.000_59 - 0.001_813 * centuries) * centuries) * centuries
            / ARCSECONDS_PER_DEGREE
}

fn from_ecliptic(longitude_deg: f64, latitude_deg: f64, obliquity_deg: f64) -> Vec3 {
    let [x, y, z] = unit(longitude_deg, latitude_deg);
    let (sin, cos) = obliquity_deg.to_radians().sin_cos();
    [x, y * cos - z * sin, y * sin + z * cos]
}

/// Rotates J2000 axes onto the mean equator and equinox of date (IAU 1976).
fn precession(julian_date: f64) -> Mat3 {
    let t = centuries(julian_date);
    let angle = |first: f64, second: f64, third: f64| {
        ((first + (second + third * t) * t) * t / ARCSECONDS_PER_DEGREE).to_radians()
    };
    let (sin_zeta, cos_zeta) = angle(2_306.218_1, 0.301_88, 0.017_998).sin_cos();
    let (sin_z, cos_z) = angle(2_306.218_1, 1.094_68, 0.018_203).sin_cos();
    let (sin_theta, cos_theta) = angle(2_004.310_9, -0.426_65, -0.041_833).sin_cos();
    [
        [
            cos_zeta * cos_theta * cos_z - sin_zeta * sin_z,
            -sin_zeta * cos_theta * cos_z - cos_zeta * sin_z,
            -sin_theta * cos_z,
        ],
        [
            cos_zeta * cos_theta * sin_z + sin_zeta * cos_z,
            -sin_zeta * cos_theta * sin_z + cos_zeta * cos_z,
            -sin_theta * sin_z,
        ],
        [cos_zeta * sin_theta, -sin_zeta * sin_theta, cos_theta],
    ]
}

/// Rotates the equator of date onto the observer's east, north and up.
fn horizon(observer: &Observer, julian_date: f64) -> Mat3 {
    let (sin_lat, cos_lat) = observer.latitude_deg.to_radians().sin_cos();
    let (sin_lst, cos_lst) = local_sidereal(observer, julian_date).sin_cos();
    [
        [-sin_lst, cos_lst, 0.0],
        [-sin_lat * cos_lst, -sin_lat * sin_lst, cos_lat],
        [cos_lat * cos_lst, cos_lat * sin_lst, sin_lat],
    ]
}

fn local_sidereal(observer: &Observer, julian_date: f64) -> f64 {
    sidereal_angle(julian_date) + observer.longitude_deg.to_radians()
}

/// The observer from the Earth's centre on the equator of date, in km.
fn site_of_date(observer: &Observer, julian_date: f64) -> Vec3 {
    let [x, y, z] = observer.earth_fixed();
    let (sin, cos) = sidereal_angle(julian_date).sin_cos();
    [x * cos - y * sin, x * sin + y * cos, z]
}

fn spin_velocity(observer: &Observer, julian_date: f64) -> Vec3 {
    let [x, y, _] = site_of_date(observer, julian_date);
    [-EARTH_ROTATION_RAD_S * y, EARTH_ROTATION_RAD_S * x, 0.0]
}

fn unit(longitude_deg: f64, latitude_deg: f64) -> Vec3 {
    let (sin_lon, cos_lon) = longitude_deg.to_radians().sin_cos();
    let (sin_lat, cos_lat) = latitude_deg.to_radians().sin_cos();
    [cos_lat * cos_lon, cos_lat * sin_lon, sin_lat]
}

fn angles(vector: Vec3) -> (f64, f64) {
    let [x, y, z] = normalized(vector);
    (
        y.atan2(x).to_degrees().rem_euclid(TURN_DEG),
        z.clamp(-1.0, 1.0).asin().to_degrees(),
    )
}

fn normalized(vector: Vec3) -> Vec3 {
    let length = dot(vector, vector).sqrt();
    vector.map(|part| part / length)
}

fn dot(a: Vec3, b: Vec3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn rotate(matrix: &Mat3, vector: Vec3) -> Vec3 {
    matrix.map(|row| dot(row, vector))
}

fn unrotate(matrix: &Mat3, vector: Vec3) -> Vec3 {
    [0, 1, 2].map(|column| dot([0, 1, 2].map(|row| matrix[row][column]), vector))
}

#[cfg(test)]
mod tests;
