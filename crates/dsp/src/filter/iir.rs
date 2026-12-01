mod biquad;
mod dc_blocker;
mod deemphasis;
mod highpass;
mod iq_dc_blocker;
mod one_pole;
mod svf;

use std::f64::consts::TAU;

use num_complex::Complex;

pub use biquad::Biquad;
pub use dc_blocker::DcBlocker;
pub use deemphasis::{Deemphasis, Preemphasis, deemphasis_gain};
pub use highpass::Highpass;
pub use iq_dc_blocker::IqDcBlocker;
pub use one_pole::ComplexOnePole;
pub use svf::{Svf, SvfShape};

/// Samples the DC blockers run through their closed-form recursion at once.
const STRIDE: usize = 4;
/// Filter state below this is flushed to zero after each block. On silence a one-pole state
/// otherwise settles at a subnormal it never rounds away from, and x86 runs subnormal
/// arithmetic many times slower.
const DENORMAL_FLOOR: f32 = 1e-30;

/// `value`, or zero once it has decayed below `DENORMAL_FLOOR`.
#[must_use]
pub(crate) fn flush_denormal(value: f32) -> f32 {
    if value.abs() < DENORMAL_FLOOR {
        0.0
    } else {
        value
    }
}

/// [`flush_denormal`] on both parts of `value`.
#[must_use]
pub(crate) fn flush_denormal_iq(value: Complex<f32>) -> Complex<f32> {
    Complex::new(flush_denormal(value.re), flush_denormal(value.im))
}

#[must_use]
pub fn one_pole_coeff(rate: f64, tau_s: f64) -> f32 {
    (1.0 - (-1.0 / (rate * tau_s)).exp()) as f32
}

/// The one-pole coefficient whose corner sits at `corner_hz`.
fn corner_coeff(rate: f64, corner_hz: f64) -> f32 {
    one_pole_coeff(rate, 1.0 / (TAU * corner_hz))
}
