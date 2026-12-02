use num_complex::Complex32;
use sdrmm_dsp::math::fft::Transform;

use super::{
    BootstrapError, FFT, HALF, MAX_COEFFICIENT, SIGNAL_BITS, SYMBOLS, Signalling, Spectrum,
    Version, points, shift_bits, symbol_len, synth::unit_circle,
};

/// The relative cyclic shift read from one bootstrap symbol.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShiftEstimate {
    /// `M~_n`, the nearest shift the signalling bits can produce.
    pub relative: u16,
    /// The signalling bits, `b0` most significant.
    pub bits: u16,
    /// The correlation at `relative`; its real part is negative on the inverted last symbol.
    pub peak: Complex32,
    /// `|peak|` over the energy of the products, 1 for a clean symbol.
    pub confidence: f32,
    /// The symbol is phase inverted: it ends the bootstrap.
    pub inverted: bool,
}

/// A decoded minor version 0 bootstrap.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Decoded {
    pub signalling: Signalling,
    pub shifts: [ShiftEstimate; SYMBOLS - 1],
}

/// Reads cyclic shifts differentially: each symbol's part A, stripped of its known sequence,
/// is multiplied by the previous symbol's conjugate bin by bin. The channel, a common timing
/// error and a small carrier offset cancel; what is left is a tone at the relative shift. The
/// carrier offset is to be removed first when the inversion flag matters.
#[derive(Clone)]
pub struct ShiftDetector {
    coefficient: u8,
    points: usize,
    spectrum: Spectrum,
    fft: Transform<f32>,
    ifft: Transform<f32>,
    window: Vec<Complex32>,
    previous: Vec<Complex32>,
    current: Vec<Complex32>,
    correlation: Vec<Complex32>,
    half_sample: Vec<Complex32>,
    last: Option<usize>,
}

impl ShiftDetector {
    pub fn new(version: Version, bsr_coefficient: u8) -> Result<Self, BootstrapError> {
        if bsr_coefficient > MAX_COEFFICIENT {
            return Err(BootstrapError::Coefficient(bsr_coefficient));
        }
        let points = points(bsr_coefficient);
        let turns = unit_circle(2 * points);
        let half_sample = (0..=2 * HALF)
            .map(|i| turns[(i + 2 * points - HALF) % (2 * points)])
            .collect();
        Ok(Self {
            coefficient: bsr_coefficient,
            points,
            spectrum: Spectrum::new(version, SYMBOLS)?,
            fft: Transform::forward(points),
            ifft: Transform::inverse(FFT),
            window: vec![Complex32::ZERO; points],
            previous: vec![Complex32::ZERO; 2 * HALF + 1],
            current: vec![Complex32::ZERO; 2 * HALF + 1],
            correlation: vec![Complex32::ZERO; FFT],
            half_sample,
            last: None,
        })
    }

    #[must_use]
    pub const fn symbol_len(&self) -> usize {
        symbol_len(self.coefficient)
    }

    /// Reads a whole aligned bootstrap of four symbols.
    pub fn decode(&mut self, bootstrap: &[Complex32]) -> Result<Decoded, BootstrapError> {
        let len = self.symbol_len();
        if bootstrap.len() < SYMBOLS * len {
            return Err(BootstrapError::Length {
                expected: SYMBOLS * len,
                got: bootstrap.len(),
            });
        }
        let mut shifts = [None; SYMBOLS - 1];
        for (n, symbol) in bootstrap.chunks_exact(len).take(SYMBOLS).enumerate() {
            let estimate = self.push(n, symbol, SIGNAL_BITS)?;
            if n > 0 {
                shifts[n - 1] = estimate;
            }
        }
        let [Some(first), Some(second), Some(third)] = shifts else {
            return Err(BootstrapError::Symbols(SYMBOLS));
        };
        let signalling = Signalling::from_words([first.bits, second.bits, third.bits])?;
        Ok(Decoded {
            signalling,
            shifts: [first, second, third],
        })
    }

    /// Takes symbol `n` (`symbol_len` samples) of a bootstrap whose symbols arrive in
    /// order from 0, and reads its `bits` signalling bits. Symbol 0 only sets the reference.
    pub fn push(
        &mut self,
        n: usize,
        symbol: &[Complex32],
        bits: u8,
    ) -> Result<Option<ShiftEstimate>, BootstrapError> {
        if bits == 0 || bits > 11 {
            return Err(BootstrapError::Field {
                field: "signalling bits",
                value: u16::from(bits),
            });
        }
        if symbol.len() != self.symbol_len() {
            return Err(BootstrapError::Length {
                expected: self.symbol_len(),
                got: symbol.len(),
            });
        }
        let expected = self.last.map_or(0, |last| last + 1);
        if n != 0 && n != expected {
            return Err(BootstrapError::Order { expected, got: n });
        }
        self.strip(n, symbol)?;
        let estimate = if n == 0 {
            None
        } else {
            Some(self.correlate(bits))
        };
        std::mem::swap(&mut self.previous, &mut self.current);
        self.last = Some(n);
        Ok(estimate)
    }

    /// Part A of symbol `n` to the frequency domain, divided by its known sequence. Part A
    /// starts 520 reference samples into symbol 0 and 1024 into the rest; at an odd
    /// coefficient the 520 falls half a sample late, which a phase ramp takes back.
    fn strip(&mut self, n: usize, symbol: &[Complex32]) -> Result<(), BootstrapError> {
        let scale = usize::from(self.coefficient) + 16;
        let start = if n == 0 { 520 * scale } else { 1_024 * scale };
        let offset = start / 16;
        let half = n == 0 && start % 16 != 0;
        self.window
            .copy_from_slice(&symbol[offset..offset + self.points]);
        self.fft.process(&mut self.window);
        let reference = self.spectrum.symbol(n).ok_or(BootstrapError::Symbols(n))?;
        for (i, (out, &known)) in self.current.iter_mut().zip(reference).enumerate() {
            let k = i as isize - HALF as isize;
            let bin = (k + self.points as isize) as usize % self.points;
            let value = self.window[bin] * known.conj();
            *out = if half {
                value * self.half_sample[i]
            } else {
                value
            };
        }
        Ok(())
    }

    fn correlate(&mut self, bits: u8) -> ShiftEstimate {
        self.correlation.fill(Complex32::ZERO);
        let mut energy = 0.0;
        for (i, (&now, &before)) in self.current.iter().zip(&self.previous).enumerate() {
            let k = i as isize - HALF as isize;
            let product = now * before.conj();
            energy += product.norm();
            self.correlation[(k + FFT as isize) as usize % FFT] = product;
        }
        self.ifft.process(&mut self.correlation);
        let marker = if bits <= 10 { 1u16 << (10 - bits) } else { 0 };
        let mut best = (0u16, Complex32::ZERO);
        for j in 0..1u16 << bits {
            let shift = j << (11 - u16::from(bits)) | marker;
            let value = self.correlation[(FFT - usize::from(shift)) % FFT];
            if value.norm_sqr() > best.1.norm_sqr() {
                best = (shift, value);
            }
        }
        let (relative, peak) = best;
        ShiftEstimate {
            relative,
            bits: shift_bits(relative, bits),
            peak,
            confidence: if energy > 0.0 {
                peak.norm() / energy
            } else {
                0.0
            },
            inverted: peak.re < 0.0,
        }
    }
}
