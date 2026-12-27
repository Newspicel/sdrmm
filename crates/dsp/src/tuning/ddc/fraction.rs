use num_complex::Complex;

use super::{PASSBAND_FRAC, STOPBAND_DB, is_unity};
use crate::{
    FracResampler,
    filter::resamp::{Prototype, taps_per_phase, upsampling_taps},
};

/// From this ratio on an upsampled band is narrow enough for the plain resampler.
const WIDE_BAND_RATIO: f64 = 2.0;
/// The widest flat passband each side of the centre when the rate rises by less than that, as a
/// share of the input rate: a signal may fill nearly all of it, as DVB-T does at 8 MS/s.
const WIDEST_EDGE: f64 = 0.478;

/// The rate change left after the integer stages.
#[derive(Clone, Debug)]
pub(super) enum Fraction {
    None,
    Resample(Box<FracResampler>),
}

impl Fraction {
    pub(super) fn for_ratio(ratio: f64, keep: Option<f64>) -> Self {
        if is_unity(ratio) {
            return Self::None;
        }
        Self::Resample(Box::new(match upsampling_edge(ratio, keep) {
            Some(edge) => FracResampler::upsampling(ratio, edge, STOPBAND_DB),
            None => FracResampler::rejecting(ratio, keep, STOPBAND_DB),
        }))
    }

    pub(super) fn reset(&mut self) {
        match self {
            Self::None => {}
            Self::Resample(r) => r.reset(),
        }
    }

    pub(super) fn process(&mut self, input: &[Complex<f32>], out: &mut Vec<Complex<f32>>) {
        match self {
            Self::None => {
                out.clear();
                out.extend_from_slice(input);
            }
            Self::Resample(r) => r.process(input, out),
        }
    }
}

/// The samples, at its input rate, the fractional stage for `ratio` takes to settle.
pub(super) fn fraction_span(ratio: f64, keep: Option<f64>) -> f64 {
    if is_unity(ratio) {
        return 0.0;
    }
    let prototype = Prototype::Kaiser(STOPBAND_DB);
    let taps = match upsampling_edge(ratio, keep) {
        Some(edge) => upsampling_taps(edge, prototype),
        None => taps_per_phase(ratio, prototype),
    };
    taps as f64
}

/// The passband edge, as a share of the input rate, of a rise below [`WIDE_BAND_RATIO`]: half the
/// share `keep` of the output, as far as the input holds it.
fn upsampling_edge(ratio: f64, keep: Option<f64>) -> Option<f64> {
    (1.0..WIDE_BAND_RATIO)
        .contains(&ratio)
        .then(|| (0.5 * ratio * keep.unwrap_or(1.0)).clamp(PASSBAND_FRAC, WIDEST_EDGE))
}
