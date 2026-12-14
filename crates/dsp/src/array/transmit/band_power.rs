use std::f64::consts::TAU;

use num_complex::Complex;

/// Mean power of a lane inside one band: the lane turned down to the band's centre, averaged
/// over the band's reciprocal width, and squared.
#[derive(Clone, Debug)]
pub struct BandPower {
    turn: Complex<f64>,
    phasor: Complex<f64>,
    span: usize,
    held: usize,
    sum: Complex<f64>,
    power: f64,
    blocks: u64,
}

impl BandPower {
    /// `None` when the band does not fit a lane sampled at `sample_rate`.
    #[must_use]
    pub fn new(sample_rate: f64, offset_hz: f64, width_hz: f64) -> Option<Self> {
        let fits = sample_rate.is_finite()
            && sample_rate > 0.0
            && width_hz.is_finite()
            && width_hz > 0.0
            && width_hz <= sample_rate
            && offset_hz.is_finite()
            && offset_hz.abs() <= sample_rate / 2.0;
        fits.then(|| {
            let (sin, cos) = (-TAU * offset_hz / sample_rate).sin_cos();
            Self {
                turn: Complex::new(cos, sin),
                phasor: Complex::new(1.0, 0.0),
                span: ((sample_rate / width_hz).round() as usize).max(1),
                held: 0,
                sum: Complex::new(0.0, 0.0),
                power: 0.0,
                blocks: 0,
            }
        })
    }

    pub fn push(&mut self, samples: &[Complex<f32>]) {
        for sample in samples {
            self.sum += Complex::new(f64::from(sample.re), f64::from(sample.im)) * self.phasor;
            self.phasor *= self.turn;
            self.held += 1;
            if self.held == self.span {
                self.close_block();
            }
        }
    }

    fn close_block(&mut self) {
        self.power += (self.sum / self.span as f64).norm_sqr();
        self.blocks += 1;
        self.sum = Complex::new(0.0, 0.0);
        self.held = 0;
        self.phasor /= self.phasor.norm();
    }

    /// Samples taken into whole averages so far.
    #[must_use]
    pub const fn measured(&self) -> u64 {
        self.blocks * self.span as u64
    }

    #[must_use]
    pub fn power(&self) -> Option<f32> {
        (self.blocks > 0).then(|| (self.power / self.blocks as f64) as f32)
    }

    pub fn reset(&mut self) {
        self.held = 0;
        self.sum = Complex::new(0.0, 0.0);
        self.power = 0.0;
        self.blocks = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 1e6;

    fn tone(offset_hz: f64, amplitude: f32, len: usize) -> Vec<Complex<f32>> {
        (0..len)
            .map(|n| {
                let (sin, cos) = (TAU * offset_hz * n as f64 / RATE).sin_cos();
                Complex::new(cos as f32, sin as f32) * amplitude
            })
            .collect()
    }

    #[test]
    fn a_tone_in_the_band_reads_its_power_and_one_outside_does_not() {
        let mut meter = BandPower::new(RATE, 150e3, 20e3).unwrap();
        assert_eq!(meter.power(), None);
        meter.push(&tone(151e3, 0.5, 100_000));
        let inside = meter.power().unwrap();
        assert!((inside - 0.25).abs() < 0.01, "{inside}");
        assert_eq!(meter.measured(), 100_000);
        meter.reset();
        meter.push(&tone(-150e3, 0.5, 100_000));
        assert!(meter.power().unwrap() < 1e-3 * inside);
    }

    #[test]
    fn a_band_that_does_not_fit_the_lane_is_refused() {
        assert!(BandPower::new(RATE, 600e3, 20e3).is_none());
        assert!(BandPower::new(RATE, 0.0, 2e6).is_none());
        assert!(BandPower::new(0.0, 0.0, 1.0).is_none());
        assert!(BandPower::new(RATE, f64::NAN, 1e3).is_none());
    }
}
