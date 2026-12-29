use num_complex::Complex;
use sdrmm_dsp::math::fft::Transform;

use super::{GfdmParams, MAX_BLOCK};

const SINGULAR_PIVOT: f64 = 1e-12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GfdmDetector {
    ZeroForcing,
    Matched,
}

#[derive(Clone)]
pub struct GfdmDemod {
    params: GfdmParams,
    /// Polyphase receive weights stored as `[m * M * K + r * K + q]`, with `1 / K` folded in for
    /// zero-forcing so the final `K`-point forward FFT yields the recovered data symbols directly.
    weights: Vec<f32>,
    fft: Transform,
    buf: Vec<Complex<f32>>,
    amplification: Vec<f32>,
    block: Vec<Complex<f32>>,
}

impl GfdmDemod {
    #[must_use]
    pub fn new(params: GfdmParams, detector: GfdmDetector) -> Self {
        let k_count = params.subcarriers;
        let m_count = params.subsymbols;
        let n = params.block();
        let g = params.prototype();
        let mut weights = vec![0.0f32; m_count * m_count * k_count];
        let mut row_energy = vec![0.0f64; m_count];
        let mut g_q = vec![0.0f64; m_count * m_count];
        let inv_k = (k_count as f64).recip();
        for q in 0..k_count {
            for r in 0..m_count {
                for m in 0..m_count {
                    let shifted = ((r + m_count - m) % m_count) * k_count + q;
                    g_q[r * m_count + m] = g[shifted];
                }
            }
            match detector {
                GfdmDetector::ZeroForcing => {
                    assert!(
                        invert_real(&mut g_q, m_count).is_some(),
                        "the GFDM prototype at roll-off {} over a {}×{} block has no inverse",
                        params.rolloff,
                        k_count,
                        m_count
                    );
                    for m in 0..m_count {
                        for r in 0..m_count {
                            let w = g_q[m * m_count + r] * inv_k;
                            weights[(m * m_count + r) * k_count + q] = w as f32;
                            row_energy[m] += w * w;
                        }
                    }
                }
                GfdmDetector::Matched => {
                    for m in 0..m_count {
                        for r in 0..m_count {
                            let w = g_q[r * m_count + m];
                            weights[(m * m_count + r) * k_count + q] = w as f32;
                            row_energy[m] += w * w;
                        }
                    }
                }
            }
        }
        let mut amplification = vec![0.0f32; n];
        for k in 0..k_count {
            for m in 0..m_count {
                amplification[k * m_count + m] = row_energy[m] as f32;
            }
        }
        Self {
            weights,
            fft: Transform::forward(k_count),
            buf: vec![Complex::new(0.0, 0.0); k_count],
            amplification,
            block: vec![Complex::new(0.0, 0.0); n],
            params,
        }
    }

    #[must_use]
    pub fn params(&self) -> &GfdmParams {
        &self.params
    }

    #[must_use]
    pub fn amplification(&self) -> &[f32] {
        &self.amplification
    }

    pub fn detect_block(&self, window: &[Complex<f32>], out: &mut [Complex<f32>]) {
        let k_count = self.params.subcarriers;
        let m_count = self.params.subsymbols;
        debug_assert_eq!(window.len(), k_count * m_count);
        debug_assert_eq!(out.len(), k_count * m_count);
        let mut buf = [Complex::new(0.0, 0.0); MAX_BLOCK];
        let mut scratch = [Complex::new(0.0, 0.0); 4 * MAX_BLOCK];
        let fft_scratch = &mut scratch[..self.fft.scratch_len()];
        let line = &mut buf[..k_count];
        for m in 0..m_count {
            let row_weights = &self.weights[m * m_count * k_count..(m + 1) * m_count * k_count];
            combine_polyphase(window, row_weights, k_count, m_count, line);
            self.fft.process_with_scratch(line, fft_scratch);
            for (k, &val) in line.iter().enumerate() {
                out[k * m_count + m] = val;
            }
        }
    }

    pub fn demodulate(&mut self, x: &[Complex<f32>], out: &mut Vec<Complex<f32>>) {
        let k_count = self.params.subcarriers;
        let m_count = self.params.subsymbols;
        let cp = self.params.cp;
        let samples = self.params.samples();
        let blocks = x.len() / samples;
        out.reserve(blocks * k_count * m_count);
        for chunk in x.chunks_exact(samples) {
            let window = &chunk[cp..];
            for m in 0..m_count {
                let row_weights = &self.weights[m * m_count * k_count..(m + 1) * m_count * k_count];
                combine_polyphase(window, row_weights, k_count, m_count, &mut self.buf);
                self.fft.process(&mut self.buf);
                for (k, &val) in self.buf.iter().enumerate() {
                    self.block[k * m_count + m] = val;
                }
            }
            out.extend_from_slice(&self.block);
        }
    }
}

pub(super) fn combine_polyphase(
    input: &[Complex<f32>],
    weights: &[f32],
    k_count: usize,
    m_count: usize,
    out: &mut [Complex<f32>],
) {
    debug_assert_eq!(input.len(), m_count * k_count);
    debug_assert_eq!(weights.len(), m_count * k_count);
    debug_assert_eq!(out.len(), k_count);
    #[cfg(target_arch = "aarch64")]
    let done = {
        use std::arch::aarch64::{
            float32x4x2_t, vfmaq_f32, vld1q_f32, vld2q_f32, vmulq_f32, vst2q_f32,
        };
        let n = k_count & !3;
        let ip = input.as_ptr().cast::<f32>();
        let wp = weights.as_ptr();
        let dp = out.as_mut_ptr().cast::<f32>();
        let mut q = 0;
        unsafe {
            while q < n {
                let s0 = vld2q_f32(ip.add(2 * q));
                let w0 = vld1q_f32(wp.add(q));
                let mut re = vmulq_f32(s0.0, w0);
                let mut im = vmulq_f32(s0.1, w0);
                for r in 1..m_count {
                    let off = r * k_count + q;
                    let sr = vld2q_f32(ip.add(2 * off));
                    let wr = vld1q_f32(wp.add(off));
                    re = vfmaq_f32(re, sr.0, wr);
                    im = vfmaq_f32(im, sr.1, wr);
                }
                vst2q_f32(dp.add(2 * q), float32x4x2_t(re, im));
                q += 4;
            }
        }
        q
    };
    #[cfg(not(target_arch = "aarch64"))]
    let done = 0;
    for q in done..k_count {
        let mut re = input[q].re * weights[q];
        let mut im = input[q].im * weights[q];
        for r in 1..m_count {
            let off = r * k_count + q;
            let w = weights[off];
            re += input[off].re * w;
            im += input[off].im * w;
        }
        out[q] = Complex::new(re, im);
    }
}

fn invert_real(a: &mut [f64], n: usize) -> Option<()> {
    let mut inv = vec![0.0f64; n * n];
    for i in 0..n {
        inv[i * n + i] = 1.0;
    }
    for col in 0..n {
        let (pivot, magnitude) = (col..n).fold((col, 0.0), |(best, mag), row| {
            let candidate = a[row * n + col].abs();
            if candidate > mag {
                (row, candidate)
            } else {
                (best, mag)
            }
        });
        if magnitude < SINGULAR_PIVOT {
            return None;
        }
        if pivot != col {
            for k in 0..n {
                a.swap(pivot * n + k, col * n + k);
                inv.swap(pivot * n + k, col * n + k);
            }
        }
        let scale = a[col * n + col].recip();
        for k in 0..n {
            a[col * n + k] *= scale;
            inv[col * n + k] *= scale;
        }
        for row in 0..n {
            if row == col {
                continue;
            }
            let factor = a[row * n + col];
            if factor == 0.0 {
                continue;
            }
            for k in 0..n {
                let (a_col, inv_col) = (a[col * n + k], inv[col * n + k]);
                a[row * n + k] -= factor * a_col;
                inv[row * n + k] -= factor * inv_col;
            }
        }
    }
    a.copy_from_slice(&inv);
    Some(())
}
