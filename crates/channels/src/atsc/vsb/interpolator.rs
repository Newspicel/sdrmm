//! The matched filter and the timing interpolator in one: root raised cosine taps for the
//! 8-VSB pulse, read at any fractional delay from a table of phases.

use num_complex::Complex;
use sdrmm_dsp::filter::fir::rrc_pulse;

/// The transmitter's roll-off, A/53 Part 2 5.4.3.
const ROLL_OFF: f64 = 0.1152;
pub const TAPS: usize = 32;
/// Input samples the filter reaches before and after a position.
pub const BEFORE: usize = TAPS / 2 - 1;
pub const AFTER: usize = TAPS / 2;
const PHASES: usize = 128;

#[derive(Clone, Debug)]
pub struct Interpolator {
    table: Vec<[f32; TAPS]>,
}

impl Default for Interpolator {
    fn default() -> Self {
        Self::new()
    }
}

impl Interpolator {
    /// At the channel centre the 8-VSB pulse is a root raised cosine of twice the symbol
    /// period, sampled here at the symbol rate under a Hann window.
    #[must_use]
    pub fn new() -> Self {
        let table = (0..=PHASES)
            .map(|phase| {
                let fraction = phase as f64 / PHASES as f64;
                let shape: [f64; TAPS] = std::array::from_fn(|index| {
                    let tau = fraction + BEFORE as f64 - index as f64;
                    let window = 0.5 + 0.5 * (std::f64::consts::PI * tau / AFTER as f64).cos();
                    rrc_pulse(tau / 2.0, ROLL_OFF) * window
                });
                let sum: f64 = shape.iter().sum();
                shape.map(|tap| (tap / sum) as f32)
            })
            .collect();
        Self { table }
    }

    /// The filtered signal at `position` samples into `input`, which must hold [`BEFORE`]
    /// samples before and [`AFTER`] after it.
    #[must_use]
    pub fn at(&self, input: &[Complex<f32>], position: f64) -> Complex<f32> {
        let base = position.floor();
        let phase = ((position - base) * PHASES as f64).round() as usize;
        let window = (base as usize)
            .checked_sub(BEFORE)
            .and_then(|first| input.get(first..first + TAPS))
            .and_then(|window| <&[Complex<f32>; TAPS]>::try_from(window).ok());
        let Some(window) = window else {
            return Complex::new(0.0, 0.0);
        };
        weigh(&self.table[phase], window)
    }
}

/// A complex signal weighed by real taps, in four running sums of each part.
#[inline]
fn weigh(taps: &[f32; TAPS], window: &[Complex<f32>; TAPS]) -> Complex<f32> {
    let mut re = [0.0f32; 4];
    let mut im = [0.0f32; 4];
    for (tap, value) in taps
        .as_chunks::<4>()
        .0
        .iter()
        .zip(window.as_chunks::<4>().0)
    {
        for lane in 0..4 {
            re[lane] += tap[lane] * value[lane].re;
            im[lane] += tap[lane] * value[lane].im;
        }
    }
    Complex::new(re.iter().sum(), im.iter().sum())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_constant_passes_at_every_phase() {
        let filter = Interpolator::new();
        let input = vec![Complex::new(2.0f32, -1.0); 64];
        for step in 0..=16 {
            let value = filter.at(&input, 20.0 + f64::from(step) / 16.0);
            assert!((value - Complex::new(2.0, -1.0)).norm() < 1e-4, "{value}");
        }
    }

    #[test]
    fn the_peak_follows_the_position() {
        let filter = Interpolator::new();
        let mut input = vec![Complex::new(0.0f32, 0.0); 64];
        input[30] = Complex::new(1.0, 0.0);
        let at = |position: f64| filter.at(&input, position).re;
        assert!(at(30.0) > at(29.75) && at(30.0) > at(30.25));
        assert!((at(29.75) - at(30.25)).abs() < 1e-4);
    }
}
