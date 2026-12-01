use num_complex::Complex;
use sdrmm_dsp::{LockGate, LoopFilter, fast_arg};

use super::detector::unit_power;
use crate::constellation::Constellation;

/// The stripped fit, averaged over a few hundred symbols, that the loop must hold before the
/// aid lets go, and the fit below which it takes over again.
const GATE: LockGate = LockGate::new(1.0 / 256.0, 0.2, 0.1);

/// Pulls a modulation-stripping loop in from far off by the turn between successive stripped
/// symbols. It acts only while the loop slips: on a locked loop its noise would walk the
/// frequency and slip the phase by whole turns of the constellation.
#[derive(Clone, Debug)]
pub(super) struct FrequencyAid {
    gain: f64,
    order: u32,
    gate: LockGate,
    last: Option<Complex<f32>>,
}

impl FrequencyAid {
    pub(super) const fn new(gain: f64, order: u32) -> Self {
        Self {
            gain,
            order,
            gate: GATE,
            last: None,
        }
    }

    /// Reads the lock off the derotated symbol `y` and, while the loop slips, pulls
    /// `filter` by the turn since the last symbol.
    pub(super) fn steer(
        &mut self,
        filter: &mut LoopFilter,
        y: Complex<f32>,
        table: &Constellation,
    ) {
        let stripped = unit_power(y, self.order);
        if stripped.norm_sqr() <= 0.0 {
            return;
        }
        let reference = table
            .points()
            .first()
            .map_or(Complex::new(1.0, 0.0), |&point| {
                unit_power(point, self.order)
            });
        let locked = self.gate.update((stripped * reference.conj()).re);
        if let Some(previous) = self.last.replace(stripped)
            && !locked
        {
            let turn = f64::from(fast_arg(stripped * previous.conj())) / f64::from(self.order);
            filter.pull(self.gain * turn);
        }
    }

    #[cfg(test)]
    pub(super) const fn locked(&self) -> bool {
        self.gate.locked()
    }

    /// Forgets the last symbol, as when the loop runs the other way.
    pub(super) const fn forget(&mut self) {
        self.last = None;
    }

    pub(super) const fn reset(&mut self) {
        self.gate.reset();
        self.last = None;
    }
}
