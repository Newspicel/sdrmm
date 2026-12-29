use num_complex::Complex;
use sdrmm_dsp::math::fft::Transform;

use super::FbmcParams;

#[derive(Clone)]
pub struct FbmcMod {
    params: FbmcParams,
    prototype: Vec<f32>,
    bins: Vec<usize>,
    phases: [Vec<Complex<f32>>; 4],
    ifft: Transform,
    buf: Vec<Complex<f32>>,
}

impl FbmcMod {
    #[must_use]
    pub fn new(params: FbmcParams) -> Self {
        let prototype: Vec<f32> = params.prototype().into_iter().map(|v| v as f32).collect();
        let bins: Vec<usize> = (0..params.allocated).map(|i| params.bin(i)).collect();
        let phases = std::array::from_fn(|slot| {
            (0..params.allocated)
                .map(|i| params.oqam_phase(i, slot))
                .collect()
        });
        let m = params.subcarriers;
        Self {
            ifft: Transform::inverse(m),
            buf: vec![Complex::new(0.0, 0.0); m],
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

    pub fn modulate(&mut self, points: &[Complex<f32>], out: &mut Vec<Complex<f32>>) {
        let allocated = self.params.allocated;
        let m = self.params.subcarriers;
        let stride = self.params.slot_stride();
        let len = self.params.prototype_len();
        let start = out.len();
        out.resize(
            start + self.params.frame_samples(points.len()),
            Complex::new(0.0, 0.0),
        );
        for (symbol, chunk) in points.chunks_exact(allocated).enumerate() {
            for half in 0..2 {
                let slot = 2 * symbol + half;
                self.buf.fill(Complex::new(0.0, 0.0));
                let phase_row = &self.phases[slot & 3];
                for ((&point, &bin), &phase) in chunk.iter().zip(&self.bins).zip(phase_row) {
                    let value = if half == 0 { point.re } else { point.im };
                    self.buf[bin] = phase * value;
                }
                self.ifft.process(&mut self.buf);
                let base = start + slot * stride;
                overlap_add_polyphase(&self.buf, &self.prototype, m, &mut out[base..base + len]);
            }
        }
    }
}

fn overlap_add_polyphase(
    time: &[Complex<f32>],
    prototype: &[f32],
    m: usize,
    out: &mut [Complex<f32>],
) {
    debug_assert_eq!(time.len(), m);
    debug_assert_eq!(prototype.len(), 4 * m);
    debug_assert_eq!(out.len(), 4 * m);
    for r in 0..4 {
        let dst = &mut out[r * m..(r + 1) * m];
        let p = &prototype[r * m..(r + 1) * m];
        for ((d, &s), &w) in dst.iter_mut().zip(time).zip(p) {
            d.re += s.re * w;
            d.im += s.im * w;
        }
    }
}
