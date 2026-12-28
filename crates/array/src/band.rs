use num_complex::Complex;
use sdrmm_dsp::Ddc;

use crate::{ArrayBlock, ArrayCtx, CorrectionView, LaneFormat, MAX_LANES};
use sdrmm_decoder::ChannelError;

mod trim;

use trim::BandTrim;

pub const PASSBAND_FRACTION: f64 = 0.8;
pub const BAND_MARGIN: usize = 64;
/// The widest band, as a share of the array rate, that one phase factor at its centre corrects:
/// the sub-sample delay it leaves bends the phase by at most about 2 degrees at the band edges.
pub const FLAT_SHARE: f64 = 0.025;
/// The widest band, as a share of the array rate, that a [`LaneBand`] corrects by itself. Above
/// it a filter at the full rate costs less.
pub const TRIMMED_SHARE: f64 = 0.1;

const WARM_BLOCKS: usize = 3;
const ONE: Complex<f32> = Complex::new(1.0, 0.0);

#[must_use]
pub fn decimation(input_rate: f64, bandwidth_hz: Option<f64>) -> usize {
    bandwidth_hz.map_or(1, |bandwidth| {
        ((input_rate * PASSBAND_FRACTION / bandwidth).floor() as usize).max(1)
    })
}

#[must_use]
pub fn band_rate(input_rate: f64, bandwidth_hz: Option<f64>) -> f64 {
    input_rate / decimation(input_rate, bandwidth_hz) as f64
}

#[must_use]
pub fn band_capacity(max_block: usize, input_rate: f64, output_rate: f64) -> usize {
    (max_block as f64 * output_rate / input_rate).ceil() as usize + BAND_MARGIN
}

/// Refuses a band reaching past Nyquist, where the DDC would fold the far edge into it. A
/// bandwidth that is no number passes, for `LaneBand` to name.
pub fn check_band(
    input_rate: f64,
    offset_hz: f64,
    bandwidth_hz: Option<f64>,
) -> Result<(), ChannelError> {
    let Some(bandwidth) = bandwidth_hz.filter(|hz| hz.is_finite() && *hz > 0.0) else {
        return Ok(());
    };
    if offset_hz.is_finite() && offset_hz.abs() + bandwidth / 2.0 <= input_rate / 2.0 {
        Ok(())
    } else {
        Err(ChannelError::Refused("Offset out of range"))
    }
}

#[must_use]
pub fn band_lane_format(
    ctx: &ArrayCtx<'_>,
    offset_hz: f64,
    bandwidth_hz: Option<f64>,
) -> LaneFormat {
    let sample_rate = band_rate(ctx.sample_rate, bandwidth_hz);
    LaneFormat {
        center_hz: ctx.center_hz + bandwidth_hz.map_or(0.0, |_| offset_hz),
        sample_rate,
        capacity: band_capacity(ctx.max_block, ctx.sample_rate, sample_rate),
    }
}

pub struct LaneBand {
    lanes: usize,
    inputs: usize,
    picks: [usize; MAX_LANES],
    ddc: Vec<Ddc>,
    buffers: Vec<Vec<Complex<f32>>>,
    input_rate: f64,
    output_rate: f64,
    offset_hz: f64,
    bandwidth_hz: Option<f64>,
    factors: [Complex<f32>; MAX_LANES],
    factors_for: Option<u32>,
    trim: Option<BandTrim>,
}

impl LaneBand {
    pub fn new(
        lanes: usize,
        input_rate: f64,
        offset_hz: f64,
        bandwidth_hz: Option<f64>,
        max_block: usize,
    ) -> Result<Self, ChannelError> {
        if lanes > MAX_LANES {
            return Err(ChannelError::Refused("Too many elements"));
        }
        let mut every = [0; MAX_LANES];
        for (lane, pick) in every.iter_mut().enumerate() {
            *pick = lane;
        }
        Self::picked(
            lanes,
            &every[..lanes],
            input_rate,
            offset_hz,
            bandwidth_hz,
            max_block,
        )
    }

    pub fn picked(
        inputs: usize,
        picks: &[usize],
        input_rate: f64,
        offset_hz: f64,
        bandwidth_hz: Option<f64>,
        max_block: usize,
    ) -> Result<Self, ChannelError> {
        let lanes = picks.len();
        check(lanes, input_rate, offset_hz, bandwidth_hz)?;
        if picks.iter().any(|&pick| pick >= inputs) {
            return Err(ChannelError::Refused("Lane out of range"));
        }
        let mut chosen = [0; MAX_LANES];
        chosen[..lanes].copy_from_slice(picks);
        let output_rate = band_rate(input_rate, bandwidth_hz);
        let ddc = match bandwidth_hz {
            Some(_) => (0..lanes)
                .map(|_| {
                    Ddc::new(input_rate, output_rate, offset_hz)
                        .map_err(|_| ChannelError::Refused("Rate out of range"))
                })
                .collect::<Result<Vec<_>, _>>()?,
            None => Vec::new(),
        };
        let trim = bandwidth_hz
            .filter(|bandwidth| {
                *bandwidth > FLAT_SHARE * input_rate && *bandwidth <= TRIMMED_SHARE * input_rate
            })
            .map(|_| BandTrim::new(lanes, max_block + BAND_MARGIN))
            .transpose()?;
        let mut band = Self {
            lanes,
            inputs,
            picks: chosen,
            ddc,
            buffers: (0..lanes)
                .map(|_| Vec::with_capacity(max_block + BAND_MARGIN))
                .collect(),
            input_rate,
            output_rate,
            offset_hz,
            bandwidth_hz,
            factors: [ONE; MAX_LANES],
            factors_for: None,
            trim,
        };
        band.warm(max_block);
        Ok(band)
    }

    #[must_use]
    pub const fn output_rate(&self) -> f64 {
        self.output_rate
    }

    #[must_use]
    pub const fn input_rate(&self) -> f64 {
        self.input_rate
    }

    #[must_use]
    pub const fn lanes(&self) -> usize {
        self.lanes
    }

    #[must_use]
    pub fn center_offset_hz(&self) -> f64 {
        self.bandwidth_hz.map_or(0.0, |_| self.offset_hz)
    }

    #[must_use]
    pub fn independent_fraction(&self) -> f64 {
        self.bandwidth_hz
            .map_or(1.0, |bandwidth| (bandwidth / self.output_rate).min(1.0))
    }

    pub fn set_offset(&mut self, offset_hz: f64) {
        self.offset_hz = offset_hz;
        for ddc in &mut self.ddc {
            ddc.set_offset(offset_hz);
        }
        self.factors_for = None;
    }

    pub fn reset(&mut self) {
        for ddc in &mut self.ddc {
            ddc.reset();
        }
        for buffer in &mut self.buffers {
            buffer.clear();
        }
        if let Some(trim) = &mut self.trim {
            trim.reset();
        }
        self.factors_for = None;
    }

    pub fn process<'a>(
        &'a mut self,
        block: &ArrayBlock<'a>,
        views: &mut [&'a [Complex<f32>]; MAX_LANES],
    ) -> usize {
        if block.lanes.len() != self.inputs {
            return 0;
        }
        let correct = !block.corrected;
        if correct {
            self.refresh(&block.correction);
        }
        if self.ddc.is_empty() && !correct {
            for (view, &pick) in views.iter_mut().zip(&self.picks[..self.lanes]) {
                *view = block.lanes[pick];
            }
            return shortest(&views[..self.lanes]);
        }
        self.fill(block.lanes, correct);
        let this: &'a Self = self;
        for (view, buffer) in views.iter_mut().zip(&this.buffers) {
            *view = buffer;
        }
        shortest(&views[..this.lanes])
    }

    fn fill(&mut self, lanes: &[&[Complex<f32>]], correct: bool) {
        for (lane, &pick) in self.picks[..self.lanes].iter().enumerate() {
            let input = lanes[pick];
            let buffer = &mut self.buffers[lane];
            if let Some(ddc) = self.ddc.get_mut(lane) {
                ddc.process(input, buffer);
            } else {
                buffer.clear();
                buffer.extend_from_slice(input);
            }
            if !correct {
                continue;
            }
            if let Some(trim) = &mut self.trim {
                trim.apply(lane, buffer);
            } else {
                let factor = self.factors[lane];
                for sample in buffer.iter_mut() {
                    *sample *= factor;
                }
            }
        }
    }

    fn refresh(&mut self, correction: &CorrectionView<'_>) {
        if self.factors_for == Some(correction.generation) {
            return;
        }
        let at = self.center_offset_hz();
        let picks = &self.picks[..self.lanes];
        if let Some(trim) = &mut self.trim {
            trim.design(correction, picks, (at, self.output_rate), self.input_rate);
        }
        for (factor, &pick) in self.factors.iter_mut().zip(picks) {
            *factor = correction.response(pick, at);
        }
        self.factors_for = Some(correction.generation);
    }

    fn warm(&mut self, max_block: usize) {
        if self.ddc.is_empty() || max_block == 0 {
            return;
        }
        let silence = vec![Complex::default(); max_block];
        for (ddc, buffer) in self.ddc.iter_mut().zip(&mut self.buffers) {
            for _ in 0..WARM_BLOCKS {
                ddc.process(&silence, buffer);
            }
            ddc.reset();
            buffer.clear();
        }
    }
}

fn check(
    lanes: usize,
    input_rate: f64,
    offset_hz: f64,
    bandwidth_hz: Option<f64>,
) -> Result<(), ChannelError> {
    if lanes == 0 {
        return Err(ChannelError::Refused("Too few elements"));
    }
    if lanes > MAX_LANES {
        return Err(ChannelError::Refused("Too many elements"));
    }
    if !(input_rate.is_finite() && input_rate > 0.0) {
        return Err(ChannelError::Refused("Rate out of range"));
    }
    if !offset_hz.is_finite() {
        return Err(ChannelError::Refused("Offset out of range"));
    }
    if bandwidth_hz.is_some_and(|bandwidth| !(bandwidth.is_finite() && bandwidth > 0.0)) {
        return Err(ChannelError::Refused("Bandwidth out of range"));
    }
    Ok(())
}

fn shortest(views: &[&[Complex<f32>]]) -> usize {
    views.iter().map(|view| view.len()).min().unwrap_or(0)
}

#[cfg(test)]
mod tests;
