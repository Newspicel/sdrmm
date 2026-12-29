use num_complex::Complex;
use sdrmm_dsp::Nco;
use sdrmm_dsp::math::fft::Transform;

/// Samples each search squares and transforms.
const SEARCH_LEN: usize = 1 << 14;
/// How far over the mean bin the doubled carrier must stand to be taken.
const MIN_PEAK_OVER_MEAN: f32 = 12.0;

/// Finds a BPSK carrier from the line its square puts at twice its offset, and mixes it to zero
/// so the phase loop only has to hold what is left. A loop narrow enough for weak signals cannot
/// pull in an LNB's kilohertz on its own.
pub struct CoarseTune {
    transform: Transform<f32>,
    squared: Vec<Complex<f32>>,
    mixed: Vec<Complex<f32>>,
    nco: Nco,
    turns: f64,
    searching: bool,
}

impl CoarseTune {
    #[must_use]
    pub fn new() -> Self {
        Self {
            transform: Transform::forward(SEARCH_LEN),
            squared: Vec::with_capacity(SEARCH_LEN),
            mixed: Vec::new(),
            nco: Nco::new(0.0, 1.0),
            turns: 0.0,
            searching: true,
        }
    }

    /// The offset now mixed out, in cycles a sample.
    #[must_use]
    pub fn turns(&self) -> f64 {
        self.turns
    }

    pub fn reset(&mut self) {
        self.squared.clear();
        self.searching = true;
    }

    /// Searches again from the next samples, as when the frames stop.
    pub fn search(&mut self) {
        if !self.searching {
            self.squared.clear();
            self.searching = true;
        }
    }

    /// Holds the offset found, as when frames decode.
    pub fn hold(&mut self) {
        self.searching = false;
    }

    /// Makes room for blocks of up to `block` samples, so the first one grows nothing.
    pub fn reserve(&mut self, block: usize) {
        self.mixed.reserve(block);
    }

    /// `iq` with the carrier offset taken out.
    pub fn process<'a>(&'a mut self, iq: &'a [Complex<f32>]) -> &'a [Complex<f32>] {
        if self.searching {
            self.observe(iq);
        }
        if self.turns == 0.0 {
            return iq;
        }
        self.mixed.clear();
        self.mixed.resize(iq.len(), Complex::default());
        self.nco.mix_into(iq, &mut self.mixed);
        &self.mixed
    }

    fn observe(&mut self, mut iq: &[Complex<f32>]) {
        while !iq.is_empty() {
            let need = SEARCH_LEN - self.squared.len();
            let take = need.min(iq.len());
            extend_squared(&iq[..take], &mut self.squared);
            iq = &iq[take..];
            if self.squared.len() == SEARCH_LEN {
                self.estimate();
                self.squared.clear();
            }
        }
    }

    fn estimate(&mut self) {
        self.transform.process(&mut self.squared);
        let (peak, highest, sum) = spectrum_peak_and_sum(&self.squared);
        if highest < MIN_PEAK_OVER_MEAN * sum / SEARCH_LEN as f32 {
            return;
        }
        let signed = if peak > SEARCH_LEN / 2 {
            peak as f64 - SEARCH_LEN as f64
        } else {
            peak as f64
        };
        self.turns = signed / SEARCH_LEN as f64 / 2.0;
        self.nco.set_turns(-self.turns);
    }
}

fn extend_squared(src: &[Complex<f32>], dst: &mut Vec<Complex<f32>>) {
    let count = src.len();
    if count == 0 {
        return;
    }
    let start = dst.len();
    dst.reserve(count);
    let out = dst.spare_capacity_mut().as_mut_ptr().cast::<Complex<f32>>();
    #[cfg(target_arch = "aarch64")]
    let done = {
        use std::arch::aarch64::{
            float32x4x2_t, vaddq_f32, vfmsq_f32, vld2q_f32, vmulq_f32, vst2q_f32,
        };
        let mut done = 0usize;
        let n4 = count & !3;
        let sp = src.as_ptr().cast::<f32>();
        let dp = out.cast::<f32>();
        unsafe {
            while done < n4 {
                let z = vld2q_f32(sp.add(2 * done));
                let re = vfmsq_f32(vmulq_f32(z.0, z.0), z.1, z.1);
                let ri = vmulq_f32(z.0, z.1);
                let im = vaddq_f32(ri, ri);
                vst2q_f32(dp.add(2 * done), float32x4x2_t(re, im));
                done += 4;
            }
        }
        done
    };
    #[cfg(not(target_arch = "aarch64"))]
    let done = 0usize;

    for (offset, &sample) in src[done..].iter().enumerate() {
        unsafe {
            out.add(done + offset).write(sample * sample);
        }
    }
    unsafe {
        dst.set_len(start + count);
    }
}

fn spectrum_peak_and_sum(bins: &[Complex<f32>]) -> (usize, f32, f32) {
    let (mut peak, mut highest) = (0usize, 0.0f32);
    #[cfg(target_arch = "aarch64")]
    let (i, mut sum) = {
        use std::arch::aarch64::{
            vaddq_f32, vaddvq_f32, vdupq_n_f32, vfmaq_f32, vld2q_f32, vmaxvq_f32, vmulq_f32,
            vsqrtq_f32, vst1q_f32,
        };
        let mut i = 0usize;
        let n4 = bins.len() & !3;
        let sp = bins.as_ptr().cast::<f32>();
        let sum = unsafe {
            let mut vsum = vdupq_n_f32(0.0);
            while i < n4 {
                let z = vld2q_f32(sp.add(2 * i));
                let mag = vsqrtq_f32(vfmaq_f32(vmulq_f32(z.0, z.0), z.1, z.1));
                vsum = vaddq_f32(vsum, mag);
                if vmaxvq_f32(mag) >= highest {
                    let mut m = [0.0f32; 4];
                    vst1q_f32(m.as_mut_ptr(), mag);
                    for (k, &level) in m.iter().enumerate() {
                        if level >= highest {
                            (peak, highest) = (i + k, level);
                        }
                    }
                }
                i += 4;
            }
            vaddvq_f32(vsum)
        };
        (i, sum)
    };
    #[cfg(not(target_arch = "aarch64"))]
    let (i, mut sum) = (0usize, 0.0f32);

    for (offset, bin) in bins[i..].iter().enumerate() {
        let level = bin.norm_sqr().sqrt();
        sum += level;
        if level >= highest {
            (peak, highest) = (i + offset, level);
        }
    }
    (peak, highest, sum)
}

impl Default for CoarseTune {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bpsk_carrier_is_found_and_mixed_out() {
        let offset = 0.013;
        let mut state = 7u32;
        let iq: Vec<Complex<f32>> = (0..40_000)
            .map(|index| {
                if index % 4 == 0 {
                    state ^= state << 13;
                    state ^= state >> 17;
                    state ^= state << 5;
                }
                let level = if state & 1 == 0 { 1.0 } else { -1.0 };
                let phase = std::f64::consts::TAU * offset * f64::from(index);
                Complex::from_polar(level, phase as f32)
            })
            .collect();
        let mut tune = CoarseTune::new();
        tune.process(&iq);
        assert!((tune.turns() - offset).abs() < 1e-4, "{}", tune.turns());
    }
}
