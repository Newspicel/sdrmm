use num_complex::Complex;

use super::{
    DelayLine, ENERGY_FLOOR, EqualiserError, ONE, TAPS_PER_SYMBOL, ZERO, dot, energy, finite,
};

/// A half-symbol spaced equaliser the caller steers: every symbol gets a reference, known
/// training or the caller's own decision. It absorbs any timing inside its span, so a burst
/// needs no timing search.
#[derive(Clone, Debug)]
pub struct TrainedEqualiser {
    taps: Vec<Complex<f32>>,
    line: DelayLine,
    centre: usize,
}

impl TrainedEqualiser {
    pub fn new(span_symbols: usize) -> Result<Self, EqualiserError> {
        if span_symbols == 0 {
            return Err(EqualiserError::NoSpan);
        }
        let taps = TAPS_PER_SYMBOL * span_symbols;
        let mut eq = Self {
            taps: vec![ZERO; taps],
            line: DelayLine::new(taps),
            centre: TAPS_PER_SYMBOL * (span_symbols / 2),
        };
        eq.reset();
        Ok(eq)
    }

    #[must_use]
    pub fn span_symbols(&self) -> usize {
        self.taps.len() / TAPS_PER_SYMBOL
    }

    /// Symbols pushed after the one the output estimates.
    #[must_use]
    pub fn delay_symbols(&self) -> usize {
        self.centre / TAPS_PER_SYMBOL
    }

    #[must_use]
    pub fn taps(&self) -> &[Complex<f32>] {
        &self.taps
    }

    /// Empties the window and goes back to passing the on-time sample through.
    pub fn reset(&mut self) {
        self.taps.fill(ZERO);
        if let Some(tap) = self.taps.get_mut(self.centre) {
            *tap = ONE;
        }
        self.line.clear();
    }

    /// Takes one symbol: the sample half a symbol before its instant, then the one on it.
    pub fn push(&mut self, early: Complex<f32>, on_time: Complex<f32>) {
        self.line.push(finite(early));
        self.line.push(finite(on_time));
    }

    #[must_use]
    pub fn output(&self) -> Complex<f32> {
        dot(&self.taps, self.line.window())
    }

    /// Moves the taps towards the ones that would have made `output` the `reference`.
    /// `step` is normalised by the window's energy: it converges inside (0, 2).
    pub fn adapt(&mut self, reference: Complex<f32>, output: Complex<f32>, step: f32) {
        let window = self.line.window();
        let back = (reference - output) * (step / energy(window).max(ENERGY_FLOOR));
        for (w, x) in self.taps.iter_mut().zip(window) {
            *w += back * x.conj();
        }
    }
}

#[cfg(test)]
mod tests;
