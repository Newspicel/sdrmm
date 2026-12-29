use num_complex::Complex;
use sdrmm_dsp::math::fft::Transform;

use super::FbmcParams;

#[derive(Clone)]
pub struct FbmcDemod {
    params: FbmcParams,
    prototype: Vec<f32>,
    bins: Vec<usize>,
    phases: [Vec<Complex<f32>>; 4],
    fft: Transform,
    buf: Vec<Complex<f32>>,
    even_half: Vec<f32>,
}

impl FbmcDemod {
    #[must_use]
    pub fn new(params: FbmcParams) -> Self {
        let prototype: Vec<f32> = params.prototype().into_iter().map(|v| v as f32).collect();
        let bins: Vec<usize> = (0..params.allocated).map(|i| params.bin(i)).collect();
        let phases = std::array::from_fn(|slot| {
            (0..params.allocated)
                .map(|i| params.oqam_phase(i, slot).conj())
                .collect()
        });
        let m = params.subcarriers;
        Self {
            fft: Transform::forward(m),
            buf: vec![Complex::new(0.0, 0.0); m],
            even_half: vec![0.0; params.allocated],
            prototype,
            bins,
            phases,
            params,
        }
    }

    #[must_use]
    pub fn params(&self) -> &FbmcParams {
        &self.params
    }

    pub fn demodulate(
        &mut self,
        x: &[Complex<f32>],
        symbols: usize,
        out: &mut Vec<Complex<f32>>,
    ) -> usize {
        let m = self.params.subcarriers;
        let stride = self.params.slot_stride();
        let len = self.params.prototype_len();
        out.reserve(symbols * self.params.allocated);
        for symbol in 0..symbols {
            let slot0 = 2 * symbol;
            let slot1 = slot0 + 1;
            if slot1 * stride + len > x.len() {
                return symbol;
            }
            fold_polyphase(
                &x[slot0 * stride..slot0 * stride + len],
                &self.prototype,
                m,
                &mut self.buf,
            );
            self.fft.process(&mut self.buf);
            let p0 = &self.phases[slot0 & 3];
            for ((dst, &bin), &phase) in self.even_half.iter_mut().zip(&self.bins).zip(p0) {
                let z = self.buf[bin];
                *dst = z.re * phase.re - z.im * phase.im;
            }

            fold_polyphase(
                &x[slot1 * stride..slot1 * stride + len],
                &self.prototype,
                m,
                &mut self.buf,
            );
            self.fft.process(&mut self.buf);
            let p1 = &self.phases[slot1 & 3];
            for ((&re, &bin), &phase) in self.even_half.iter().zip(&self.bins).zip(p1) {
                let z = self.buf[bin];
                let im = z.re * phase.re - z.im * phase.im;
                out.push(Complex::new(re, im));
            }
        }
        symbols
    }
}

fn fold_polyphase(window: &[Complex<f32>], prototype: &[f32], m: usize, out: &mut [Complex<f32>]) {
    debug_assert_eq!(window.len(), 4 * m);
    debug_assert_eq!(prototype.len(), 4 * m);
    debug_assert_eq!(out.len(), m);
    let (x0, x1, x2, x3) = (
        &window[..m],
        &window[m..2 * m],
        &window[2 * m..3 * m],
        &window[3 * m..4 * m],
    );
    let (p0, p1, p2, p3) = (
        &prototype[..m],
        &prototype[m..2 * m],
        &prototype[2 * m..3 * m],
        &prototype[3 * m..4 * m],
    );
    #[cfg(target_arch = "aarch64")]
    let done = {
        use std::arch::aarch64::{
            float32x4x2_t, vfmaq_f32, vld1q_f32, vld2q_f32, vmulq_f32, vst2q_f32,
        };
        let n = m & !3;
        let mut q = 0;
        unsafe {
            let (px0, px1, px2, px3) = (
                x0.as_ptr().cast::<f32>(),
                x1.as_ptr().cast::<f32>(),
                x2.as_ptr().cast::<f32>(),
                x3.as_ptr().cast::<f32>(),
            );
            let (pp0, pp1, pp2, pp3) = (p0.as_ptr(), p1.as_ptr(), p2.as_ptr(), p3.as_ptr());
            let dst = out.as_mut_ptr().cast::<f32>();
            while q < n {
                let s0 = vld2q_f32(px0.add(2 * q));
                let w0 = vld1q_f32(pp0.add(q));
                let mut re = vmulq_f32(s0.0, w0);
                let mut im = vmulq_f32(s0.1, w0);

                let s1 = vld2q_f32(px1.add(2 * q));
                let w1 = vld1q_f32(pp1.add(q));
                re = vfmaq_f32(re, s1.0, w1);
                im = vfmaq_f32(im, s1.1, w1);

                let s2 = vld2q_f32(px2.add(2 * q));
                let w2 = vld1q_f32(pp2.add(q));
                re = vfmaq_f32(re, s2.0, w2);
                im = vfmaq_f32(im, s2.1, w2);

                let s3 = vld2q_f32(px3.add(2 * q));
                let w3 = vld1q_f32(pp3.add(q));
                re = vfmaq_f32(re, s3.0, w3);
                im = vfmaq_f32(im, s3.1, w3);

                vst2q_f32(dst.add(2 * q), float32x4x2_t(re, im));
                q += 4;
            }
        }
        q
    };
    #[cfg(not(target_arch = "aarch64"))]
    let done = 0;
    for q in done..m {
        out[q] = x0[q] * p0[q] + x1[q] * p1[q] + x2[q] * p2[q] + x3[q] * p3[q];
    }
}
