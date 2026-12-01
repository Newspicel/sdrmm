use num_complex::Complex;
use sdrmm_dsp::fast_arg;

use sdrmm_dsp::{Decimator, design_lowpass_blackman_harris};

const FREQ_ALPHA: f32 = 0.0004;
const TIMING_GAIN: f64 = 0.1;
const MAG_ALPHA: f32 = 0.01;
const LOWPASS_TAPS: usize = 101;
const LOWPASS_BIT_RATE_FRACTION: f64 = 0.6;

pub(super) struct MskDemod {
    samples_per_bit: f64,
    lowpass: Decimator,
    filtered: Vec<Complex<f32>>,
    previous_sample: Complex<f32>,
    previous_discriminator: f32,
    freq_offset: f32,
    timing: f64,
    accumulator: f32,
    accumulated: u32,
    magnitude: f32,
    raw: Vec<f32>,
}

impl MskDemod {
    pub(super) fn new(channel_rate: f64, bit_rate: f64) -> Self {
        Self {
            samples_per_bit: channel_rate / bit_rate,
            lowpass: Decimator::new(
                &design_lowpass_blackman_harris(
                    LOWPASS_TAPS,
                    LOWPASS_BIT_RATE_FRACTION * bit_rate / channel_rate,
                ),
                1,
            ),
            filtered: Vec::new(),
            previous_sample: Complex::new(0.0, 0.0),
            previous_discriminator: 0.0,
            freq_offset: 0.0,
            timing: 0.0,
            accumulator: 0.0,
            accumulated: 0,
            magnitude: 1e-3,
            raw: Vec::new(),
        }
    }

    /// The last block's integrated discriminator per bit, before any level control.
    /// Makes room for blocks of up to `block` samples, so the first one grows nothing.
    pub(super) fn hold(&mut self, block: usize) {
        self.filtered.reserve(block);
        self.raw.reserve(block);
    }

    pub(super) fn raw(&self) -> &[f32] {
        &self.raw
    }

    pub(super) fn reset(&mut self) {
        self.lowpass.reset();
        self.filtered.clear();
        self.previous_sample = Complex::new(0.0, 0.0);
        self.previous_discriminator = 0.0;
        self.freq_offset = 0.0;
        self.timing = 0.0;
        self.accumulator = 0.0;
        self.accumulated = 0;
        self.magnitude = 1e-3;
    }

    pub(super) fn process(&mut self, input: &[Complex<f32>], out: &mut Vec<(f32, u8)>) {
        self.raw.clear();
        self.filtered.clear();
        self.lowpass.process(input, &mut self.filtered);
        for index in 0..self.filtered.len() {
            let sample = self.filtered[index];
            if let Some(bit) = self.step(sample) {
                out.push(bit);
            }
        }
    }

    fn step(&mut self, sample: Complex<f32>) -> Option<(f32, u8)> {
        let raw = fast_arg(sample * self.previous_sample.conj());
        self.previous_sample = sample;
        self.freq_offset += FREQ_ALPHA * (raw - self.freq_offset);
        let discriminator = raw - self.freq_offset;
        if discriminator != 0.0
            && self.previous_discriminator != 0.0
            && (discriminator < 0.0) != (self.previous_discriminator < 0.0)
        {
            let error =
                self.timing - (self.timing / self.samples_per_bit).round() * self.samples_per_bit;
            self.timing -= TIMING_GAIN * error;
        }
        self.previous_discriminator = discriminator;
        self.accumulator += discriminator;
        self.accumulated += 1;
        self.timing += 1.0;
        if self.timing < self.samples_per_bit {
            return None;
        }
        self.timing -= self.samples_per_bit;
        let level = self.accumulator / self.accumulated.max(1) as f32;
        self.accumulator = 0.0;
        self.accumulated = 0;
        self.raw.push(level);
        self.magnitude += MAG_ALPHA * (level.abs() - self.magnitude);
        let soft = (level / self.magnitude.max(1e-9)).clamp(-1.0, 1.0);
        Some((soft, u8::from(soft > 0.0)))
    }
}
