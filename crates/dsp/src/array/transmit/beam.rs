use num_complex::Complex;

use crate::array::beamform::{BeamError, WeightSet};
use crate::array::manifold::{Direction, Manifold};
use crate::math::linalg::{LinalgError, MAX_ORDER};

pub const MAX_TRANSMIT_NULLS: usize = 3;

const ZERO: Complex<f32> = Complex::new(0.0, 0.0);
/// Share of the aimed beam's energy that must survive the nulls.
const MAIN_LOBE_FLOOR: f32 = 1e-3;
/// Share of a null's energy that must lie outside the nulls placed before it.
const DISTINCT_FLOOR: f32 = 1e-6;

fn inner(u: &[Complex<f32>], v: &[Complex<f32>]) -> Complex<f32> {
    u.iter().zip(v).map(|(a, b)| a.conj() * b).sum()
}

fn energy(v: &[Complex<f32>]) -> f32 {
    v.iter().map(Complex::norm_sqr).sum()
}

fn remove(from: &mut [Complex<f32>], unit: &[Complex<f32>]) {
    let along = inner(unit, from);
    for (value, q) in from.iter_mut().zip(unit) {
        *value -= q * along;
    }
}

fn full_drive(weights: &mut [Complex<f32>]) -> Result<(), BeamError> {
    let peak = weights.iter().map(|w| w.norm()).fold(0.0f32, f32::max);
    if !(peak.is_finite() && peak > 0.0) {
        return Err(BeamError::Diverged);
    }
    for weight in weights {
        *weight /= peak;
    }
    Ok(())
}

/// The drive of each element, `x[n] = w[n] * s`, that puts the beam on `aim` and a null on each
/// of `nulls`, the strongest element at full scale. An element's far field towards a direction
/// carries the phase a wave from there arrives with, so the weights that receive from a
/// direction also send to it.
pub fn transmit_weights(
    manifold: &Manifold,
    freq_hz: f64,
    aim: Direction,
    nulls: &[Direction],
    out: &mut WeightSet,
) -> Result<(), BeamError> {
    let n = manifold.len();
    if !(2..=MAX_ORDER).contains(&n) {
        return Err(BeamError::Lanes(n));
    }
    if !(freq_hz.is_finite() && freq_hz > 0.0) {
        return Err(BeamError::Setting("frequency"));
    }
    if nulls.len() > MAX_TRANSMIT_NULLS.min(n - 1) {
        return Err(BeamError::TooManyConstraints(MAX_TRANSMIT_NULLS.min(n - 1)));
    }
    let mut weights = [ZERO; MAX_ORDER];
    let mut vector = [ZERO; MAX_ORDER];
    manifold.steer(freq_hz, aim, &mut vector[..n]);
    for (weight, a) in weights.iter_mut().zip(&vector[..n]) {
        *weight = a.conj();
    }
    let aimed = energy(&weights[..n]);
    let mut basis = [[ZERO; MAX_ORDER]; MAX_TRANSMIT_NULLS];
    let mut placed = 0;
    for (index, null) in nulls.iter().enumerate() {
        manifold.steer(freq_hz, *null, &mut vector[..n]);
        let unit = &mut basis[placed];
        for (value, a) in unit.iter_mut().zip(&vector[..n]) {
            *value = a.conj();
        }
        let whole = energy(&unit[..n]);
        let (before, rest) = basis.split_at_mut(placed);
        let unit = &mut rest[0][..n];
        for earlier in before.iter() {
            remove(unit, &earlier[..n]);
        }
        let left = energy(unit);
        if !left.is_finite() {
            return Err(LinalgError::NonFinite.into());
        }
        if left <= DISTINCT_FLOOR * whole {
            continue;
        }
        let scale = left.sqrt().recip();
        for value in unit.iter_mut() {
            *value *= scale;
        }
        remove(&mut weights[..n], unit);
        placed += 1;
        if energy(&weights[..n]) <= MAIN_LOBE_FLOOR * aimed {
            return Err(BeamError::NullInMainLobe(index));
        }
    }
    full_drive(&mut weights[..n])?;
    *out = WeightSet::zeros(n);
    out.as_mut_slice().copy_from_slice(&weights[..n]);
    Ok(())
}

/// The weights of stream `layer` beside the stream on `first`: each stream lies across every
/// one before it, so none leaks into another's beam, its strongest element at full scale.
/// Layer 0 is `first` itself.
pub fn layer_weights(
    first: &WeightSet,
    layer: usize,
    out: &mut WeightSet,
) -> Result<(), BeamError> {
    let n = first.len();
    if !(2..=MAX_ORDER).contains(&n) {
        return Err(BeamError::Lanes(n));
    }
    if layer >= n {
        return Err(BeamError::TooManyConstraints(n - 1));
    }
    let mut basis = [[ZERO; MAX_ORDER]; MAX_ORDER];
    let mut held = 0;
    for candidate in 0..=n {
        let mut next = [ZERO; MAX_ORDER];
        match candidate.checked_sub(1) {
            None => next[..n].copy_from_slice(first.as_slice()),
            Some(element) => next[element] = Complex::new(1.0, 0.0),
        }
        for unit in &basis[..held] {
            remove(&mut next[..n], &unit[..n]);
        }
        let left = energy(&next[..n]);
        if !(left.is_finite() && left > MAIN_LOBE_FLOOR) {
            if candidate == 0 {
                return Err(BeamError::Diverged);
            }
            continue;
        }
        for value in &mut next[..n] {
            *value /= left.sqrt();
        }
        basis[held] = next;
        if held == layer {
            *out = WeightSet::zeros(n);
            out.as_mut_slice().copy_from_slice(&next[..n]);
            return full_drive(out.as_mut_slice());
        }
        held += 1;
    }
    Err(BeamError::Diverged)
}

/// What each element is fed so that, after its chain's own gain and phase, it radiates
/// `weights`: every weight over its chain, the strongest back at full scale.
pub fn element_drive(
    weights: &WeightSet,
    chains: &[Complex<f32>],
    out: &mut WeightSet,
) -> Result<(), BeamError> {
    let n = weights.len();
    if chains.len() != n {
        return Err(BeamError::Lanes(chains.len()));
    }
    if chains
        .iter()
        .any(|chain| !(chain.is_finite() && chain.norm_sqr() > 0.0))
    {
        return Err(BeamError::Setting("chain"));
    }
    *out = WeightSet::zeros(n);
    for ((drive, weight), chain) in out
        .as_mut_slice()
        .iter_mut()
        .zip(weights.as_slice())
        .zip(chains)
    {
        *drive = weight / chain;
    }
    full_drive(out.as_mut_slice())
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use super::*;
    use crate::array::manifold::{Geometry, LIGHT_SPEED_M_S, Vec3, Winding};

    const FREQ: f64 = 868e6;

    fn half_wave_pair() -> Manifold {
        let spacing = LIGHT_SPEED_M_S / FREQ / 2.0;
        Manifold::ideal(Geometry::ula(spacing, 2, 90.0).unwrap())
    }

    #[test]
    fn layers_lie_across_each_other_at_full_scale() {
        let mut first = WeightSet::zeros(4);
        transmit_weights(&ring(4), FREQ, Direction::horizon(40.0), &[], &mut first).unwrap();
        let mut layers = vec![WeightSet::zeros(4); 4];
        for (layer, out) in layers.iter_mut().enumerate() {
            layer_weights(&first, layer, out).unwrap();
            let peak = out.as_slice().iter().map(|w| w.norm()).fold(0.0, f32::max);
            assert!((peak - 1.0).abs() < 1e-5);
        }
        for (a, b) in layers[0].as_slice().iter().zip(first.as_slice()) {
            assert!((a - b).norm() < 1e-5);
        }
        for a in 0..4 {
            for b in 0..a {
                let leak = inner(layers[a].as_slice(), layers[b].as_slice()).norm();
                assert!(leak < 1e-4, "{a} {b} {leak}");
            }
        }
        let mut out = WeightSet::zeros(4);
        assert!(layer_weights(&first, 4, &mut out).is_err());
        assert!(layer_weights(&WeightSet::zeros(4), 1, &mut out).is_err());
    }

    fn ring(elements: usize) -> Manifold {
        Manifold::ideal(Geometry::uca(0.2, elements, 0.0, Winding::Clockwise).unwrap())
    }

    /// The field a far observer towards `azimuth_deg` sees, from the path length to each
    /// element alone.
    fn far_field(manifold: &Manifold, weights: &WeightSet, azimuth_deg: f64) -> f64 {
        let range = 10_000.0;
        let (sin, cos) = azimuth_deg.to_radians().sin_cos();
        let observer = Vec3::new(range * sin, range * cos, 0.0);
        let k = TAU * FREQ / LIGHT_SPEED_M_S;
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for (weight, position) in weights
            .as_slice()
            .iter()
            .zip(manifold.geometry().positions())
        {
            let phase = -k * observer.minus(*position).norm();
            let (s, c) = phase.sin_cos();
            re += f64::from(weight.re) * c - f64::from(weight.im) * s;
            im += f64::from(weight.re) * s + f64::from(weight.im) * c;
        }
        re.hypot(im)
    }

    fn strongest(manifold: &Manifold, weights: &WeightSet) -> f64 {
        (0..360)
            .map(f64::from)
            .max_by(|a, b| {
                far_field(manifold, weights, *a).total_cmp(&far_field(manifold, weights, *b))
            })
            .unwrap()
    }

    #[test]
    fn the_beam_lands_where_it_is_aimed() {
        let manifold = ring(5);
        let mut weights = WeightSet::zeros(5);
        for aim in [0.0, 73.0, 181.0, 300.0] {
            transmit_weights(&manifold, FREQ, Direction::horizon(aim), &[], &mut weights).unwrap();
            assert_eq!(strongest(&manifold, &weights), aim);
            assert!((far_field(&manifold, &weights, aim) - 5.0).abs() < 1e-3);
            assert!(
                weights
                    .as_slice()
                    .iter()
                    .all(|w| (w.norm() - 1.0).abs() < 1e-6)
            );
        }
    }

    #[test]
    fn two_elements_hold_one_null() {
        let manifold = half_wave_pair();
        let mut weights = WeightSet::zeros(2);
        transmit_weights(
            &manifold,
            FREQ,
            Direction::horizon(0.0),
            &[Direction::horizon(90.0)],
            &mut weights,
        )
        .unwrap();
        assert!(far_field(&manifold, &weights, 90.0) < 1e-3);
        assert!(far_field(&manifold, &weights, 0.0) > 1.9);
        let peak = weights
            .as_slice()
            .iter()
            .map(|w| w.norm())
            .fold(0.0, f32::max);
        assert!((peak - 1.0).abs() < 1e-6);
    }

    #[test]
    fn nulls_are_deep_and_a_repeated_one_costs_nothing() {
        let manifold = ring(5);
        let mut weights = WeightSet::zeros(5);
        let nulls = [
            Direction::horizon(200.0),
            Direction::horizon(200.0),
            Direction::horizon(120.0),
        ];
        transmit_weights(
            &manifold,
            FREQ,
            Direction::horizon(30.0),
            &nulls,
            &mut weights,
        )
        .unwrap();
        assert!(far_field(&manifold, &weights, 200.0) < 1e-3);
        assert!(far_field(&manifold, &weights, 120.0) < 1e-3);
        assert!(far_field(&manifold, &weights, 30.0) > 2.0);
    }

    #[test]
    fn a_null_on_the_aim_and_too_many_nulls_are_refused() {
        let manifold = half_wave_pair();
        let mut weights = WeightSet::zeros(2);
        assert_eq!(
            transmit_weights(
                &manifold,
                FREQ,
                Direction::horizon(40.0),
                &[Direction::horizon(40.0)],
                &mut weights
            ),
            Err(BeamError::NullInMainLobe(0))
        );
        assert_eq!(
            transmit_weights(
                &manifold,
                FREQ,
                Direction::horizon(0.0),
                &[Direction::horizon(90.0), Direction::horizon(180.0)],
                &mut weights
            ),
            Err(BeamError::TooManyConstraints(1))
        );
        assert_eq!(
            transmit_weights(&manifold, 0.0, Direction::horizon(0.0), &[], &mut weights),
            Err(BeamError::Setting("frequency"))
        );
    }

    #[test]
    fn the_drive_undoes_each_chain() {
        let manifold = ring(4);
        let mut weights = WeightSet::zeros(4);
        transmit_weights(&manifold, FREQ, Direction::horizon(50.0), &[], &mut weights).unwrap();
        let chains = [
            Complex::new(1.0, 0.0),
            Complex::from_polar(0.5, 1.1),
            Complex::from_polar(1.4, -2.0),
            Complex::from_polar(0.9, 0.3),
        ];
        let mut drive = WeightSet::zeros(4);
        element_drive(&weights, &chains, &mut drive).unwrap();
        let mut radiated = WeightSet::zeros(4);
        for ((out, fed), chain) in radiated
            .as_mut_slice()
            .iter_mut()
            .zip(drive.as_slice())
            .zip(&chains)
        {
            *out = fed * chain;
        }
        assert_eq!(strongest(&manifold, &radiated), 50.0);
        let peak = drive
            .as_slice()
            .iter()
            .map(|w| w.norm())
            .fold(0.0, f32::max);
        assert!((peak - 1.0).abs() < 1e-6);
        assert_eq!(
            element_drive(&weights, &chains[..3], &mut drive),
            Err(BeamError::Lanes(3))
        );
        assert_eq!(
            element_drive(&weights, &[ZERO; 4], &mut drive),
            Err(BeamError::Setting("chain"))
        );
    }
}
