//! The carrier offset in whole bootstrap subcarriers, which the lag correlation cannot see:
//! symbol 0's part A against its known sequence at each candidate shift, scored by how well
//! neighbouring carriers agree, so neither the channel nor a timing error matters.

use num_complex::Complex32;
use sdrmm_dsp::math::fft::Transform;
use sdrmm_modem::atsc3::bootstrap::{BootstrapError, HALF, SYMBOLS, Spectrum, Version};

use super::sync::{PART_A, PART_C};

/// Whole subcarriers, 3 kHz each, searched either side of the tuned frequency: 144 kHz, well
/// past what a tuner's crystal is off by.
pub const REACH: isize = 48;

pub struct CoarseFrequency {
    reference: Vec<Complex32>,
    transform: Transform<f32>,
    spectrum: Vec<Complex32>,
}

impl CoarseFrequency {
    pub fn new() -> Result<Self, BootstrapError> {
        let spectrum = Spectrum::new(Version::ATSC3, SYMBOLS)?;
        let reference = spectrum
            .symbol(0)
            .ok_or(BootstrapError::Symbols(0))?
            .to_vec();
        Ok(Self {
            reference,
            transform: Transform::forward(PART_A),
            spectrum: vec![Complex32::ZERO; PART_A],
        })
    }

    /// The shift, in subcarriers, of a bootstrap whose first symbol is `symbol`, its
    /// fractional offset already taken out.
    pub fn offset(&mut self, symbol: &[Complex32]) -> Option<isize> {
        let part_a = symbol.get(PART_C..PART_C + PART_A)?;
        self.spectrum.copy_from_slice(part_a);
        self.transform.process(&mut self.spectrum);
        (-REACH..=REACH)
            .map(|shift| (shift, self.score(shift)))
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(shift, _)| shift)
    }

    fn score(&self, shift: isize) -> f32 {
        let bins = PART_A as isize;
        let at = |i: usize| {
            let k = i as isize - HALF as isize + shift;
            self.spectrum[k.rem_euclid(bins) as usize] * self.reference[i].conj()
        };
        let mut sum = Complex32::ZERO;
        let mut previous = at(0);
        for i in 1..self.reference.len() {
            let now = at(i);
            sum += now * previous.conj();
            previous = now;
        }
        sum.norm()
    }
}
