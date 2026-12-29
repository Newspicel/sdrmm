use std::f64::consts::TAU;

use num_complex::Complex;
use sdrmm_dsp::math::{
    complex::{cross_sum, narrow},
    fft::Transform,
};

use super::{modulator::long_training_time, params::OfdmParams};
use crate::framesync::{RepetitionDetector, conj_product, rotor};

/// Short-training periods a repetition metric needs: a window of all but two, plus the lag.
pub(super) const MIN_SHORT_REPEATS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Acquisition {
    pub long_start: usize,
    pub data_start: usize,
    pub cfo: f64,
    pub metric: f64,
}

#[derive(Clone)]
pub struct PreambleSync {
    fft: usize,
    period: usize,
    window: usize,
    short_samples: usize,
    long_guard: usize,
    long_repeats: usize,
    ltf: Vec<Complex<f32>>,
    corr_len: usize,
    corr_fwd: Transform,
    corr_inv: Transform,
    ltf_fft_conj: Vec<Complex<f32>>,
}

impl std::fmt::Debug for PreambleSync {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreambleSync")
            .field("fft", &self.fft)
            .field("period", &self.period)
            .field("window", &self.window)
            .finish_non_exhaustive()
    }
}

impl PreambleSync {
    #[must_use]
    pub fn new(params: &OfdmParams) -> Self {
        let preamble = params.preamble();
        let fft = params.fft();
        let period = preamble.short_period(fft);
        debug_assert!(
            preamble.short_repeats >= MIN_SHORT_REPEATS,
            "a repetition metric needs at least three short-training periods, got {}",
            preamble.short_repeats
        );
        let short_samples = preamble.short_samples(fft);
        let long_guard = preamble.long_guard;
        let ltf = long_training_time(params);
        let span = short_samples + long_guard + period;
        let corr_len = (span + 2 * fft).next_power_of_two();
        let mut corr_fwd = Transform::forward(corr_len);
        let corr_inv = Transform::inverse(corr_len);
        let mut ltf_fft_conj = vec![Complex::new(0.0, 0.0); corr_len];
        ltf_fft_conj[..fft].copy_from_slice(&ltf);
        corr_fwd.process(&mut ltf_fft_conj);
        let inv_n = (corr_len as f32).recip();
        for z in &mut ltf_fft_conj {
            *z = z.conj() * inv_n;
        }
        Self {
            fft,
            period,
            window: (preamble.short_repeats - (MIN_SHORT_REPEATS - 1)) * period,
            short_samples,
            long_guard,
            long_repeats: preamble.long_repeats,
            ltf,
            corr_len,
            corr_fwd,
            corr_inv,
            ltf_fft_conj,
        }
    }

    #[must_use]
    pub fn span(&self) -> usize {
        self.short_samples + self.long_guard + self.long_repeats * self.fft
    }

    #[must_use]
    pub fn detect(&self, x: &[Complex<f32>], search: usize) -> Option<(usize, f64, f64)> {
        RepetitionDetector::new(self.period, self.window)
            .detect(x, search)
            .map(|found| (found.offset, found.cfo, found.metric))
    }

    #[must_use]
    pub fn acquire(&self, x: &[Complex<f32>], search: usize) -> Option<Acquisition> {
        let mut derotated = Vec::new();
        let mut fft_scratch = Vec::new();
        let mut scores = Vec::new();
        self.acquire_into(x, search, &mut derotated, &mut fft_scratch, &mut scores)
    }

    pub(super) fn scratch_sizes(&self) -> (usize, usize, usize) {
        let span = self.short_samples + self.long_guard + self.period;
        let fft_scratch = self.corr_fwd.scratch_len().max(self.corr_inv.scratch_len());
        (self.corr_len, fft_scratch, span + 1 + self.fft)
    }

    #[must_use]
    pub(super) fn acquire_into(
        &self,
        x: &[Complex<f32>],
        search: usize,
        derotated: &mut Vec<Complex<f32>>,
        fft_scratch: &mut Vec<Complex<f32>>,
        scores: &mut Vec<f64>,
    ) -> Option<Acquisition> {
        let (plateau, coarse, metric) = self.detect(x, search)?;
        let long_start = self.locate_long(x, plateau, coarse, derotated, fft_scratch, scores)?;
        let cfo = self.fine_cfo(x, long_start, coarse);
        Some(Acquisition {
            long_start,
            data_start: long_start + self.long_repeats * self.fft,
            cfo,
            metric,
        })
    }

    fn locate_long(
        &self,
        x: &[Complex<f32>],
        from: usize,
        cfo: f64,
        derotated: &mut Vec<Complex<f32>>,
        fft_scratch: &mut Vec<Complex<f32>>,
        scores: &mut Vec<f64>,
    ) -> Option<usize> {
        let span = self.short_samples + self.long_guard + self.period;
        let last = (from + span).min(x.len().checked_sub(2 * self.fft)?);
        let search_count = last.checked_sub(from)? + 1;
        let total = search_count + 2 * self.fft - 1;
        let slice = &x[from..from + total];
        let score_count = search_count + self.fft;
        scores.clear();
        scores.reserve(score_count);
        if total <= self.corr_len && score_count >= 16 && self.fft >= 32 {
            derotated.clear();
            derotated.reserve(self.corr_len);
            if cfo == 0.0 {
                derotated.extend_from_slice(slice);
            } else {
                let (mut rot, step) = rotor(cfo, from);
                for &s in slice {
                    derotated.push(s * narrow(rot));
                    rot *= step;
                }
            }
            derotated.resize(self.corr_len, Complex::new(0.0, 0.0));
            let need = self.corr_fwd.scratch_len().max(self.corr_inv.scratch_len());
            if fft_scratch.len() < need {
                fft_scratch.resize(need, Complex::new(0.0, 0.0));
            }
            self.corr_fwd.process_with_scratch(derotated, fft_scratch);
            for (a, &b) in derotated.iter_mut().zip(&self.ltf_fft_conj) {
                *a *= b;
            }
            self.corr_inv.process_with_scratch(derotated, fft_scratch);
            for c in &derotated[..score_count] {
                scores.push(f64::from(c.norm_sqr().sqrt()));
            }
        } else {
            derotated.clear();
            let signal = if cfo == 0.0 {
                slice
            } else {
                derotated.reserve(total);
                let (mut rot, step) = rotor(cfo, from);
                for &s in slice {
                    derotated.push(s * narrow(rot));
                    rot *= step;
                }
                derotated.as_slice()
            };
            for offset in 0..score_count {
                scores.push(cross_sum(&signal[offset..offset + self.fft], &self.ltf).norm());
            }
        }
        let mut best = (0usize, f64::NEG_INFINITY);
        for i in 0..search_count {
            let score = scores[i] + scores[i + self.fft];
            if score > best.1 {
                best = (i, score);
            }
        }
        Some(from + best.0)
    }

    #[cfg(test)]
    fn correlate(&self, x: &[Complex<f32>], t: usize, cfo: f64) -> Complex<f64> {
        use sdrmm_dsp::math::complex::widen;
        let mut acc = Complex::new(0.0f64, 0.0);
        let (mut rot, step) = rotor(cfo, t);
        for (n, &tap) in self.ltf.iter().enumerate() {
            let Some(&sample) = x.get(t + n) else { break };
            acc += widen(sample) * rot * widen(tap).conj();
            rot *= step;
        }
        acc
    }

    fn fine_cfo(&self, x: &[Complex<f32>], long_start: usize, coarse: f64) -> f64 {
        let mut acc = Complex::new(0.0f64, 0.0);
        for n in 0..self.fft {
            let (Some(&a), Some(&b)) = (x.get(long_start + n), x.get(long_start + self.fft + n))
            else {
                break;
            };
            acc += conj_product(a, b);
        }
        let fft = self.fft as f64;
        let measured = acc.arg() / (TAU * fft);
        measured + ((coarse - measured) * fft).round() / fft
    }
}

#[cfg(test)]
mod tests {
    use sdrmm_modem_test_support::ber::{
        impair::{Cfo, ChannelSpec, Impairment},
        rng::Rng,
    };

    use super::*;
    use crate::{ofdm::modulator::OfdmMod, testutil::qpsk};

    fn burst(lead: usize, symbols: usize, cfo_cycles: f64) -> Vec<Complex<f32>> {
        let params = OfdmParams::wifi_like();
        let mut m = OfdmMod::new(params.clone());
        let mut wave = vec![Complex::new(0.0, 0.0); lead];
        m.frame(&qpsk(params.data_subcarriers() * symbols, 0x0f4), &mut wave);
        if cfo_cycles != 0.0 {
            Cfo::from_cycles_per_sample(cfo_cycles).apply(&mut wave, &mut Rng::new(0));
        }
        wave
    }

    fn sync() -> PreambleSync {
        PreambleSync::new(&OfdmParams::wifi_like())
    }

    #[test]
    fn the_sliding_metric_equals_the_direct_sum() {
        let s = sync();
        let x = burst(37, 4, 0.0);
        let (offset, cfo, metric) = s.detect(&x, 80).unwrap();
        let direct = |d: usize| {
            let mut p = Complex::new(0.0f64, 0.0);
            let mut r = 0.0f64;
            for n in 0..s.window {
                p += conj_product(x[d + n], x[d + n + s.period]);
                r += f64::from(x[d + n + s.period].norm_sqr());
            }
            (p, p.norm_sqr() / (r * r))
        };
        let (p, m) = direct(offset);
        assert!((m - metric).abs() < 1e-9, "metric {metric} vs direct {m}");
        assert!((p.arg() / (TAU * s.period as f64) - cfo).abs() < 1e-12);
        for d in 0..=80usize {
            assert!(
                direct(d).1 <= metric + 1e-9,
                "candidate {d} beats the argmax"
            );
        }
    }

    #[test]
    fn a_clean_burst_is_located_exactly_at_every_lead() {
        let s = sync();
        for lead in [0usize, 1, 7, 40, 111] {
            let x = burst(lead, 4, 0.0);
            let a = s.acquire(&x, 160).unwrap();
            assert_eq!(a.long_start, lead + 160 + 32, "lead {lead}");
            assert_eq!(a.data_start, lead + 320, "lead {lead}");
            assert!(a.metric > 0.99, "lead {lead}: metric {}", a.metric);
            assert!(a.cfo.abs() < 1e-6, "lead {lead}: cfo {}", a.cfo);
        }
    }

    #[test]
    fn the_carrier_offset_is_recovered_across_the_coarse_range() {
        let s = sync();
        for applied in [-0.030, -0.012, -0.001, 0.0, 0.001, 0.012, 0.030] {
            let x = burst(23, 4, applied);
            let a = s.acquire(&x, 160).unwrap();
            assert_eq!(a.long_start, 23 + 192, "cfo {applied}");
            assert!(
                (a.cfo - applied).abs() < 1e-5,
                "applied {applied}, recovered {}",
                a.cfo
            );
        }
    }

    #[test]
    fn the_frame_is_placed_to_the_sample_under_noise() {
        let s = sync();
        let mut placed = 0;
        for trial in 0..20u64 {
            let mut x = burst(29, 8, 0.004);
            ChannelSpec::default()
                .awgn(sdrmm_modem_test_support::ber::impair::Awgn::with_sigma(
                    0.12,
                ))
                .build()
                .apply(&mut x, &mut Rng::new(0x0fd0 + trial));
            let a = s.acquire(&x, 160).unwrap();
            if a.long_start == 29 + 192 && (a.cfo - 0.004).abs() < 5e-4 {
                placed += 1;
            }
        }
        assert_eq!(placed, 20, "{placed} of 20 frames placed exactly");
    }

    #[test]
    fn a_plateau_too_close_to_the_end_finds_no_long_training() {
        let wifi = OfdmParams::wifi_like();
        let preamble = crate::ofdm::Preamble {
            short_repeats: 5,
            ..wifi.preamble()
        };
        let params = OfdmParams::new(
            wifi.cp(),
            wifi.map().clone(),
            wifi.pilot_pattern().clone(),
            preamble,
            crate::ofdm::Domain::Complex,
        )
        .unwrap();
        let s = PreambleSync::new(&params);
        let period = preamble.short_period(params.fft());
        let mut x = vec![Complex::new(0.0f32, 0.0); 200];
        let tail = x.len() - s.window - period;
        for (n, sample) in x[tail..].iter_mut().enumerate() {
            *sample = Complex::from_polar(1.0, TAU as f32 * n as f32 / period as f32);
        }
        assert_eq!(s.detect(&x, x.len()).map(|found| found.0), Some(tail));
        assert_eq!(s.acquire(&x, x.len()), None);
    }

    #[test]
    fn the_second_repeat_never_wins_the_correlation() {
        let s = sync();
        let x = burst(11, 4, 0.0);
        let t0 = 11 + 192;
        let single = |t: usize| s.correlate(&x, t, 0.0).norm();
        assert!(
            (single(t0) - single(t0 + 64)).abs() < 0.05 * single(t0),
            "the two repeats correlate equally, which is why one peak is ambiguous"
        );
        let pair = |t: usize| single(t) + single(t + 64);
        assert!(pair(t0) > 1.5 * pair(t0 + 64));
    }
}
