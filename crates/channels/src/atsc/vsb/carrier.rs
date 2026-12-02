//! Carrier recovery on the pilot: each symbol turns by a quarter cycle and the tracked
//! offset, so the pilot rests on the positive real axis, and a second-order loop steers the
//! pilot's phase there. The pilot's mean is taken off before the equalizer; a slow AGC holds
//! the symbol levels near their nominal size.

use std::f32::consts::FRAC_PI_2;

use num_complex::Complex;

/// Symbols per loop update.
pub const BLOCK: usize = 64;
/// Loop gains for a noise bandwidth near 300 Hz: the phase step per update, and the
/// frequency step per symbol, `(ωn T)² / BLOCK` with `ζ = 0.7`.
const PROPORTIONAL: f32 = 4.7e-3;
const INTEGRAL: f32 = 1.8e-7;
/// The mean power of a symbol: `21` for the levels, as much again in quadrature.
pub const POWER: f32 = 42.0;
const AGC_RATE: f32 = 0.05;
const DC_RATE: f32 = 0.02;

#[derive(Clone, Debug)]
pub struct Carrier {
    phasor: Complex<f32>,
    step: Complex<f32>,
    /// Radians an input sample the pilot turns by past the quarter cycle.
    frequency: f32,
    /// Input samples a symbol.
    rate: f64,
    sum: Complex<f32>,
    count: usize,
    dc: Complex<f32>,
    gain: f32,
    power: f32,
    powered: usize,
}

impl Carrier {
    /// Starts at `frequency` radians a symbol off the nominal pilot, with `gain`.
    #[must_use]
    pub fn new(frequency: f32, gain: f32) -> Self {
        let mut carrier = Self {
            phasor: Complex::new(1.0, 0.0),
            step: Complex::new(1.0, 0.0),
            frequency,
            rate: 1.0,
            sum: Complex::new(0.0, 0.0),
            count: 0,
            dc: Complex::new(0.0, 0.0),
            gain,
            power: 0.0,
            powered: 0,
        };
        carrier.set_step();
        carrier
    }

    fn set_step(&mut self) {
        self.step = Complex::from_polar(1.0, self.turn(self.rate));
    }

    /// The pilot's turn back over `samples` input samples.
    fn turn(&self, samples: f64) -> f32 {
        ((f64::from(FRAC_PI_2) - f64::from(self.frequency)) * samples) as f32
    }

    /// Follows a new symbol spacing of `rate` input samples.
    pub fn retime(&mut self, rate: f64) {
        self.rate = rate;
        self.set_step();
    }

    /// Follows a jump of the sampling time by `samples`, so the pilot keeps its phase.
    pub fn shift(&mut self, samples: f64) {
        self.phasor *= Complex::from_polar(1.0, self.turn(samples));
    }

    #[must_use]
    pub fn frequency(&self) -> f32 {
        self.frequency
    }

    /// The pilot's level against the symbols', 1.25 when the AGC has settled.
    #[cfg(test)]
    #[must_use]
    pub fn pilot(&self) -> f32 {
        self.dc.norm()
    }

    /// The rotation and gain the next symbol gets, and that symbol's half-symbol neighbours
    /// get turned by an eighth cycle either way.
    #[must_use]
    pub fn rotation(&self) -> Complex<f32> {
        self.phasor * self.gain
    }

    /// Turns, scales and centres the matched filter output of one symbol.
    pub fn apply(&mut self, filtered: Complex<f32>) -> Complex<f32> {
        let turned = filtered * self.rotation();
        self.phasor *= self.step;
        self.sum += turned;
        self.power += turned.norm_sqr();
        self.powered += 1;
        self.count += 1;
        if self.count == BLOCK {
            self.update();
        }
        turned - self.dc
    }

    fn update(&mut self) {
        let mean = self.sum / BLOCK as f32;
        let error = mean.im.atan2(mean.re);
        self.frequency += INTEGRAL * error;
        self.set_step();
        self.phasor *= Complex::from_polar(1.0 / self.phasor.norm(), -PROPORTIONAL * error);
        self.dc += DC_RATE * (mean * Complex::from_polar(1.0, -PROPORTIONAL * error) - self.dc);
        self.sum = Complex::new(0.0, 0.0);
        self.count = 0;
    }

    /// Once a segment: nudges the gain toward symbols of [`POWER`].
    pub fn level(&mut self) {
        if self.powered == 0 {
            return;
        }
        let power = self.power / self.powered as f32;
        if power > 0.0 {
            let wanted = (POWER + self.dc.norm_sqr()) / power;
            self.gain *= 1.0 + AGC_RATE * (wanted.sqrt() - 1.0);
        }
        self.power = 0.0;
        self.powered = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_loop_pulls_an_offset_pilot_to_the_real_axis() {
        let offset = 2e-3f32;
        let mut carrier = Carrier::new(offset * 0.9, 1.0);
        let mut last = Complex::new(0.0, 0.0);
        for n in 0..200_000 {
            let turns = (0.7 + (f64::from(offset) - std::f64::consts::FRAC_PI_2) * f64::from(n))
                % std::f64::consts::TAU;
            let pilot = Complex::from_polar(1.25, turns as f32);
            last = carrier.apply(pilot) + carrier.dc;
        }
        assert!(
            (carrier.frequency() - offset).abs() < 1e-5,
            "{}",
            carrier.frequency()
        );
        assert!(last.im.abs() < 0.02 && last.re > 1.2, "{last}");
        assert!((carrier.pilot() - 1.25).abs() < 0.02);
    }
}
