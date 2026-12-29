use std::f64::consts::TAU;

use num_complex::Complex;

use crate::{
    filter::fir::{DelayLine, GROUP_BLOCKS, Sample, StreamFir},
    tuning::nco::Nco,
};

#[derive(Clone, Debug)]
pub struct Decimator {
    core: StreamFir<Complex<f32>, f32>,
    factor: usize,
}

impl Decimator {
    #[must_use]
    pub fn new(taps: &[f32], factor: usize) -> Self {
        Self {
            core: StreamFir::new(taps, factor),
            factor,
        }
    }

    #[must_use]
    pub fn factor(&self) -> usize {
        self.factor
    }

    pub fn reset(&mut self) {
        self.core.reset();
    }

    pub fn process(&mut self, input: &[Complex<f32>], out: &mut Vec<Complex<f32>>) {
        self.core.process(input, out);
    }
}

#[derive(Clone, Debug)]
pub struct RealDecimator {
    core: StreamFir<f32, f32>,
}

impl RealDecimator {
    #[must_use]
    pub fn new(taps: &[f32], factor: usize) -> Self {
        Self {
            core: StreamFir::new(taps, factor),
        }
    }

    pub fn reset(&mut self) {
        self.core.reset();
    }

    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        self.core.process(input, out);
    }
}

#[derive(Clone, Debug)]
struct MixBand {
    rows: Vec<(usize, std::ops::Range<usize>)>,
    taps_re: Vec<f32>,
    taps_im: Vec<f32>,
    reach: usize,
    out_nco: Nco,
    step: f64,
    phase_turns: f64,
}

impl MixBand {
    fn new(taps: &[f32], factor: usize, stride: usize, freq_hz: f64, rate: f64) -> Self {
        let step = freq_hz / rate;
        let len = taps.len();
        let mut rev_re = Vec::with_capacity(len);
        let mut rev_im = Vec::with_capacity(len);
        for k in (0..len).rev() {
            let angle = TAU * k as f64 * step;
            let (sin, cos) = angle.sin_cos();
            let h = f64::from(taps[k]);
            rev_re.push((h * cos) as f32);
            rev_im.push((-h * sin) as f32);
        }
        let mut rows = Vec::with_capacity(factor);
        let mut taps_re = Vec::with_capacity(len);
        let mut taps_im = Vec::with_capacity(len);
        let mut farthest = 0usize;
        for phase in 0..factor.min(len) {
            let phase_re: Vec<f32> = rev_re[phase..].iter().step_by(factor).copied().collect();
            let phase_im: Vec<f32> = rev_im[phase..].iter().step_by(factor).copied().collect();
            let is_nonzero = |i: usize| phase_re[i] != 0.0 || phase_im[i] != 0.0;
            let Some(first) = (0..phase_re.len()).find(|&i| is_nonzero(i)) else {
                continue;
            };
            let last = (0..phase_re.len())
                .rfind(|&i| is_nonzero(i))
                .unwrap_or(first);
            let start = taps_re.len();
            taps_re.extend_from_slice(&phase_re[first..=last]);
            taps_im.extend_from_slice(&phase_im[first..=last]);
            let offset = phase * stride + first;
            farthest = farthest.max(offset + (last - first));
            rows.push((offset, start..taps_re.len()));
        }
        let out_step = factor as f64 * step;
        let wrapped = out_step - out_step.round();
        let mut out_nco = Nco::new(0.0, 1.0);
        out_nco.set_turns(wrapped);
        Self {
            rows,
            taps_re,
            taps_im,
            reach: farthest + f32::LANES,
            out_nco,
            step,
            phase_turns: 0.0,
        }
    }

    fn emit(&self, rows: &[f32], out: &mut [Complex<f32>]) {
        if out.is_empty() {
            return;
        }
        #[cfg(target_arch = "aarch64")]
        {
            crate::filter::fir::real_to_complex_blocks(
                rows,
                &self.rows,
                &self.taps_re,
                &self.taps_im,
                self.reach,
                out,
            );
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            for (index, slot) in out.iter_mut().enumerate() {
                let mut re = 0.0f32;
                let mut im = 0.0f32;
                for (offset, range) in &self.rows {
                    let src = &rows[index + *offset..];
                    for (k, (&tr, &ti)) in self.taps_re[range.clone()]
                        .iter()
                        .zip(&self.taps_im[range.clone()])
                        .enumerate()
                    {
                        let x = src[k];
                        re = crate::math::fastmath::madd(x, tr, re);
                        im = crate::math::fastmath::madd(x, ti, im);
                    }
                }
                *slot = Complex::new(re, im);
            }
        }
    }

    fn set_phase(&mut self, turns: f64) {
        self.phase_turns = turns.rem_euclid(1.0);
        self.out_nco.set_phase(self.phase_turns);
    }

    fn advance(&mut self, samples: usize) {
        self.phase_turns = (self.phase_turns + samples as f64 * self.step).rem_euclid(1.0);
    }

    fn reset(&mut self) {
        self.out_nco.set_phase(self.phase_turns);
    }
}

/// Frequency-shifts a real signal and decimates it in one real-input complex-tap FIR pass,
/// applying only the residual phase step at the decimated output rate.
#[derive(Clone, Debug)]
pub struct MixDecimator {
    line: DelayLine<f32>,
    span: usize,
    band: MixBand,
}

impl MixDecimator {
    #[must_use]
    pub fn new(taps: &[f32], factor: usize, freq_hz: f64, rate: f64) -> Self {
        assert!(!taps.is_empty(), "taps must not be empty");
        assert!(factor >= 1, "factor must be >= 1");
        assert!(factor <= taps.len(), "factor must not exceed the tap count");
        let line = DelayLine::new(taps.len() - 1, factor, GROUP_BLOCKS * f32::LANES);
        let band = MixBand::new(taps, factor, line.stride(), freq_hz, rate);
        Self {
            line,
            span: taps.len(),
            band,
        }
    }

    pub fn set_phase(&mut self, turns: f64) {
        self.band.set_phase(turns);
    }

    #[must_use]
    pub const fn turns(&self) -> f64 {
        self.band.phase_turns
    }

    pub fn skip(&mut self, samples: usize) {
        self.band.advance(samples);
    }

    pub fn reset(&mut self) {
        self.line.reset();
        self.band.reset();
    }

    pub fn process(&mut self, input: &[f32], out: &mut Vec<Complex<f32>>) {
        out.clear();
        for chunk in input.chunks(self.line.room()) {
            self.line.push(chunk);
            let windows = self.line.windows(self.span);
            let len = out.len();
            out.resize(len + windows, Complex::new(0.0, 0.0));
            self.band.emit(self.line.rows_from(0), &mut out[len..]);
            self.line.consume(windows);
        }
        self.band.out_nco.mix(out);
        self.band.advance(input.len());
    }
}

/// Two frequency-shifted decimators sharing one real delay line, so two subcarriers at the same
/// decimation factor scatter the input only once.
#[derive(Clone, Debug)]
pub struct DualMixDecimator {
    line: DelayLine<f32>,
    span: usize,
    first: MixBand,
    second: MixBand,
}

impl DualMixDecimator {
    #[must_use]
    pub fn new(taps: &[f32], factor: usize, first_hz: f64, second_hz: f64, rate: f64) -> Self {
        assert!(!taps.is_empty(), "taps must not be empty");
        assert!(factor >= 1, "factor must be >= 1");
        assert!(factor <= taps.len(), "factor must not exceed the tap count");
        let line = DelayLine::new(taps.len() - 1, factor, GROUP_BLOCKS * f32::LANES);
        let first = MixBand::new(taps, factor, line.stride(), first_hz, rate);
        let second = MixBand::new(taps, factor, line.stride(), second_hz, rate);
        Self {
            line,
            span: taps.len(),
            first,
            second,
        }
    }

    #[must_use]
    pub const fn first_turns(&self) -> f64 {
        self.first.phase_turns
    }

    pub fn skip(&mut self, samples: usize) {
        self.first.advance(samples);
        self.second.advance(samples);
    }

    pub fn reset(&mut self) {
        self.line.reset();
        self.first.reset();
        self.second.reset();
    }

    pub fn process(
        &mut self,
        input: &[f32],
        out_first: &mut Vec<Complex<f32>>,
        out_second: &mut Vec<Complex<f32>>,
    ) {
        out_first.clear();
        out_second.clear();
        for chunk in input.chunks(self.line.room()) {
            self.line.push(chunk);
            let windows = self.line.windows(self.span);
            let len = out_first.len();
            out_first.resize(len + windows, Complex::new(0.0, 0.0));
            out_second.resize(len + windows, Complex::new(0.0, 0.0));
            let rows = self.line.rows_from(0);
            self.first.emit(rows, &mut out_first[len..]);
            self.second.emit(rows, &mut out_second[len..]);
            self.line.consume(windows);
        }
        self.first.out_nco.mix(out_first);
        self.second.out_nco.mix(out_second);
        self.first.advance(input.len());
        self.second.advance(input.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        design_lowpass,
        filter::fir::in_ragged_blocks,
        testutil::{complex_tone, real_tone, rms_c, rms_r},
    };

    const FACTOR: usize = 4;

    fn taps() -> Vec<f32> {
        design_lowpass(127, 0.11)
    }

    #[test]
    fn inband_complex_tone_survives_within_1_db() {
        let mut d = Decimator::new(&taps(), FACTOR);
        let input = complex_tone(0.05, 4 * 4096);
        let mut out = Vec::new();
        d.process(&input, &mut out);
        let rms = rms_c(&out[64..]);
        assert!((0.89..1.05).contains(&rms), "in-band rms {rms}");
    }

    #[test]
    fn aliasing_tone_suppressed_over_50_db() {
        let mut d = Decimator::new(&taps(), FACTOR);
        let input = complex_tone(0.23, 4 * 4096);
        let mut out = Vec::new();
        d.process(&input, &mut out);
        let rms = rms_c(&out[64..]);
        assert!(rms < 3.16e-3, "alias leak rms {rms}");
    }

    #[test]
    fn ragged_blocks_match_one_shot_exactly() {
        let input = complex_tone(0.037, 10_000);
        let mut whole = Decimator::new(&taps(), FACTOR);
        let mut expected = Vec::new();
        whole.process(&input, &mut expected);

        let mut ragged = Decimator::new(&taps(), FACTOR);
        let got = in_ragged_blocks(&input, &[1, 7, 64, 3, 129, 1024, 17], |chunk, out| {
            ragged.process(chunk, out);
        });
        assert_eq!(expected, got);
    }

    #[test]
    fn real_decimator_passes_band_and_rejects_alias() {
        let mut d = RealDecimator::new(&taps(), FACTOR);
        let input = real_tone(0.05, 4 * 4096);
        let mut out = Vec::new();
        d.process(&input, &mut out);
        let rms = rms_r(&out[64..]);
        assert!((0.63..0.75).contains(&rms), "in-band rms {rms}");

        let mut d = RealDecimator::new(&taps(), FACTOR);
        let input = real_tone(0.23, 4 * 4096);
        d.process(&input, &mut out);
        let rms = rms_r(&out[64..]);
        assert!(rms < 3.0e-3, "alias leak rms {rms}");
    }

    #[test]
    #[should_panic(expected = "factor must not exceed the tap count")]
    fn factor_beyond_tap_count_fails_at_construction() {
        let _ = Decimator::new(&[0.25, 0.5, 0.25], 5);
    }

    #[test]
    fn factor_equal_to_tap_count_streams_without_panic() {
        let mut d = Decimator::new(&[0.25, 0.5, 0.25], 3);
        let mut out = Vec::new();
        d.process(&complex_tone(0.01, 6), &mut out);
        d.process(&complex_tone(0.01, 3), &mut out);
    }

    #[test]
    fn real_ragged_blocks_match_one_shot_exactly() {
        let input = real_tone(0.041, 10_000);
        let mut whole = RealDecimator::new(&taps(), FACTOR);
        let mut expected = Vec::new();
        whole.process(&input, &mut expected);

        let mut ragged = RealDecimator::new(&taps(), FACTOR);
        let got = in_ragged_blocks(&input, &[5, 1, 250, 33, 999], |chunk, out| {
            ragged.process(chunk, out);
        });
        assert_eq!(expected, got);
    }

    #[test]
    fn mix_decimator_matches_nco_and_complex_decimator_over_ragged_blocks() {
        let rate = 240_000.0;
        let taps = design_lowpass(199, 15_000.0 / rate);
        let input: Vec<f32> = (0..12_345i32)
            .map(|n| {
                let t = f64::from(n) / rate;
                (0.5 * (TAU * 39_000.0 * t).cos() + 0.3 * (TAU * 19_000.0 * t).sin()) as f32
            })
            .collect();
        let mut nco = Nco::new(-38_000.0, rate as f32);
        nco.set_phase(0.37);
        let mut decim = Decimator::new(&taps, 5);
        let mut mixed = vec![Complex::new(0.0, 0.0); input.len()];
        nco.mix_real_into(&input, &mut mixed);
        let mut expected = Vec::new();
        decim.process(&mixed, &mut expected);

        let mut fused = MixDecimator::new(&taps, 5, -38_000.0, rate);
        fused.set_phase(0.37);
        let got = in_ragged_blocks(&input, &[1, 13, 997, 4_096, 65, 7], |chunk, out| {
            fused.process(chunk, out);
        });
        assert_eq!(expected.len(), got.len());
        for (i, (a, b)) in expected.iter().zip(&got).enumerate() {
            assert!((a - b).norm() < 2e-5, "sample {i}: {a} vs {b}");
        }
    }

    #[test]
    fn dual_mix_decimator_matches_two_separate_mix_decimators_across_skip_reset() {
        let rate = 240_000.0;
        let taps = design_lowpass(273, 4_800.0 / rate);
        let input: Vec<f32> = (0..20_000i32)
            .map(|n| {
                let t = f64::from(n) / rate;
                (0.4 * (TAU * 19_000.0 * t).sin() + 0.2 * (TAU * 57_000.0 * t).cos()) as f32
            })
            .collect();
        let mut ref_a = MixDecimator::new(&taps, 25, -19_000.0, rate);
        let mut ref_b = MixDecimator::new(&taps, 25, -57_000.0, rate);
        let mut dual = DualMixDecimator::new(&taps, 25, -19_000.0, -57_000.0, rate);

        ref_a.skip(1_337);
        ref_b.skip(1_337);
        dual.skip(1_337);
        ref_a.reset();
        ref_b.reset();
        dual.reset();

        let (mut ea, mut eb, mut ga, mut gb) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for chunk in input[1_337..].chunks(1_009) {
            let (mut pa, mut pb, mut da, mut db) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
            ref_a.process(chunk, &mut pa);
            ref_b.process(chunk, &mut pb);
            dual.process(chunk, &mut da, &mut db);
            ea.extend_from_slice(&pa);
            eb.extend_from_slice(&pb);
            ga.extend_from_slice(&da);
            gb.extend_from_slice(&db);
        }
        assert_eq!(ea, ga);
        assert_eq!(eb, gb);
        assert!((ref_a.turns() - dual.first_turns()).abs() < 1e-12);
    }
}
