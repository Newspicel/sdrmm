//! Acquisition from a block of raw samples: the pilot's frequency from a spectrum, and the
//! segment sync's place and drift from correlations summed over a few segments at a time.

use num_complex::Complex;
use sdrmm_dsp::math::{complex::scale_real_into, fft::Transform};
use sdrmm_modem::atsc::SEGMENT;

pub const FFT: usize = 8192;
/// Segments searched for the segment sync, in [`WINDOWS`] windows.
pub const SEGMENTS: usize = 48;
const WINDOWS: usize = 4;
/// Samples acquisition needs.
pub const SPAN: usize = (SEGMENTS + 1) * SEGMENT;
/// How far from nominal the pilot is looked for, as a fraction of the sample rate.
const PILOT_REACH: f64 = 60e3 / 10.762_237_762e6;
/// The sync peak must stand this far above the mean of all places. Data alone leaves each
/// place a sum of 96 squares, whose largest of 832 comes near 1.5 times the mean.
const PEAK_RATIO: f32 = 1.8;
/// The most sync drift believed, samples a segment: about 300 ppm.
const DRIFT_REACH: f32 = 0.25;

/// What acquisition found.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Found {
    /// Radians a symbol the pilot sits from a quarter of the sample rate below the centre.
    pub frequency: f32,
    /// Where the first whole segment's sync starts, in samples.
    pub sync: f64,
    /// Input samples per symbol.
    pub rate: f64,
    /// The gain that brings the mean power to `power`.
    pub gain: f32,
}

#[derive(Clone)]
pub struct Acquirer {
    transform: Transform,
    spectrum: Vec<Complex<f32>>,
    power: Vec<f32>,
    windows: Vec<[f32; SEGMENT]>,
    window: Vec<f32>,
}

impl Default for Acquirer {
    fn default() -> Self {
        Self::new()
    }
}

impl Acquirer {
    #[must_use]
    pub fn new() -> Self {
        Self {
            transform: Transform::forward(FFT),
            spectrum: vec![Complex::new(0.0, 0.0); FFT],
            power: vec![0.0; FFT],
            windows: vec![[0.0; SEGMENT]; WINDOWS],
            window: (0..FFT)
                .map(|n| {
                    let phase = std::f32::consts::TAU * n as f32 / FFT as f32;
                    0.5 - 0.5 * phase.cos()
                })
                .collect(),
        }
    }

    /// Looks for the pilot and the segment sync in `input`, which holds at least [`SPAN`]
    /// samples; mean power `power` is what the gain aims for.
    pub fn acquire(&mut self, input: &[Complex<f32>], power: f32) -> Option<Found> {
        let input = input.get(..SPAN)?;
        let mean = sum_norm_sqr(input) / SPAN as f32;
        if mean <= 0.0 || !mean.is_finite() {
            return None;
        }
        let (sync, rate) = self.segment_sync(input)?;
        let frequency = self.pilot(input)?;
        Some(Found {
            frequency,
            sync,
            rate,
            gain: (power / mean).sqrt(),
        })
    }

    fn pilot(&mut self, input: &[Complex<f32>]) -> Option<f32> {
        self.power.fill(0.0);
        for block in input.as_chunks::<FFT>().0 {
            scale_real_into(&mut self.spectrum, block, &self.window);
            self.transform.process(&mut self.spectrum);
            accumulate_power(&mut self.power, &self.spectrum);
        }
        let nominal = 3 * FFT / 4;
        let reach = (PILOT_REACH * FFT as f64).ceil() as usize;
        let peak = (nominal - reach..=nominal + reach)
            .max_by(|&a, &b| self.power[a].total_cmp(&self.power[b]))?;
        let neighbours = (self.power[peak - 1], self.power[peak], self.power[peak + 1]);
        let offset = peak as f32 - nominal as f32 + vertex(neighbours);
        Some(std::f32::consts::TAU * offset / FFT as f32)
    }

    /// The sync place in the first window and the samples per symbol its drift across the
    /// windows implies.
    fn segment_sync(&mut self, input: &[Complex<f32>]) -> Option<(f64, f64)> {
        let per_window = SEGMENTS / WINDOWS;
        for (index, window) in self.windows.iter_mut().enumerate() {
            window.fill(0.0);
            for segment in 0..per_window {
                let start = (index * per_window + segment) * SEGMENT;
                accumulate(&input[start..start + SEGMENT + 4], window);
            }
        }
        let mut total = [0.0f32; SEGMENT];
        for window in &self.windows {
            for (sum, &value) in total.iter_mut().zip(window) {
                *sum += value;
            }
        }
        let peak = (0..SEGMENT).max_by(|&a, &b| total[a].total_cmp(&total[b]))?;
        let mean = total.iter().sum::<f32>() / SEGMENT as f32;
        if total[peak] < PEAK_RATIO * mean {
            return None;
        }
        let places: [f32; WINDOWS] = std::array::from_fn(|i| refined(&self.windows[i], peak));
        let drift = slope(&places) / per_window as f32;
        if drift.abs() > DRIFT_REACH {
            return None;
        }
        let first = places[0] - drift * (per_window as f32 - 1.0) / 2.0;
        let sync = f64::from(first.rem_euclid(SEGMENT as f32));
        Some((sync, 1.0 + f64::from(drift) / SEGMENT as f64))
    }
}

fn sum_norm_sqr(input: &[Complex<f32>]) -> f32 {
    #[cfg(target_arch = "aarch64")]
    {
        use std::arch::aarch64::{vaddq_f32, vaddvq_f32, vdupq_n_f32, vfmaq_f32, vld1q_f32};
        let floats = input.len() * 2;
        let ptr = input.as_ptr().cast::<f32>();
        let mut i = 0;
        let mut sum = unsafe {
            let mut a0 = vdupq_n_f32(0.0);
            let mut a1 = vdupq_n_f32(0.0);
            let mut a2 = vdupq_n_f32(0.0);
            let mut a3 = vdupq_n_f32(0.0);
            while i + 16 <= floats {
                let v0 = vld1q_f32(ptr.add(i));
                let v1 = vld1q_f32(ptr.add(i + 4));
                let v2 = vld1q_f32(ptr.add(i + 8));
                let v3 = vld1q_f32(ptr.add(i + 12));
                a0 = vfmaq_f32(a0, v0, v0);
                a1 = vfmaq_f32(a1, v1, v1);
                a2 = vfmaq_f32(a2, v2, v2);
                a3 = vfmaq_f32(a3, v3, v3);
                i += 16;
            }
            vaddvq_f32(vaddq_f32(vaddq_f32(a0, a1), vaddq_f32(a2, a3)))
        };
        for sample in &input[i / 2..] {
            sum += sample.norm_sqr();
        }
        sum
    }
    #[cfg(not(target_arch = "aarch64"))]
    input.iter().map(Complex::norm_sqr).sum()
}

fn accumulate_power(power: &mut [f32], spectrum: &[Complex<f32>]) {
    #[cfg(target_arch = "aarch64")]
    let i = {
        use std::arch::aarch64::{vfmaq_f32, vld1q_f32, vld2q_f32, vst1q_f32};
        let mut i = 0usize;
        let len = power.len().min(spectrum.len());
        let pp = power.as_mut_ptr();
        let sp = spectrum.as_ptr().cast::<f32>();
        unsafe {
            while i + 4 <= len {
                let z = vld2q_f32(sp.add(2 * i));
                let p = vld1q_f32(pp.add(i));
                vst1q_f32(pp.add(i), vfmaq_f32(vfmaq_f32(p, z.0, z.0), z.1, z.1));
                i += 4;
            }
        }
        i
    };
    #[cfg(not(target_arch = "aarch64"))]
    let i = 0usize;
    for (p, bin) in power[i..].iter_mut().zip(&spectrum[i..]) {
        *p += bin.norm_sqr();
    }
}

/// Adds, for each place in a segment, the power of the segment sync correlation there.
fn accumulate(segment: &[Complex<f32>], sums: &mut [f32; SEGMENT]) {
    #[cfg(target_arch = "aarch64")]
    {
        accumulate_neon(segment, sums);
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let turn = |index: usize, z: Complex<f32>| match index & 3 {
            0 => z,
            1 => Complex::new(-z.im, z.re),
            2 => Complex::new(-z.re, -z.im),
            _ => Complex::new(z.im, -z.re),
        };
        let mut u0 = turn(0, segment[0]);
        let mut u1 = turn(1, segment[1]);
        let mut u2 = turn(2, segment[2]);
        for (place, sum) in sums.iter_mut().enumerate() {
            let u3 = turn(place + 3, segment[place + 3]);
            let corr = (u0 - u1) + (u3 - u2);
            *sum += 25.0 * corr.norm_sqr();
            u0 = u1;
            u1 = u2;
            u2 = u3;
        }
    }
}

#[cfg(target_arch = "aarch64")]
fn accumulate_neon(segment: &[Complex<f32>], sums: &mut [f32; SEGMENT]) {
    use std::arch::aarch64::{
        float32x4_t, uint32x4_t, vaddq_f32, vbslq_f32, vdupq_n_f32, veorq_u32, vextq_f32,
        vfmaq_f32, vld1q_f32, vld1q_u32, vld2q_f32, vmulq_f32, vreinterpretq_f32_u32,
        vreinterpretq_u32_f32, vst1q_f32, vsubq_f32,
    };
    const SIGN: u32 = 0x8000_0000;
    const EVEN_MASK: [u32; 4] = [u32::MAX, 0, u32::MAX, 0];
    const RE_SIGN: [u32; 4] = [0, SIGN, SIGN, 0];
    const IM_SIGN: [u32; 4] = [0, 0, SIGN, SIGN];

    #[inline(always)]
    unsafe fn load_turned(
        ptr: *const f32,
        even: uint32x4_t,
        re_sign: uint32x4_t,
        im_sign: uint32x4_t,
    ) -> (float32x4_t, float32x4_t) {
        unsafe {
            let z = vld2q_f32(ptr);
            let a = vbslq_f32(even, z.0, z.1);
            let b = vbslq_f32(even, z.1, z.0);
            let re = vreinterpretq_f32_u32(veorq_u32(vreinterpretq_u32_f32(a), re_sign));
            let im = vreinterpretq_f32_u32(veorq_u32(vreinterpretq_u32_f32(b), im_sign));
            (re, im)
        }
    }

    debug_assert!(segment.len() >= SEGMENT + 4);
    let sp = segment.as_ptr().cast::<f32>();
    let dp = sums.as_mut_ptr();
    unsafe {
        let even = vld1q_u32(EVEN_MASK.as_ptr());
        let re_sign = vld1q_u32(RE_SIGN.as_ptr());
        let im_sign = vld1q_u32(IM_SIGN.as_ptr());
        let scale = vdupq_n_f32(25.0);
        let (mut cur_re, mut cur_im) = load_turned(sp, even, re_sign, im_sign);
        let mut place = 0;
        while place < SEGMENT {
            let (next_re, next_im) = load_turned(sp.add(2 * (place + 4)), even, re_sign, im_sign);
            let u1_re = vextq_f32::<1>(cur_re, next_re);
            let u2_re = vextq_f32::<2>(cur_re, next_re);
            let u3_re = vextq_f32::<3>(cur_re, next_re);
            let u1_im = vextq_f32::<1>(cur_im, next_im);
            let u2_im = vextq_f32::<2>(cur_im, next_im);
            let u3_im = vextq_f32::<3>(cur_im, next_im);
            let c_re = vaddq_f32(vsubq_f32(cur_re, u1_re), vsubq_f32(u3_re, u2_re));
            let c_im = vaddq_f32(vsubq_f32(cur_im, u1_im), vsubq_f32(u3_im, u2_im));
            let p = vfmaq_f32(vmulq_f32(c_re, c_re), c_im, c_im);
            let acc = vld1q_f32(dp.add(place));
            vst1q_f32(dp.add(place), vfmaq_f32(acc, p, scale));
            cur_re = next_re;
            cur_im = next_im;
            place += 4;
        }
    }
}

/// The peak of `window` near `around`, to a fraction of a sample, unwrapped near it.
fn refined(window: &[f32; SEGMENT], around: usize) -> f32 {
    let at =
        |offset: isize| window[(around as isize + offset).rem_euclid(SEGMENT as isize) as usize];
    let best = (-4isize..=4)
        .max_by(|&a, &b| at(a).total_cmp(&at(b)))
        .unwrap_or(0);
    around as f32 + best as f32 + vertex((at(best - 1), at(best), at(best + 1)))
}

/// The offset of a parabola's vertex through three equally spaced values.
fn vertex((left, centre, right): (f32, f32, f32)) -> f32 {
    let curve = left - 2.0 * centre + right;
    if curve.abs() < f32::EPSILON {
        0.0
    } else {
        (0.5 * (left - right) / curve).clamp(-0.5, 0.5)
    }
}

/// The least squares slope of evenly spaced `values`.
fn slope(values: &[f32]) -> f32 {
    let n = values.len() as f32;
    let mean_x = (n - 1.0) / 2.0;
    let mean_y = values.iter().sum::<f32>() / n;
    let (mut num, mut den) = (0.0, 0.0);
    for (x, &y) in values.iter().enumerate() {
        let dx = x as f32 - mean_x;
        num += dx * (y - mean_y);
        den += dx * dx;
    }
    num / den
}
