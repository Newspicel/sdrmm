use std::f64::consts::TAU;

use num_complex::Complex;

use sdrmm_modem::synth;

use super::complex_noise;
use sdrmm_decoder::{Channel, ChannelOutputs};

const CHUNK: usize = 1 << 20;

pub struct Scene {
    rate: f64,
    noise: f32,
    bursts: Vec<(usize, Vec<Complex<f32>>)>,
    carriers: Vec<(f64, f32)>,
}

impl Scene {
    pub fn new(rate: f64, noise: f32) -> Self {
        Self {
            rate,
            noise,
            bursts: Vec::new(),
            carriers: Vec::new(),
        }
    }

    pub fn at(&mut self, start_s: f64, offset_hz: f64, gain: f32, mut burst: Vec<Complex<f32>>) {
        synth::shift(&mut burst, offset_hz, self.rate);
        synth::scale(&mut burst, gain);
        self.bursts.push(((start_s * self.rate) as usize, burst));
    }

    pub fn every(
        &mut self,
        period_s: f64,
        until_s: f64,
        offset_hz: f64,
        gain: f32,
        burst: &[Complex<f32>],
    ) {
        let mut start = period_s / 2.0;
        while start < until_s {
            self.at(start, offset_hz, gain, burst.to_vec());
            start += period_s;
        }
    }

    pub fn carrier(&mut self, offset_hz: f64, amplitude: f32) {
        self.carriers.push((offset_hz, amplitude));
    }

    pub fn run(&self, seconds: f64, channel: &mut dyn Channel) -> ChannelOutputs {
        let total = (seconds * self.rate) as usize;
        let mut out = ChannelOutputs::default();
        let mut events = Vec::new();
        let mut start = 0;
        while start < total {
            let len = CHUNK.min(total - start);
            let chunk = self.chunk(start, len);
            out.reset();
            channel.process(&chunk, &mut out);
            events.append(&mut out.events);
            start += len;
        }
        out.events = events;
        out
    }

    /// The first `seconds` of the scene, the samples `run` would feed.
    #[must_use]
    pub fn render(&self, seconds: f64) -> Vec<Complex<f32>> {
        let total = (seconds * self.rate) as usize;
        let mut rendered = Vec::with_capacity(total);
        let mut start = 0;
        while start < total {
            let len = CHUNK.min(total - start);
            rendered.extend(self.chunk(start, len));
            start += len;
        }
        rendered
    }

    fn chunk(&self, start: usize, len: usize) -> Vec<Complex<f32>> {
        let mut chunk = complex_noise((start / CHUNK) as u32 * 7_919 + 1, self.noise, len);
        self.add_carriers(&mut chunk, start);
        for (at, burst) in &self.bursts {
            let from = (*at).max(start);
            let to = (at + burst.len()).min(start + len);
            for index in from..to {
                chunk[index - start] += burst[index - at];
            }
        }
        chunk
    }

    /// The phase wraps in f64 before it narrows: an f32 phase of a long scene steps in whole
    /// radians and spreads the carrier across the band.
    fn add_carriers(&self, chunk: &mut [Complex<f32>], start: usize) {
        for &(offset, amplitude) in &self.carriers {
            let step = TAU * offset / self.rate;
            for (index, sample) in chunk.iter_mut().enumerate() {
                let phase = (step * (start + index) as f64).rem_euclid(TAU);
                *sample += Complex::from_polar(amplitude, phase as f32);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use num_complex::Complex;

    use super::Scene;

    #[test]
    fn a_carrier_keeps_its_phase_a_second_into_the_scene() {
        let (rate, offset) = (20e6, 6.5e6);
        let mut scene = Scene::new(rate, 0.0);
        scene.carrier(offset, 1.0);
        let start = 20_000_000;
        let mut chunk = vec![Complex::new(0.0f32, 0.0); 64];
        scene.add_carriers(&mut chunk, start);
        for (index, sample) in chunk.iter().enumerate() {
            let cycles = (offset / rate * (start + index) as f64).fract();
            let want = Complex::from_polar(1.0f32, (TAU * cycles) as f32);
            assert!(
                (sample - want).norm() < 1e-3,
                "sample {index}: {sample} vs {want}"
            );
        }
    }
}
