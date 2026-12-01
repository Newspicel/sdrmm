use std::f32::consts::{FRAC_PI_2, TAU};

use num_complex::Complex;
use sdrmm_dsp::fast_arg;

use sdrmm_dsp::{Decimator, design_lowpass_blackman_harris};

const FREQ_ALPHA: f32 = 0.0004;
const TIMING_GAIN: f64 = 0.1;
const CARRIER_GAIN: f32 = 0.05;
const MAG_ALPHA: f32 = 0.01;
const LOWPASS_TAPS: usize = 101;

pub(super) struct CoherentMskDemod {
    samples_per_bit: f64,
    lowpass: Decimator,
    filtered: Vec<Complex<f32>>,
    bit_samples: Vec<Complex<f32>>,
    theta: f32,
    freq_offset: f32,
    previous_sample: Complex<f32>,
    previous_discriminator: f32,
    timing: f64,
    magnitude: f32,
    have_previous: bool,
    raw: Vec<f32>,
}

impl CoherentMskDemod {
    pub(super) fn new(channel_rate: f64, bit_rate: f64) -> Self {
        let samples_per_bit = channel_rate / bit_rate;
        Self {
            samples_per_bit,
            lowpass: Decimator::new(
                &design_lowpass_blackman_harris(LOWPASS_TAPS, 0.6 * bit_rate / channel_rate),
                1,
            ),
            filtered: Vec::new(),
            bit_samples: Vec::with_capacity(samples_per_bit.ceil() as usize + 2),
            theta: 0.0,
            freq_offset: 0.0,
            previous_sample: Complex::new(0.0, 0.0),
            previous_discriminator: 0.0,
            timing: 0.0,
            magnitude: 1e-3,
            have_previous: false,
            raw: Vec::new(),
        }
    }

    /// The last block's matched-filter margin per bit, before any level control.
    pub(super) fn raw(&self) -> &[f32] {
        &self.raw
    }

    fn decide_bit(&mut self) -> (f32, u8) {
        let count = self.bit_samples.len().max(1) as f32;
        let mut plus = Complex::new(0.0f32, 0.0);
        let mut minus = Complex::new(0.0f32, 0.0);
        for (index, &sample) in self.bit_samples.iter().enumerate() {
            let fraction = (index as f32 + 0.5) / count;
            plus += sample * Complex::from_polar(1.0, self.theta + FRAC_PI_2 * fraction).conj();
            minus += sample * Complex::from_polar(1.0, self.theta - FRAC_PI_2 * fraction).conj();
        }
        let bit = u8::from(plus.re > minus.re);
        let (deviation, matched) = if bit == 1 {
            (FRAC_PI_2, plus)
        } else {
            (-FRAC_PI_2, minus)
        };
        self.theta += deviation + CARRIER_GAIN * fast_arg(matched);
        if self.theta > TAU {
            self.theta -= TAU;
        } else if self.theta < -TAU {
            self.theta += TAU;
        }
        let margin = plus.re - minus.re;
        self.raw.push(margin);
        self.magnitude += MAG_ALPHA * (margin.abs() - self.magnitude);
        self.bit_samples.clear();
        ((margin / self.magnitude.max(1e-9)).clamp(-1.0, 1.0), bit)
    }

    fn track_timing(&mut self, sample: Complex<f32>) {
        if self.have_previous {
            let raw = fast_arg(sample * self.previous_sample.conj());
            self.freq_offset += FREQ_ALPHA * (raw - self.freq_offset);
            let discriminator = raw - self.freq_offset;
            if discriminator != 0.0
                && self.previous_discriminator != 0.0
                && (discriminator < 0.0) != (self.previous_discriminator < 0.0)
            {
                let error = self.timing
                    - (self.timing / self.samples_per_bit).round() * self.samples_per_bit;
                self.timing -= TIMING_GAIN * error;
            }
            self.previous_discriminator = discriminator;
        }
        self.previous_sample = sample;
        self.have_previous = true;
    }

    pub(super) fn reset(&mut self) {
        self.lowpass.reset();
        self.filtered.clear();
        self.bit_samples.clear();
        self.theta = 0.0;
        self.freq_offset = 0.0;
        self.previous_sample = Complex::new(0.0, 0.0);
        self.previous_discriminator = 0.0;
        self.timing = 0.0;
        self.magnitude = 1e-3;
        self.have_previous = false;
    }

    pub(super) fn process(&mut self, input: &[Complex<f32>], out: &mut Vec<(f32, u8)>) {
        self.raw.clear();
        self.filtered.clear();
        self.lowpass.process(input, &mut self.filtered);
        for index in 0..self.filtered.len() {
            let sample = self.filtered[index];
            self.bit_samples.push(sample);
            self.track_timing(sample);
            self.timing += 1.0;
            if self.timing >= self.samples_per_bit {
                self.timing -= self.samples_per_bit;
                out.push(self.decide_bit());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inmarsat_aero::{
        decoder::CHANNEL_RATE, demod::MskDemod, modulate::modulate, tests::add_es_n0_noise,
    };
    use sdrmm_modem_test_support::ber::rng::Rng;

    const BIT_RATE: f64 = 1200.0;

    fn align_ber(sent: &[u8], received: &[(f32, u8)]) -> f64 {
        let hard: Vec<u8> = received.iter().map(|&(_, bit)| bit).collect();
        let mut best = 1.0f64;
        for lag in 0..40usize.min(hard.len()) {
            let n = sent.len().min(hard.len().saturating_sub(lag));
            if n < 2000 {
                break;
            }
            for polarity in [0u8, 1] {
                let errors = (0..n)
                    .filter(|&k| (hard[lag + k] ^ polarity) != sent[k])
                    .count();
                best = best.min(errors as f64 / n as f64);
            }
        }
        best
    }

    fn measure_ber(ebn0_db: f64, coherent: bool, seed: u64) -> f64 {
        let mut rng = Rng::new(seed);
        let bits: Vec<u8> = (0..20_000).map(|_| (rng.next_u64() >> 63) as u8).collect();
        let mut noisy = modulate(&bits, BIT_RATE, CHANNEL_RATE, 0.0, 1.0);
        add_es_n0_noise(&mut noisy, 1.0, CHANNEL_RATE / BIT_RATE, ebn0_db, seed);
        let mut out = Vec::new();
        if coherent {
            CoherentMskDemod::new(CHANNEL_RATE, BIT_RATE).process(&noisy, &mut out);
        } else {
            MskDemod::new(CHANNEL_RATE, BIT_RATE).process(&noisy, &mut out);
        }
        align_ber(&bits, &out)
    }

    fn average_ber(ebn0_db: f64, coherent: bool) -> f64 {
        (0..4u64)
            .map(|trial| measure_ber(ebn0_db, coherent, 0x1234 + trial * 99 + 1))
            .sum::<f64>()
            / 4.0
    }

    #[test]
    fn coherent_beats_discriminator_ber_vs_snr() {
        let mut strictly_better = 0;
        for ebn0 in [4.0, 6.0, 8.0] {
            let discriminator = average_ber(ebn0, false);
            let coherent = average_ber(ebn0, true);
            assert!(coherent <= discriminator * 1.05 + 1e-4, "{ebn0} dB");
            if coherent < discriminator * 0.8 {
                strictly_better += 1;
            }
        }
        assert!(strictly_better >= 2);
        assert!(average_ber(7.0, true) < average_ber(8.0, false));
    }
}
