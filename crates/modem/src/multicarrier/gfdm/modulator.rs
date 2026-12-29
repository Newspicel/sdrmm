use num_complex::Complex;
use sdrmm_dsp::math::fft::Transform;

use super::{GfdmParams, GfdmPreamble, demod::combine_polyphase};

#[derive(Clone)]
pub struct GfdmMod {
    params: GfdmParams,
    /// Polyphase synthesis weights stored as `[r * M * K + m * K + q]`.
    weights: Vec<f32>,
    ifft: Transform,
    subsymbols: Vec<Complex<f32>>,
    block: Vec<Complex<f32>>,
    preamble: Vec<Complex<f32>>,
}

impl GfdmMod {
    #[must_use]
    pub fn new(params: GfdmParams) -> Self {
        let k_count = params.subcarriers;
        let m_count = params.subsymbols;
        let n = params.block();
        assert!(
            params.cp <= n,
            "a cyclic prefix is a copy of the block's tail; {} samples of a {}-sample block is \
             not one",
            params.cp,
            n
        );
        let g = params.prototype();
        let mut weights = vec![0.0f32; m_count * m_count * k_count];
        for r in 0..m_count {
            for m in 0..m_count {
                let shift = ((r + m_count - m) % m_count) * k_count;
                let dst =
                    &mut weights[(r * m_count + m) * k_count..(r * m_count + m + 1) * k_count];
                for (q, slot) in dst.iter_mut().enumerate() {
                    *slot = g[shift + q] as f32;
                }
            }
        }
        Self {
            weights,
            ifft: Transform::inverse(k_count),
            subsymbols: vec![Complex::new(0.0, 0.0); n],
            block: vec![Complex::new(0.0, 0.0); n],
            preamble: GfdmPreamble::new(&params).block().to_vec(),
            params,
        }
    }

    #[must_use]
    pub fn params(&self) -> &GfdmParams {
        &self.params
    }

    pub fn preamble(&self, out: &mut Vec<Complex<f32>>) {
        let n = self.params.block();
        out.extend_from_slice(&self.preamble[n - self.params.cp..]);
        out.extend_from_slice(&self.preamble);
    }

    pub fn frame(&mut self, points: &[Complex<f32>], out: &mut Vec<Complex<f32>>) {
        self.preamble(out);
        self.modulate(points, out);
    }

    pub fn modulate(&mut self, points: &[Complex<f32>], out: &mut Vec<Complex<f32>>) {
        let k_count = self.params.subcarriers;
        let m_count = self.params.subsymbols;
        let n = self.params.block();
        let blocks = points.len() / n;
        out.reserve(blocks * self.params.samples());
        for chunk in points.chunks_exact(n) {
            for m in 0..m_count {
                let line = &mut self.subsymbols[m * k_count..(m + 1) * k_count];
                for (k, slot) in line.iter_mut().enumerate() {
                    *slot = chunk[k * m_count + m];
                }
                self.ifft.process(line);
            }
            for r in 0..m_count {
                let row_weights = &self.weights[r * m_count * k_count..(r + 1) * m_count * k_count];
                combine_polyphase(
                    &self.subsymbols,
                    row_weights,
                    k_count,
                    m_count,
                    &mut self.block[r * k_count..(r + 1) * k_count],
                );
            }
            out.extend_from_slice(&self.block[n - self.params.cp..]);
            out.extend_from_slice(&self.block);
        }
    }
}
