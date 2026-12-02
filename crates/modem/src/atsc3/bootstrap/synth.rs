use std::f64::consts::TAU;

use num_complex::Complex32;
use sdrmm_dsp::math::fft::Transform;

use super::{
    BootstrapError, FFT, HALF, MAX_COEFFICIENT, SYMBOLS, Signalling, Spectrum, Version, ZC_LENGTH,
    advance, points, relative_shift, symbol_len,
};

/// Bootstrap waveforms at any post-bootstrap rate, evaluated exactly from the spectrum rather
/// than resampled from 6.144 MS/s.
///
/// Every part of a symbol is `A_n(t + c)` for `c` of -520 or -1024 reference samples,
/// optionally turned by `exp(+-j 2 pi f_D t)` (A/321 5.4). Both offsets are folded into the
/// spectrum as phase ramps, so one transform per offset gives every part on the target grid,
/// whatever fraction of a sample the part boundaries fall on.
#[derive(Clone)]
pub struct Synthesizer {
    coefficient: u8,
    points: usize,
    spectrum: Spectrum,
    ifft: Transform<f32>,
    early: Vec<Complex32>,
    late: Vec<Complex32>,
    turns: Vec<Complex32>,
    sample_turns: Vec<Complex32>,
}

impl Synthesizer {
    /// A bootstrap of minor version 0's four symbols at `bsr_coefficient`; 0 is 6.144 MS/s.
    pub fn new(version: Version, bsr_coefficient: u8) -> Result<Self, BootstrapError> {
        Self::with_symbols(version, bsr_coefficient, SYMBOLS)
    }

    pub fn with_symbols(
        version: Version,
        bsr_coefficient: u8,
        symbols: usize,
    ) -> Result<Self, BootstrapError> {
        if bsr_coefficient > MAX_COEFFICIENT {
            return Err(BootstrapError::Coefficient(bsr_coefficient));
        }
        let points = points(bsr_coefficient);
        Ok(Self {
            coefficient: bsr_coefficient,
            points,
            spectrum: Spectrum::new(version, symbols)?,
            ifft: Transform::inverse(points),
            early: vec![Complex32::ZERO; points],
            late: vec![Complex32::ZERO; points],
            turns: unit_circle(FFT),
            sample_turns: unit_circle(points),
        })
    }

    #[must_use]
    pub const fn symbol_len(&self) -> usize {
        symbol_len(self.coefficient)
    }

    /// Samples of the whole bootstrap.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.spectrum.len() * self.symbol_len()
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.spectrum.is_empty()
    }

    #[must_use]
    pub const fn spectrum(&self) -> &Spectrum {
        &self.spectrum
    }

    /// Writes the bootstrap that carries `signalling`; needs four symbols.
    pub fn synthesize(
        &mut self,
        signalling: &Signalling,
        out: &mut [Complex32],
    ) -> Result<(), BootstrapError> {
        if self.spectrum.len() != SYMBOLS {
            return Err(BootstrapError::Symbols(self.spectrum.len()));
        }
        let words = signalling.words()?;
        let mut shifts = [0; SYMBOLS];
        for (n, &word) in words.iter().enumerate() {
            shifts[n + 1] = advance(shifts[n], relative_shift(word, super::SIGNAL_BITS));
        }
        self.synthesize_shifts(&shifts, out)
    }

    /// Writes the bootstrap with the given absolute cyclic shifts `M_n`, one per symbol.
    pub fn synthesize_shifts(
        &mut self,
        shifts: &[u16],
        out: &mut [Complex32],
    ) -> Result<(), BootstrapError> {
        if shifts.len() != self.spectrum.len() {
            return Err(BootstrapError::Length {
                expected: self.spectrum.len(),
                got: shifts.len(),
            });
        }
        if out.len() != self.len() {
            return Err(BootstrapError::Length {
                expected: self.len(),
                got: out.len(),
            });
        }
        let len = self.symbol_len();
        for (n, (&shift, chunk)) in shifts.iter().zip(out.chunks_exact_mut(len)).enumerate() {
            self.symbol(n, shift, chunk)?;
        }
        Ok(())
    }

    /// Writes symbol `n` with absolute cyclic shift `shift`: C-A-B for symbol 0, B-C-A after.
    pub fn symbol(
        &mut self,
        n: usize,
        shift: u16,
        out: &mut [Complex32],
    ) -> Result<(), BootstrapError> {
        if out.len() != self.symbol_len() {
            return Err(BootstrapError::Length {
                expected: self.symbol_len(),
                got: out.len(),
            });
        }
        self.transform(n, shift)?;
        let scale = (16 + self.coefficient) as usize;
        let mask = self.points;
        if n == 0 {
            for (m, sample) in out.iter_mut().enumerate() {
                *sample = if m * 16 < 2_568 * scale {
                    self.early[m % mask]
                } else {
                    self.late[m % mask] * self.sample_turns[m % mask]
                };
            }
        } else {
            let phase = self.turns[520];
            for (m, sample) in out.iter_mut().enumerate() {
                *sample = if m * 16 < 504 * scale {
                    self.early[m % mask] * self.sample_turns[m % mask].conj() * phase
                } else {
                    self.late[m % mask]
                };
            }
        }
        Ok(())
    }

    /// Fills `early` with `A_n(t - 520)` and `late` with `A_n(t - 1024)` on the output grid.
    fn transform(&mut self, n: usize, shift: u16) -> Result<(), BootstrapError> {
        let count = self.spectrum.len();
        let values = self
            .spectrum
            .symbol(n)
            .ok_or(BootstrapError::Symbols(count))?;
        let sign = if n + 1 == count { -1.0 } else { 1.0 };
        let gain = sign / ((ZC_LENGTH - 1) as f32).sqrt();
        self.early.fill(Complex32::ZERO);
        self.late.fill(Complex32::ZERO);
        let shift = i64::from(shift);
        for (i, &value) in values.iter().enumerate() {
            let k = i as i64 - HALF as i64;
            let bin = (k + self.points as i64) as usize % self.points;
            let early = (k * (shift - 520)).rem_euclid(FFT as i64) as usize;
            let late = (k * (shift - 1_024)).rem_euclid(FFT as i64) as usize;
            self.early[bin] = value * self.turns[early] * gain;
            self.late[bin] = value * self.turns[late] * gain;
        }
        self.ifft.process(&mut self.early);
        self.ifft.process(&mut self.late);
        Ok(())
    }
}

/// `exp(j 2 pi i / n)` for `i < n`.
pub(super) fn unit_circle(n: usize) -> Vec<Complex32> {
    (0..n)
        .map(|i| {
            let phase = TAU * i as f64 / n as f64;
            Complex32::new(phase.cos() as f32, phase.sin() as f32)
        })
        .collect()
}
