mod adaptation;
mod rls;

use num_complex::Complex;

use super::{
    BeamError, ZERO,
    adaptive::{self, Adaptive, POWER_EMA, REGULARISE},
    lanes::equal_len,
    weights::check_references,
};
use crate::math::complex::sum_norm_sqr;
use crate::math::db::Decibels;
use crate::math::linalg::MAX_ORDER;

pub use adaptation::{Adaptation, tdl_cmac_per_sample};

pub const TDL_MAX_TAPS: usize = 32;
pub const TDL_MAX_CMAC_PER_S: f64 = 2.0e8;

const DIVERGE_NORM: f32 = 1e6;
const SUPPRESSION_CAP_DB: f32 = 120.0;
const ENERGY_RESYNC_SAMPLES: u32 = 4096;
#[cfg(target_arch = "aarch64")]
const NLMS_CHUNK: usize = 256;

/// Split-plane taps, regressor and energy steps of one NLMS chunk.
#[cfg(target_arch = "aarch64")]
struct NlmsPlanes {
    h_re: Vec<f32>,
    h_im: Vec<f32>,
    u_re: Vec<f32>,
    u_im: Vec<f32>,
    delta_energy: Vec<f64>,
}

#[cfg(target_arch = "aarch64")]
impl NlmsPlanes {
    fn new(refs: usize, taps: usize) -> Self {
        let span = refs * (NLMS_CHUNK + taps);
        Self {
            h_re: vec![0.0; refs * taps],
            h_im: vec![0.0; refs * taps],
            u_re: vec![0.0; span],
            u_im: vec![0.0; span],
            delta_energy: vec![0.0; NLMS_CHUNK],
        }
    }
}

pub struct TdlCanceller {
    primary: usize,
    references: [usize; MAX_ORDER],
    refs: usize,
    taps: usize,
    delay: usize,
    history: Vec<Complex<f32>>,
    cursor: usize,
    primary_delay: Vec<Complex<f32>>,
    primary_cursor: usize,
    regressor: Vec<Complex<f32>>,
    h: Vec<Complex<f32>>,
    #[cfg(target_arch = "aarch64")]
    planes: NlmsPlanes,
    p: Vec<Complex<f32>>,
    gain: Vec<Complex<f32>>,
    adaptation: Adaptation,
    primed: bool,
    since_symmetrise: u32,
    ref_energy: f64,
    energy_age: u32,
    power_in: f32,
    power_out: f32,
    power_ref: f32,
    resets: u32,
}

impl TdlCanceller {
    pub fn new(
        primary: usize,
        references: &[usize],
        taps: usize,
        adaptation: Adaptation,
    ) -> Result<Self, BeamError> {
        check_references(MAX_ORDER, primary, references)?;
        if !(1..=TDL_MAX_TAPS).contains(&taps) {
            return Err(BeamError::Setting("taps"));
        }
        adaptation.check()?;
        let refs = references.len();
        let m = refs * taps;
        let delay = taps / 2;
        let mut lanes = [0; MAX_ORDER];
        lanes[..refs].copy_from_slice(references);
        Ok(Self {
            primary,
            references: lanes,
            refs,
            taps,
            delay,
            history: vec![ZERO; refs * 2 * taps],
            cursor: 0,
            primary_delay: vec![ZERO; delay.max(1)],
            primary_cursor: 0,
            regressor: vec![ZERO; m],
            h: vec![ZERO; m],
            #[cfg(target_arch = "aarch64")]
            planes: NlmsPlanes::new(refs, taps),
            p: vec![ZERO; m * m],
            gain: vec![ZERO; m],
            adaptation,
            primed: false,
            since_symmetrise: 0,
            ref_energy: 0.0,
            energy_age: 0,
            power_in: 0.0,
            power_out: 0.0,
            power_ref: 0.0,
            resets: 0,
        })
    }

    pub fn set_adaptation(&mut self, adaptation: Adaptation) -> Result<(), BeamError> {
        adaptation.check()?;
        if adaptation.is_rls() != self.adaptation.is_rls() {
            self.primed = false;
        }
        self.adaptation = adaptation;
        Ok(())
    }

    pub fn reset(&mut self) {
        self.history.fill(ZERO);
        self.primary_delay.fill(ZERO);
        self.h.fill(ZERO);
        self.cursor = 0;
        self.primary_cursor = 0;
        self.primed = false;
        self.since_symmetrise = 0;
        self.ref_energy = 0.0;
        self.energy_age = 0;
        self.power_in = 0.0;
        self.power_out = 0.0;
        self.power_ref = 0.0;
    }

    pub fn process(
        &mut self,
        lanes: &[&[Complex<f32>]],
        out: &mut Vec<Complex<f32>>,
    ) -> Result<(), BeamError> {
        let len = self.block_len(lanes)?;
        if !self.primed {
            self.prime(lanes, len);
        }
        match self.adaptation {
            Adaptation::Nlms { step } => self.process_nlms(lanes, len, step, out),
            Adaptation::Rls { forget } => {
                let mut pass = RlsPass {
                    canceller: self,
                    forget,
                };
                adaptive::run(&mut pass, lanes, len, out)
            }
        }
    }

    #[must_use]
    pub fn suppression_db(&self) -> f32 {
        if self.power_out > 0.0 {
            (self.power_in / self.power_out)
                .power_to_db()
                .min(SUPPRESSION_CAP_DB)
        } else if self.power_in > 0.0 {
            SUPPRESSION_CAP_DB
        } else {
            0.0
        }
    }

    #[must_use]
    pub const fn resets(&self) -> u32 {
        self.resets
    }

    #[must_use]
    pub const fn delay(&self) -> usize {
        self.delay
    }

    fn block_len(&self, lanes: &[&[Complex<f32>]]) -> Result<usize, BeamError> {
        let highest = self.references[..self.refs]
            .iter()
            .copied()
            .fold(self.primary, usize::max);
        if lanes.len() <= highest {
            return Err(BeamError::Lanes(lanes.len()));
        }
        equal_len(self.used_lanes().map(|lane| lanes[lane].len()))
    }

    fn used_lanes(&self) -> impl Iterator<Item = usize> + '_ {
        std::iter::once(self.primary).chain(self.references[..self.refs].iter().copied())
    }

    fn process_nlms(
        &mut self,
        lanes: &[&[Complex<f32>]],
        len: usize,
        step: f32,
        out: &mut Vec<Complex<f32>>,
    ) -> Result<(), BeamError> {
        out.reserve(len);
        #[cfg(target_arch = "aarch64")]
        if self.taps.is_multiple_of(4) && len >= 16 {
            return self.process_nlms_planar_neon(lanes, len, step, out);
        }
        self.process_nlms_scalar(lanes, 0, len, step, out)
    }

    fn process_nlms_scalar(
        &mut self,
        lanes: &[&[Complex<f32>]],
        start: usize,
        len: usize,
        step: f32,
        out: &mut Vec<Complex<f32>>,
    ) -> Result<(), BeamError> {
        let mut diverged = false;
        for t in start..len {
            let (d, y) = self.advance(lanes, t);
            if y.is_finite() && self.nlms(step, y) {
                self.track_power(d, y);
                out.push(y);
                continue;
            }
            out.push(ZERO);
            self.reset();
            if !diverged {
                diverged = true;
                self.resets += 1;
            }
        }
        if diverged {
            Err(BeamError::Diverged)
        } else {
            Ok(())
        }
    }

    #[cfg(target_arch = "aarch64")]
    fn process_nlms_planar_neon(
        &mut self,
        lanes: &[&[Complex<f32>]],
        len: usize,
        step: f32,
        out: &mut Vec<Complex<f32>>,
    ) -> Result<(), BeamError> {
        let refs = self.refs;
        let taps = self.taps;
        let stride = NLMS_CHUNK + taps;
        let quads_per_ref = taps / 4;
        let total_quads = refs * quads_per_ref;
        for (k, &c) in self.h.iter().enumerate() {
            self.planes.h_re[k] = c.re;
            self.planes.h_im[k] = c.im;
        }
        let mut diverged = false;
        let mut offset = 0;
        while offset < len {
            let chunk = (len - offset).min(NLMS_CHUNK);
            self.fill_planar_chunk(lanes, offset, chunk);
            let done = match total_quads {
                1 => self.run_nlms_chunk_regs::<1>(lanes[self.primary], offset, chunk, step, out),
                2 => self.run_nlms_chunk_regs::<2>(lanes[self.primary], offset, chunk, step, out),
                4 => self.run_nlms_chunk_regs::<4>(lanes[self.primary], offset, chunk, step, out),
                6 => self.run_nlms_chunk_regs::<6>(lanes[self.primary], offset, chunk, step, out),
                8 => self.run_nlms_chunk_regs::<8>(lanes[self.primary], offset, chunk, step, out),
                _ => self.run_nlms_chunk_mem(lanes[self.primary], offset, chunk, step, out),
            };
            if done == chunk {
                for k in 0..refs {
                    let base = k * stride + chunk;
                    let ring = &mut self.history[k * 2 * taps..(k + 1) * 2 * taps];
                    for t in 0..taps {
                        let sample =
                            Complex::new(self.planes.u_re[base + t], self.planes.u_im[base + t]);
                        ring[t] = sample;
                        ring[t + taps] = sample;
                    }
                }
                self.cursor = 0;
                offset += chunk;
            } else {
                out.push(ZERO);
                self.reset();
                self.planes.h_re.fill(0.0);
                self.planes.h_im.fill(0.0);
                if !diverged {
                    diverged = true;
                    self.resets += 1;
                }
                offset += done + 1;
            }
        }
        for (dst, (&re, &im)) in self
            .h
            .iter_mut()
            .zip(self.planes.h_re.iter().zip(&self.planes.h_im))
        {
            *dst = Complex::new(re, im);
        }
        if diverged {
            Err(BeamError::Diverged)
        } else {
            Ok(())
        }
    }

    #[cfg(target_arch = "aarch64")]
    fn fill_planar_chunk(&mut self, lanes: &[&[Complex<f32>]], offset: usize, chunk: usize) {
        use std::arch::aarch64::{
            vaddq_f64, vcvt_f64_f32, vcvt_high_f64_f32, vfmaq_f32, vget_low_f32, vld1q_f32,
            vld1q_f64, vld2q_f32, vmulq_f32, vst1q_f32, vst1q_f64, vsubq_f64,
        };
        let refs = self.refs;
        let taps = self.taps;
        let stride = NLMS_CHUNK + taps;
        self.planes.delta_energy[..chunk].fill(0.0);
        for k in 0..refs {
            let lane = lanes[self.references[k]];
            let base = k * stride;
            let hist_start = k * 2 * taps + self.cursor;
            for t in 0..taps {
                let sample = self.history[hist_start + t];
                self.planes.u_re[base + t] = sample.re;
                self.planes.u_im[base + t] = sample.im;
            }
            let src = &lane[offset..offset + chunk];
            let (quads, tail) = src.as_chunks::<4>();
            let dst_re = &mut self.planes.u_re[base + taps..base + taps + chunk];
            let dst_im = &mut self.planes.u_im[base + taps..base + taps + chunk];
            unsafe {
                let mut sp = src.as_ptr().cast::<f32>();
                let mut rp = dst_re.as_mut_ptr();
                let mut ip = dst_im.as_mut_ptr();
                for _ in 0..quads.len() {
                    let v = vld2q_f32(sp);
                    vst1q_f32(rp, v.0);
                    vst1q_f32(ip, v.1);
                    sp = sp.add(8);
                    rp = rp.add(4);
                    ip = ip.add(4);
                }
            }
            let tail_start = quads.len() * 4;
            for (i, &c) in tail.iter().enumerate() {
                dst_re[tail_start + i] = c.re;
                dst_im[tail_start + i] = c.im;
            }
            let n = chunk & !3;
            unsafe {
                let ur = self.planes.u_re.as_ptr().add(base);
                let ui = self.planes.u_im.as_ptr().add(base);
                let dp = self.planes.delta_energy.as_mut_ptr();
                let mut i = 0;
                while i < n {
                    let er = vld1q_f32(ur.add(i + taps));
                    let ei = vld1q_f32(ui.add(i + taps));
                    let lr = vld1q_f32(ur.add(i));
                    let li = vld1q_f32(ui.add(i));
                    let en = vfmaq_f32(vmulq_f32(er, er), ei, ei);
                    let ln = vfmaq_f32(vmulq_f32(lr, lr), li, li);
                    let d0 = vsubq_f64(
                        vcvt_f64_f32(vget_low_f32(en)),
                        vcvt_f64_f32(vget_low_f32(ln)),
                    );
                    let d1 = vsubq_f64(vcvt_high_f64_f32(en), vcvt_high_f64_f32(ln));
                    vst1q_f64(dp.add(i), vaddq_f64(vld1q_f64(dp.add(i)), d0));
                    vst1q_f64(dp.add(i + 2), vaddq_f64(vld1q_f64(dp.add(i + 2)), d1));
                    i += 4;
                }
            }
            for i in n..chunk {
                let er = self.planes.u_re[base + i + taps];
                let ei = self.planes.u_im[base + i + taps];
                let lr = self.planes.u_re[base + i];
                let li = self.planes.u_im[base + i];
                self.planes.delta_energy[i] +=
                    f64::from(er * er + ei * ei) - f64::from(lr * lr + li * li);
            }
        }
    }

    #[cfg(target_arch = "aarch64")]
    fn run_nlms_chunk_regs<const Q: usize>(
        &mut self,
        primary: &[Complex<f32>],
        offset: usize,
        chunk: usize,
        step: f32,
        out: &mut Vec<Complex<f32>>,
    ) -> usize {
        use std::arch::aarch64::{
            vaddq_f32, vaddvq_f32, vdupq_n_f32, vfmaq_f32, vfmsq_f32, vgetq_lane_f32, vld1q_f32,
            vmulq_f32, vpaddq_f32, vst1q_f32,
        };
        let refs = self.refs;
        let taps = self.taps;
        let quads_per_ref = taps / 4;
        let stride = NLMS_CHUNK + taps;
        let mut u_re_bases = [std::ptr::null::<f32>(); Q];
        let mut u_im_bases = [std::ptr::null::<f32>(); Q];
        let ur_root = self.planes.u_re.as_ptr();
        let ui_root = self.planes.u_im.as_ptr();
        let mut idx = 0;
        for k in 0..refs {
            for q in 0..quads_per_ref {
                let off = k * stride + 1 + q * 4;
                u_re_bases[idx] = unsafe { ur_root.add(off) };
                u_im_bases[idx] = unsafe { ui_root.add(off) };
                idx += 1;
            }
        }
        unsafe {
            let mut hr = [vdupq_n_f32(0.0); Q];
            let mut hi = [vdupq_n_f32(0.0); Q];
            let h_re_ptr = self.planes.h_re.as_mut_ptr();
            let h_im_ptr = self.planes.h_im.as_mut_ptr();
            for q in 0..Q {
                hr[q] = vld1q_f32(h_re_ptr.add(q * 4));
                hi[q] = vld1q_f32(h_im_ptr.add(q * 4));
            }
            let mut ref_energy = self.ref_energy;
            let mut energy_age = self.energy_age;
            let mut power_ref = self.power_ref;
            let mut power_in = self.power_in;
            let mut power_out = self.power_out;
            let mut ur = [vdupq_n_f32(0.0); Q];
            let mut ui = [vdupq_n_f32(0.0); Q];
            let diverge_sq = DIVERGE_NORM * DIVERGE_NORM;
            let base_out_len = out.len();
            let out_ptr = out.as_mut_ptr().add(base_out_len);
            let mut done = 0;
            while done < chunk {
                ref_energy += *self.planes.delta_energy.get_unchecked(done);
                energy_age += 1;
                if energy_age >= ENERGY_RESYNC_SAMPLES || ref_energy < 0.0 {
                    let mut total = 0.0f64;
                    for q in 0..Q {
                        let vr = vld1q_f32(u_re_bases[q].add(done));
                        let vi = vld1q_f32(u_im_bases[q].add(done));
                        total += f64::from(vaddvq_f32(vfmaq_f32(vmulq_f32(vr, vr), vi, vi)));
                    }
                    ref_energy = total;
                    energy_age = 0;
                }
                let energy = ref_energy as f32;
                let next_power_ref = power_ref + POWER_EMA * (energy - power_ref);
                let denominator = REGULARISE * next_power_ref + energy;
                let step_over_denom = if denominator > 0.0 {
                    step / denominator
                } else {
                    0.0
                };
                let d = self.delayed_primary(*primary.get_unchecked(offset + done));
                for q in 0..Q {
                    ur[q] = vld1q_f32(u_re_bases[q].add(done));
                    ui[q] = vld1q_f32(u_im_bases[q].add(done));
                }
                let (est_re, est_im) = if Q == 8 {
                    let r0 = vfmaq_f32(vmulq_f32(hr[0], ur[0]), hi[0], ui[0]);
                    let r1 = vfmaq_f32(vmulq_f32(hr[1], ur[1]), hi[1], ui[1]);
                    let r2 = vfmaq_f32(vmulq_f32(hr[2], ur[2]), hi[2], ui[2]);
                    let r3 = vfmaq_f32(vmulq_f32(hr[3], ur[3]), hi[3], ui[3]);
                    let r0 = vfmaq_f32(vfmaq_f32(r0, hr[4], ur[4]), hi[4], ui[4]);
                    let r1 = vfmaq_f32(vfmaq_f32(r1, hr[5], ur[5]), hi[5], ui[5]);
                    let r2 = vfmaq_f32(vfmaq_f32(r2, hr[6], ur[6]), hi[6], ui[6]);
                    let r3 = vfmaq_f32(vfmaq_f32(r3, hr[7], ur[7]), hi[7], ui[7]);
                    let sr = vaddq_f32(vaddq_f32(r0, r1), vaddq_f32(r2, r3));

                    let i0 = vfmsq_f32(vmulq_f32(hr[0], ui[0]), hi[0], ur[0]);
                    let i1 = vfmsq_f32(vmulq_f32(hr[1], ui[1]), hi[1], ur[1]);
                    let i2 = vfmsq_f32(vmulq_f32(hr[2], ui[2]), hi[2], ur[2]);
                    let i3 = vfmsq_f32(vmulq_f32(hr[3], ui[3]), hi[3], ur[3]);
                    let i0 = vfmsq_f32(vfmaq_f32(i0, hr[4], ui[4]), hi[4], ur[4]);
                    let i1 = vfmsq_f32(vfmaq_f32(i1, hr[5], ui[5]), hi[5], ur[5]);
                    let i2 = vfmsq_f32(vfmaq_f32(i2, hr[6], ui[6]), hi[6], ur[6]);
                    let i3 = vfmsq_f32(vfmaq_f32(i3, hr[7], ui[7]), hi[7], ur[7]);
                    let si = vaddq_f32(vaddq_f32(i0, i1), vaddq_f32(i2, i3));
                    let pair = vpaddq_f32(sr, si);
                    let red = vpaddq_f32(pair, pair);
                    (vgetq_lane_f32::<0>(red), vgetq_lane_f32::<1>(red))
                } else {
                    let mut sr0 = vdupq_n_f32(0.0);
                    let mut si0 = vdupq_n_f32(0.0);
                    let mut sr1 = vdupq_n_f32(0.0);
                    let mut si1 = vdupq_n_f32(0.0);
                    let mut q = 0;
                    while q + 1 < Q {
                        sr0 = vfmaq_f32(vfmaq_f32(sr0, hr[q], ur[q]), hi[q], ui[q]);
                        si0 = vfmsq_f32(vfmaq_f32(si0, hr[q], ui[q]), hi[q], ur[q]);
                        sr1 = vfmaq_f32(vfmaq_f32(sr1, hr[q + 1], ur[q + 1]), hi[q + 1], ui[q + 1]);
                        si1 = vfmsq_f32(vfmaq_f32(si1, hr[q + 1], ui[q + 1]), hi[q + 1], ur[q + 1]);
                        q += 2;
                    }
                    if q < Q {
                        sr0 = vfmaq_f32(vfmaq_f32(sr0, hr[q], ur[q]), hi[q], ui[q]);
                        si0 = vfmsq_f32(vfmaq_f32(si0, hr[q], ui[q]), hi[q], ur[q]);
                    }
                    let pair = vpaddq_f32(vaddq_f32(sr0, sr1), vaddq_f32(si0, si1));
                    let red = vpaddq_f32(pair, pair);
                    (vgetq_lane_f32::<0>(red), vgetq_lane_f32::<1>(red))
                };
                let y = d - Complex::new(est_re, est_im);
                if !y.is_finite() || !energy.is_finite() {
                    break;
                }
                power_ref = next_power_ref;
                if denominator > 0.0 {
                    let gain = y.conj() * step_over_denom;
                    let gr = vdupq_n_f32(gain.re);
                    let gi = vdupq_n_f32(gain.im);
                    let mut n0 = vdupq_n_f32(0.0);
                    let mut n1 = vdupq_n_f32(0.0);
                    for q in 0..Q {
                        let new_r = vfmsq_f32(vfmaq_f32(hr[q], ur[q], gr), ui[q], gi);
                        let new_i = vfmaq_f32(vfmaq_f32(hi[q], ur[q], gi), ui[q], gr);
                        hr[q] = new_r;
                        hi[q] = new_i;
                        if q & 1 == 0 {
                            n0 = vfmaq_f32(vfmaq_f32(n0, new_r, new_r), new_i, new_i);
                        } else {
                            n1 = vfmaq_f32(vfmaq_f32(n1, new_r, new_r), new_i, new_i);
                        }
                    }
                    let norm = vaddvq_f32(vaddq_f32(n0, n1));
                    if !norm.is_finite() || norm > diverge_sq {
                        break;
                    }
                }
                power_in += POWER_EMA * (d.norm_sqr() - power_in);
                power_out += POWER_EMA * (y.norm_sqr() - power_out);
                out_ptr.add(done).write(y);
                done += 1;
            }
            out.set_len(base_out_len + done);
            for q in 0..Q {
                vst1q_f32(h_re_ptr.add(q * 4), hr[q]);
                vst1q_f32(h_im_ptr.add(q * 4), hi[q]);
            }
            self.ref_energy = ref_energy;
            self.energy_age = energy_age;
            self.power_ref = power_ref;
            self.power_in = power_in;
            self.power_out = power_out;
            done
        }
    }

    #[cfg(target_arch = "aarch64")]
    fn run_nlms_chunk_mem(
        &mut self,
        primary: &[Complex<f32>],
        offset: usize,
        chunk: usize,
        step: f32,
        out: &mut Vec<Complex<f32>>,
    ) -> usize {
        use std::arch::aarch64::{
            vaddq_f32, vaddvq_f32, vdupq_n_f32, vfmaq_f32, vfmsq_f32, vgetq_lane_f32, vld1q_f32,
            vmulq_f32, vpaddq_f32, vst1q_f32,
        };
        let refs = self.refs;
        let taps = self.taps;
        let quads_per_ref = taps / 4;
        let stride = NLMS_CHUNK + taps;
        let ur_root = self.planes.u_re.as_ptr();
        let ui_root = self.planes.u_im.as_ptr();
        let h_re_ptr = self.planes.h_re.as_mut_ptr();
        let h_im_ptr = self.planes.h_im.as_mut_ptr();
        let diverge_sq = DIVERGE_NORM * DIVERGE_NORM;
        let mut done = 0;
        unsafe {
            while done < chunk {
                self.ref_energy += self.planes.delta_energy[done];
                self.energy_age += 1;
                if self.energy_age >= ENERGY_RESYNC_SAMPLES || self.ref_energy < 0.0 {
                    let mut total = 0.0f64;
                    for k in 0..refs {
                        for q in 0..quads_per_ref {
                            let off = k * stride + 1 + done + q * 4;
                            let vr = vld1q_f32(ur_root.add(off));
                            let vi = vld1q_f32(ui_root.add(off));
                            total += f64::from(vaddvq_f32(vfmaq_f32(vmulq_f32(vr, vr), vi, vi)));
                        }
                    }
                    self.ref_energy = total;
                    self.energy_age = 0;
                }
                let energy = self.ref_energy as f32;
                let d = self.delayed_primary(primary[offset + done]);
                let mut sr0 = vdupq_n_f32(0.0);
                let mut si0 = vdupq_n_f32(0.0);
                let mut sr1 = vdupq_n_f32(0.0);
                let mut si1 = vdupq_n_f32(0.0);
                for k in 0..refs {
                    let h_off = k * taps;
                    let u_off = k * stride + 1 + done;
                    let mut q = 0;
                    while q + 1 < quads_per_ref {
                        let a0 = h_off + q * 4;
                        let b0 = u_off + q * 4;
                        let hr0 = vld1q_f32(h_re_ptr.add(a0));
                        let hi0 = vld1q_f32(h_im_ptr.add(a0));
                        let ur0 = vld1q_f32(ur_root.add(b0));
                        let ui0 = vld1q_f32(ui_root.add(b0));
                        sr0 = vfmaq_f32(vfmaq_f32(sr0, hr0, ur0), hi0, ui0);
                        si0 = vfmsq_f32(vfmaq_f32(si0, hr0, ui0), hi0, ur0);
                        let hr1 = vld1q_f32(h_re_ptr.add(a0 + 4));
                        let hi1 = vld1q_f32(h_im_ptr.add(a0 + 4));
                        let ur1 = vld1q_f32(ur_root.add(b0 + 4));
                        let ui1 = vld1q_f32(ui_root.add(b0 + 4));
                        sr1 = vfmaq_f32(vfmaq_f32(sr1, hr1, ur1), hi1, ui1);
                        si1 = vfmsq_f32(vfmaq_f32(si1, hr1, ui1), hi1, ur1);
                        q += 2;
                    }
                    if q < quads_per_ref {
                        let a0 = h_off + q * 4;
                        let b0 = u_off + q * 4;
                        let hr0 = vld1q_f32(h_re_ptr.add(a0));
                        let hi0 = vld1q_f32(h_im_ptr.add(a0));
                        let ur0 = vld1q_f32(ur_root.add(b0));
                        let ui0 = vld1q_f32(ui_root.add(b0));
                        sr0 = vfmaq_f32(vfmaq_f32(sr0, hr0, ur0), hi0, ui0);
                        si0 = vfmsq_f32(vfmaq_f32(si0, hr0, ui0), hi0, ur0);
                    }
                }
                let pair = vpaddq_f32(vaddq_f32(sr0, sr1), vaddq_f32(si0, si1));
                let red = vpaddq_f32(pair, pair);
                let y = d - Complex::new(vgetq_lane_f32::<0>(red), vgetq_lane_f32::<1>(red));
                if !y.is_finite() || !energy.is_finite() {
                    break;
                }
                self.power_ref += POWER_EMA * (energy - self.power_ref);
                let denominator = REGULARISE * self.power_ref + energy;
                if denominator > 0.0 {
                    let gain = y.conj() * (step / denominator);
                    let gr = vdupq_n_f32(gain.re);
                    let gi = vdupq_n_f32(gain.im);
                    let mut n0 = vdupq_n_f32(0.0);
                    for k in 0..refs {
                        let h_off = k * taps;
                        let u_off = k * stride + 1 + done;
                        for q in 0..quads_per_ref {
                            let a0 = h_off + q * 4;
                            let b0 = u_off + q * 4;
                            let hr = vld1q_f32(h_re_ptr.add(a0));
                            let hi = vld1q_f32(h_im_ptr.add(a0));
                            let ur = vld1q_f32(ur_root.add(b0));
                            let ui = vld1q_f32(ui_root.add(b0));
                            let nr = vfmsq_f32(vfmaq_f32(hr, ur, gr), ui, gi);
                            let ni = vfmaq_f32(vfmaq_f32(hi, ur, gi), ui, gr);
                            vst1q_f32(h_re_ptr.add(a0), nr);
                            vst1q_f32(h_im_ptr.add(a0), ni);
                            n0 = vfmaq_f32(vfmaq_f32(n0, nr, nr), ni, ni);
                        }
                    }
                    let norm = vaddvq_f32(n0);
                    if !norm.is_finite() || norm > diverge_sq {
                        break;
                    }
                }
                self.track_power(d, y);
                out.push(y);
                done += 1;
            }
        }
        done
    }

    /// Takes sample `t` into the delay lines and returns the delayed primary and the residual.
    #[inline(always)]
    fn advance(&mut self, lanes: &[&[Complex<f32>]], t: usize) -> (Complex<f32>, Complex<f32>) {
        let taps = self.taps;
        let old_cursor = self.cursor;
        let mut next_cursor = old_cursor + 1;
        if next_cursor == taps {
            next_cursor = 0;
        }
        let mut delta_energy = 0.0f64;
        for (k, &lane) in self.references[..self.refs].iter().enumerate() {
            let value = lanes[lane][t];
            let ring = &mut self.history[k * 2 * taps..(k + 1) * 2 * taps];
            let leaving = ring[old_cursor];
            ring[old_cursor] = value;
            ring[old_cursor + taps] = value;
            delta_energy += f64::from(value.norm_sqr()) - f64::from(leaving.norm_sqr());
        }
        self.cursor = next_cursor;
        self.ref_energy += delta_energy;
        self.energy_age += 1;
        if self.energy_age >= ENERGY_RESYNC_SAMPLES || self.ref_energy < 0.0 {
            self.resync_energy();
        }
        let d = self.delayed_primary(lanes[self.primary][t]);
        let estimate = fused_conj_dot(&self.h, &self.history, self.refs, taps, self.cursor);
        (d, d - estimate)
    }

    fn rls_sample(
        &mut self,
        lanes: &[&[Complex<f32>]],
        t: usize,
        forget: f32,
    ) -> Option<Complex<f32>> {
        let (d, y) = self.advance(lanes, t);
        if !y.is_finite() {
            return None;
        }
        let taps = self.taps;
        for k in 0..self.refs {
            let start = k * 2 * taps + self.cursor;
            self.regressor[k * taps..(k + 1) * taps]
                .copy_from_slice(&self.history[start..start + taps]);
        }
        if !self.rls(forget, y) {
            return None;
        }
        self.track_power(d, y);
        Some(y)
    }

    fn track_power(&mut self, d: Complex<f32>, y: Complex<f32>) {
        self.power_in += POWER_EMA * (d.norm_sqr() - self.power_in);
        self.power_out += POWER_EMA * (y.norm_sqr() - self.power_out);
    }

    fn resync_energy(&mut self) {
        let taps = self.taps;
        let mut total = 0.0f64;
        for k in 0..self.refs {
            let start = k * 2 * taps + self.cursor;
            total += f64::from(sum_norm_sqr(&self.history[start..start + taps]));
        }
        self.ref_energy = total;
        self.energy_age = 0;
    }

    fn delayed_primary(&mut self, value: Complex<f32>) -> Complex<f32> {
        if self.delay == 0 {
            return value;
        }
        let out = self.primary_delay[self.primary_cursor];
        self.primary_delay[self.primary_cursor] = value;
        self.primary_cursor += 1;
        if self.primary_cursor == self.delay {
            self.primary_cursor = 0;
        }
        out
    }

    #[inline(always)]
    fn nlms(&mut self, step: f32, y: Complex<f32>) -> bool {
        let energy = self.ref_energy as f32;
        if !energy.is_finite() {
            return false;
        }
        self.power_ref += POWER_EMA * (energy - self.power_ref);
        let denominator = REGULARISE * self.power_ref + energy;
        if denominator <= 0.0 {
            return true;
        }
        let gain = y.conj() * (step / denominator);
        let norm = fused_axpy_norm_sqr(
            &mut self.h,
            &self.history,
            self.refs,
            self.taps,
            self.cursor,
            gain,
        );
        norm.is_finite() && norm <= DIVERGE_NORM * DIVERGE_NORM
    }
}

#[inline(always)]
fn fused_conj_dot(
    h: &[Complex<f32>],
    history: &[Complex<f32>],
    refs: usize,
    taps: usize,
    cursor: usize,
) -> Complex<f32> {
    #[cfg(target_arch = "aarch64")]
    {
        use std::arch::aarch64::{vaddvq_f32, vdupq_n_f32, vfmaq_f32, vfmsq_f32, vld2q_f32};
        assert!(h.len() >= refs * taps && history.len() >= refs * 2 * taps && cursor <= taps);
        unsafe {
            let mut re = vdupq_n_f32(0.0);
            let mut im = vdupq_n_f32(0.0);
            let mut tail = ZERO;
            let quads = taps / 4;
            let rem_start = quads * 4;
            let hp = h.as_ptr().cast::<f32>();
            let up = history.as_ptr().cast::<f32>();
            for k in 0..refs {
                let hk = hp.add(k * taps * 2);
                let uk = up.add((k * 2 * taps + cursor) * 2);
                for q in 0..quads {
                    let off = q * 8;
                    let va = vld2q_f32(hk.add(off));
                    let vb = vld2q_f32(uk.add(off));
                    re = vfmaq_f32(vfmaq_f32(re, va.0, vb.0), va.1, vb.1);
                    im = vfmsq_f32(vfmaq_f32(im, va.0, vb.1), va.1, vb.0);
                }
                for t in rem_start..taps {
                    let a = *h.get_unchecked(k * taps + t);
                    let b = *history.get_unchecked(k * 2 * taps + cursor + t);
                    tail += a.conj() * b;
                }
            }
            Complex::new(vaddvq_f32(re) + tail.re, vaddvq_f32(im) + tail.im)
        }
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        use crate::math::complex::conj_dot;
        let mut estimate = ZERO;
        for k in 0..refs {
            let start = k * 2 * taps + cursor;
            estimate += conj_dot(&h[k * taps..(k + 1) * taps], &history[start..start + taps]);
        }
        estimate
    }
}

#[inline(always)]
fn fused_axpy_norm_sqr(
    h: &mut [Complex<f32>],
    history: &[Complex<f32>],
    refs: usize,
    taps: usize,
    cursor: usize,
    gain: Complex<f32>,
) -> f32 {
    #[cfg(target_arch = "aarch64")]
    {
        use std::arch::aarch64::{
            float32x4x2_t, vaddvq_f32, vdupq_n_f32, vfmaq_f32, vfmsq_f32, vld2q_f32, vst2q_f32,
        };
        assert!(h.len() >= refs * taps && history.len() >= refs * 2 * taps && cursor <= taps);
        unsafe {
            let gr = vdupq_n_f32(gain.re);
            let gi = vdupq_n_f32(gain.im);
            let mut norm = vdupq_n_f32(0.0);
            let mut tail_norm = 0.0f32;
            let quads = taps / 4;
            let rem_start = quads * 4;
            let hp = h.as_mut_ptr().cast::<f32>();
            let up = history.as_ptr().cast::<f32>();
            for k in 0..refs {
                let hk = hp.add(k * taps * 2);
                let uk = up.add((k * 2 * taps + cursor) * 2);
                for q in 0..quads {
                    let off = q * 8;
                    let vh = vld2q_f32(hk.add(off));
                    let vu = vld2q_f32(uk.add(off));
                    let re = vfmsq_f32(vfmaq_f32(vh.0, vu.0, gr), vu.1, gi);
                    let im = vfmaq_f32(vfmaq_f32(vh.1, vu.0, gi), vu.1, gr);
                    vst2q_f32(hk.add(off), float32x4x2_t(re, im));
                    norm = vfmaq_f32(vfmaq_f32(norm, re, re), im, im);
                }
                for t in rem_start..taps {
                    let slot = h.get_unchecked_mut(k * taps + t);
                    let u = *history.get_unchecked(k * 2 * taps + cursor + t);
                    *slot += u * gain;
                    tail_norm += slot.norm_sqr();
                }
            }
            vaddvq_f32(norm) + tail_norm
        }
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        use crate::math::complex::axpy_norm_sqr;
        let mut norm = 0.0f32;
        for k in 0..refs {
            let start = k * 2 * taps + cursor;
            norm += axpy_norm_sqr(
                &mut h[k * taps..(k + 1) * taps],
                &history[start..start + taps],
                gain,
            );
        }
        norm
    }
}

struct RlsPass<'a> {
    canceller: &'a mut TdlCanceller,
    forget: f32,
}

impl Adaptive for RlsPass<'_> {
    fn adapt(
        &mut self,
        lanes: &[&[Complex<f32>]],
        t: usize,
        _: &mut [Complex<f32>; MAX_ORDER],
    ) -> Option<Complex<f32>> {
        self.canceller.rls_sample(lanes, t, self.forget)
    }

    fn restart(&mut self) {
        self.canceller.reset();
    }

    fn count_reset(&mut self) {
        self.canceller.resets += 1;
    }
}

#[cfg(test)]
mod tests {
    use num_complex::Complex;

    use super::*;
    use crate::array::beamform::testing::{FREQ, covariance, views};
    use crate::array::beamform::{BlockSolver, WeightSet};
    use crate::array::manifold::{Direction, Geometry};
    use crate::math::complex::mean_power;
    use crate::math::db::Decibels;
    use crate::scene::{ArrayScene, SceneSignal, SceneSource};

    const LEN: usize = 60_000;

    fn delayed_interferer(len: usize) -> Vec<Vec<Complex<f32>>> {
        let geometry = Geometry::ula(0.3, 2, 90.0).unwrap();
        let mut scene = ArrayScene::new(geometry, FREQ, 1e6)
            .with_seed(4)
            .with_noise_db(-10.0)
            .with_source(SceneSource::new(
                Direction::horizon(20.0),
                30.0,
                SceneSignal::Noise {
                    offset_hz: 0.0,
                    bandwidth_hz: 5e5,
                },
            ));
        scene.lane_delay_samples = vec![0.0, 2.3];
        scene.render(len).unwrap()
    }

    fn run(canceller: &mut TdlCanceller, lanes: &[Vec<Complex<f32>>]) -> Vec<Complex<f32>> {
        let mut out = Vec::with_capacity(lanes[0].len());
        for start in (0..lanes[0].len()).step_by(4_096) {
            let end = (start + 4_096).min(lanes[0].len());
            let block: Vec<&[Complex<f32>]> = lanes.iter().map(|lane| &lane[start..end]).collect();
            canceller.process(&block, &mut out).unwrap();
        }
        out
    }

    fn first_window_reaching(
        out: &[Complex<f32>],
        primary: &[Complex<f32>],
        delay: usize,
        target_db: f32,
    ) -> Option<usize> {
        let window = 64;
        (delay..out.len() - window)
            .step_by(window / 2)
            .find(|&start| {
                let before = mean_power(&primary[start - delay..start - delay + window]);
                let after = mean_power(&out[start..start + window]);
                (before / after).power_to_db() >= target_db
            })
    }

    #[test]
    fn tdl_nlms_cancels_a_delayed_wideband_interferer() {
        let lanes = delayed_interferer(LEN);
        let mut canceller =
            TdlCanceller::new(0, &[1], 16, Adaptation::Nlms { step: 0.05 }).unwrap();
        run(&mut canceller, &lanes);
        let suppression = canceller.suppression_db();
        assert!(suppression > 25.0, "tdl {suppression} dB");
        let r = covariance(&lanes);
        let mut solver = BlockSolver::new(2).unwrap();
        let mut weights = WeightSet::zeros(2);
        solver.slc(&r, 0, &[1], &mut weights).unwrap();
        let mut textbook = [Complex::new(0.0f32, 0.0); 2];
        weights.textbook(&mut textbook);
        let one_tap = (r.get(0, 0).re / r.quad(&textbook)).power_to_db();
        assert!(one_tap < 10.0, "one tap {one_tap} dB");
        assert_eq!(canceller.resets(), 0);
    }

    #[test]
    fn rls_converges_faster_than_nlms() {
        let lanes = delayed_interferer(20_000);
        let mut nlms = TdlCanceller::new(0, &[1], 8, Adaptation::Nlms { step: 0.05 }).unwrap();
        let mut rls = TdlCanceller::new(0, &[1], 8, Adaptation::Rls { forget: 0.999 }).unwrap();
        let slow = run(&mut nlms, &lanes);
        let fast = run(&mut rls, &lanes);
        let delay = rls.delay();
        let slow_at = first_window_reaching(&slow, &lanes[0], delay, 20.0);
        let fast_at = first_window_reaching(&fast, &lanes[0], delay, 20.0);
        let fast_at = fast_at.unwrap();
        assert!(
            slow_at.is_none_or(|slow| fast_at < slow),
            "{fast_at} vs {slow_at:?}"
        );
        assert!(rls.suppression_db() > 20.0, "{}", rls.suppression_db());
        assert_eq!(rls.resets(), 0);
    }

    #[test]
    fn rls_reset_is_counted() {
        let mut lanes = delayed_interferer(12_000);
        let mut rls = TdlCanceller::new(0, &[1], 4, Adaptation::Rls { forget: 0.999 }).unwrap();
        let mut out = Vec::with_capacity(12_000);
        rls.process(&views(&lanes)[..], &mut out).unwrap();
        out.clear();
        lanes[1][5_000] = Complex::new(f32::NAN, f32::NAN);
        let blocks: Vec<&[Complex<f32>]> = lanes.iter().map(|lane| &lane[4_000..8_000]).collect();
        assert_eq!(rls.process(&blocks, &mut out), Err(BeamError::Diverged));
        assert_eq!(rls.resets(), 1);
        assert_eq!(out.len(), 4_000);
        assert!(out.iter().all(|value| value.is_finite()));
        let blocks: Vec<&[Complex<f32>]> = lanes.iter().map(|lane| &lane[8_000..]).collect();
        assert_eq!(rls.process(&blocks, &mut out), Ok(()));
        assert_eq!(rls.resets(), 1);
    }

    #[test]
    fn settings_and_cost_are_checked() {
        let nlms = Adaptation::Nlms { step: 0.05 };
        assert_eq!(tdl_cmac_per_sample(2, 16, nlms), 66.0);
        assert_eq!(
            tdl_cmac_per_sample(1, 32, Adaptation::Rls { forget: 0.999 }),
            3.0 * 1024.0 + 128.0
        );
        assert!(
            tdl_cmac_per_sample(1, 32, Adaptation::Rls { forget: 0.999 }) * 2.4e6
                > TDL_MAX_CMAC_PER_S
        );
        assert!(matches!(
            TdlCanceller::new(0, &[0], 4, nlms),
            Err(BeamError::Lanes(_))
        ));
        assert!(matches!(
            TdlCanceller::new(0, &[], 4, nlms),
            Err(BeamError::Lanes(_))
        ));
        assert!(matches!(
            TdlCanceller::new(0, &[1], 0, nlms),
            Err(BeamError::Setting("taps"))
        ));
        assert!(matches!(
            TdlCanceller::new(0, &[1], 33, nlms),
            Err(BeamError::Setting("taps"))
        ));
        assert!(matches!(
            TdlCanceller::new(0, &[1], 4, Adaptation::Nlms { step: 2.5 }),
            Err(BeamError::Setting("step"))
        ));
        let mut canceller = TdlCanceller::new(2, &[0, 1], 1, nlms).unwrap();
        assert_eq!(
            canceller.set_adaptation(Adaptation::Rls { forget: 1.5 }),
            Err(BeamError::Setting("forget"))
        );
        let lane = vec![Complex::new(1.0f32, 0.0); 8];
        let mut out = Vec::with_capacity(16);
        assert_eq!(
            canceller.process(&[&lane, &lane], &mut out),
            Err(BeamError::Lanes(2))
        );
        assert_eq!(canceller.process(&[&lane, &lane, &lane], &mut out), Ok(()));
        assert_eq!(out.len(), 8);
        assert_eq!(
            canceller.process(&[&lane, &lane, &lane[..4]], &mut out),
            Err(BeamError::LaneLength)
        );
        assert_eq!(out.len(), 8);
    }
}
