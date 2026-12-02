//! Channel estimation from the pilots of each symbol: least squares at every pilot, held per
//! carrier across the scattered pilot cycle and turned by the phase line the newest pilots
//! measure, then Wiener interpolated across frequency on the scattered pilot grid.

use num_complex::Complex32;
use sdrmm_dsp::math::fft::Transform;
use sdrmm_modem::{
    atsc3::frame::{LayoutError, SymbolLayout},
    ofdm::{
        LineFit, PilotFit,
        wiener::{Design, FrequencyFilter, MAX_SPACING, TAPS, measure_span},
    },
};

/// The largest FFT, so one set of buffers serves every symbol.
pub const MAX_FFT: usize = 32_768;
const PROFILE: usize = 16_384;
const SPAN_MARGIN: f32 = 4.0;
const ALIAS_SHARE: f32 = 0.9;
const DEGENERATE_SPREAD: f64 = 1e-6;
/// Weight of each new symbol's noise measurement in the running noise estimate, once it has
/// averaged its first symbols evenly.
const NOISE_GAIN: f32 = 0.2;
/// Lowest noise to signal ratio believed, so a clean signal still gets finite soft bits.
const NOISE_FLOOR: f32 = 1e-5;

/// What one symbol needs from the estimator: the scattered pilot spacing to interpolate on,
/// and how many symbols a pilot stays valid, `D_Y` for data and 1 for the Preamble.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grid {
    pub spacing: usize,
    pub history: u32,
    pub guard: usize,
}

/// What the pilots measured on the last symbol.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Measured {
    /// Phase the carriers turned since the pilots last seen, at DC, in radians.
    pub common: f64,
    /// Extra phase per carrier, in radians: a timing slip.
    pub slope: f64,
    /// Noise against the mean pilot power.
    pub noise: f32,
}

pub struct Equalizer {
    fft: usize,
    held: Vec<Complex32>,
    ages: Vec<u32>,
    epoch: u32,
    estimate: Vec<Complex32>,
    filter: FrequencyFilter,
    profile: Vec<Complex32>,
    inverse: Transform<f32>,
    noise: f32,
    /// Symbols the noise estimate has averaged since the receiver last lost the signal.
    noise_symbols: u32,
    power: f32,
}

impl Default for Equalizer {
    fn default() -> Self {
        Self::new()
    }
}

impl Equalizer {
    #[must_use]
    pub fn new() -> Self {
        Self {
            fft: 0,
            held: vec![Complex32::ZERO; MAX_FFT],
            ages: vec![0; MAX_FFT],
            epoch: 1,
            estimate: vec![Complex32::ZERO; MAX_FFT],
            filter: FrequencyFilter::new(),
            profile: vec![Complex32::ZERO; PROFILE],
            inverse: Transform::inverse(PROFILE),
            noise: 0.01,
            noise_symbols: 0,
            power: 1.0,
        }
    }

    /// Forgets every pilot and the noise, as after the signal is lost.
    pub fn forget(&mut self) {
        self.reset();
        self.noise_symbols = 0;
    }

    /// Forgets every pilot, as after a lost frame or a change of FFT size.
    pub fn reset(&mut self) {
        self.ages.fill(0);
        self.epoch = 1;
        self.fft = 0;
    }

    /// Noise over signal power at the pilots, smoothed over symbols.
    #[must_use]
    pub const fn noise(&self) -> f32 {
        self.noise
    }

    /// Equalizes one symbol: `cells` gets its data cells in carrier order, `csi` each cell's
    /// precision `|h|^2 / N0`.
    pub fn equalize(
        &mut self,
        spectrum: &[Complex32],
        layout: &SymbolLayout,
        grid: Grid,
        cells: &mut [Complex32],
        csi: &mut [f32],
    ) -> Result<Measured, LayoutError> {
        let fft = spectrum.len();
        if fft != self.fft {
            self.reset();
            self.fft = fft;
        }
        self.epoch += 1;
        let fit = self.track(spectrum, layout, grid.history);
        for pilot in layout.pilots() {
            let bin = layout.carriers().bin(pilot.carrier as usize);
            self.held[bin] = spectrum[bin] / pilot.value;
            self.ages[bin] = self.epoch;
        }
        let smoothed = self.smooth(layout, grid);
        if !smoothed {
            self.interpolate(layout, grid.history);
        }
        let share = if smoothed {
            self.filter
                .residual_share()
                .map(|share| (grid.spacing, share))
        } else {
            None
        };
        self.measure_noise(spectrum, layout, share);
        self.apply(spectrum, layout, cells, csi)?;
        Ok(Measured {
            common: fit.common_rad,
            slope: fit.slope_rad_per_bin,
            noise: self.noise,
        })
    }

    /// Fits the phase line from the held pilots to this symbol's and turns every held pilot
    /// onto it, so a frequency or timing drift does not age them into noise.
    fn track(&mut self, spectrum: &[Complex32], layout: &SymbolLayout, history: u32) -> PilotFit {
        let mut common = Complex32::ZERO;
        let mut pairs = 0usize;
        self.pairs(spectrum, layout, history, |_, turn| {
            common += turn;
            pairs += 1;
        });
        if pairs == 0 || common.norm_sqr() <= 1e-30 {
            return PilotFit::default();
        }
        let rough = f64::from(common.arg());
        let mut line = LineFit::default();
        self.pairs(spectrum, layout, history, |offset, turn| {
            let residual = turn * Complex32::from_polar(1.0, -rough as f32);
            line.push(
                offset,
                rough + f64::from(residual.arg()),
                f64::from(residual.norm()),
            );
        });
        let (common_rad, slope_rad_per_bin) = line.line(DEGENERATE_SPREAD);
        let fit = PilotFit {
            common_rad,
            slope_rad_per_bin,
        };
        self.turn(fit);
        fit
    }

    fn pairs(
        &self,
        spectrum: &[Complex32],
        layout: &SymbolLayout,
        history: u32,
        mut visit: impl FnMut(f64, Complex32),
    ) {
        for pilot in layout.pilots() {
            let bin = layout.carriers().bin(pilot.carrier as usize);
            let age = self.ages[bin];
            if age != 0 && self.epoch - age <= history {
                let now = spectrum[bin] / pilot.value;
                visit(signed(bin, self.fft) as f64, now * self.held[bin].conj());
            }
        }
    }

    fn turn(&mut self, fit: PilotFit) {
        let fft = self.fft;
        for (bin, value) in self.held[..fft].iter_mut().enumerate() {
            let phase = fit.common_rad + fit.slope_rad_per_bin * signed(bin, fft) as f64;
            *value *= Complex32::from_polar(1.0, phase as f32);
        }
    }

    fn fresh(&self, bin: usize, history: u32) -> bool {
        let age = self.ages[bin];
        age != 0 && self.epoch - age < history.max(1)
    }

    /// Wiener interpolation across the pilot grid once every grid carrier holds a pilot.
    fn smooth(&mut self, layout: &SymbolLayout, grid: Grid) -> bool {
        let carriers = layout.carriers();
        let count = carriers.count();
        let spacing = grid.spacing;
        if spacing == 0 || spacing > MAX_SPACING || count < spacing * TAPS {
            return false;
        }
        let anchors = (count - 1) / spacing + 1;
        if !(0..anchors).all(|m| self.fresh(carriers.bin(m * spacing), grid.history)) {
            return false;
        }
        let held = &self.held;
        let anchor = |m: usize| held[carriers.bin(m * spacing)];
        let period = self.fft as f32 / spacing as f32;
        let (first, last) = measure_span(
            &mut self.profile,
            &mut self.inverse,
            anchor,
            anchors,
            period,
            grid.guard,
        )
        .unwrap_or((0.0, grid.guard as f32));
        self.filter.prepare(Design {
            spacing,
            fft: self.fft,
            first: first - SPAN_MARGIN,
            width: (last - first + 2.0 * SPAN_MARGIN).min(ALIAS_SHARE * period),
            noise: self.noise,
        });
        self.filter
            .apply(anchor, 0, anchors, &mut self.estimate[..count]);
        true
    }

    /// Straight lines between the pilots held, for a grid not yet filled.
    fn interpolate(&mut self, layout: &SymbolLayout, history: u32) {
        let carriers = layout.carriers();
        let count = carriers.count();
        let mut left: Option<(usize, Complex32)> = None;
        for k in 0..count {
            let bin = carriers.bin(k);
            if !self.fresh(bin, history) {
                continue;
            }
            let value = self.held[bin];
            match left {
                Some((start, previous)) => {
                    let span = (k - start) as f32;
                    for (offset, slot) in self.estimate[start..k].iter_mut().enumerate() {
                        *slot = previous + (value - previous) * (offset as f32 / span);
                    }
                }
                None => self.estimate[..k].fill(value),
            }
            self.estimate[k] = value;
            left = Some((k, value));
        }
        match left {
            Some((last, value)) => self.estimate[last..count].fill(value),
            None => self.estimate[..count].fill(Complex32::ZERO),
        }
    }

    /// Noise from how far this symbol's pilots sit from the channel estimate. On a Wiener
    /// smoothed grid only the grid's pilots count, their residual scaled up by the share of
    /// noise the filter leaves in it (`(spacing, share)`), so the estimate is unbiased however
    /// much of the noise the filter follows.
    fn measure_noise(
        &mut self,
        spectrum: &[Complex32],
        layout: &SymbolLayout,
        grid: Option<(usize, f32)>,
    ) {
        let carriers = layout.carriers();
        let (mut error, mut power, mut count) = (0.0f32, 0.0f32, 0usize);
        for pilot in layout.pilots() {
            let k = pilot.carrier as usize;
            if grid.is_some_and(|(spacing, _)| !k.is_multiple_of(spacing)) {
                continue;
            }
            let expected = self.estimate[k] * pilot.value;
            error += (spectrum[carriers.bin(k)] - expected).norm_sqr();
            power += expected.norm_sqr();
            count += 1;
        }
        if count == 0 || power <= 0.0 {
            return;
        }
        self.power = power / count as f32;
        let share = grid.map_or(1.0, |(_, share)| share);
        let measured = (error / (power * share)).max(NOISE_FLOOR);
        self.noise_symbols = self.noise_symbols.saturating_add(1);
        let gain = (1.0 / self.noise_symbols as f32).max(NOISE_GAIN);
        self.noise += gain * (measured - self.noise);
    }

    fn apply(
        &self,
        spectrum: &[Complex32],
        layout: &SymbolLayout,
        cells: &mut [Complex32],
        csi: &mut [f32],
    ) -> Result<(), LayoutError> {
        let data = layout.data_carriers();
        if cells.len() != data.len() || csi.len() != data.len() {
            return Err(LayoutError::Length {
                expected: data.len(),
                got: cells.len().min(csi.len()),
            });
        }
        let carriers = layout.carriers();
        let noise = (self.noise * self.power).max(f32::MIN_POSITIVE);
        for ((cell, weight), &k) in cells.iter_mut().zip(csi.iter_mut()).zip(data) {
            let h = self.estimate[k as usize];
            let gain = h.norm_sqr();
            if gain > 0.0 && gain.is_finite() {
                *cell = spectrum[carriers.bin(k as usize)] * h.conj() / gain;
                *weight = gain / noise;
            } else {
                *cell = Complex32::ZERO;
                *weight = 0.0;
            }
        }
        Ok(())
    }
}

/// A bin's carrier offset from DC.
fn signed(bin: usize, fft: usize) -> isize {
    if bin < fft / 2 {
        bin as isize
    } else {
        bin as isize - fft as isize
    }
}
