use num_complex::Complex;

use crate::array::beamform::WeightSet;
use crate::array::manifold::{Direction, Manifold};
use crate::math::linalg::MAX_ORDER;

const ONE: Complex<f32> = Complex::new(1.0, 0.0);
const ZERO: Complex<f32> = Complex::new(0.0, 0.0);
const QUARTERS: usize = 4;
/// How far the first element alone must lift the probe over its silent floor.
const MIN_RISE: f32 = 4.0;
/// How far the two halves of a turn may disagree, as a share of their mean. Opposite turns
/// always sum to the same power, so more than this means the reading moved under the turn: a
/// hole in what was sent, a probe driven too hard, a path that changed. This much bends a
/// chain by under 3 degrees, which leaves a null 26 dB deep.
const STEADY: f32 = 0.05;

/// One stretch of a rotating-element calibration: what the array sends while the probe
/// measures power.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RevStep {
    Silent,
    Alone,
    /// The first element and `element` together, `element` turned by `quarter` quarter turns.
    Pair {
        element: usize,
        quarter: usize,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RevError {
    #[error("{0} power readings do not fit this array")]
    Steps(usize),
    #[error("the probe does not hear the array")]
    Quiet,
    #[error("the probe's reading moved while an element turned")]
    Unsteady,
}

/// How many stretches calibrating `elements` takes.
#[must_use]
pub const fn rev_steps(elements: usize) -> usize {
    2 + QUARTERS * elements.saturating_sub(1)
}

#[must_use]
pub const fn rev_step(index: usize, elements: usize) -> Option<RevStep> {
    if index >= rev_steps(elements) {
        return None;
    }
    Some(match index {
        0 => RevStep::Silent,
        1 => RevStep::Alone,
        _ => RevStep::Pair {
            element: 1 + (index - 2) / QUARTERS,
            quarter: (index - 2) % QUARTERS,
        },
    })
}

fn quarter_turn(quarter: usize) -> Complex<f32> {
    match quarter % QUARTERS {
        0 => ONE,
        1 => Complex::new(0.0, 1.0),
        2 => Complex::new(-1.0, 0.0),
        _ => Complex::new(0.0, -1.0),
    }
}

/// What every element is fed during `step`.
#[must_use]
pub fn rev_drive(step: RevStep, elements: usize) -> WeightSet {
    let mut drive = WeightSet::zeros(elements);
    let slots = drive.as_mut_slice();
    match step {
        RevStep::Silent => {}
        RevStep::Alone => {
            if let Some(first) = slots.first_mut() {
                *first = ONE;
            }
        }
        RevStep::Pair { element, quarter } => {
            if let Some(first) = slots.first_mut() {
                *first = ONE;
            }
            if let Some(turned) = slots.get_mut(element) {
                *turned = quarter_turn(quarter);
            }
        }
    }
    drive
}

/// Each element's path to the probe against the first element's, from the power the probe
/// measured in every stretch, in `rev_step` order. Power alone carries it: turning one element
/// against another moves their sum, and four turns give the angle between them.
pub fn rev_chains(powers: &[f32], out: &mut [Complex<f32>]) -> Result<(), RevError> {
    let elements = out.len();
    if !(2..=MAX_ORDER).contains(&elements)
        || powers.len() != rev_steps(elements)
        || powers.iter().any(|power| !power.is_finite())
    {
        return Err(RevError::Steps(powers.len()));
    }
    let floor = powers[0].max(0.0);
    let first = powers[1] - floor;
    if powers[1] < MIN_RISE * floor || first <= 0.0 {
        return Err(RevError::Quiet);
    }
    out[0] = ONE;
    for (element, turns) in powers[2..].as_chunks::<QUARTERS>().0.iter().enumerate() {
        let (straight, square) = (turns[0] + turns[2], turns[1] + turns[3]);
        if (straight - square).abs() > STEADY * (straight + square) / 2.0 {
            return Err(RevError::Unsteady);
        }
        let cross = Complex::new(turns[0] - turns[2], turns[3] - turns[1]) / 4.0;
        out[element + 1] = cross / first;
    }
    Ok(())
}

/// Takes the path from each element to a far probe towards `probe` out of `chains`, leaving
/// what each element's own chain does against the first.
pub fn rev_far_field(
    manifold: &Manifold,
    freq_hz: f64,
    probe: Direction,
    chains: &mut [Complex<f32>],
) {
    let n = chains.len().min(MAX_ORDER);
    let mut path = [ZERO; MAX_ORDER];
    manifold.steer(freq_hz, probe, &mut path[..n]);
    let reference = path[0];
    for (chain, towards) in chains.iter_mut().zip(&path[..n]) {
        *chain *= reference * towards.conj();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::array::manifold::{Geometry, Winding};

    fn measured(paths: &[Complex<f32>], noise: f32) -> Vec<f32> {
        (0..rev_steps(paths.len()))
            .map(|index| {
                let drive = rev_drive(rev_step(index, paths.len()).unwrap(), paths.len());
                drive.response(paths).norm_sqr() + noise
            })
            .collect()
    }

    #[test]
    fn steps_walk_every_element_through_four_turns() {
        assert_eq!(rev_steps(2), 6);
        assert_eq!(rev_steps(4), 14);
        assert_eq!(rev_step(0, 3), Some(RevStep::Silent));
        assert_eq!(rev_step(1, 3), Some(RevStep::Alone));
        assert_eq!(
            rev_step(2, 3),
            Some(RevStep::Pair {
                element: 1,
                quarter: 0
            })
        );
        assert_eq!(
            rev_step(9, 3),
            Some(RevStep::Pair {
                element: 2,
                quarter: 3
            })
        );
        assert_eq!(rev_step(10, 3), None);
        let drive = rev_drive(
            RevStep::Pair {
                element: 2,
                quarter: 1,
            },
            3,
        );
        assert_eq!(drive.as_slice(), &[ONE, ZERO, Complex::new(0.0, 1.0)]);
    }

    #[test]
    fn power_alone_recovers_each_path_through_noise() {
        let paths = [
            Complex::from_polar(0.8, 0.4),
            Complex::from_polar(0.5, -1.9),
            Complex::from_polar(1.1, 2.7),
        ];
        let mut chains = [ZERO; 3];
        rev_chains(&measured(&paths, 0.01), &mut chains).unwrap();
        for (found, path) in chains.iter().zip(&paths) {
            assert!((found - path / paths[0]).norm() < 1e-4, "{found} {path}");
        }
    }

    #[test]
    fn a_deaf_probe_and_a_wrong_count_are_refused() {
        let mut chains = [ZERO; 2];
        assert_eq!(
            rev_chains(&[1.0, 1.5, 1.0, 1.0, 1.0, 1.0], &mut chains),
            Err(RevError::Quiet)
        );
        assert_eq!(rev_chains(&[0.0; 5], &mut chains), Err(RevError::Steps(5)));
        assert_eq!(
            rev_chains(&[0.0, 1.0, f32::NAN, 0.0, 0.0, 0.0], &mut chains),
            Err(RevError::Steps(6))
        );
    }

    #[test]
    fn a_reading_that_moved_under_a_turn_is_refused() {
        let paths = [ONE, Complex::from_polar(0.9, 0.3)];
        let mut late = measured(&paths, 0.0);
        late.rotate_right(1);
        late[0] = 0.0;
        late[1] = 1.0;
        let mut chains = [ZERO; 2];
        assert_eq!(rev_chains(&late, &mut chains), Err(RevError::Unsteady));
    }

    #[test]
    fn a_dip_that_would_bend_a_chain_is_refused() {
        let paths = [ONE, Complex::from_polar(0.9, 0.3)];
        let mut chains = [ZERO; 2];
        for dipped in [2, 3, 5] {
            let mut powers = measured(&paths, 0.01);
            powers[dipped] *= 0.8;
            assert_eq!(
                rev_chains(&powers, &mut chains),
                Err(RevError::Unsteady),
                "reading {dipped}"
            );
        }
    }

    #[test]
    fn readings_that_wander_by_a_hundredth_are_taken() {
        let paths = [ONE, Complex::from_polar(0.9, 0.3)];
        let mut powers = measured(&paths, 0.25);
        for (power, wander) in powers.iter_mut().zip([1.0, 0.99, 1.01, 0.99, 1.01, 1.0]) {
            *power *= wander;
        }
        let mut chains = [ZERO; 2];
        rev_chains(&powers, &mut chains).unwrap();
        let off = (chains[1] / paths[1]).arg().to_degrees();
        assert!(off.abs() < 1.5, "{off} degrees off");
    }

    #[test]
    fn the_far_field_path_comes_out_of_the_chains() {
        let manifold = Manifold::ideal(Geometry::uca(0.2, 4, 0.0, Winding::Clockwise).unwrap());
        let freq = 868e6;
        let probe = Direction::horizon(64.0);
        let own = [
            ONE,
            Complex::from_polar(0.7, 1.0),
            Complex::from_polar(1.2, -0.6),
            Complex::from_polar(0.9, 2.2),
        ];
        let mut path = [ZERO; 4];
        manifold.steer(freq, probe, &mut path);
        let seen: Vec<Complex<f32>> = own.iter().zip(&path).map(|(c, a)| c * a).collect();
        let mut chains: Vec<Complex<f32>> = seen.iter().map(|h| h / seen[0]).collect();
        rev_far_field(&manifold, freq, probe, &mut chains);
        for (found, chain) in chains.iter().zip(&own) {
            assert!((found - chain).norm() < 1e-5, "{found} {chain}");
        }
    }
}
