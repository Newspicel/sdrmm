use num_complex::Complex;

use super::{STRIDE, corner_coeff, flush_denormal_iq};

/// Removes a zero-IF front end's own DC term from a complex stream.
///
/// A signal genuinely at 0 Hz is arithmetically indistinguishable from that offset and is removed
/// with it, so the corner must stay far below one analysis bin.
#[derive(Clone, Debug)]
pub struct IqDcBlocker {
    mean: Complex<f32>,
    coeff: f32,
    powers: [f32; STRIDE + 1],
}

impl IqDcBlocker {
    #[must_use]
    pub fn new(rate: f64, corner_hz: f64) -> Self {
        assert!(
            rate > 0.0 && corner_hz > 0.0,
            "rate and corner must be positive"
        );
        let coeff = corner_coeff(rate, corner_hz);
        let keep = 1.0 - coeff;
        Self {
            mean: Complex::new(0.0, 0.0),
            coeff,
            powers: std::array::from_fn(|power| keep.powi(power as i32)),
        }
    }

    pub fn reset(&mut self) {
        self.mean = Complex::new(0.0, 0.0);
    }

    pub fn hold(&self, samples: &mut [Complex<f32>]) {
        let mean = if self.mean.is_finite() {
            self.mean
        } else {
            Complex::new(0.0, 0.0)
        };
        for s in samples {
            *s = if s.is_finite() {
                *s - mean
            } else {
                Complex::new(0.0, 0.0)
            };
        }
    }

    pub fn process(&mut self, samples: &mut [Complex<f32>]) {
        if !self.mean.is_finite() {
            self.reset();
        }
        #[cfg(target_arch = "aarch64")]
        let rest = self.process_neon(samples);
        #[cfg(not(target_arch = "aarch64"))]
        let rest = samples;
        let (strides, tail) = rest.as_chunks_mut::<STRIDE>();
        for stride in strides {
            if stride.iter().all(|s| s.is_finite()) {
                self.stride(stride);
            } else {
                for s in stride {
                    self.step(s);
                }
            }
        }
        for s in tail {
            self.step(s);
        }
        self.mean = flush_denormal_iq(self.mean);
    }

    #[cfg(target_arch = "aarch64")]
    fn process_neon<'a>(&mut self, samples: &'a mut [Complex<f32>]) -> &'a mut [Complex<f32>] {
        use std::arch::aarch64::{
            float32x4x2_t, vandq_u32, vdupq_n_f32, vdupq_n_u32, vextq_f32, vfmaq_laneq_f32,
            vfmaq_n_f32, vgetq_lane_f32, vld1q_f32, vld2q_f32, vmaxq_u32, vmaxvq_u32, vmulq_n_f32,
            vreinterpretq_u32_f32, vst2q_f32, vsubq_f32,
        };
        let (blocks, rest) = samples.as_chunks_mut::<16>();
        if blocks.is_empty() {
            return rest;
        }
        let c = self.coeff;
        let [_, a1, a2, a3, a4] = self.powers;
        let a5 = a4 * a1;
        let a6 = a4 * a2;
        let a7 = a4 * a3;
        let a8 = a4 * a4;
        let a9 = a8 * a1;
        let a10 = a8 * a2;
        let a11 = a8 * a3;
        let a12 = a8 * a4;
        let a13 = a12 * a1;
        let a14 = a12 * a2;
        let a15 = a12 * a3;
        let a16 = a8 * a8;
        let w0_arr = [a1, a2, a3, a4];
        let w4_arr = [a5, a6, a7, a8];
        let w8_arr = [a9, a10, a11, a12];
        let w12_arr = [a13, a14, a15, a16];
        unsafe {
            let zero = vdupq_n_f32(0.0);
            let exp_mask = vdupq_n_u32(0x7F80_0000);
            let w0 = vld1q_f32(w0_arr.as_ptr());
            let w4 = vld1q_f32(w4_arr.as_ptr());
            let w8 = vld1q_f32(w8_arr.as_ptr());
            let w12 = vld1q_f32(w12_arr.as_ptr());
            let mut m_re = self.mean.re;
            let mut m_im = self.mean.im;
            for block in blocks {
                let ptr = block.as_mut_ptr().cast::<f32>();
                let v0 = vld2q_f32(ptr);
                let v1 = vld2q_f32(ptr.add(8));
                let v2 = vld2q_f32(ptr.add(16));
                let v3 = vld2q_f32(ptr.add(24));
                let e0 = vmaxq_u32(
                    vandq_u32(vreinterpretq_u32_f32(v0.0), exp_mask),
                    vandq_u32(vreinterpretq_u32_f32(v0.1), exp_mask),
                );
                let e1 = vmaxq_u32(
                    vandq_u32(vreinterpretq_u32_f32(v1.0), exp_mask),
                    vandq_u32(vreinterpretq_u32_f32(v1.1), exp_mask),
                );
                let e2 = vmaxq_u32(
                    vandq_u32(vreinterpretq_u32_f32(v2.0), exp_mask),
                    vandq_u32(vreinterpretq_u32_f32(v2.1), exp_mask),
                );
                let e3 = vmaxq_u32(
                    vandq_u32(vreinterpretq_u32_f32(v3.0), exp_mask),
                    vandq_u32(vreinterpretq_u32_f32(v3.1), exp_mask),
                );
                if vmaxvq_u32(vmaxq_u32(vmaxq_u32(e0, e1), vmaxq_u32(e2, e3))) == 0x7F80_0000 {
                    self.mean = Complex::new(m_re, m_im);
                    for s in block.iter_mut() {
                        self.step(s);
                    }
                    m_re = self.mean.re;
                    m_im = self.mean.im;
                    continue;
                }

                let tr0 = vfmaq_n_f32(v0.0, vextq_f32::<3>(zero, v0.0), a1);
                let tr1 = vfmaq_n_f32(v1.0, vextq_f32::<3>(zero, v1.0), a1);
                let tr2 = vfmaq_n_f32(v2.0, vextq_f32::<3>(zero, v2.0), a1);
                let tr3 = vfmaq_n_f32(v3.0, vextq_f32::<3>(zero, v3.0), a1);
                let pr0 = vfmaq_n_f32(tr0, vextq_f32::<2>(zero, tr0), a2);
                let mut pr1 = vfmaq_n_f32(tr1, vextq_f32::<2>(zero, tr1), a2);
                let mut pr2 = vfmaq_n_f32(tr2, vextq_f32::<2>(zero, tr2), a2);
                let mut pr3 = vfmaq_n_f32(tr3, vextq_f32::<2>(zero, tr3), a2);
                pr1 = vfmaq_laneq_f32::<3>(pr1, w0, pr0);
                pr3 = vfmaq_laneq_f32::<3>(pr3, w0, pr2);
                pr2 = vfmaq_laneq_f32::<3>(pr2, w0, pr1);
                pr3 = vfmaq_laneq_f32::<3>(pr3, w4, pr1);

                let cr0 = vmulq_n_f32(pr0, c);
                let cr1 = vmulq_n_f32(pr1, c);
                let cr2 = vmulq_n_f32(pr2, c);
                let cr3 = vmulq_n_f32(pr3, c);
                let cur_re = m_re;
                m_re = cur_re.mul_add(a16, vgetq_lane_f32::<3>(cr3));
                let or0 = vsubq_f32(v0.0, vfmaq_n_f32(cr0, w0, cur_re));
                let or1 = vsubq_f32(v1.0, vfmaq_n_f32(cr1, w4, cur_re));
                let or2 = vsubq_f32(v2.0, vfmaq_n_f32(cr2, w8, cur_re));
                let or3 = vsubq_f32(v3.0, vfmaq_n_f32(cr3, w12, cur_re));

                let ti0 = vfmaq_n_f32(v0.1, vextq_f32::<3>(zero, v0.1), a1);
                let ti1 = vfmaq_n_f32(v1.1, vextq_f32::<3>(zero, v1.1), a1);
                let ti2 = vfmaq_n_f32(v2.1, vextq_f32::<3>(zero, v2.1), a1);
                let ti3 = vfmaq_n_f32(v3.1, vextq_f32::<3>(zero, v3.1), a1);
                let pi0 = vfmaq_n_f32(ti0, vextq_f32::<2>(zero, ti0), a2);
                let mut pi1 = vfmaq_n_f32(ti1, vextq_f32::<2>(zero, ti1), a2);
                let mut pi2 = vfmaq_n_f32(ti2, vextq_f32::<2>(zero, ti2), a2);
                let mut pi3 = vfmaq_n_f32(ti3, vextq_f32::<2>(zero, ti3), a2);
                pi1 = vfmaq_laneq_f32::<3>(pi1, w0, pi0);
                pi3 = vfmaq_laneq_f32::<3>(pi3, w0, pi2);
                pi2 = vfmaq_laneq_f32::<3>(pi2, w0, pi1);
                pi3 = vfmaq_laneq_f32::<3>(pi3, w4, pi1);

                let ci0 = vmulq_n_f32(pi0, c);
                let ci1 = vmulq_n_f32(pi1, c);
                let ci2 = vmulq_n_f32(pi2, c);
                let ci3 = vmulq_n_f32(pi3, c);
                let cur_im = m_im;
                m_im = cur_im.mul_add(a16, vgetq_lane_f32::<3>(ci3));
                let oi0 = vsubq_f32(v0.1, vfmaq_n_f32(ci0, w0, cur_im));
                let oi1 = vsubq_f32(v1.1, vfmaq_n_f32(ci1, w4, cur_im));
                let oi2 = vsubq_f32(v2.1, vfmaq_n_f32(ci2, w8, cur_im));
                let oi3 = vsubq_f32(v3.1, vfmaq_n_f32(ci3, w12, cur_im));

                vst2q_f32(ptr, float32x4x2_t(or0, oi0));
                vst2q_f32(ptr.add(8), float32x4x2_t(or1, oi1));
                vst2q_f32(ptr.add(16), float32x4x2_t(or2, oi2));
                vst2q_f32(ptr.add(24), float32x4x2_t(or3, oi3));
            }
            self.mean = Complex::new(m_re, m_im);
        }
        rest
    }

    fn stride(&mut self, stride: &mut [Complex<f32>; STRIDE]) {
        let [x1, x2, x3, x4] = *stride;
        let [_, a1, a2, a3, a4] = self.powers;
        let c = self.coeff;
        let m0 = self.mean;
        let m1 = m0 * a1 + x1 * c;
        let m2 = m0 * a2 + (x1 * a1 + x2) * c;
        let m3 = m0 * a3 + (x1 * a2 + x2 * a1 + x3) * c;
        let m4 = m0 * a4 + (x1 * a3 + x2 * a2 + x3 * a1 + x4) * c;
        *stride = [x1 - m1, x2 - m2, x3 - m3, x4 - m4];
        self.mean = m4;
    }

    fn step(&mut self, s: &mut Complex<f32>) {
        if s.is_finite() {
            self.mean += (*s - self.mean) * self.coeff;
            *s -= self.mean;
        } else {
            *s = Complex::new(0.0, 0.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        math::complex::{narrow, widen},
        testutil::{complex_tone, rms_c},
    };

    #[test]
    fn strided_dc_blocking_matches_the_one_pole_recursion() {
        let mut samples: Vec<Complex<f32>> = complex_tone(0.013, 3_001)
            .into_iter()
            .map(|s| s + Complex::new(0.4, -0.3))
            .collect();
        samples[1_234] = Complex::new(f32::NAN, 0.0);
        let mut reference = samples.clone();
        let mut blocker = IqDcBlocker::new(48_000.0, 20.0);
        let coeff = blocker.coeff;
        blocker.process(&mut samples);
        let mut mean = Complex::new(0.0f64, 0.0);
        for s in &mut reference {
            if s.is_finite() {
                let x = widen(*s);
                mean += (x - mean) * f64::from(coeff);
                *s = narrow(x - mean);
            } else {
                *s = Complex::new(0.0, 0.0);
            }
        }
        for (got, want) in samples.iter().zip(&reference) {
            assert!((got - want).norm() < 1e-5, "{got} vs {want}");
        }
        assert_eq!(samples[1_234], Complex::new(0.0, 0.0));
    }
    const IQ_RATE: f64 = 2_400_000.0;
    const IQ_CORNER: f64 = 20.0;

    #[test]
    fn iq_dc_blocker_removes_a_complex_offset() {
        let mut blocker = IqDcBlocker::new(IQ_RATE, IQ_CORNER);
        let mut x = vec![Complex::new(0.021, -0.014); 1 << 19];
        blocker.process(&mut x);
        let residue = rms_c(&x[x.len() / 2..]);
        assert!(residue < 1e-4, "dc residue {residue}");
    }

    #[test]
    fn iq_dc_blocker_leaves_a_carrier_one_bin_off_dc_alone() {
        let n = 1 << 19;
        let bin_hz = IQ_RATE / 4_096.0;
        let mut x = complex_tone(bin_hz / IQ_RATE, n);
        let clean = rms_c(&x[n / 2..]);
        IqDcBlocker::new(IQ_RATE, IQ_CORNER).process(&mut x);
        let gain = rms_c(&x[n / 2..]) / clean;
        assert!((0.99..1.01).contains(&gain), "one bin off dc: gain {gain}");
    }

    #[test]
    fn iq_dc_blocker_separates_an_offset_from_a_carrier_riding_on_it() {
        let n = 1 << 19;
        let offset = Complex::new(0.05, 0.03);
        let mut x = complex_tone(50_000.0 / IQ_RATE, n);
        for s in &mut x {
            *s += offset;
        }
        IqDcBlocker::new(IQ_RATE, IQ_CORNER).process(&mut x);
        let tail = &x[n / 2..];
        let mean: Complex<f32> = tail.iter().sum::<Complex<f32>>() / tail.len() as f32;
        assert!(mean.norm() < 1e-3, "offset survived: {}", mean.norm());
        assert!(
            (rms_c(tail) - 1.0).abs() < 0.01,
            "carrier lost: {}",
            rms_c(tail)
        );
    }

    #[test]
    fn iq_dc_blocker_recovers_after_a_non_finite_sample() {
        let mut blocker = IqDcBlocker::new(IQ_RATE, IQ_CORNER);
        let mut poisoned = vec![Complex::new(0.5, 0.5); 4_096];
        poisoned[0] = Complex::new(f32::NAN, 0.0);
        blocker.process(&mut poisoned);
        assert!(
            poisoned.iter().all(|s| s.is_finite()),
            "a non-finite sample poisoned the stream"
        );
    }

    #[test]
    fn a_held_iq_dc_blocker_keeps_its_estimate_through_a_burst() {
        let offset = Complex::new(0.02, -0.01);
        let mut blocker = IqDcBlocker::new(IQ_RATE, IQ_CORNER);
        let mut settled = vec![offset; 1 << 19];
        blocker.process(&mut settled);
        let mut burst = vec![Complex::new(0.9, 0.9); 1 << 16];
        blocker.hold(&mut burst);
        assert!((burst[0] - Complex::new(0.88, 0.91)).norm() < 1e-3);
        let mut after = vec![offset; 8];
        blocker.process(&mut after);
        assert!(after[0].norm() < 1e-3, "the burst moved the estimate");
    }

    #[test]
    fn silence_settles_the_estimate_at_exactly_zero() {
        let mut blocker = IqDcBlocker::new(48_000.0, 20.0);
        blocker.process(&mut vec![Complex::new(0.5, -0.5); 4_096]);
        blocker.process(&mut vec![Complex::new(0.0, 0.0); 200_000]);
        assert_eq!(blocker.mean, Complex::new(0.0, 0.0));
    }

    #[test]
    fn iq_dc_blocker_resets_its_estimate() {
        let mut blocker = IqDcBlocker::new(IQ_RATE, IQ_CORNER);
        let mut settled = vec![Complex::new(1.0, 0.0); 1 << 19];
        blocker.process(&mut settled);
        blocker.reset();
        let mut fresh = vec![Complex::new(1.0, 0.0); 8];
        blocker.process(&mut fresh);
        assert!(
            fresh[0].norm() > 0.99,
            "a reset blocker kept its old estimate"
        );
    }
}
