use sdrmm_dsp::RealResampler;
use sdrmm_wire::audio::AUDIO_RATE_HZ;

use crate::audio::{PcmBlock, PcmPayload};

/// Interleaved channels a speaker plays.
pub const STEREO: usize = 2;

const ATTENUATION_DB: f64 = 70.0;

/// Turns channel audio into the interleaved stereo an output plays, at the output's rate.
pub struct Stereo {
    sides: Option<[RealResampler; STEREO]>,
    split: [Vec<f32>; STEREO],
    resampled: [Vec<f32>; STEREO],
    interleaved: Vec<f32>,
}

impl Stereo {
    #[must_use]
    pub fn new(rate: u32) -> Self {
        let sides = (rate != AUDIO_RATE_HZ).then(|| {
            let ratio = f64::from(rate) / f64::from(AUDIO_RATE_HZ);
            let edge = 0.5 * ratio.min(1.0);
            let side = || RealResampler::new(ratio, edge * 0.84, edge * 0.96, ATTENUATION_DB);
            [side(), side()]
        });
        Self {
            sides,
            split: Default::default(),
            resampled: Default::default(),
            interleaved: Vec::new(),
        }
    }

    pub fn shape(&mut self, block: &PcmBlock, gain: f32) -> &[f32] {
        self.split_sides(block);
        let Some(sides) = &mut self.sides else {
            return interleave(&self.split, gain, &mut self.interleaved);
        };
        for ((side, input), output) in sides.iter_mut().zip(&self.split).zip(&mut self.resampled) {
            side.process(input, output);
        }
        interleave(&self.resampled, gain, &mut self.interleaved)
    }

    fn split_sides(&mut self, block: &PcmBlock) {
        for side in &mut self.split {
            side.clear();
        }
        let [left, right] = &mut self.split;
        match &block.payload {
            PcmPayload::Silence(frames) => {
                left.resize(*frames, 0.0);
                right.resize(*frames, 0.0);
            }
            PcmPayload::Samples(samples) => {
                let lanes = usize::from(block.channels).max(1);
                for frame in samples.chunks_exact(lanes) {
                    left.push(frame[0]);
                    right.push(frame[usize::from(lanes > 1)]);
                }
            }
        }
    }
}

fn interleave<'a>(sides: &[Vec<f32>; STEREO], gain: f32, stereo: &'a mut Vec<f32>) -> &'a [f32] {
    stereo.clear();
    for (left, right) in sides[0].iter().zip(&sides[1]) {
        stereo.extend([left * gain, right * gain]);
    }
    stereo
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn block(channels: u8, samples: &[f32]) -> PcmBlock {
        PcmBlock {
            start_frame: 0,
            channels,
            slot: None,
            payload: PcmPayload::Samples(Arc::from(samples)),
        }
    }

    #[test]
    fn mono_plays_on_both_sides() {
        let mut shaper = Stereo::new(AUDIO_RATE_HZ);
        assert_eq!(
            shaper.shape(&block(1, &[0.5, -0.25]), 1.0),
            [0.5, 0.5, -0.25, -0.25]
        );
    }

    #[test]
    fn stereo_passes_through() {
        let mut shaper = Stereo::new(AUDIO_RATE_HZ);
        assert_eq!(shaper.shape(&block(2, &[0.5, -0.25]), 1.0), [0.5, -0.25]);
    }

    #[test]
    fn the_fader_scales_both_sides() {
        let mut shaper = Stereo::new(AUDIO_RATE_HZ);
        assert_eq!(shaper.shape(&block(2, &[0.5, -0.25]), 0.5), [0.25, -0.125]);
    }

    #[test]
    fn silence_keeps_its_length() {
        let mut shaper = Stereo::new(AUDIO_RATE_HZ);
        let silent = PcmBlock {
            start_frame: 0,
            channels: 1,
            slot: None,
            payload: PcmPayload::Silence(3),
        };
        assert_eq!(shaper.shape(&silent, 1.0), [0.0; 6]);
    }

    #[test]
    fn another_card_rate_is_met() {
        let mut shaper = Stereo::new(44_100);
        let second = vec![0.1; AUDIO_RATE_HZ as usize];
        let frames = shaper.shape(&block(1, &second), 1.0).len() / STEREO;
        assert!(frames.abs_diff(44_100) < 100, "{frames}");
    }
}
