use num_complex::Complex;

use super::read::sample_at;
use crate::pulse::{self, Norm};

/// A shaped chip needs at least this many samples.
const MIN_SPS: usize = 2;

#[derive(Clone, Debug)]
pub struct ChipShaper {
    sps: usize,
    taps: Vec<f32>,
    rev_taps: Vec<f32>,
}

impl ChipShaper {
    #[must_use]
    pub fn root_raised_cosine(sps: usize, alpha: f64, span: usize) -> Self {
        assert!(
            sps >= MIN_SPS,
            "a shaped chip needs at least two samples, got {sps}"
        );
        let taps = pulse::root_raised_cosine(sps as f64, alpha, span, Norm::Energy);
        let rev_taps = taps.iter().rev().copied().collect();
        Self {
            sps,
            taps,
            rev_taps,
        }
    }

    #[must_use]
    pub fn sps(&self) -> usize {
        self.sps
    }

    #[must_use]
    pub fn taps(&self) -> &[f32] {
        &self.taps
    }

    #[must_use]
    pub fn delay(&self) -> usize {
        (self.taps.len() - 1) / 2
    }

    #[must_use]
    pub fn rendered_len(&self, chips: usize) -> usize {
        chips * self.sps + self.taps.len() - 1
    }

    pub fn render(&self, chips: &[Complex<f32>], out: &mut Vec<Complex<f32>>) {
        let start = out.len();
        let total = self.rendered_len(chips.len());
        out.resize(start + total, Complex::new(0.0, 0.0));
        for (k, &chip) in chips.iter().enumerate() {
            let at = start + k * self.sps;
            for (j, &h) in self.taps.iter().enumerate() {
                let slot = &mut out[at + j];
                slot.re += chip.re * h;
                slot.im += chip.im * h;
            }
        }
    }

    pub fn matched(&self, wave: &[Complex<f32>], out: &mut Vec<Complex<f32>>) {
        let len = wave.len();
        let taps_len = self.taps.len();
        let shift = 2 * self.delay();
        out.clear();
        out.resize(len, Complex::new(0.0, 0.0));
        if len == 0 || taps_len == 0 {
            return;
        }
        let interior_start = (taps_len - 1).saturating_sub(shift).min(len);
        let interior_end = len.saturating_sub(shift).max(interior_start);
        for (n, slot) in out[..interior_start].iter_mut().enumerate() {
            *slot = self.matched_edge(wave, n + shift);
        }
        if interior_end > interior_start {
            let base = interior_start + shift + 1 - taps_len;
            convolve_interior(
                &wave[base..],
                &self.rev_taps,
                &mut out[interior_start..interior_end],
            );
        }
        for (offset, slot) in out[interior_end..].iter_mut().enumerate() {
            *slot = self.matched_edge(wave, interior_end + offset + shift);
        }
    }

    fn matched_edge(&self, wave: &[Complex<f32>], top: usize) -> Complex<f32> {
        let mut re = 0.0f64;
        let mut im = 0.0f64;
        for (j, &h) in self.taps.iter().enumerate() {
            let Some(&s) = top.checked_sub(j).and_then(|i| wave.get(i)) else {
                continue;
            };
            re += f64::from(h) * f64::from(s.re);
            im += f64::from(h) * f64::from(s.im);
        }
        Complex::new(re as f32, im as f32)
    }

    #[must_use]
    pub fn correlate(
        &self,
        filtered: &[Complex<f32>],
        known: &[Complex<f32>],
        origin: usize,
        group_chips: usize,
    ) -> f64 {
        let full_groups = known.len() / group_chips;
        let sps = self.sps;
        let needed = full_groups
            .checked_mul(group_chips)
            .and_then(|n| n.checked_sub(1))
            .and_then(|last| last.checked_mul(sps))
            .and_then(|span| origin.checked_add(span));
        if needed.is_some_and(|last| last < filtered.len()) {
            let mut score = 0.0f64;
            for (g, group) in known.chunks_exact(group_chips).enumerate() {
                let mut at = origin + g * group_chips * sps;
                let mut re0 = 0.0f32;
                let mut im0 = 0.0f32;
                let mut re1 = 0.0f32;
                let mut im1 = 0.0f32;
                let (pairs, rest) = group.as_chunks::<2>();
                for &[w0, w1] in pairs {
                    let y0 = filtered[at];
                    let y1 = filtered[at + sps];
                    at += 2 * sps;
                    re0 += y0.re * w0.re + y0.im * w0.im;
                    im0 += y0.im * w0.re - y0.re * w0.im;
                    re1 += y1.re * w1.re + y1.im * w1.im;
                    im1 += y1.im * w1.re - y1.re * w1.im;
                }
                for &want in rest {
                    let y = filtered[at];
                    at += sps;
                    re0 += y.re * want.re + y.im * want.im;
                    im0 += y.im * want.re - y.re * want.im;
                }
                let re = f64::from(re0 + re1);
                let im = f64::from(im0 + im1);
                score += (re * re + im * im).sqrt();
            }
            return score;
        }
        let mut score = 0.0f64;
        for (g, group) in known.chunks_exact(group_chips).enumerate() {
            let first = g * group_chips;
            let mut re = 0.0f64;
            let mut im = 0.0f64;
            for (c, &want) in group.iter().enumerate() {
                let Some(&y) = filtered.get(origin + (first + c) * sps) else {
                    continue;
                };
                re += f64::from(y.re) * f64::from(want.re) + f64::from(y.im) * f64::from(want.im);
                im += f64::from(y.im) * f64::from(want.re) - f64::from(y.re) * f64::from(want.im);
            }
            score += (re * re + im * im).sqrt();
        }
        score
    }

    pub fn block_at(
        &self,
        filtered: &[Complex<f32>],
        origin: f64,
        first_chip: usize,
        out: &mut [Complex<f32>],
    ) {
        if out.is_empty() {
            return;
        }
        let start = origin + (first_chip * self.sps) as f64;
        if start.is_finite() && start >= 1.0 {
            let base = start.floor() as usize;
            let last = base + (out.len() - 1) * self.sps;
            if last + 2 < filtered.len() {
                let mu = (start - base as f64) as f32;
                let w = farrow_weights(mu);
                let mut at = base;
                for slot in out.iter_mut() {
                    let s0 = filtered[at - 1];
                    let s1 = filtered[at];
                    let s2 = filtered[at + 1];
                    let s3 = filtered[at + 2];
                    *slot = Complex::new(
                        s0.re * w[0] + s1.re * w[1] + s2.re * w[2] + s3.re * w[3],
                        s0.im * w[0] + s1.im * w[1] + s2.im * w[2] + s3.im * w[3],
                    );
                    at += self.sps;
                }
                return;
            }
        }
        for (c, slot) in out.iter_mut().enumerate() {
            *slot = sample_at(filtered, start + (c * self.sps) as f64);
        }
    }

    pub fn block(
        &self,
        filtered: &[Complex<f32>],
        origin: usize,
        first_chip: usize,
        out: &mut [Complex<f32>],
    ) {
        for (c, slot) in out.iter_mut().enumerate() {
            let at = origin + (first_chip + c) * self.sps;
            *slot = filtered.get(at).copied().unwrap_or(Complex::new(0.0, 0.0));
        }
    }
}

fn convolve_interior(wave: &[Complex<f32>], rev_taps: &[f32], out: &mut [Complex<f32>]) {
    let taps = rev_taps.len();
    debug_assert!(wave.len() >= out.len() + taps - 1);
    #[cfg(target_arch = "aarch64")]
    let done = {
        use std::arch::aarch64::{vdupq_n_f32, vfmaq_f32, vld1q_f32, vst1q_f32};
        let n8 = out.len() & !7;
        let wp = wave.as_ptr().cast::<f32>();
        let dp = out.as_mut_ptr().cast::<f32>();
        let mut n = 0;
        unsafe {
            while n < n8 {
                let mut a0 = vdupq_n_f32(0.0);
                let mut a1 = vdupq_n_f32(0.0);
                let mut a2 = vdupq_n_f32(0.0);
                let mut a3 = vdupq_n_f32(0.0);
                for (k, &h) in rev_taps.iter().enumerate() {
                    let vh = vdupq_n_f32(h);
                    let src = wp.add(2 * (n + k));
                    a0 = vfmaq_f32(a0, vld1q_f32(src), vh);
                    a1 = vfmaq_f32(a1, vld1q_f32(src.add(4)), vh);
                    a2 = vfmaq_f32(a2, vld1q_f32(src.add(8)), vh);
                    a3 = vfmaq_f32(a3, vld1q_f32(src.add(12)), vh);
                }
                let dst = dp.add(2 * n);
                vst1q_f32(dst, a0);
                vst1q_f32(dst.add(4), a1);
                vst1q_f32(dst.add(8), a2);
                vst1q_f32(dst.add(12), a3);
                n += 8;
            }
            while n + 2 <= out.len() {
                let mut a0 = vdupq_n_f32(0.0);
                for (k, &h) in rev_taps.iter().enumerate() {
                    a0 = vfmaq_f32(a0, vld1q_f32(wp.add(2 * (n + k))), vdupq_n_f32(h));
                }
                vst1q_f32(dp.add(2 * n), a0);
                n += 2;
            }
        }
        n
    };
    #[cfg(not(target_arch = "aarch64"))]
    let done = 0;
    for (n, slot) in out.iter_mut().enumerate().skip(done) {
        let mut re = 0.0f32;
        let mut im = 0.0f32;
        for (&s, &h) in wave[n..n + taps].iter().zip(rev_taps) {
            re += s.re * h;
            im += s.im * h;
        }
        *slot = Complex::new(re, im);
    }
}

#[inline(always)]
fn farrow_weights(mu: f32) -> [f32; 4] {
    let m1 = mu - 1.0;
    let m2 = mu - 2.0;
    let p1 = mu + 1.0;
    [
        -mu * m1 * m2 * (1.0 / 6.0),
        p1 * m1 * m2 * 0.5,
        -p1 * mu * m2 * 0.5,
        p1 * mu * m1 * (1.0 / 6.0),
    ]
}

#[must_use]
pub fn find_burst(
    shaper: &ChipShaper,
    filtered: &[Complex<f32>],
    known: &[Complex<f32>],
    group_chips: usize,
    search: usize,
) -> Option<usize> {
    if search == 0 || group_chips == 0 || known.len() < group_chips {
        return None;
    }
    let mut best = (0usize, f64::NEG_INFINITY);
    let mut origin = 0usize;

    #[cfg(target_arch = "aarch64")]
    {
        let full_groups = known.len() / group_chips;
        let sps = shaper.sps();
        let span = (full_groups * group_chips - 1) * sps;
        if filtered.len() > span + 7 {
            let safe_end = search.min(filtered.len() - span - 7);
            let real_only = known[..full_groups * group_chips]
                .iter()
                .all(|w| w.im == 0.0);
            while origin + 8 <= safe_end {
                let scores = correlate_8_neon(
                    filtered,
                    &known[..full_groups * group_chips],
                    origin,
                    group_chips,
                    sps,
                    real_only,
                );
                for (k, &score) in scores.iter().enumerate() {
                    if score > best.1 {
                        best = (origin + k, score);
                    }
                }
                origin += 8;
            }
        }
    }

    while origin < search {
        let score = shaper.correlate(filtered, known, origin, group_chips);
        if score > best.1 {
            best = (origin, score);
        }
        origin += 1;
    }
    best.1.is_finite().then_some(best.0)
}

#[cfg(target_arch = "aarch64")]
fn correlate_8_neon(
    filtered: &[Complex<f32>],
    known: &[Complex<f32>],
    origin: usize,
    group_chips: usize,
    sps: usize,
    real_only: bool,
) -> [f64; 8] {
    use std::arch::aarch64::{
        vaddq_f32, vdupq_n_f32, vfmaq_f32, vfmsq_f32, vld2q_f32, vmulq_f32, vsqrtq_f32, vst1q_f32,
    };
    let mut total = [0.0f64; 8];
    let fp = filtered.as_ptr().cast::<f32>();
    unsafe {
        for (g, group) in known.chunks_exact(group_chips).enumerate() {
            let mut at = origin + g * group_chips * sps;
            let mut re0 = vdupq_n_f32(0.0);
            let mut im0 = vdupq_n_f32(0.0);
            let mut re1 = vdupq_n_f32(0.0);
            let mut im1 = vdupq_n_f32(0.0);
            if real_only {
                for &w in group {
                    let wr = vdupq_n_f32(w.re);
                    let y0 = vld2q_f32(fp.add(2 * at));
                    let y1 = vld2q_f32(fp.add(2 * (at + 4)));
                    at += sps;
                    re0 = vfmaq_f32(re0, y0.0, wr);
                    im0 = vfmaq_f32(im0, y0.1, wr);
                    re1 = vfmaq_f32(re1, y1.0, wr);
                    im1 = vfmaq_f32(im1, y1.1, wr);
                }
            } else {
                for &w in group {
                    let wr = vdupq_n_f32(w.re);
                    let wi = vdupq_n_f32(w.im);
                    let y0 = vld2q_f32(fp.add(2 * at));
                    let y1 = vld2q_f32(fp.add(2 * (at + 4)));
                    at += sps;
                    re0 = vfmaq_f32(vfmaq_f32(re0, y0.0, wr), y0.1, wi);
                    im0 = vfmsq_f32(vfmaq_f32(im0, y0.1, wr), y0.0, wi);
                    re1 = vfmaq_f32(vfmaq_f32(re1, y1.0, wr), y1.1, wi);
                    im1 = vfmsq_f32(vfmaq_f32(im1, y1.1, wr), y1.0, wi);
                }
            }
            let mag0 = vsqrtq_f32(vaddq_f32(vmulq_f32(re0, re0), vmulq_f32(im0, im0)));
            let mag1 = vsqrtq_f32(vaddq_f32(vmulq_f32(re1, re1), vmulq_f32(im1, im1)));
            let mut m = [0.0f32; 8];
            vst1q_f32(m.as_mut_ptr(), mag0);
            vst1q_f32(m.as_mut_ptr().add(4), mag1);
            for k in 0..8 {
                total[k] += f64::from(m[k]);
            }
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chips(values: &[f32]) -> Vec<Complex<f32>> {
        values.iter().map(|&v| Complex::new(v, 0.0)).collect()
    }

    #[test]
    fn a_rendered_chip_comes_back_at_its_own_grid_index() {
        let shaper = ChipShaper::root_raised_cosine(4, 0.35, 8);
        let sent = chips(&[1.0, -1.0, -1.0, 1.0, 1.0, 1.0, -1.0, 1.0, -1.0, -1.0, 1.0]);
        let lead = 37;
        let mut wave = vec![Complex::new(0.0, 0.0); lead];
        shaper.render(&sent, &mut wave);
        wave.resize(wave.len() + 64, Complex::new(0.0, 0.0));

        let mut filtered = Vec::new();
        shaper.matched(&wave, &mut filtered);
        let mut got = vec![Complex::new(0.0, 0.0); sent.len()];
        shaper.block(&filtered, lead, 0, &mut got);
        for (k, (&g, &s)) in got.iter().zip(&sent).enumerate() {
            assert!((g - s).norm() < 2e-3, "chip {k}: got {g}, sent {s}");
        }
    }

    #[test]
    fn complex_chips_survive_the_cascade_independently() {
        let shaper = ChipShaper::root_raised_cosine(4, 0.5, 6);
        let sent = vec![
            Complex::new(1.0, 0.0),
            Complex::new(0.0, 1.0),
            Complex::new(-1.0, 0.0),
            Complex::new(0.0, -1.0),
            Complex::new(1.0, 0.0),
            Complex::new(0.0, 1.0),
            Complex::new(-1.0, 0.0),
            Complex::new(1.0, 0.0),
        ];
        let mut wave = vec![Complex::new(0.0, 0.0); 24];
        shaper.render(&sent, &mut wave);
        wave.resize(wave.len() + 48, Complex::new(0.0, 0.0));
        let mut filtered = Vec::new();
        shaper.matched(&wave, &mut filtered);
        let mut got = vec![Complex::new(0.0, 0.0); sent.len()];
        shaper.block(&filtered, 24, 0, &mut got);
        for (k, (&g, &s)) in got.iter().zip(&sent).enumerate() {
            assert!((g - s).norm() < 5e-3, "chip {k}: got {g}, sent {s}");
        }
    }

    #[test]
    fn the_shaping_preserves_the_chip_energy_it_was_handed() {
        let shaper = ChipShaper::root_raised_cosine(8, 0.35, 10);
        let sent = chips(&[1.0, -1.0, 1.0, 1.0, -1.0, -1.0, 1.0, -1.0]);
        let mut wave = Vec::new();
        shaper.render(&sent, &mut wave);
        let energy: f64 = wave
            .iter()
            .map(|s| f64::from(s.re) * f64::from(s.re) + f64::from(s.im) * f64::from(s.im))
            .sum();
        assert!(
            (energy - sent.len() as f64).abs() < 0.02 * sent.len() as f64,
            "radiated {energy} for {} unit chips",
            sent.len()
        );
    }

    #[test]
    fn the_burst_search_finds_the_origin_the_burst_was_rendered_at() {
        let shaper = ChipShaper::root_raised_cosine(4, 0.35, 8);
        let known = chips(&[1.0, -1.0, 1.0, 1.0, -1.0, 1.0, 1.0, 1.0, -1.0, -1.0, -1.0]);
        for lead in [0usize, 1, 7, 16, 33, 50] {
            let mut wave = vec![Complex::new(0.0, 0.0); lead];
            shaper.render(&known, &mut wave);
            wave.resize(wave.len() + 128, Complex::new(0.0, 0.0));
            let mut filtered = Vec::new();
            shaper.matched(&wave, &mut filtered);
            assert_eq!(
                find_burst(&shaper, &filtered, &known, known.len(), 64),
                Some(lead),
                "lead {lead}"
            );
        }
    }

    #[test]
    fn an_impossible_search_finds_nothing() {
        let shaper = ChipShaper::root_raised_cosine(4, 0.35, 4);
        let filtered = vec![Complex::new(1.0, 0.0); 256];
        let known = chips(&[1.0, -1.0, 1.0, 1.0]);
        assert_eq!(find_burst(&shaper, &filtered, &known, 4, 0), None);
        assert_eq!(find_burst(&shaper, &filtered, &known, 0, 32), None);
        assert_eq!(find_burst(&shaper, &filtered, &known, 8, 32), None);
    }

    #[test]
    fn grouping_buys_the_search_its_carrier_tolerance() {
        let shaper = ChipShaper::root_raised_cosine(4, 0.35, 8);
        let known: Vec<Complex<f32>> = (0..64)
            .map(|k: usize| Complex::new(if k.is_multiple_of(3) { 1.0 } else { -1.0 }, 0.0))
            .collect();
        let lead = 40usize;
        let mut wave = vec![Complex::new(0.0, 0.0); lead];
        shaper.render(&known, &mut wave);
        wave.resize(wave.len() + 128, Complex::new(0.0, 0.0));
        let offset = 1.0 / (known.len() * shaper.sps()) as f64;
        for (index, s) in wave.iter_mut().enumerate() {
            let phase = std::f64::consts::TAU * offset * index as f64;
            let (sin, cos) = phase.sin_cos();
            *s = Complex::new(
                (f64::from(s.re) * cos - f64::from(s.im) * sin) as f32,
                (f64::from(s.re) * sin + f64::from(s.im) * cos) as f32,
            );
        }
        let mut filtered = Vec::new();
        shaper.matched(&wave, &mut filtered);
        assert_ne!(
            find_burst(&shaper, &filtered, &known, known.len(), 96),
            Some(lead),
            "one coherent group should have lost this burst"
        );
        assert_eq!(
            find_burst(&shaper, &filtered, &known, known.len() / 4, 96),
            Some(lead)
        );
    }

    #[test]
    fn a_block_past_the_end_reads_zeros_rather_than_panicking() {
        let shaper = ChipShaper::root_raised_cosine(4, 0.35, 4);
        let filtered = vec![Complex::new(1.0, 0.0); 16];
        let mut got = vec![Complex::new(9.0, 9.0); 8];
        shaper.block(&filtered, 12, 0, &mut got);
        assert_eq!(got[0], Complex::new(1.0, 0.0));
        assert!(got[1..].iter().all(|s| *s == Complex::new(0.0, 0.0)));
    }
}
