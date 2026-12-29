use num_complex::Complex;
use sdrmm_dsp::math::complex::{cross_sum, sum_norm_sqr};

/// The FFT sizes looked for, and the guard interval's share of each, longest first.
const SIZES: [usize; 2] = [2048, 8192];
const GUARDS: [usize; 4] = [4, 8, 16, 32];
/// Prefix quality that makes a start worth confirming.
const THRESHOLD: f32 = 0.75;
/// The gate before it sits this far lower, so rounding never hides a start.
const GATE: f64 = 0.74;
/// A size reads its products this many FFT lengths far: a longest period and a longest guard.
const REACH_NUMERATOR: usize = 3;
const REACH_DENOMINATOR: usize = 2;

#[derive(Clone, Copy, Debug)]
pub struct Timing {
    pub fft: usize,
    pub guard: usize,
    pub at: usize,
    pub offset: f32,
    pub quality: f32,
}

fn metric(correlation: Complex<f32>, power: f32) -> f32 {
    (2.0 * correlation.norm_sqr().sqrt() / power.max(1e-12)).min(1.0)
}

pub fn correlation(iq: &[Complex<f32>], n: usize, g: usize, at: usize) -> (f32, f32) {
    let a = &iq[at..at + g];
    let b = &iq[at + n..at + n + g];
    let sum64 = cross_sum(b, a);
    let sum = Complex::new(sum64.re as f32, sum64.im as f32);
    let power = sum_norm_sqr(a) + sum_norm_sqr(b);
    (metric(sum, power), sum.arg() / n as f32)
}

/// Finds the FFT size, guard interval and symbol start of a DVB-T signal by its cyclic prefix.
pub struct Acquisition {
    re: Vec<f32>,
    im: Vec<f32>,
    power: Vec<f32>,
}

impl Acquisition {
    pub fn new() -> Self {
        let reach = SIZES[1] * REACH_NUMERATOR / REACH_DENOMINATOR;
        Self {
            re: vec![0.0; reach],
            im: vec![0.0; reach],
            power: vec![0.0; reach],
        }
    }

    pub fn acquire(&mut self, iq: &[Complex<f32>]) -> Option<Timing> {
        let mut best: Option<Timing> = None;
        for n in SIZES {
            let guards = GUARDS.map(|share| n / share);
            let starts = guards.map(|g| (n + g).min((iq.len() + 1).saturating_sub(4 * (n + g))));
            let reach = (starts[0].max(starts[3]) + guards[0]).min(iq.len().saturating_sub(n));
            if starts[3] == 0 {
                continue;
            }
            self.products(iq, n, reach);
            let worth = self.gate(guards, starts);
            for ((g, starts), worth) in guards.into_iter().zip(starts).zip(worth) {
                if worth {
                    self.confirm(iq, n, g, starts, &mut best);
                }
            }
        }
        best
    }

    /// Each sample's product with the one an FFT length earlier, and the power of both.
    fn products(&mut self, iq: &[Complex<f32>], n: usize, count: usize) {
        let len = count
            .min(self.re.len())
            .min(self.im.len())
            .min(self.power.len())
            .min(iq.len().saturating_sub(n));
        let a_slice = &iq[..len];
        let b_slice = &iq[n..n + len];
        let re_out = &mut self.re[..len];
        let im_out = &mut self.im[..len];
        let pw_out = &mut self.power[..len];
        #[cfg(target_arch = "aarch64")]
        let done = {
            use std::arch::aarch64::{vfmaq_f32, vfmsq_f32, vld2q_f32, vmulq_f32, vst1q_f32};
            let blocks = len & !3;
            unsafe {
                let ap = a_slice.as_ptr().cast::<f32>();
                let bp = b_slice.as_ptr().cast::<f32>();
                let rp = re_out.as_mut_ptr();
                let ip = im_out.as_mut_ptr();
                let pp = pw_out.as_mut_ptr();
                let mut i = 0;
                while i < blocks {
                    let va = vld2q_f32(ap.add(i * 2));
                    let vb = vld2q_f32(bp.add(i * 2));
                    let re = vfmaq_f32(vmulq_f32(vb.0, va.0), vb.1, va.1);
                    let im = vfmsq_f32(vmulq_f32(vb.1, va.0), vb.0, va.1);
                    let pw = vfmaq_f32(
                        vfmaq_f32(vfmaq_f32(vmulq_f32(va.0, va.0), va.1, va.1), vb.0, vb.0),
                        vb.1,
                        vb.1,
                    );
                    vst1q_f32(rp.add(i), re);
                    vst1q_f32(ip.add(i), im);
                    vst1q_f32(pp.add(i), pw);
                    i += 4;
                }
            }
            blocks
        };
        #[cfg(not(target_arch = "aarch64"))]
        let done = 0;
        for i in done..len {
            let a = a_slice[i];
            let b = b_slice[i];
            re_out[i] = b.re * a.re + b.im * a.im;
            im_out[i] = b.im * a.re - b.re * a.im;
            pw_out[i] = a.re * a.re + a.im * a.im + b.re * b.re + b.im * b.im;
        }
    }

    /// Whether any start of each guard interval comes near the threshold, all four slid along
    /// together. The sums run in double precision, so a loud burst leaves nothing behind.
    fn gate(&self, guards: [usize; 4], starts: [usize; 4]) -> [bool; 4] {
        let sum = |values: &[f32]| guards.map(|g| values[..g].iter().map(|&v| f64::from(v)).sum());
        #[cfg_attr(target_arch = "aarch64", allow(unused_mut))]
        let mut re: [f64; 4] = sum(&self.re);
        #[cfg_attr(target_arch = "aarch64", allow(unused_mut))]
        let mut im: [f64; 4] = sum(&self.im);
        #[cfg_attr(target_arch = "aarch64", allow(unused_mut))]
        let mut power: [f64; 4] = sum(&self.power);
        let mut worth = [false; 4];
        let mut at = 0;
        let mut ends = starts;
        ends.sort_unstable();
        let max_end = ends[3];
        let max_guard = guards[0].max(guards[1]).max(guards[2]).max(guards[3]);
        assert!(
            max_end + max_guard <= self.re.len()
                && max_end + max_guard <= self.im.len()
                && max_end + max_guard <= self.power.len()
        );
        #[cfg(target_arch = "aarch64")]
        {
            use std::arch::aarch64::{
                vaddq_f64, vcgeq_f64, vdupq_n_f64, vdupq_n_u64, vfmaq_f64, vgetq_lane_u64,
                vld1q_f64, vmulq_f64, vorrq_u64, vsubq_f64,
            };
            unsafe {
                let mut re01 = vld1q_f64(re.as_ptr());
                let mut re23 = vld1q_f64(re.as_ptr().add(2));
                let mut im01 = vld1q_f64(im.as_ptr());
                let mut im23 = vld1q_f64(im.as_ptr().add(2));
                let mut pw01 = vld1q_f64(power.as_ptr());
                let mut pw23 = vld1q_f64(power.as_ptr().add(2));
                let four = vdupq_n_f64(4.0);
                let gate = vdupq_n_f64(GATE);
                let rp = self.re.as_ptr();
                let ip = self.im.as_ptr();
                let pp = self.power.as_ptr();
                let [g0, g1, g2, g3] = guards;
                for end in ends {
                    let mut near01 = vdupq_n_u64(0);
                    let mut near23 = vdupq_n_u64(0);
                    for from in at..end {
                        let lim01 = vmulq_f64(gate, pw01);
                        let lim23 = vmulq_f64(gate, pw23);
                        let lhs01 = vmulq_f64(four, vfmaq_f64(vmulq_f64(re01, re01), im01, im01));
                        let lhs23 = vmulq_f64(four, vfmaq_f64(vmulq_f64(re23, re23), im23, im23));
                        near01 = vorrq_u64(near01, vcgeq_f64(lhs01, vmulq_f64(lim01, lim01)));
                        near23 = vorrq_u64(near23, vcgeq_f64(lhs23, vmulq_f64(lim23, lim23)));

                        let old_r = vdupq_n_f64(f64::from(*rp.add(from)));
                        let old_i = vdupq_n_f64(f64::from(*ip.add(from)));
                        let old_p = vdupq_n_f64(f64::from(*pp.add(from)));
                        let nr01 = [f64::from(*rp.add(from + g0)), f64::from(*rp.add(from + g1))];
                        let nr23 = [f64::from(*rp.add(from + g2)), f64::from(*rp.add(from + g3))];
                        let ni01 = [f64::from(*ip.add(from + g0)), f64::from(*ip.add(from + g1))];
                        let ni23 = [f64::from(*ip.add(from + g2)), f64::from(*ip.add(from + g3))];
                        let np01 = [f64::from(*pp.add(from + g0)), f64::from(*pp.add(from + g1))];
                        let np23 = [f64::from(*pp.add(from + g2)), f64::from(*pp.add(from + g3))];
                        re01 = vaddq_f64(re01, vsubq_f64(vld1q_f64(nr01.as_ptr()), old_r));
                        re23 = vaddq_f64(re23, vsubq_f64(vld1q_f64(nr23.as_ptr()), old_r));
                        im01 = vaddq_f64(im01, vsubq_f64(vld1q_f64(ni01.as_ptr()), old_i));
                        im23 = vaddq_f64(im23, vsubq_f64(vld1q_f64(ni23.as_ptr()), old_i));
                        pw01 = vaddq_f64(pw01, vsubq_f64(vld1q_f64(np01.as_ptr()), old_p));
                        pw23 = vaddq_f64(pw23, vsubq_f64(vld1q_f64(np23.as_ptr()), old_p));
                    }
                    let near = [
                        vgetq_lane_u64::<0>(near01) != 0,
                        vgetq_lane_u64::<1>(near01) != 0,
                        vgetq_lane_u64::<0>(near23) != 0,
                        vgetq_lane_u64::<1>(near23) != 0,
                    ];
                    for k in 0..4 {
                        worth[k] |= near[k] && starts[k] >= end;
                    }
                    at = at.max(end);
                }
            }
            worth
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            for end in ends {
                let mut near = [false; 4];
                for from in at..end {
                    for k in 0..4 {
                        let limit = GATE * power[k];
                        near[k] |= 4.0 * (re[k] * re[k] + im[k] * im[k]) >= limit * limit;
                    }
                    for k in 0..4 {
                        re[k] += f64::from(self.re[from + guards[k]]) - f64::from(self.re[from]);
                        im[k] += f64::from(self.im[from + guards[k]]) - f64::from(self.im[from]);
                        power[k] +=
                            f64::from(self.power[from + guards[k]]) - f64::from(self.power[from]);
                    }
                }
                for k in 0..4 {
                    worth[k] |= near[k] && starts[k] >= end;
                }
                at = at.max(end);
            }
            worth
        }
    }

    /// Takes the best start of one guard interval whose next three symbols agree.
    fn confirm(
        &self,
        iq: &[Complex<f32>],
        n: usize,
        g: usize,
        starts: usize,
        best: &mut Option<Timing>,
    ) {
        let sum = |values: &[f32]| values[..g].iter().map(|&v| f64::from(v)).sum::<f64>();
        let (mut re, mut im, mut power) = (sum(&self.re), sum(&self.im), sum(&self.power));
        for at in 0..starts {
            if at > 0 {
                let (old, new) = (at - 1, at + g - 1);
                re += f64::from(self.re[new]) - f64::from(self.re[old]);
                im += f64::from(self.im[new]) - f64::from(self.im[old]);
                power += f64::from(self.power[new]) - f64::from(self.power[old]);
            }
            let floor = GATE * power;
            if 4.0 * (re * re + im * im) < floor * floor {
                continue;
            }
            let sum = Complex::new(re as f32, im as f32);
            let quality = metric(sum, power as f32);
            if quality < THRESHOLD || best.is_some_and(|best| quality < best.quality - 0.02) {
                continue;
            }
            if (1..4).any(|i| correlation(iq, n, g, at + (n + g) * i).0 < 0.7) {
                continue;
            }
            if best.is_none_or(|b| {
                quality > b.quality + 0.002 || ((quality - b.quality).abs() <= 0.002 && g > b.guard)
            }) {
                *best = Some(Timing {
                    fft: n,
                    guard: g,
                    at,
                    offset: sum.arg() / n as f32,
                    quality,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{dvbt::tps, synth};

    /// The search as it was written first: every guard interval on its own, start by start.
    fn reference(iq: &[Complex<f32>]) -> Option<Timing> {
        let mut best: Option<Timing> = None;
        for n in [2048, 8192] {
            for denominator in [4, 8, 16, 32] {
                let g = n / denominator;
                let period = n + g;
                if iq.len() < 4 * period {
                    continue;
                }
                let mut sum = Complex::new(0.0, 0.0);
                let mut power = 0.0;
                for i in 0..g {
                    sum += iq[i + n] * iq[i].conj();
                    power += iq[i].norm_sqr() + iq[i + n].norm_sqr();
                }
                for at in 0..period.min(iq.len() - 4 * period + 1) {
                    if at > 0 {
                        let old = at - 1;
                        let new = at + g - 1;
                        sum += iq[new + n] * iq[new].conj() - iq[old + n] * iq[old].conj();
                        power += iq[new].norm_sqr() + iq[new + n].norm_sqr()
                            - iq[old].norm_sqr()
                            - iq[old + n].norm_sqr();
                    }
                    let quality = metric(sum, power);
                    if quality < 0.75 || best.is_some_and(|best| quality < best.quality - 0.02) {
                        continue;
                    }
                    if (1..4).any(|i| correlation(iq, n, g, at + period * i).0 < 0.7) {
                        continue;
                    }
                    if best.is_none_or(|b| {
                        quality > b.quality + 0.002
                            || ((quality - b.quality).abs() <= 0.002 && g > b.guard)
                    }) {
                        best = Some(Timing {
                            fft: n,
                            guard: g,
                            at,
                            offset: sum.arg() / n as f32,
                            quality,
                        });
                    }
                }
            }
        }
        best
    }

    #[test]
    fn every_mode_is_found_where_the_plain_search_finds_it() {
        let mut acquisition = Acquisition::new();
        let mut found = 0;
        for (seed, (fft, share)) in SIZES
            .into_iter()
            .flat_map(|fft| GUARDS.map(|share| (fft, share)))
            .enumerate()
        {
            let params = tps::Parameters {
                fft,
                guard: fft / share,
                ..synth::dvbt::defaults()
            };
            let clean = synth::dvbt::waveform(params, if fft == 2048 { 40 } else { 12 });
            for noise in [0.0, 0.15, 0.3, 0.4] {
                let mut iq = clean[1_234..].to_vec();
                sdrmm_modem::synth::add_noise(&mut iq, seed as u32 + 1, noise);
                for iq in [&iq[..51_200], &iq[..4 * (fft + fft / share) + 100]] {
                    let (new, old) = (acquisition.acquire(iq), reference(iq));
                    let place = |t: Timing| (t.fft, t.guard, t.at);
                    assert_eq!(
                        new.map(place),
                        old.map(place),
                        "{fft} 1/{share} noise {noise}"
                    );
                    found += usize::from(new.is_some());
                }
            }
        }
        assert!(found > 24, "{found} found");
    }

    #[test]
    fn noise_short_input_and_silence_after_a_burst_find_nothing() {
        let mut acquisition = Acquisition::new();
        let mut iq = vec![Complex::default(); 51_200];
        sdrmm_modem::synth::add_noise(&mut iq, 5, 0.3);
        assert!(acquisition.acquire(&iq).is_none());
        for sample in &mut iq[..3_000] {
            *sample *= 1e4;
        }
        assert!(acquisition.acquire(&iq).is_none());
        assert!(acquisition.acquire(&iq[..5_000]).is_none());
        assert!(acquisition.acquire(&[]).is_none());
    }
}
