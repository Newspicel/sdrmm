use std::{ops::Range, sync::Arc};

use sdrmm_dsp::measure::radiometer::{self, Reduction, rebin};
use sdrmm_orbit::{Observer, radio_frequency_hz, radio_velocity_km_s};
use sdrmm_wire::{
    MAX_SPECTRUM_POINTS, SkyPointing, SkyReading, SkySpectrum, SkyUnit, SpectrometerParams,
};

const MIN_BINS: usize = 16;
const TOO_NARROW: &str = "Window covers the band";

/// The bins of a lane's spectrum that a spectrometer integrates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Band {
    pub(super) first: usize,
    pub(super) bins: usize,
    /// Centre of the first bin.
    pub(super) first_hz: f64,
    pub(super) step_hz: f64,
}

impl Band {
    /// The part of a spectrum of `count` bins across `span_hz` that the settings ask for,
    /// or None when too little of it lies in the lane.
    pub(super) fn of(
        center_hz: f64,
        span_hz: f64,
        count: usize,
        settings: &SpectrometerParams,
    ) -> Option<Self> {
        if count == 0 || !center_hz.is_finite() || !span_hz.is_finite() || span_hz <= 0.0 {
            return None;
        }
        let step_hz = span_hz / count as f64;
        let low_hz = center_hz - span_hz / 2.0;
        let wanted_hz = settings.bandwidth_hz.map_or(span_hz, |width| width as f64);
        let from_hz = center_hz + settings.offset_hz as f64 - wanted_hz / 2.0;
        let first = ((from_hz - low_hz) / step_hz).round().max(0.0) as usize;
        let end = (((from_hz + wanted_hz - low_hz) / step_hz).round().max(0.0) as usize).min(count);
        (end >= first + MIN_BINS).then(|| Self {
            first,
            bins: end - first,
            first_hz: low_hz + (first as f64 + 0.5) * step_hz,
            step_hz,
        })
    }

    pub(super) const fn range(&self) -> Range<usize> {
        self.first..self.first + self.bins
    }

    pub(super) fn width_hz(&self) -> f64 {
        self.bins as f64 * self.step_hz
    }

    pub(super) fn centre_hz(&self) -> f64 {
        self.first_hz + (self.bins as f64 - 1.0) / 2.0 * self.step_hz
    }

    fn hz(&self, bin: f64) -> f64 {
        self.first_hz + bin * self.step_hz
    }
}

/// Where and from where an integration looked.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Look {
    pub(super) pointing: SkyPointing,
    /// What to add to a velocity seen at the antenna to refer it to the local standard of rest.
    pub(super) lsr_km_s: f64,
    pub(super) site: Observer,
}

/// A load spectrum kept to calibrate against: mean power per bin of its band.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Load {
    pub(super) band: Band,
    pub(super) mean: Arc<[f64]>,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Loads<'a> {
    pub(super) reference: Option<&'a Load>,
    pub(super) hot: Option<&'a Load>,
}

impl Loads<'_> {
    /// The loads taken on `band`: one from another band says nothing about this one.
    pub(super) fn on(self, band: &Band) -> Self {
        let fits = |load: &&Load| load.band == *band;
        Self {
            reference: self.reference.filter(fits),
            hot: self.hot.filter(fits),
        }
    }
}

/// One integration as it was taken: mean power per bin, before any calibration.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Capture {
    pub(super) band: Band,
    pub(super) mean: Arc<[f64]>,
    pub(super) seconds: f64,
    pub(super) started: jiff::Timestamp,
    pub(super) look: Option<Look>,
}

/// A capture reduced with the settings and loads of the moment.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Measured {
    pub(super) spectrum: SkySpectrum,
    pub(super) reading: SkyReading,
    pub(super) waiting: Option<&'static str>,
}

struct Axis {
    first_km_s: f64,
    step_km_s: f64,
    line: Range<usize>,
}

fn axis(band: &Band, settings: &SpectrometerParams, lsr_km_s: f64) -> Axis {
    let velocity = |bin: f64| radio_velocity_km_s(settings.rest_hz, band.hz(bin)) + lsr_km_s;
    let bin_at = |km_s: f64| {
        (radio_frequency_hz(settings.rest_hz, km_s - lsr_km_s) - band.first_hz) / band.step_hz
    };
    let last = band.bins as f64;
    let from = bin_at(settings.window_km_s).ceil().clamp(0.0, last) as usize;
    let to = (bin_at(-settings.window_km_s).floor() + 1.0).clamp(from as f64, last) as usize;
    Axis {
        first_km_s: velocity(0.0),
        step_km_s: velocity(1.0) - velocity(0.0),
        line: from..to,
    }
}

fn mean_of(values: impl Iterator<Item = f64>) -> Option<f64> {
    let (sum, count) = values
        .filter(|value| value.is_finite())
        .fold((0.0, 0_u32), |(sum, count), value| (sum + value, count + 1));
    (count > 0).then(|| sum / f64::from(count))
}

/// How far the band stands over the reference off the line, as a fraction of the reference.
fn continuum(on: &[f64], reference: &[f64], line: &Range<usize>) -> Option<f64> {
    let ratios = on
        .iter()
        .zip(reference)
        .enumerate()
        .filter(|(bin, _)| !line.contains(bin))
        .map(|(_, (on, reference))| on / reference);
    mean_of(ratios).map(|ratio| ratio - 1.0)
}

fn power_dbfs(mean: &[f64]) -> f32 {
    mean_of(mean.iter().copied()).map_or(f32::NEG_INFINITY, |power| (10.0 * power.log10()) as f32)
}

impl Capture {
    pub(super) fn measure(&self, settings: &SpectrometerParams, loads: Loads<'_>) -> Measured {
        let loads = loads.on(&self.band);
        let lsr_km_s = self.look.map(|look| look.lsr_km_s);
        let axis = axis(&self.band, settings, lsr_km_s.unwrap_or(0.0));
        let reference = loads.reference.map(|load| &*load.mean);
        let system_k = settings.system_k.or_else(|| {
            radiometer::system_temperature_k(
                &loads.hot?.mean,
                reference?,
                settings.hot_k,
                settings.cold_k,
            )
        });
        let unit = system_k.map_or(SkyUnit::Ratio, |_| SkyUnit::Kelvin);
        let scale = system_k.unwrap_or(1.0);
        let reduction = Reduction {
            reference,
            line: axis.line.clone(),
            order: usize::from(settings.baseline_order),
        };
        let flat: Option<Vec<f64>> = radiometer::reduce(&self.mean, &reduction)
            .map(|excess| excess.into_iter().map(|bin| bin * scale).collect());
        let line = flat
            .as_deref()
            .filter(|_| !axis.line.is_empty())
            .and_then(|flat| radiometer::line(flat, &axis.line));
        let reading = SkyReading {
            frequency_hz: self.band.centre_hz(),
            bandwidth_hz: self.band.width_hz(),
            rest_hz: settings.rest_hz,
            integration_s: self.seconds,
            unit,
            power_dbfs: power_dbfs(&self.mean),
            continuum: reference
                .and_then(|reference| continuum(&self.mean, reference, &axis.line))
                .map(|level| level * scale),
            peak: line.map(|line| line.peak),
            velocity_km_s: line.map(|line| axis.first_km_s + line.peak_bin as f64 * axis.step_km_s),
            integral: line.map(|line| line.sum * axis.step_km_s.abs()),
            noise: line.map(|line| line.noise),
            system_k,
            lsr: lsr_km_s.is_some(),
            pointing: self.look.map(|look| look.pointing),
        };
        Measured {
            waiting: flat.is_none().then_some(TOO_NARROW),
            spectrum: SkySpectrum {
                first_hz: self.band.first_hz,
                step_hz: self.band.step_hz,
                values: flat.map_or_else(Vec::new, |flat| {
                    flat.iter().map(|&bin| shown(bin)).collect()
                }),
                unit,
                first_km_s: axis.first_km_s,
                step_km_s: axis.step_km_s,
                lsr: lsr_km_s.is_some(),
                line_from: axis.line.start as u32,
                line_to: axis.line.end as u32,
            },
            reading,
        }
    }
}

fn shown(bin: f64) -> Option<f32> {
    bin.is_finite().then_some(bin as f32)
}

/// The spectrum thinned to what a face can draw, each point the mean of the bins it stands for.
pub(super) fn preview(full: &SkySpectrum) -> SkySpectrum {
    let factor = full.values.len().div_ceil(MAX_SPECTRUM_POINTS).max(1);
    if factor == 1 {
        return full.clone();
    }
    let bins: Vec<f64> = full
        .values
        .iter()
        .map(|bin| bin.map_or(f64::NAN, f64::from))
        .collect();
    let shift = (factor as f64 - 1.0) / 2.0;
    SkySpectrum {
        first_hz: full.first_hz + shift * full.step_hz,
        step_hz: full.step_hz * factor as f64,
        values: rebin(&bins, factor).into_iter().map(shown).collect(),
        unit: full.unit,
        first_km_s: full.first_km_s + shift * full.step_km_s,
        step_km_s: full.step_km_s * factor as f64,
        lsr: full.lsr,
        line_from: full.line_from / factor as u32,
        line_to: full.line_to.div_ceil(factor as u32),
    }
}

#[cfg(test)]
mod tests;
