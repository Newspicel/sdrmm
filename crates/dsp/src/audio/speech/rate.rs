use super::{SAMPLE_RATE_HZ, SpeechError};
use crate::{RealDecimator, RealInterpolator, RealResampler, design_lowpass};

const TAPS_PER_FACTOR: usize = 32;
const CUTOFF_PER_FACTOR: f64 = 0.45;
const FRAC_STOPBAND_DB: f64 = 60.0;

/// `pcm` at `rate` brought to the model's rate.
pub fn to_model_rate(pcm: &[f32], rate: u32) -> Result<Vec<f32>, SpeechError> {
    let target = SAMPLE_RATE_HZ;
    if rate == 0 {
        return Err(SpeechError::Audio("sample rate must be positive".into()));
    }
    if rate == target {
        return Ok(pcm.to_vec());
    }
    if target.is_multiple_of(rate) {
        return Ok(up(pcm, (target / rate) as usize));
    }
    if rate.is_multiple_of(target) {
        return Ok(down(pcm, (rate / target) as usize));
    }
    Ok(fractional(pcm, rate, target))
}

fn taps(factor: usize) -> Vec<f32> {
    design_lowpass(
        TAPS_PER_FACTOR * factor + 1,
        CUTOFF_PER_FACTOR / factor as f64,
    )
}

fn up(pcm: &[f32], factor: usize) -> Vec<f32> {
    let taps = taps(factor);
    let delay = (taps.len() - 1) / 2;
    let mut padded = pcm.to_vec();
    padded.resize(pcm.len() + delay.div_ceil(factor), 0.0);
    let mut out = Vec::new();
    RealInterpolator::new(&taps, factor).process(&padded, &mut out);
    out.into_iter()
        .skip(delay)
        .take(pcm.len() * factor)
        .collect()
}

fn down(pcm: &[f32], factor: usize) -> Vec<f32> {
    let taps = taps(factor);
    let delay = (taps.len() - 1) / 2;
    let mut padded = pcm.to_vec();
    padded.resize(pcm.len() + delay, 0.0);
    let mut out = Vec::new();
    RealDecimator::new(&taps, factor).process(&padded, &mut out);
    out.into_iter()
        .skip(delay / factor)
        .take(pcm.len() / factor)
        .collect()
}

fn fractional(pcm: &[f32], rate: u32, target: u32) -> Vec<f32> {
    if pcm.is_empty() {
        return Vec::new();
    }
    let ratio = f64::from(target) / f64::from(rate);
    let limit = 0.5_f64.min(0.5 * ratio);
    let mut resampler = RealResampler::new(ratio, 0.8 * limit, 0.95 * limit, FRAC_STOPBAND_DB);
    let lead = resampler.delay().round().max(0.0) as usize;
    let tail = lead * 2 + 8;
    let mut padded = Vec::with_capacity(lead + pcm.len() + tail);
    padded.resize(lead, 0.0);
    padded.extend_from_slice(pcm);
    padded.resize(lead + pcm.len() + tail, 0.0);
    let mut out = Vec::new();
    resampler.process(&padded, &mut out);
    let want = ((pcm.len() as f64) * ratio).round() as usize;
    out.truncate(want);
    out
}
