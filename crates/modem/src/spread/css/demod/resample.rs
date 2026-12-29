use std::f64::consts::TAU;

use num_complex::Complex;
use sdrmm_dsp::math::special::{bessel_i0, sinc};

use super::CssDemod;

pub(super) const HALF_TAPS: usize = 16;

const PHASES: usize = 256;

const KAISER_BETA: f64 = 8.0;

/// A window stretched by the clock needs at most one extra sample per this many chips.
const STRETCH_SLACK: usize = 256;

const SOURCE_PAD: usize = 8;

#[derive(Clone, Debug)]
pub(super) struct Interpolator {
    table: Vec<f32>,
}

impl Interpolator {
    pub(super) fn new() -> Self {
        let taps = 2 * HALF_TAPS;
        let mut table = Vec::with_capacity((PHASES + 1) * taps);
        for phase in 0..=PHASES {
            let fraction = phase as f64 / PHASES as f64;
            let row: Vec<f64> = (0..taps)
                .map(|i| kernel(fraction + (HALF_TAPS - 1) as f64 - i as f64))
                .collect();
            let gain: f64 = row.iter().sum();
            table.extend(row.iter().map(|w| (w / gain) as f32));
        }
        Self { table }
    }

    fn row(&self, fraction: f64) -> &[f32] {
        let taps = 2 * HALF_TAPS;
        let phase = (fraction * PHASES as f64).round() as usize;
        &self.table[phase * taps..(phase + 1) * taps]
    }
}

fn kernel(x: f64) -> f64 {
    let ratio = x / HALF_TAPS as f64;
    if ratio.abs() >= 1.0 {
        return 0.0;
    }
    sinc(x) * bessel_i0(KAISER_BETA * (1.0 - ratio * ratio).sqrt()) / bessel_i0(KAISER_BETA)
}

pub(super) fn source_len(chips: usize) -> usize {
    chips + chips / STRETCH_SLACK + 2 * HALF_TAPS + SOURCE_PAD
}

impl CssDemod {
    pub(super) fn load_resampled(
        &mut self,
        iq: &[Complex<f32>],
        start: f64,
        spin: f64,
        rate: f64,
    ) -> bool {
        let n = self.window.len();
        let first = start.floor() as i64 - HALF_TAPS as i64 + 1;
        let last = (start + (n - 1) as f64 * rate).floor() as i64 + HALF_TAPS as i64;
        let span = usize::try_from(last - first + 1).unwrap_or(usize::MAX);
        if span > self.source.len() {
            return false;
        }
        self.derotate_source(iq, first, span, start, spin);
        for u in 0..n {
            let t = start + u as f64 * rate - first as f64;
            let base = t.floor();
            let row = self.interpolator.row(t - base);
            let from = base as usize + 1 - HALF_TAPS;
            self.window[u] = dot_real_complex(row, &self.source[from..from + 2 * HALF_TAPS]);
        }
        true
    }

    fn derotate_source(
        &mut self,
        iq: &[Complex<f32>],
        first: i64,
        span: usize,
        start: f64,
        spin: f64,
    ) {
        let n = self.window.len() as f64;
        let step = Complex::from_polar(1.0, -TAU * spin / n);
        let mut turn = Complex::from_polar(1.0, -TAU * spin * (first as f64 - start) / n);
        if first >= 0 && (first as usize).saturating_add(span) <= iq.len() {
            let from = first as usize;
            for (slot, &sample) in self.source[..span].iter_mut().zip(&iq[from..from + span]) {
                *slot = sample * Complex::new(turn.re as f32, turn.im as f32);
                turn *= step;
            }
            return;
        }
        for (i, slot) in self.source[..span].iter_mut().enumerate() {
            let sample: Complex<f32> = usize::try_from(first + i as i64)
                .ok()
                .and_then(|at| iq.get(at))
                .copied()
                .unwrap_or_default();
            *slot = sample * Complex::new(turn.re as f32, turn.im as f32);
            turn *= step;
        }
    }
}

fn dot_real_complex(weights: &[f32], samples: &[Complex<f32>]) -> Complex<f32> {
    #[cfg(target_arch = "aarch64")]
    {
        use std::arch::aarch64::{vaddvq_f32, vdupq_n_f32, vfmaq_f32, vld1q_f32, vld2q_f32};
        let len = weights.len().min(samples.len());
        let n = len & !3;
        let mut i = 0;
        let (mut re, mut im) = unsafe {
            let mut ar = vdupq_n_f32(0.0);
            let mut ai = vdupq_n_f32(0.0);
            let wp = weights.as_ptr();
            let sp = samples.as_ptr().cast::<f32>();
            while i < n {
                let w = vld1q_f32(wp.add(i));
                let s = vld2q_f32(sp.add(2 * i));
                ar = vfmaq_f32(ar, s.0, w);
                ai = vfmaq_f32(ai, s.1, w);
                i += 4;
            }
            (vaddvq_f32(ar), vaddvq_f32(ai))
        };
        for (&w, &s) in weights[i..len].iter().zip(&samples[i..len]) {
            re += s.re * w;
            im += s.im * w;
        }
        Complex::new(re, im)
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let mut re = 0.0f32;
        let mut im = 0.0f32;
        for (&w, &s) in weights.iter().zip(samples) {
            re += s.re * w;
            im += s.im * w;
        }
        Complex::new(re, im)
    }
}
