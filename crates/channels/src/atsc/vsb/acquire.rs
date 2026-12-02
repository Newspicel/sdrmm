//! Acquisition from a block of raw samples: the pilot's frequency from a spectrum, and the
//! segment sync's place and drift from correlations summed over a few segments at a time.

use num_complex::Complex;
use sdrmm_dsp::math::fft::Transform;
use sdrmm_modem::atsc::{SEGMENT, SEGMENT_SYNC};

pub const FFT: usize = 8192;
/// Segments searched for the segment sync, in [`WINDOWS`] windows.
pub const SEGMENTS: usize = 48;
const WINDOWS: usize = 4;
/// Samples acquisition needs.
pub const SPAN: usize = (SEGMENTS + 1) * SEGMENT;
/// How far from nominal the pilot is looked for, as a fraction of the sample rate.
const PILOT_REACH: f64 = 60e3 / 10.762_237_762e6;
/// The sync peak must stand this far above the mean of all places. Data alone leaves each
/// place a sum of 96 squares, whose largest of 832 comes near 1.5 times the mean.
const PEAK_RATIO: f32 = 1.8;
/// The most sync drift believed, samples a segment: about 300 ppm.
const DRIFT_REACH: f32 = 0.25;

/// What acquisition found.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Found {
    /// Radians a symbol the pilot sits from a quarter of the sample rate below the centre.
    pub frequency: f32,
    /// Where the first whole segment's sync starts, in samples.
    pub sync: f64,
    /// Input samples per symbol.
    pub rate: f64,
    /// The gain that brings the mean power to `power`.
    pub gain: f32,
}

#[derive(Clone)]
pub struct Acquirer {
    transform: Transform,
    spectrum: Vec<Complex<f32>>,
    power: Vec<f32>,
    windows: Vec<[f32; SEGMENT]>,
    window: Vec<Complex<f32>>,
}

impl Default for Acquirer {
    fn default() -> Self {
        Self::new()
    }
}

impl Acquirer {
    #[must_use]
    pub fn new() -> Self {
        Self {
            transform: Transform::forward(FFT),
            spectrum: vec![Complex::new(0.0, 0.0); FFT],
            power: vec![0.0; FFT],
            windows: vec![[0.0; SEGMENT]; WINDOWS],
            window: (0..FFT)
                .map(|n| {
                    let phase = std::f32::consts::TAU * n as f32 / FFT as f32;
                    Complex::new(0.5 - 0.5 * phase.cos(), 0.0)
                })
                .collect(),
        }
    }

    /// Looks for the pilot and the segment sync in `input`, which holds at least [`SPAN`]
    /// samples; mean power `power` is what the gain aims for.
    pub fn acquire(&mut self, input: &[Complex<f32>], power: f32) -> Option<Found> {
        let input = input.get(..SPAN)?;
        let mean = input.iter().map(Complex::norm_sqr).sum::<f32>() / SPAN as f32;
        if mean <= 0.0 || !mean.is_finite() {
            return None;
        }
        let frequency = self.pilot(input)?;
        let (sync, rate) = self.segment_sync(input)?;
        Some(Found {
            frequency,
            sync,
            rate,
            gain: (power / mean).sqrt(),
        })
    }

    fn pilot(&mut self, input: &[Complex<f32>]) -> Option<f32> {
        self.power.fill(0.0);
        for block in input.as_chunks::<FFT>().0 {
            for ((slot, &x), w) in self.spectrum.iter_mut().zip(block).zip(&self.window) {
                *slot = x * w.re;
            }
            self.transform.process(&mut self.spectrum);
            for (power, bin) in self.power.iter_mut().zip(&self.spectrum) {
                *power += bin.norm_sqr();
            }
        }
        let nominal = 3 * FFT / 4;
        let reach = (PILOT_REACH * FFT as f64).ceil() as usize;
        let peak = (nominal - reach..=nominal + reach)
            .max_by(|&a, &b| self.power[a].total_cmp(&self.power[b]))?;
        let neighbours = (self.power[peak - 1], self.power[peak], self.power[peak + 1]);
        let offset = peak as f32 - nominal as f32 + vertex(neighbours);
        Some(std::f32::consts::TAU * offset / FFT as f32)
    }

    /// The sync place in the first window and the samples per symbol its drift across the
    /// windows implies.
    fn segment_sync(&mut self, input: &[Complex<f32>]) -> Option<(f64, f64)> {
        let per_window = SEGMENTS / WINDOWS;
        for (index, window) in self.windows.iter_mut().enumerate() {
            window.fill(0.0);
            for segment in 0..per_window {
                let start = (index * per_window + segment) * SEGMENT;
                accumulate(&input[start..start + SEGMENT + 4], window);
            }
        }
        let mut total = [0.0f32; SEGMENT];
        for window in &self.windows {
            for (sum, &value) in total.iter_mut().zip(window) {
                *sum += value;
            }
        }
        let peak = (0..SEGMENT).max_by(|&a, &b| total[a].total_cmp(&total[b]))?;
        let mean = total.iter().sum::<f32>() / SEGMENT as f32;
        if total[peak] < PEAK_RATIO * mean {
            return None;
        }
        let places: [f32; WINDOWS] = std::array::from_fn(|i| refined(&self.windows[i], peak));
        let drift = slope(&places) / per_window as f32;
        if drift.abs() > DRIFT_REACH {
            return None;
        }
        let first = places[0] - drift * (per_window as f32 - 1.0) / 2.0;
        let sync = f64::from(first.rem_euclid(SEGMENT as f32));
        Some((sync, 1.0 + f64::from(drift) / SEGMENT as f64))
    }
}

/// Adds, for each place in a segment, the power of the segment sync correlation there.
fn accumulate(segment: &[Complex<f32>], sums: &mut [f32; SEGMENT]) {
    let turns = [
        Complex::new(1.0, 0.0),
        Complex::new(0.0, 1.0),
        Complex::new(-1.0, 0.0),
        Complex::new(0.0, -1.0),
    ];
    for (place, sum) in sums.iter_mut().enumerate() {
        let mut correlation = Complex::new(0.0, 0.0);
        for (k, &level) in SEGMENT_SYNC.iter().enumerate() {
            correlation += segment[place + k] * turns[(place + k) % 4] * level;
        }
        *sum += correlation.norm_sqr();
    }
}

/// The peak of `window` near `around`, to a fraction of a sample, unwrapped near it.
fn refined(window: &[f32; SEGMENT], around: usize) -> f32 {
    let at =
        |offset: isize| window[(around as isize + offset).rem_euclid(SEGMENT as isize) as usize];
    let best = (-4isize..=4)
        .max_by(|&a, &b| at(a).total_cmp(&at(b)))
        .unwrap_or(0);
    around as f32 + best as f32 + vertex((at(best - 1), at(best), at(best + 1)))
}

/// The offset of a parabola's vertex through three equally spaced values.
fn vertex((left, centre, right): (f32, f32, f32)) -> f32 {
    let curve = left - 2.0 * centre + right;
    if curve.abs() < f32::EPSILON {
        0.0
    } else {
        (0.5 * (left - right) / curve).clamp(-0.5, 0.5)
    }
}

/// The least squares slope of evenly spaced `values`.
fn slope(values: &[f32]) -> f32 {
    let n = values.len() as f32;
    let mean_x = (n - 1.0) / 2.0;
    let mean_y = values.iter().sum::<f32>() / n;
    let (mut num, mut den) = (0.0, 0.0);
    for (x, &y) in values.iter().enumerate() {
        let dx = x as f32 - mean_x;
        num += dx * (y - mean_y);
        den += dx * dx;
    }
    num / den
}
