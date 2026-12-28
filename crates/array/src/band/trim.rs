use std::f64::consts::TAU;

use num_complex::Complex;
use sdrmm_decoder::ChannelError;
use sdrmm_dsp::math::{
    complex::{dot, narrow, widen},
    linalg::{cholesky_c64, cholesky_solve_c64},
};

use crate::{CorrectionView, MAX_LANES};

/// Follows a correction 64 input samples long to about 100 dB, the stopband of the DDC, once the
/// band is an eighth of the array rate.
pub(super) const TAPS: usize = 49;
const POINTS: usize = 64;
/// The edge of what a DDC keeps, as a share of its output rate.
const PASSBAND: f64 = 0.4;
/// Holds the taps down where the DDC lets nothing through and the response wraps around.
const WRAP_WEIGHT: f64 = 1e-6;
const ZERO: Complex<f32> = Complex::new(0.0, 0.0);

/// Applies an array correction after a DDC: a short filter per lane at the output rate, the least
/// squares fit to the correction across the band.
pub(super) struct BandTrim {
    fit: Vec<[Complex<f64>; POINTS]>,
    targets: [Complex<f64>; POINTS],
    taps: [[Complex<f32>; TAPS]; MAX_LANES],
    lines: Vec<Vec<Complex<f32>>>,
}

impl BandTrim {
    pub(super) fn new(lanes: usize, max_output: usize) -> Result<Self, ChannelError> {
        let mut trim = Self {
            fit: fit().ok_or(ChannelError::Refused("Bandwidth out of range"))?,
            targets: [Complex::default(); POINTS],
            taps: [[ZERO; TAPS]; MAX_LANES],
            lines: (0..lanes)
                .map(|_| Vec::with_capacity(TAPS - 1 + max_output))
                .collect(),
        };
        trim.reset();
        Ok(trim)
    }

    pub(super) fn reset(&mut self) {
        for line in &mut self.lines {
            line.clear();
            line.resize(TAPS - 1, ZERO);
        }
    }

    pub(super) fn design(
        &mut self,
        correction: &CorrectionView<'_>,
        picks: &[usize],
        band: (f64, f64),
        input_rate: f64,
    ) {
        let (offset_hz, output_rate) = band;
        let nyquist = input_rate / 2.0;
        for (taps, &pick) in self.taps.iter_mut().zip(picks) {
            let at = |frequency: f64| {
                let hz = (offset_hz + frequency * output_rate).clamp(-nyquist, nyquist);
                widen(correction.response(pick, hz))
            };
            for (point, target) in self.targets.iter_mut().enumerate() {
                let frequency = frequency(point);
                let wrapped = wrapped(frequency);
                *target = at(frequency) * (1.0 - wrapped) + at(frequency - 1.0) * wrapped;
            }
            for (tap, row) in taps.iter_mut().rev().zip(&self.fit) {
                *tap = narrow(row.iter().zip(&self.targets).map(|(a, b)| a * b).sum());
            }
        }
    }

    pub(super) fn apply(&mut self, lane: usize, samples: &mut [Complex<f32>]) {
        let line = &mut self.lines[lane];
        line.extend_from_slice(samples);
        for (sample, window) in samples.iter_mut().zip(line.windows(TAPS)) {
            *sample = dot(window, &self.taps[lane]);
        }
        line.drain(..samples.len());
    }
}

/// The matrix from the response at `POINTS` frequencies to the taps, row by row.
fn fit() -> Option<Vec<[Complex<f64>; POINTS]>> {
    let mut normal = vec![Complex::default(); TAPS * TAPS];
    for (at, cell) in normal.iter_mut().enumerate() {
        let lag = (at / TAPS) as f64 - (at % TAPS) as f64;
        *cell = (0..POINTS)
            .map(|point| weight(point) * turn(lag, point))
            .sum();
    }
    let mut factor = vec![Complex::default(); TAPS * TAPS];
    cholesky_c64(&normal, TAPS, 0.0, &mut factor).ok()?;
    let mut fit = vec![[Complex::default(); POINTS]; TAPS];
    let mut column = [Complex::default(); TAPS];
    for point in 0..POINTS {
        for (tap, value) in column.iter_mut().enumerate() {
            *value = weight(point) * turn(tap as f64 - (TAPS / 2) as f64, point);
        }
        cholesky_solve_c64(&factor, TAPS, &mut column);
        for (row, value) in fit.iter_mut().zip(&column) {
            row[point] = *value;
        }
    }
    Some(fit)
}

fn turn(tap: f64, point: usize) -> Complex<f64> {
    Complex::from_polar(1.0, TAU * tap * frequency(point))
}

/// Cycles per output sample, from 0 to 1.
fn frequency(point: usize) -> f64 {
    (point as f64 + 0.5) / POINTS as f64
}

fn weight(point: usize) -> f64 {
    if (PASSBAND..=1.0 - PASSBAND).contains(&frequency(point)) {
        WRAP_WEIGHT
    } else {
        1.0
    }
}

/// A smooth step from 0 to 1 across the frequencies outside the passband.
fn wrapped(frequency: f64) -> f64 {
    let x = (frequency - PASSBAND) / (1.0 - 2.0 * PASSBAND);
    let rise = |x: f64| if x > 0.0 { (-1.0 / x).exp() } else { 0.0 };
    rise(x) / (rise(x) + rise(1.0 - x))
}
