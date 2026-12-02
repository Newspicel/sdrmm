//! A decision feedback equalizer: complex forward taps over the carrier-locked samples give
//! the real symbol, real feedback taps take off the echoes of symbols already decided. Both
//! adapt by normalized LMS, trained on known symbols and otherwise led by decisions.

use num_complex::Complex;
use sdrmm_dsp::math::vector::Vector;

use super::carrier::POWER;

/// Forward taps, and how many of them reach past the symbol being decided.
pub const FORWARD: usize = 64;
pub const CURSOR: usize = 16;
/// Feedback taps: echoes up to this many symbols after the main path.
pub const FEEDBACK: usize = 192;
/// The mean power of a decided level.
const LEVEL_POWER: f32 = 21.0;

#[derive(Clone, Debug)]
pub struct Equalizer {
    vector: Vector,
    forward: Vec<f32>,
    feedback: Vec<f32>,
    samples: Vec<f32>,
    decisions: Vec<f32>,
    sample_at: usize,
    decision_at: usize,
}

impl Default for Equalizer {
    fn default() -> Self {
        Self::new()
    }
}

impl Equalizer {
    #[must_use]
    pub fn new() -> Self {
        let mut equalizer = Self {
            vector: Vector::detect(),
            forward: vec![0.0; 2 * FORWARD],
            feedback: vec![0.0; FEEDBACK],
            samples: vec![0.0; 4 * FORWARD],
            decisions: vec![0.0; 2 * FEEDBACK],
            sample_at: 0,
            decision_at: 0,
        };
        equalizer.reset();
        equalizer
    }

    /// A pass-through: the main tap alone.
    pub fn reset(&mut self) {
        self.forward.fill(0.0);
        self.feedback.fill(0.0);
        self.samples.fill(0.0);
        self.decisions.fill(0.0);
        self.forward[2 * (FORWARD - 1 - CURSOR)] = 1.0;
    }

    /// The step that, at `rate`, moves the output a fraction `rate` of the way to its target.
    #[must_use]
    pub fn step(rate: f32) -> f32 {
        rate / (FORWARD as f32 * POWER + FEEDBACK as f32 * LEVEL_POWER)
    }

    /// Takes the next sample and returns the equalized symbol [`CURSOR`] samples back.
    pub fn push(&mut self, sample: Complex<f32>) -> f32 {
        let at = self.sample_at;
        for base in [2 * at, 2 * (at + FORWARD)] {
            self.samples[base] = sample.re;
            self.samples[base + 1] = sample.im;
        }
        self.sample_at = if at + 1 == FORWARD { 0 } else { at + 1 };
        self.vector.dot(&self.forward, self.window()) + self.vector.dot(&self.feedback, self.past())
    }

    /// Adapts toward `decision` for the output `output` just made, by `step`, and feeds the
    /// decision back.
    pub fn decide(&mut self, output: f32, decision: f32, step: f32) {
        let error = step * (decision - output);
        if error != 0.0 {
            let start = 2 * self.sample_at;
            let past_start = self.decision_at;
            let samples = &self.samples[start..start + 2 * FORWARD];
            self.vector.axpy(&mut self.forward, error, samples);
            let decisions = &self.decisions[past_start..past_start + FEEDBACK];
            self.vector.axpy(&mut self.feedback, error, decisions);
        }
        let at = self.decision_at;
        self.decisions[at] = decision;
        self.decisions[at + FEEDBACK] = decision;
        self.decision_at = if at + 1 == FEEDBACK { 0 } else { at + 1 };
    }

    fn window(&self) -> &[f32] {
        let start = 2 * self.sample_at;
        &self.samples[start..start + 2 * FORWARD]
    }

    fn past(&self) -> &[f32] {
        &self.decisions[self.decision_at..self.decision_at + FEEDBACK]
    }
}

#[cfg(test)]
mod tests {
    use sdrmm_dsp::math::rng::Rng;

    use super::*;

    const LEVELS: [f32; 8] = [-7.0, -5.0, -3.0, -1.0, 1.0, 3.0, 5.0, 7.0];

    #[test]
    fn a_fresh_equalizer_delays_by_the_cursor() {
        let mut equalizer = Equalizer::new();
        let outputs: Vec<f32> = (0..40)
            .map(|n| equalizer.push(Complex::new(n as f32, 1.0)))
            .collect();
        assert_eq!(
            outputs[CURSOR..],
            (0..40 - CURSOR).map(|n| n as f32).collect::<Vec<_>>()
        );
    }

    #[test]
    fn training_learns_an_echo() {
        let mut rng = Rng::mixed(1);
        let symbols: Vec<f32> = (0..60_000)
            .map(|_| LEVELS[(rng.bits() % 8) as usize])
            .collect();
        let mut equalizer = Equalizer::new();
        let step = Equalizer::step(0.05);
        let mut error = 0.0;
        for n in 0..symbols.len() {
            let echo = if n >= 40 { 0.4 * symbols[n - 40] } else { 0.0 };
            let output = equalizer.push(Complex::new(symbols[n] + echo, 0.0));
            if n >= CURSOR {
                let wanted = symbols[n - CURSOR];
                equalizer.decide(output, wanted, step);
                if n > symbols.len() - 1000 {
                    error += (wanted - output).powi(2);
                }
            }
        }
        assert!(error / 1000.0 < 0.01, "{}", error / 1000.0);
    }
}
