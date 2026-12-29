use std::f64::consts::TAU;

use num_complex::Complex;

use crate::math::complex::widen;

const REBUILD_SAMPLES: usize = 1_024;

/// A sample a [`ToneCorrelator`] can take: real audio or complex baseband.
pub trait Correlated: Copy + Default {
    fn widen(self) -> Complex<f64>;

    /// The sample, or zero when it is not finite, so one bad sample cannot hold the sliding
    /// sum at NaN until the next rebuild.
    #[must_use]
    fn finite_or_zero(self) -> Self {
        let wide = self.widen();
        if wide.re.is_finite() && wide.im.is_finite() {
            self
        } else {
            Self::default()
        }
    }
}

impl Correlated for f32 {
    fn widen(self) -> Complex<f64> {
        Complex::new(f64::from(self), 0.0)
    }
}

impl Correlated for Complex<f32> {
    fn widen(self) -> Complex<f64> {
        widen(self)
    }
}

#[derive(Clone, Debug)]
pub struct ToneCorrelator<T = f32> {
    rot: Complex<f64>,
    exit: Complex<f64>,
    norm: f32,
    buf: Vec<T>,
    pos: usize,
    acc: Complex<f64>,
    since_rebuild: usize,
    rebuild_every: usize,
}

impl ToneCorrelator<f32> {
    #[must_use]
    pub fn new(sample_rate: f64, freq_hz: f64, window: usize) -> Self {
        assert!(sample_rate > 0.0, "sample rate must be positive");
        assert!(
            freq_hz > 0.0 && freq_hz < sample_rate / 2.0,
            "freq must lie inside the Nyquist band"
        );
        Self::build(sample_rate, freq_hz, window, 2.0)
    }

    /// Computes `plus.push(s) - minus.push(s)` across `input`, batching the square roots.
    pub fn process_pair_diff(plus: &mut Self, minus: &mut Self, input: &[f32], out: &mut Vec<f32>) {
        out.clear();
        out.reserve(input.len());
        if plus.buf.len() == minus.buf.len() && plus.pos == minus.pos {
            Self::process_pair_diff_aligned(plus, minus, input, out);
            return;
        }
        let p_norm = plus.norm;
        let m_norm = minus.norm;
        let mut idx = 0;
        let mut p_sq = [0.0f32; 4];
        let mut m_sq = [0.0f32; 4];
        while idx + 4 <= input.len() {
            for k in 0..4 {
                let s = input[idx + k];
                p_sq[k] = plus.step_norm_sqr(s) as f32;
                m_sq[k] = minus.step_norm_sqr(s) as f32;
            }
            let diff = sqrt_diff_4(p_sq, p_norm, m_sq, m_norm);
            out.extend_from_slice(&diff);
            idx += 4;
        }
        for &s in &input[idx..] {
            out.push(plus.push(s) - minus.push(s));
        }
    }

    fn process_pair_diff_aligned(
        plus: &mut Self,
        minus: &mut Self,
        input: &[f32],
        out: &mut Vec<f32>,
    ) {
        let len = plus.buf.len();
        let p_norm = plus.norm;
        let m_norm = minus.norm;
        let mut pos = plus.pos;
        let mut p_acc = plus.acc;
        let mut m_acc = minus.acc;
        let (p_rot, p_exit) = (plus.rot, plus.exit);
        let (m_rot, m_exit) = (minus.rot, minus.exit);
        let mut cursor = 0;
        while cursor < input.len() {
            let until_wrap = len - pos;
            let until_p_rebuild = plus.rebuild_every.saturating_sub(plus.since_rebuild).max(1);
            let until_m_rebuild = minus
                .rebuild_every
                .saturating_sub(minus.since_rebuild)
                .max(1);
            let chunk_len = (input.len() - cursor)
                .min(until_wrap)
                .min(until_p_rebuild)
                .min(until_m_rebuild);
            let src = &input[cursor..cursor + chunk_len];
            let p_ring = &mut plus.buf[pos..pos + chunk_len];
            let m_ring = &mut minus.buf[pos..pos + chunk_len];
            run_pair_chunk(
                src, p_ring, m_ring, &mut p_acc, &mut m_acc, p_rot, p_exit, p_norm, m_rot, m_exit,
                m_norm, out,
            );
            pos += chunk_len;
            if pos == len {
                pos = 0;
            }
            plus.pos = pos;
            minus.pos = pos;
            plus.acc = p_acc;
            minus.acc = m_acc;
            plus.since_rebuild += chunk_len;
            minus.since_rebuild += chunk_len;
            if plus.since_rebuild >= plus.rebuild_every {
                plus.rebuild();
                p_acc = plus.acc;
            }
            if minus.since_rebuild >= minus.rebuild_every {
                minus.rebuild();
                m_acc = minus.acc;
            }
            cursor += chunk_len;
        }
    }

    #[inline(always)]
    fn step_norm_sqr(&mut self, sample: f32) -> f64 {
        let sample = if sample.is_finite() { sample } else { 0.0 };
        let leaving = self.buf[self.pos];
        self.buf[self.pos] = sample;
        self.pos += 1;
        if self.pos == self.buf.len() {
            self.pos = 0;
        }
        let s = f64::from(sample);
        let l = f64::from(leaving);
        let re = self.acc.re * self.rot.re - self.acc.im * self.rot.im + s - self.exit.re * l;
        let im = self.acc.re * self.rot.im + self.acc.im * self.rot.re - self.exit.im * l;
        self.acc = Complex::new(re, im);
        self.since_rebuild += 1;
        if self.since_rebuild >= self.rebuild_every {
            self.rebuild();
        }
        self.acc.norm_sqr()
    }
}

#[allow(clippy::too_many_arguments)]
fn run_pair_chunk(
    src: &[f32],
    p_ring: &mut [f32],
    m_ring: &mut [f32],
    p_acc: &mut Complex<f64>,
    m_acc: &mut Complex<f64>,
    p_rot: Complex<f64>,
    p_exit: Complex<f64>,
    p_norm: f32,
    m_rot: Complex<f64>,
    m_exit: Complex<f64>,
    m_norm: f32,
    out: &mut Vec<f32>,
) {
    #[cfg(target_arch = "aarch64")]
    {
        use std::arch::aarch64::{
            vdupq_n_f64, vfmaq_f64, vfmsq_f64, vgetq_lane_f64, vld1q_f64, vmulq_f64,
        };
        let rot_re_arr = [p_rot.re, m_rot.re];
        let rot_im_arr = [p_rot.im, m_rot.im];
        let exit_re_arr = [p_exit.re, m_exit.re];
        let exit_im_arr = [p_exit.im, m_exit.im];
        let acc_re_arr = [p_acc.re, m_acc.re];
        let acc_im_arr = [p_acc.im, m_acc.im];
        let mut p_sq = [0.0f32; 4];
        let mut m_sq = [0.0f32; 4];
        let n4 = src.len() & !3;
        unsafe {
            let rot_re = vld1q_f64(rot_re_arr.as_ptr());
            let rot_im = vld1q_f64(rot_im_arr.as_ptr());
            let exit_re = vld1q_f64(exit_re_arr.as_ptr());
            let exit_im = vld1q_f64(exit_im_arr.as_ptr());
            let mut acc_re = vld1q_f64(acc_re_arr.as_ptr());
            let mut acc_im = vld1q_f64(acc_im_arr.as_ptr());
            let mut idx = 0;
            while idx < n4 {
                for k in 0..4 {
                    let raw = *src.get_unchecked(idx + k);
                    let sample = if raw.is_finite() { raw } else { 0.0 };
                    let p_old = *p_ring.get_unchecked(idx + k);
                    let m_old = *m_ring.get_unchecked(idx + k);
                    *p_ring.get_unchecked_mut(idx + k) = sample;
                    *m_ring.get_unchecked_mut(idx + k) = sample;
                    let vs = vdupq_n_f64(f64::from(sample));
                    let vl_arr = [f64::from(p_old), f64::from(m_old)];
                    let vl = vld1q_f64(vl_arr.as_ptr());
                    let nr = vfmsq_f64(
                        vfmsq_f64(vfmaq_f64(vs, acc_re, rot_re), acc_im, rot_im),
                        exit_re,
                        vl,
                    );
                    let ni = vfmsq_f64(
                        vfmaq_f64(vmulq_f64(acc_re, rot_im), acc_im, rot_re),
                        exit_im,
                        vl,
                    );
                    acc_re = nr;
                    acc_im = ni;
                    let sq = vfmaq_f64(vmulq_f64(nr, nr), ni, ni);
                    p_sq[k] = vgetq_lane_f64::<0>(sq) as f32;
                    m_sq[k] = vgetq_lane_f64::<1>(sq) as f32;
                }
                let diff = sqrt_diff_4(p_sq, p_norm, m_sq, m_norm);
                out.extend_from_slice(&diff);
                idx += 4;
            }
            for k in n4..src.len() {
                let raw = *src.get_unchecked(k);
                let sample = if raw.is_finite() { raw } else { 0.0 };
                let p_old = *p_ring.get_unchecked(k);
                let m_old = *m_ring.get_unchecked(k);
                *p_ring.get_unchecked_mut(k) = sample;
                *m_ring.get_unchecked_mut(k) = sample;
                let vs = vdupq_n_f64(f64::from(sample));
                let vl_arr = [f64::from(p_old), f64::from(m_old)];
                let vl = vld1q_f64(vl_arr.as_ptr());
                let nr = vfmsq_f64(
                    vfmsq_f64(vfmaq_f64(vs, acc_re, rot_re), acc_im, rot_im),
                    exit_re,
                    vl,
                );
                let ni = vfmsq_f64(
                    vfmaq_f64(vmulq_f64(acc_re, rot_im), acc_im, rot_re),
                    exit_im,
                    vl,
                );
                acc_re = nr;
                acc_im = ni;
                let sq = vfmaq_f64(vmulq_f64(nr, nr), ni, ni);
                let pv = (vgetq_lane_f64::<0>(sq)).sqrt() as f32 * p_norm;
                let mv = (vgetq_lane_f64::<1>(sq)).sqrt() as f32 * m_norm;
                out.push(pv - mv);
            }
            *p_acc = Complex::new(vgetq_lane_f64::<0>(acc_re), vgetq_lane_f64::<0>(acc_im));
            *m_acc = Complex::new(vgetq_lane_f64::<1>(acc_re), vgetq_lane_f64::<1>(acc_im));
        }
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let mut pa = *p_acc;
        let mut ma = *m_acc;
        let mut p_sq = [0.0f32; 4];
        let mut m_sq = [0.0f32; 4];
        let n4 = src.len() & !3;
        let mut idx = 0;
        while idx < n4 {
            for k in 0..4 {
                let raw = src[idx + k];
                let sample = if raw.is_finite() { raw } else { 0.0 };
                let s = f64::from(sample);
                let pl = f64::from(p_ring[idx + k]);
                let ml = f64::from(m_ring[idx + k]);
                p_ring[idx + k] = sample;
                m_ring[idx + k] = sample;
                let pre = pa.re * p_rot.re - pa.im * p_rot.im + s - p_exit.re * pl;
                let pim = pa.re * p_rot.im + pa.im * p_rot.re - p_exit.im * pl;
                pa = Complex::new(pre, pim);
                let mre = ma.re * m_rot.re - ma.im * m_rot.im + s - m_exit.re * ml;
                let mim = ma.re * m_rot.im + ma.im * m_rot.re - m_exit.im * ml;
                ma = Complex::new(mre, mim);
                p_sq[k] = pa.norm_sqr() as f32;
                m_sq[k] = ma.norm_sqr() as f32;
            }
            let diff = sqrt_diff_4(p_sq, p_norm, m_sq, m_norm);
            out.extend_from_slice(&diff);
            idx += 4;
        }
        for k in n4..src.len() {
            let raw = src[k];
            let sample = if raw.is_finite() { raw } else { 0.0 };
            let s = f64::from(sample);
            let pl = f64::from(p_ring[k]);
            let ml = f64::from(m_ring[k]);
            p_ring[k] = sample;
            m_ring[k] = sample;
            let pre = pa.re * p_rot.re - pa.im * p_rot.im + s - p_exit.re * pl;
            let pim = pa.re * p_rot.im + pa.im * p_rot.re - p_exit.im * pl;
            pa = Complex::new(pre, pim);
            let mre = ma.re * m_rot.re - ma.im * m_rot.im + s - m_exit.re * ml;
            let mim = ma.re * m_rot.im + ma.im * m_rot.re - m_exit.im * ml;
            ma = Complex::new(mre, mim);
            out.push(pa.norm_sqr().sqrt() as f32 * p_norm - ma.norm_sqr().sqrt() as f32 * m_norm);
        }
        *p_acc = pa;
        *m_acc = ma;
    }
}

#[inline(always)]
fn sqrt_diff_4(p_sq: [f32; 4], p_norm: f32, m_sq: [f32; 4], m_norm: f32) -> [f32; 4] {
    #[cfg(target_arch = "aarch64")]
    {
        use std::arch::aarch64::{
            vdupq_n_f32, vld1q_f32, vmulq_f32, vsqrtq_f32, vst1q_f32, vsubq_f32,
        };
        let mut out = [0.0f32; 4];
        unsafe {
            let p = vmulq_f32(vsqrtq_f32(vld1q_f32(p_sq.as_ptr())), vdupq_n_f32(p_norm));
            let m = vmulq_f32(vsqrtq_f32(vld1q_f32(m_sq.as_ptr())), vdupq_n_f32(m_norm));
            vst1q_f32(out.as_mut_ptr(), vsubq_f32(p, m));
        }
        out
    }
    #[cfg(target_arch = "x86_64")]
    {
        use std::arch::x86_64::{
            _mm_loadu_ps, _mm_mul_ps, _mm_set1_ps, _mm_sqrt_ps, _mm_storeu_ps, _mm_sub_ps,
        };
        let mut out = [0.0f32; 4];
        unsafe {
            let p = _mm_mul_ps(
                _mm_sqrt_ps(_mm_loadu_ps(p_sq.as_ptr())),
                _mm_set1_ps(p_norm),
            );
            let m = _mm_mul_ps(
                _mm_sqrt_ps(_mm_loadu_ps(m_sq.as_ptr())),
                _mm_set1_ps(m_norm),
            );
            _mm_storeu_ps(out.as_mut_ptr(), _mm_sub_ps(p, m));
        }
        out
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    {
        std::array::from_fn(|k| p_sq[k].sqrt() * p_norm - m_sq[k].sqrt() * m_norm)
    }
}

impl ToneCorrelator<Complex<f32>> {
    #[must_use]
    pub fn complex(sample_rate: f64, freq_hz: f64, window: usize) -> Self {
        assert!(sample_rate > 0.0, "sample rate must be positive");
        assert!(
            freq_hz.abs() < sample_rate / 2.0,
            "freq must lie inside the Nyquist band"
        );
        Self::build(sample_rate, -freq_hz, window, 1.0)
    }
}

impl<T: Correlated> ToneCorrelator<T> {
    fn build(sample_rate: f64, freq_hz: f64, window: usize, gain: f64) -> Self {
        assert!(window >= 2, "window must hold at least two samples");
        let omega = TAU * freq_hz / sample_rate;
        Self {
            rot: Complex::from_polar(1.0, -omega),
            exit: Complex::from_polar(1.0, -omega * window as f64),
            norm: (gain / window as f64) as f32,
            buf: vec![T::default(); window],
            pos: 0,
            acc: Complex::new(0.0, 0.0),
            since_rebuild: 0,
            rebuild_every: window.max(REBUILD_SAMPLES),
        }
    }

    pub fn push(&mut self, sample: T) -> f32 {
        let sample = sample.finite_or_zero();
        let leaving = self.buf[self.pos];
        self.buf[self.pos] = sample;
        self.pos += 1;
        if self.pos == self.buf.len() {
            self.pos = 0;
        }
        self.acc = self.acc * self.rot + sample.widen() - self.exit * leaving.widen();
        self.since_rebuild += 1;
        if self.since_rebuild >= self.rebuild_every {
            self.rebuild();
        }
        self.acc.norm_sqr().sqrt() as f32 * self.norm
    }

    #[must_use]
    pub fn correlation(&self) -> Complex<f64> {
        self.acc
    }

    pub fn reset(&mut self) {
        self.buf.fill(T::default());
        self.pos = 0;
        self.acc = Complex::new(0.0, 0.0);
        self.since_rebuild = 0;
    }

    fn rebuild(&mut self) {
        let (recent, earlier) = self.buf.split_at(self.pos);
        let mut acc = Complex::new(0.0, 0.0);
        let mut phasor = Complex::new(1.0, 0.0);
        for sample in recent.iter().rev().chain(earlier.iter().rev()) {
            acc += phasor * sample.widen();
            phasor *= self.rot;
        }
        self.acc = acc;
        self.since_rebuild = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{math::db::Decibels, testutil::real_tone};

    const RATE: f64 = 48_000.0;
    const MARK_HZ: f64 = 1_200.0;
    const SPACE_HZ: f64 = 2_200.0;

    fn correlate(tone_hz: f64, detector_hz: f64, window: usize) -> f32 {
        let mut c = ToneCorrelator::new(RATE, detector_hz, window);
        let x = real_tone(tone_hz / RATE, window * 20);
        let mut peak = 0.0f32;
        for (n, &s) in x.iter().enumerate() {
            let m = c.push(s);
            if n >= window * 4 {
                peak = peak.max(m);
            }
        }
        peak
    }

    #[test]
    fn bell202_tones_separate_by_more_than_20_db() {
        let window = 48;
        for (tone, other) in [(MARK_HZ, SPACE_HZ), (SPACE_HZ, MARK_HZ)] {
            let matched = correlate(tone, tone, window);
            let rejected = correlate(tone, other, window);
            let separation = (matched / rejected).amplitude_to_db();
            assert!(
                separation > 20.0,
                "{tone} Hz: matched {matched}, rejected {rejected} ({separation} dB)"
            );
        }
    }

    #[test]
    fn sliding_recurrence_stays_accurate_over_200k_samples() {
        let window = 48;
        let x = real_tone(1_700.0 / RATE, 200_000 + window);
        let mut aged = ToneCorrelator::new(RATE, MARK_HZ, window);
        for &s in &x[..200_000] {
            aged.push(s);
        }
        let mut fresh = ToneCorrelator::new(RATE, MARK_HZ, window);
        let (mut a, mut b) = (0.0, 0.0);
        for &s in &x[200_000..] {
            a = aged.push(s);
            b = fresh.push(s);
        }
        assert!((a - b).abs() < 1e-5, "drifted: aged {a} vs fresh {b}");
    }

    #[test]
    fn a_non_finite_sample_leaves_the_output_finite() {
        let window = 48;
        let mut mark = ToneCorrelator::new(RATE, MARK_HZ, window);
        let mut space = ToneCorrelator::new(RATE, SPACE_HZ, window);
        for &s in &real_tone(MARK_HZ / RATE, window * 4) {
            mark.push(s);
            space.push(s);
        }
        assert!(mark.push(f32::NAN).is_finite());
        assert!(mark.push(f32::INFINITY).is_finite());
        let mut out = Vec::new();
        ToneCorrelator::process_pair_diff(&mut mark, &mut space, &[f32::NAN; 9], &mut out);
        assert!(out.iter().all(|v| v.is_finite()), "{out:?}");
        let mut complex = ToneCorrelator::complex(RATE, 3_000.0, 160);
        assert!(complex.push(Complex::new(f32::NAN, 0.0)).is_finite());
    }

    #[test]
    fn the_complex_correlator_tells_a_tone_from_its_mirror() {
        let tone: Vec<Complex<f32>> = (0..4_800)
            .map(|n| Complex::from_polar(1.0, (TAU * 3_000.0 * f64::from(n) / RATE) as f32))
            .collect();
        let mut upper = ToneCorrelator::complex(RATE, 3_000.0, 160);
        let mut lower = ToneCorrelator::complex(RATE, -3_000.0, 160);
        let (mut a, mut b) = (0.0, 0.0);
        for &sample in &tone {
            a = upper.push(sample);
            b = lower.push(sample);
        }
        assert!((a - 1.0).abs() < 1e-3, "matched {a}");
        assert!(b < 1e-3, "mirror {b}");
    }
}
