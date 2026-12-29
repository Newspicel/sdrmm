use num_complex::Complex;

use super::{CHIPS, CckMode, MAX_BITS};
use crate::soft::Llr;

#[derive(Clone, Debug, PartialEq)]
pub struct Codebook {
    mode: CckMode,
    words: Vec<[Complex<f32>; CHIPS]>,
}

impl Codebook {
    #[must_use]
    pub fn new(mode: CckMode) -> Self {
        let words = (0..mode.words() as u32)
            .map(|index| Self::word(mode, index))
            .collect();
        Self { mode, words }
    }

    fn word(mode: CckMode, index: u32) -> [Complex<f32>; CHIPS] {
        let (p2, p3, p4) = match mode {
            CckMode::Bits8 => (
                quadrant(index & 3),
                quadrant((index >> 2) & 3),
                quadrant((index >> 4) & 3),
            ),
            CckMode::Bits4 => (
                quadrant(1 + 2 * (index & 1)),
                quadrant(0),
                quadrant(2 * ((index >> 1) & 1)),
            ),
        };
        [
            p2 * p3 * p4,
            p3 * p4,
            p2 * p4,
            -p4,
            p2 * p3,
            p3,
            -p2,
            Complex::new(1.0, 0.0),
        ]
    }

    #[must_use]
    pub fn mode(&self) -> CckMode {
        self.mode
    }

    #[must_use]
    pub fn words(&self) -> &[[Complex<f32>; CHIPS]] {
        &self.words
    }

    pub fn chips(&self, label: u32, symbol: usize, out: &mut [Complex<f32>; CHIPS]) {
        let word = &self.words[(label >> 2) as usize % self.words.len()];
        let rotation = quadrant(label + 2 * (symbol as u32 & 1)) * (CHIPS as f32).sqrt().recip();
        for (slot, &chip) in out.iter_mut().zip(word) {
            *slot = chip * rotation;
        }
    }

    /// Appends the chips of `labels`, the first sent as symbol `first_symbol`.
    pub(super) fn push_chips(
        &self,
        labels: &[u32],
        first_symbol: usize,
        out: &mut Vec<Complex<f32>>,
    ) {
        let mut word = [Complex::new(0.0, 0.0); CHIPS];
        for (k, &label) in labels.iter().enumerate() {
            self.chips(label, first_symbol + k, &mut word);
            out.extend_from_slice(&word);
        }
    }

    #[must_use]
    pub fn reference(&self, label: u32, symbol: usize) -> Complex<f32> {
        quadrant(label + 2 * (symbol as u32 & 1))
    }

    /// Correlates eight chips against every word, `out[i] = Σ y·conj(word_i) / √8`.
    ///
    /// Every chip of a word is a power of `j` in `φ2`, `φ3` and `φ4`, so the bank factors like a
    /// fast Walsh transform: partial sums over `φ2`, then `φ3`, then `φ4`, each step only
    /// quarter turns and additions.
    pub fn correlate(&self, chips: &[Complex<f32>; CHIPS], out: &mut [Complex<f32>]) {
        assert!(
            out.len() >= self.words.len(),
            "the bank has {} words; {} slots cannot hold it",
            self.words.len(),
            out.len()
        );
        let scale = (CHIPS as f32).sqrt().recip();
        let y: [Complex<f32>; CHIPS] = std::array::from_fn(|k| chips[k] * scale);
        match self.mode {
            CckMode::Bits8 => {
                #[cfg(target_arch = "aarch64")]
                {
                    correlate_bits8_neon(&y, out);
                }
                #[cfg(not(target_arch = "aarch64"))]
                {
                    for p2 in 0..4 {
                        let u = turn(y[0], p2) + y[1];
                        let v = turn(y[2], p2) - y[3];
                        let s = turn(y[4], p2) + y[5];
                        let t = y[7] - turn(y[6], p2);
                        for p3 in 0..4 {
                            let a = turn(u, p3) + v;
                            let b = turn(s, p3) + t;
                            for p4 in 0..4 {
                                out[(p2 | p3 << 2 | p4 << 4) as usize] = turn(a, p4) + b;
                            }
                        }
                    }
                }
            }
            CckMode::Bits4 => {
                for (half, p2) in [1, 3].into_iter().enumerate() {
                    let a = turn(y[0], p2) + y[1] + turn(y[2], p2) - y[3];
                    let b = turn(y[4], p2) + y[5] + y[7] - turn(y[6], p2);
                    out[half] = a + b;
                    out[half | 2] = b - a;
                }
            }
        }
    }

    #[must_use]
    pub fn decide(&self, bank: &[Complex<f32>], symbol: usize) -> u32 {
        let words = &bank[..self.words.len()];
        let odd_offset = 2 * (symbol as u32 & 1);
        #[cfg(target_arch = "aarch64")]
        if words.len() >= 4 {
            return decide_neon(words, odd_offset);
        }
        decide_scalar(words, odd_offset)
    }

    #[must_use]
    pub fn metric(&self, bank: &[Complex<f32>], label: u32, symbol: usize) -> f32 {
        let r = bank[(label >> 2) as usize % self.words.len()];
        match (label + 2 * (symbol as u32 & 1)) & 3 {
            0 => r.re,
            1 => r.im,
            2 => -r.re,
            _ => -r.im,
        }
    }

    pub fn llrs(&self, bank: &[Complex<f32>], symbol: usize, noise_var: f64, out: &mut [Llr]) {
        let bits = self.mode.bits_per_symbol();
        assert_eq!(out.len(), bits, "one LLR slot per codeword bit");
        assert!(
            noise_var.is_finite() && noise_var > 0.0,
            "noise_var is a measured variance; {noise_var} is not one"
        );
        let mut max0 = [f32::NEG_INFINITY; MAX_BITS];
        let mut max1 = [f32::NEG_INFINITY; MAX_BITS];
        for label in 0..self.mode.alphabet() {
            let metric = self.metric(bank, label, symbol);
            for k in 0..bits {
                if (label >> k) & 1 == 1 {
                    max1[k] = max1[k].max(metric);
                } else {
                    max0[k] = max0[k].max(metric);
                }
            }
        }
        let scale = 2.0 / noise_var;
        for (k, slot) in out.iter_mut().enumerate() {
            *slot = Llr((f64::from(max1[k] - max0[k]) * scale) as f32);
        }
    }
}

/// `z · conj(jⁿ)`: a quarter turn costs a swap and a sign.
fn turn(z: Complex<f32>, n: u32) -> Complex<f32> {
    match n & 3 {
        0 => z,
        1 => Complex::new(z.im, -z.re),
        2 => -z,
        _ => Complex::new(-z.im, z.re),
    }
}

fn decide_scalar(words: &[Complex<f32>], odd_offset: u32) -> u32 {
    let mut best = (0u32, f32::NEG_INFINITY);
    for (word, &r) in words.iter().enumerate() {
        let bound = r.re.abs().max(r.im.abs());
        if bound <= best.1 {
            continue;
        }
        let base = (word as u32) << 2;
        for q in 0..4u32 {
            let metric = match (q + odd_offset) & 3 {
                0 => r.re,
                1 => r.im,
                2 => -r.re,
                _ => -r.im,
            };
            if metric > best.1 {
                best = (base | q, metric);
            }
        }
    }
    best.0
}

#[cfg(target_arch = "aarch64")]
fn decide_neon(words: &[Complex<f32>], odd_offset: u32) -> u32 {
    use std::arch::aarch64::{vabsq_f32, vld2q_f32, vmaxq_f32, vmaxvq_f32};
    let mut best = (0u32, f32::NEG_INFINITY);
    let mut i = 0;
    let ptr = words.as_ptr().cast::<f32>();
    while i + 4 <= words.len() {
        let bound = unsafe {
            let v = vld2q_f32(ptr.add(2 * i));
            vmaxvq_f32(vmaxq_f32(vabsq_f32(v.0), vabsq_f32(v.1)))
        };
        if bound > best.1 {
            for k in 0..4 {
                let r = words[i + k];
                if r.re.abs().max(r.im.abs()) <= best.1 {
                    continue;
                }
                let base = ((i + k) as u32) << 2;
                for q in 0..4u32 {
                    let metric = match (q + odd_offset) & 3 {
                        0 => r.re,
                        1 => r.im,
                        2 => -r.re,
                        _ => -r.im,
                    };
                    if metric > best.1 {
                        best = (base | q, metric);
                    }
                }
            }
        }
        i += 4;
    }
    for (offset, &r) in words[i..].iter().enumerate() {
        if r.re.abs().max(r.im.abs()) <= best.1 {
            continue;
        }
        let base = ((i + offset) as u32) << 2;
        for q in 0..4u32 {
            let metric = match (q + odd_offset) & 3 {
                0 => r.re,
                1 => r.im,
                2 => -r.re,
                _ => -r.im,
            };
            if metric > best.1 {
                best = (base | q, metric);
            }
        }
    }
    best.0
}

#[cfg(target_arch = "aarch64")]
fn correlate_bits8_neon(y: &[Complex<f32>; CHIPS], out: &mut [Complex<f32>]) {
    use std::arch::aarch64::{
        float32x4_t, float32x4x2_t, vaddq_f32, vdupq_n_f32, vld1q_f32, vst2q_f32, vsubq_f32,
    };
    #[inline(always)]
    unsafe fn turns(z: Complex<f32>) -> (float32x4_t, float32x4_t) {
        let re = [z.re, z.im, -z.re, -z.im];
        let im = [z.im, -z.re, -z.im, z.re];
        unsafe { (vld1q_f32(re.as_ptr()), vld1q_f32(im.as_ptr())) }
    }
    #[inline(always)]
    unsafe fn store_p4(
        dst: *mut f32,
        p3: usize,
        a_re: float32x4_t,
        a_im: float32x4_t,
        b_re: float32x4_t,
        b_im: float32x4_t,
    ) {
        let base = p3 << 2;
        unsafe {
            vst2q_f32(
                dst.add(2 * base),
                float32x4x2_t(vaddq_f32(b_re, a_re), vaddq_f32(b_im, a_im)),
            );
            vst2q_f32(
                dst.add(2 * (base | 0x10)),
                float32x4x2_t(vaddq_f32(b_re, a_im), vsubq_f32(b_im, a_re)),
            );
            vst2q_f32(
                dst.add(2 * (base | 0x20)),
                float32x4x2_t(vsubq_f32(b_re, a_re), vsubq_f32(b_im, a_im)),
            );
            vst2q_f32(
                dst.add(2 * (base | 0x30)),
                float32x4x2_t(vsubq_f32(b_re, a_im), vaddq_f32(b_im, a_re)),
            );
        }
    }
    unsafe {
        let (t0_re, t0_im) = turns(y[0]);
        let (t2_re, t2_im) = turns(y[2]);
        let (t4_re, t4_im) = turns(y[4]);
        let (t6_re, t6_im) = turns(y[6]);
        let u_re = vaddq_f32(t0_re, vdupq_n_f32(y[1].re));
        let u_im = vaddq_f32(t0_im, vdupq_n_f32(y[1].im));
        let v_re = vsubq_f32(t2_re, vdupq_n_f32(y[3].re));
        let v_im = vsubq_f32(t2_im, vdupq_n_f32(y[3].im));
        let s_re = vaddq_f32(t4_re, vdupq_n_f32(y[5].re));
        let s_im = vaddq_f32(t4_im, vdupq_n_f32(y[5].im));
        let t_re = vsubq_f32(vdupq_n_f32(y[7].re), t6_re);
        let t_im = vsubq_f32(vdupq_n_f32(y[7].im), t6_im);
        let dst = out.as_mut_ptr().cast::<f32>();

        store_p4(
            dst,
            0,
            vaddq_f32(v_re, u_re),
            vaddq_f32(v_im, u_im),
            vaddq_f32(t_re, s_re),
            vaddq_f32(t_im, s_im),
        );
        store_p4(
            dst,
            1,
            vaddq_f32(v_re, u_im),
            vsubq_f32(v_im, u_re),
            vaddq_f32(t_re, s_im),
            vsubq_f32(t_im, s_re),
        );
        store_p4(
            dst,
            2,
            vsubq_f32(v_re, u_re),
            vsubq_f32(v_im, u_im),
            vsubq_f32(t_re, s_re),
            vsubq_f32(t_im, s_im),
        );
        store_p4(
            dst,
            3,
            vsubq_f32(v_re, u_im),
            vaddq_f32(v_im, u_re),
            vsubq_f32(t_re, s_im),
            vaddq_f32(t_im, s_re),
        );
    }
}

fn quadrant(index: u32) -> Complex<f32> {
    match index & 3 {
        0 => Complex::new(1.0, 0.0),
        1 => Complex::new(0.0, 1.0),
        2 => Complex::new(-1.0, 0.0),
        _ => Complex::new(0.0, -1.0),
    }
}
