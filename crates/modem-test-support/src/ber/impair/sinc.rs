use std::f64::consts::PI;

use num_complex::Complex;

const HALF: i64 = 16;
const TAPS: usize = 2 * HALF as usize;

/// The Blackman-windowed sinc taps that read a signal at one instant. A delay that holds still
/// reads every sample through the same taps, so they are worked out once and slid along with
/// [`Self::read`] instead of costing a sine and two cosines per tap per sample.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SincTaps {
    first: i64,
    weights: [f64; TAPS],
}

impl SincTaps {
    /// The taps that read instant `t`.
    pub(crate) fn at(t: f64) -> Self {
        let first = t.floor() as i64 - HALF + 1;
        let weights = std::array::from_fn(|j| {
            let u = (first + j as i64) as f64 - t;
            sinc(u) * blackman(u)
        });
        Self { first, weights }
    }

    /// `x` read at the instant these taps were made for, moved on by `shift` samples. Taps that
    /// fall off either end of `x` read silence.
    pub(crate) fn read(&self, x: &[Complex<f32>], shift: i64) -> Complex<f32> {
        let start = self.first + shift;
        let skipped = usize::try_from(-start).unwrap_or(0);
        let from = usize::try_from(start).unwrap_or(0);
        let samples = x.get(from..).unwrap_or_default();
        let mut re = 0.0f64;
        let mut im = 0.0f64;
        for (s, w) in samples.iter().zip(self.weights.iter().skip(skipped)) {
            re += f64::from(s.re) * w;
            im += f64::from(s.im) * w;
        }
        Complex::new(re as f32, im as f32)
    }
}

pub(crate) fn interp(x: &[Complex<f32>], t: f64) -> Complex<f32> {
    SincTaps::at(t).read(x, 0)
}

#[cfg(test)]
pub(crate) fn edge_guard() -> usize {
    HALF as usize
}

fn sinc(u: f64) -> f64 {
    if u.abs() < 1e-12 {
        return 1.0;
    }
    let p = PI * u;
    p.sin() / p
}

fn blackman(u: f64) -> f64 {
    let r = u / HALF as f64;
    0.42 + 0.5 * (PI * r).cos() + 0.08 * (2.0 * PI * r).cos()
}

#[cfg(test)]
mod tests {
    use num_complex::Complex;

    use super::{HALF, SincTaps, blackman, edge_guard, interp, sinc};
    use crate::ber::impair::testutil::tone;

    #[test]
    fn interpolates_a_tone_to_its_analytic_value() {
        let f = 0.21;
        let x = tone(f, 512);
        let guard = edge_guard() as f64;
        for k in 0..200 {
            let t = guard + f64::from(k) * (512.0 - 2.0 * guard) / 200.0;
            let got = interp(&x, t);
            let phase = 2.0 * std::f64::consts::PI * f * t;
            let want = Complex::new(phase.cos(), phase.sin());
            let err = ((f64::from(got.re) - want.re).powi(2)
                + (f64::from(got.im) - want.im).powi(2))
            .sqrt();
            assert!(err < 3e-4, "t={t}: err {err}");
        }
    }

    #[test]
    fn integer_instants_reproduce_the_samples() {
        let x = tone(0.13, 256);
        for n in edge_guard()..256 - edge_guard() {
            let got = interp(&x, n as f64);
            assert!((got - x[n]).norm() < 2e-6, "n={n}");
        }
    }

    fn per_tap_interp(x: &[Complex<f32>], t: f64) -> Complex<f32> {
        let base = t.floor() as i64;
        let mut re = 0.0f64;
        let mut im = 0.0f64;
        for m in (base - HALF + 1)..=(base + HALF) {
            let Some(s) = usize::try_from(m).ok().and_then(|i| x.get(i)) else {
                continue;
            };
            let u = m as f64 - t;
            let w = sinc(u) * blackman(u);
            re += f64::from(s.re) * w;
            im += f64::from(s.im) * w;
        }
        Complex::new(re as f32, im as f32)
    }

    #[test]
    fn taps_read_bit_for_bit_what_a_fresh_window_per_instant_reads() {
        let x = tone(0.17, 96);
        for k in -40..140 {
            let t = f64::from(k) * 0.731 - 3.0;
            assert_eq!(interp(&x, t), per_tap_interp(&x, t), "t={t}");
        }
    }

    #[test]
    fn slid_taps_read_every_instant_a_fixed_fraction_apart() {
        let x = tone(0.17, 128);
        for delay in [0.0, 0.415, 3.37, 17.5] {
            let taps = SincTaps::at(-delay);
            for n in -20i32..148 {
                let fresh = per_tap_interp(&x, f64::from(n) - delay);
                let slid = taps.read(&x, i64::from(n));
                assert!((slid - fresh).norm() < 1e-6, "delay {delay}, n {n}");
            }
        }
    }
}
