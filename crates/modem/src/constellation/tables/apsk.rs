use std::f64::consts::PI;

use num_complex::Complex;
use sdrmm_dsp::math::complex::narrow;

use super::{check_order, label_by_descent, polar};
use crate::constellation::{Constellation, ConstellationError};

/// EN 302 307-1 Fig. 11: the ring (0 inner) and the angle in steps of pi/12 of each 16APSK
/// label, read with the first bit most significant.
pub const APSK16_LABELS: [(usize, f64); 16] = [
    (1, 3.0),
    (1, -3.0),
    (1, 9.0),
    (1, -9.0),
    (1, 1.0),
    (1, -1.0),
    (1, 11.0),
    (1, -11.0),
    (1, 5.0),
    (1, -5.0),
    (1, 7.0),
    (1, -7.0),
    (0, 3.0),
    (0, -3.0),
    (0, 9.0),
    (0, -9.0),
];
pub const APSK16_STEP_RAD: f64 = PI / 12.0;

/// EN 302 307-1 Fig. 12: the ring (0 inner) and the angle in steps of pi/24 of each 32APSK
/// label, read with the first bit most significant.
pub const APSK32_LABELS: [(usize, f64); 32] = [
    (1, 6.0),
    (1, 10.0),
    (1, -6.0),
    (1, -10.0),
    (1, 18.0),
    (1, 14.0),
    (1, -18.0),
    (1, -14.0),
    (2, 3.0),
    (2, 9.0),
    (2, -6.0),
    (2, -12.0),
    (2, 18.0),
    (2, 12.0),
    (2, -21.0),
    (2, -15.0),
    (1, 2.0),
    (0, 6.0),
    (1, -2.0),
    (0, -6.0),
    (1, 22.0),
    (0, 18.0),
    (1, -22.0),
    (0, -18.0),
    (2, 0.0),
    (2, 6.0),
    (2, -3.0),
    (2, -9.0),
    (2, 21.0),
    (2, 15.0),
    (2, 24.0),
    (2, -18.0),
];
pub const APSK32_STEP_RAD: f64 = PI / 24.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ApskRing {
    pub points: u32,
    pub radius: f64,
    pub phase_rad: f64,
}

pub fn apsk(rings: &[ApskRing]) -> Result<Constellation, ConstellationError> {
    let m = rings
        .iter()
        .map(|r| r.points)
        .fold(0u32, u32::saturating_add);
    let sane = !rings.is_empty()
        && rings
            .iter()
            .all(|r| r.points > 0 && r.radius.is_finite() && r.radius > 0.0);
    check_order("APSK", m, sane)?;
    let mut points = Vec::with_capacity(m as usize);
    for ring in rings {
        points.extend((0..ring.points).map(|k| polar(ring.radius, ring.phase_rad, k, ring.points)));
    }
    let labels = label_by_descent(&points);
    Constellation::from_points(points, labels)
}

/// The DVB-S2 16APSK of EN 302 307-1 with outer to inner radius `gamma`, labelled as the
/// standard labels it.
pub fn apsk16_dvbs2(gamma: f64) -> Result<Constellation, ConstellationError> {
    if !(gamma.is_finite() && gamma > 1.0) {
        return Err(ConstellationError::UnsupportedOrder {
            family: "APSK",
            m: 16,
        });
    }
    standard_labelled(&[1.0, gamma], &APSK16_LABELS, APSK16_STEP_RAD)
}

/// The DVB-S2 32APSK of EN 302 307-1 with middle and outer to inner radii `gamma1` and
/// `gamma2`, labelled as the standard labels it.
pub fn apsk32_dvbs2(gamma1: f64, gamma2: f64) -> Result<Constellation, ConstellationError> {
    if !(gamma1.is_finite() && gamma2.is_finite() && gamma1 > 1.0 && gamma2 > gamma1) {
        return Err(ConstellationError::UnsupportedOrder {
            family: "APSK",
            m: 32,
        });
    }
    standard_labelled(&[1.0, gamma1, gamma2], &APSK32_LABELS, APSK32_STEP_RAD)
}

fn standard_labelled(
    radii: &[f64],
    labels: &[(usize, f64)],
    step_rad: f64,
) -> Result<Constellation, ConstellationError> {
    let points = labels
        .iter()
        .map(|&(ring, steps)| narrow(Complex::from_polar(radii[ring], steps * step_rad)))
        .collect();
    Constellation::from_points(points, (0..labels.len() as u32).collect())
}
