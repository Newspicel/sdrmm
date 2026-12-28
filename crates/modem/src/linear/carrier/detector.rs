use num_complex::Complex;
use sdrmm_dsp::fast_arg;

use crate::constellation::Constellation;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhaseDetector {
    DecisionDirected,
    MthPower { m: u32 },
}

impl PhaseDetector {
    #[must_use]
    pub fn error(self, y: Complex<f32>, table: &Constellation) -> f64 {
        if y.re == 0.0 && y.im == 0.0 {
            return 0.0;
        }
        match self {
            Self::DecisionDirected => {
                let x = table.nearest(y);
                if x.re == 0.0 && x.im == 0.0 {
                    return 0.0;
                }
                f64::from(fast_arg(y * x.conj()))
            }
            Self::MthPower { m } => Reference::default().strip(y, m, table).error(),
        }
    }
}

/// The table's first point with its modulation stripped, kept until the table or order changes.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Reference {
    point: Complex<f32>,
    order: u32,
    stripped: Complex<f32>,
}

impl Reference {
    pub(super) fn strip(&mut self, y: Complex<f32>, order: u32, table: &Constellation) -> Stripped {
        let point = table
            .points()
            .first()
            .copied()
            .unwrap_or(Complex::new(1.0, 0.0));
        if order != self.order || point != self.point {
            *self = Self {
                point,
                order,
                stripped: unit_power(point, order),
            };
        }
        let symbol = unit_power(y, order);
        Stripped {
            order,
            symbol,
            against: symbol * self.stripped.conj(),
        }
    }
}

/// A symbol with its modulation stripped, on its own and against the reference. Both are zero
/// for a symbol too weak to have a phase.
#[derive(Clone, Copy, Debug)]
pub(super) struct Stripped {
    pub(super) order: u32,
    pub(super) symbol: Complex<f32>,
    pub(super) against: Complex<f32>,
}

impl Stripped {
    pub(super) fn error(self) -> f64 {
        if self.against.norm_sqr() <= 0.0 {
            return 0.0;
        }
        f64::from(fast_arg(self.against)) / f64::from(self.order)
    }
}

/// `y` on the unit circle raised to the `m`-th power, which strips `m`-fold modulation. Zero
/// when its power is not a normal number, whose reciprocal would overflow.
fn unit_power(y: Complex<f32>, m: u32) -> Complex<f32> {
    let power = y.norm_sqr();
    if !power.is_normal() {
        return Complex::new(0.0, 0.0);
    }
    if m >= 2 && m.is_power_of_two() {
        let squared = y * y * power.recip();
        return (1..m.trailing_zeros()).fold(squared, |acc, _| acc * acc);
    }
    let unit = y / power.sqrt();
    (0..m).fold(Complex::new(1.0, 0.0), |acc, _| acc * unit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::constellation::tables;

    #[test]
    fn stripping_matches_the_angle_times_the_order() {
        for m in [2u32, 3, 4, 8] {
            for step in 0..64 {
                let angle = f64::from(step) * 0.098;
                for level in [1e-15, 0.7, 1e15] {
                    let y = Complex::from_polar(level, angle as f32);
                    let expected = Complex::from_polar(1.0, angle * f64::from(m));
                    let got = unit_power(y, m);
                    let error = Complex::new(f64::from(got.re), f64::from(got.im)) - expected;
                    assert!(error.norm() < 1e-5, "m {m} angle {angle} level {level}");
                }
            }
        }
    }

    #[test]
    fn a_symbol_without_a_usable_power_casts_no_vote() {
        let table = tables::psk(4).unwrap();
        for level in [0.0, f32::MIN_POSITIVE, 1e-25, 1e30, f32::INFINITY, f32::NAN] {
            for m in [2, 3, 4] {
                let error = PhaseDetector::MthPower { m }.error(Complex::new(level, level), &table);
                assert_eq!(error, 0.0, "m {m} level {level}");
            }
        }
    }
}
