use std::f64::consts::TAU;

use num_complex::Complex;

/// The symbol-rate line in the squared envelope, whose phase is the timing offset. The energy
/// is summed per phase of the symbol first, so each phase costs one rotation.
pub(super) fn square_law_line(filtered: &[Complex<f32>], sps: usize) -> Complex<f64> {
    (0..sps.min(filtered.len()))
        .map(|phase| {
            let energy: f64 = filtered[phase..]
                .iter()
                .step_by(sps)
                .map(|y| f64::from(y.norm_sqr()))
                .sum();
            Complex::from_polar(energy, -TAU * phase as f64 / sps as f64)
        })
        .sum()
}

#[must_use]
pub fn square_law_offset(filtered: &[Complex<f32>], sps: usize) -> f64 {
    let usable = filtered.len() - filtered.len() % sps;
    let acc = square_law_line(&filtered[..usable], sps);
    if acc.norm() <= 0.0 {
        return 0.0;
    }
    let tau = -acc.arg() / TAU * sps as f64;
    tau.rem_euclid(sps as f64)
}
