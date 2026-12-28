use std::f32::consts::TAU;
use std::f64::consts::FRAC_1_SQRT_2;

use num_complex::Complex;
use sdrmm_dsp::{LockGate, LoopFilter, fast_arg};

/// The loop updates once per block of this many hertz worth of samples, which also bounds
/// its pull-in to half of it either side.
const BLOCK_RATE_HZ: f64 = 160_000.0;
const FREQ_LIMIT: f64 = 0.45;
const FLL_GAIN: f64 = 0.1;
const LOCK: LockGate = LockGate::new(1.0 / 64.0, 0.8, 0.5);
/// Phasors turned side by side, so none waits for the one before it.
const LANES: usize = 4;

/// Holds the residual carrier of a phase-modulated downlink at zero phase. The split-phase
/// data has no power near the carrier, so each block's mean is the carrier alone: its angle
/// is the phase error, and the turn between blocks pulls the loop in from far off.
pub struct ResidualCarrier {
    filter: LoopFilter,
    block: usize,
    filled: usize,
    sum: Complex<f32>,
    previous: Complex<f32>,
    phase: f32,
    step: f32,
    turns: Turns,
    lock: LockGate,
    sample_rate: f64,
}

impl ResidualCarrier {
    #[must_use]
    pub fn new(sample_rate: f64, loop_bw_hz: f64) -> Self {
        let block = (sample_rate / BLOCK_RATE_HZ).round().max(1.0) as usize;
        let block_rate = sample_rate / block as f64;
        Self {
            filter: LoopFilter::new(loop_bw_hz / block_rate, FRAC_1_SQRT_2, FREQ_LIMIT),
            block,
            filled: 0,
            sum: Complex::default(),
            previous: Complex::default(),
            phase: 0.0,
            step: 0.0,
            turns: Turns::new(0.0, 0.0),
            lock: LOCK,
            sample_rate,
        }
    }

    pub fn reset(&mut self) {
        self.filter.reset(0.0);
        self.filled = 0;
        self.sum = Complex::default();
        self.previous = Complex::default();
        self.phase = 0.0;
        self.step = 0.0;
        self.turns = Turns::new(0.0, 0.0);
        self.lock.reset();
    }

    #[must_use]
    pub fn locked(&self) -> bool {
        self.lock.locked()
    }

    /// The carrier's offset from the channel centre.
    #[must_use]
    pub fn offset_hz(&self) -> f64 {
        self.filter.freq_norm() * self.sample_rate / self.block as f64
    }

    /// `sample` turned so the carrier lies on the positive real axis.
    pub fn derotate(&mut self, sample: Complex<f32>) -> Complex<f32> {
        let turned = sample * self.turns.next(self.filled);
        self.sum += turned;
        self.filled += 1;
        if self.filled == self.block {
            let turned = self.phase + self.step * self.block as f32;
            self.phase = turned - TAU * (turned / TAU).round();
            self.update();
            self.turns = Turns::new(self.phase, self.step);
        }
        turned
    }

    fn update(&mut self) {
        let mean = self.sum;
        self.sum = Complex::default();
        self.filled = 0;
        if !mean.is_finite() || mean.norm_sqr() <= 0.0 {
            return;
        }
        let error = fast_arg(mean);
        let locked = self.lock.update(error.cos());
        if !locked && self.previous.norm_sqr() > 0.0 {
            let turn = f64::from(fast_arg(mean * self.previous.conj()));
            self.filter.pull(FLL_GAIN * turn);
        }
        self.previous = mean;
        let per_block = self.filter.advance(f64::from(error));
        self.step = (per_block / self.block as f64) as f32;
    }
}

/// The phasors that undo a phase advancing by a constant step, for one block at a time: each
/// starts again from the exact phase, so none drifts.
struct Turns {
    lanes: [Complex<f32>; LANES],
    stride: Complex<f32>,
}

impl Turns {
    fn new(phase: f32, step: f32) -> Self {
        let undo = |phase: f32| {
            let (sin, cos) = phase.sin_cos();
            Complex::new(cos, -sin)
        };
        let (first, one) = (undo(phase), undo(step));
        let two = one * one;
        Self {
            lanes: [first, first * one, first * two, first * two * one],
            stride: two * two,
        }
    }

    /// The phasor of sample `at` of the block, which are taken in order.
    fn next(&mut self, at: usize) -> Complex<f32> {
        let lane = &mut self.lanes[at % LANES];
        let turn = *lane;
        *lane *= self.stride;
        turn
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_turns_of_a_block_follow_the_exact_phase() {
        for (phase, step) in [(0.0, 0.0), (2.1, 0.03), (-3.0, -1.4), (0.4, 2.8)] {
            let mut turns = Turns::new(phase, step);
            for at in 0..128 {
                let exact = f64::from(phase) + f64::from(step) * at as f64;
                let got = turns.next(at);
                let error = f64::from(got.re) - exact.cos();
                let quadrature = f64::from(got.im) + exact.sin();
                assert!(error.hypot(quadrature) < 2e-5, "{phase} {step} at {at}");
            }
        }
    }
}
