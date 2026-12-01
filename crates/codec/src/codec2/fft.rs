//! The 512-point real FFT of the Codec 2 reference: KISS FFT's radix-4 butterflies in their
//! order of operations, so every spectrum matches bit for bit.

use std::f32::consts::PI;

use num_complex::Complex;

pub(super) const SIZE: usize = 512;
pub(super) const BINS: usize = SIZE / 2;
pub(super) const ZERO: Bin = Complex::new(0.0, 0.0);

const HALF: usize = BINS / 2;
const RADIX: usize = 4;

pub(super) type Bin = Complex<f32>;
/// A real spectrum, DC to Nyquist.
pub(super) type Spectrum = [Bin; BINS + 1];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Direction {
    Forward,
    Inverse,
}

impl Direction {
    fn turn(self, phase: f32) -> Bin {
        let phase = match self {
            Self::Forward => phase,
            Self::Inverse => -phase,
        };
        Complex::new(phase.cos(), phase.sin())
    }
}

/// The conjugate as the reference takes it, which keeps a zero imaginary part positive.
pub(super) fn mirrored(bin: Bin) -> Bin {
    Complex::new(bin.re, 0.0 - bin.im)
}

const fn digits_reversed(index: usize) -> usize {
    (index & 3) << 6 | (index >> 2 & 3) << 4 | (index >> 4 & 3) << 2 | index >> 6
}

pub(super) struct RealFft {
    direction: Direction,
    twiddles: [Bin; BINS],
    half_twiddles: [Bin; HALF],
}

impl RealFft {
    pub(super) fn new(direction: Direction) -> Self {
        Self {
            direction,
            twiddles: std::array::from_fn(|i| direction.turn(-2.0 * PI * i as f32 / BINS as f32)),
            half_twiddles: std::array::from_fn(|i| {
                direction.turn(-PI * ((i as f32 + 1.0) / BINS as f32 + 0.5))
            }),
        }
    }

    /// The spectrum of `signal` padded with zeros to [`SIZE`] samples.
    pub(super) fn forward(&self, signal: &[f32], spectrum: &mut Spectrum) {
        let mut packed = [ZERO; BINS];
        for (bin, pair) in packed.iter_mut().zip(signal.chunks(2)) {
            *bin = Complex::new(pair[0], pair.get(1).copied().unwrap_or_default());
        }
        let mut half = [ZERO; BINS];
        self.transform(&packed, &mut half);
        spectrum[0] = Complex::new(half[0].re + half[0].im, 0.0);
        spectrum[BINS] = Complex::new(half[0].re - half[0].im, 0.0);
        for k in 1..=HALF {
            let even = half[k] + mirrored(half[BINS - k]);
            let odd = (half[k] - mirrored(half[BINS - k])) * self.half_twiddles[k - 1];
            spectrum[k] = (even + odd) * 0.5;
            spectrum[BINS - k] = Complex::new(even.re - odd.re, odd.im - even.im) * 0.5;
        }
    }

    pub(super) fn inverse(&self, spectrum: &Spectrum, signal: &mut [f32; SIZE]) {
        let mut packed = [ZERO; BINS];
        packed[0] = Complex::new(
            spectrum[0].re + spectrum[BINS].re,
            spectrum[0].re - spectrum[BINS].re,
        );
        for k in 1..=HALF {
            let even = spectrum[k] + mirrored(spectrum[BINS - k]);
            let odd = (spectrum[k] - mirrored(spectrum[BINS - k])) * self.half_twiddles[k - 1];
            packed[k] = even + odd;
            packed[BINS - k] = (even - odd).conj();
        }
        let mut half = [ZERO; BINS];
        self.transform(&packed, &mut half);
        for (pair, bin) in signal.as_chunks_mut::<2>().0.iter_mut().zip(&half) {
            *pair = [bin.re, bin.im];
        }
    }

    fn transform(&self, input: &[Bin; BINS], output: &mut [Bin; BINS]) {
        for (index, bin) in output.iter_mut().enumerate() {
            *bin = input[digits_reversed(index)];
        }
        let mut quarter = 1;
        while quarter < BINS {
            for block in output.chunks_exact_mut(RADIX * quarter) {
                self.butterflies(block, quarter);
            }
            quarter *= RADIX;
        }
    }

    fn butterflies(&self, block: &mut [Bin], quarter: usize) {
        let stride = BINS / block.len();
        let (first, rest) = block.split_at_mut(quarter);
        let (second, rest) = rest.split_at_mut(quarter);
        let (third, fourth) = rest.split_at_mut(quarter);
        for k in 0..quarter {
            let a = second[k] * self.twiddles[k * stride];
            let b = third[k] * self.twiddles[2 * k * stride];
            let c = fourth[k] * self.twiddles[3 * k * stride];
            let odd = first[k] - b;
            first[k] += b;
            let sum = a + c;
            let difference = a - c;
            third[k] = first[k] - sum;
            first[k] += sum;
            let up = Complex::new(odd.re + difference.im, odd.im - difference.re);
            let down = Complex::new(odd.re - difference.im, odd.im + difference.re);
            (second[k], fourth[k]) = match self.direction {
                Direction::Forward => (up, down),
                Direction::Inverse => (down, up),
            };
        }
    }
}
