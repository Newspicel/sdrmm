//! Speech to vocoder frames in software: AMBE+2 half rate and IMBE full rate.

use blip25_vocoder::{
    halfrate,
    vocoder::{Rate, Vocoder},
};
use sdrmm_dsp::{RealDecimator, design_lowpass};

use super::{FULL_RATE_INFO_BYTES, PRESENTATION_GAIN, pack_full};
use crate::OUTPUT_RATE;

pub use blip25_vocoder::vocoder::VocoderError;

const VOCODER_RATE: u32 = 8_000;
const FRAME_SAMPLES: usize = 160;
const LOWPASS_TAPS: usize = 145;
const LOWPASS_CUTOFF_HZ: f64 = 3_600.0;
pub const HALF_RATE_INFO_BYTES: usize = 7;

/// The 49 AMBE+2 information bits of 20 ms, in natural order.
pub type HalfRateInfo = [u8; HALF_RATE_INFO_BYTES];
/// The 88 IMBE information bits of 20 ms, u0 to u7.
pub type FullRateInfo = [u8; FULL_RATE_INFO_BYTES];

struct Analysis {
    vocoder: Vocoder,
    lowpass: RealDecimator,
    narrow: Vec<f32>,
    held: Vec<i16>,
    fed: bool,
}

impl Analysis {
    fn new(rate: Rate) -> Self {
        let cutoff = LOWPASS_CUTOFF_HZ / f64::from(OUTPUT_RATE);
        Self {
            vocoder: Vocoder::new(rate),
            lowpass: RealDecimator::new(
                &design_lowpass(LOWPASS_TAPS, cutoff),
                (OUTPUT_RATE / VOCODER_RATE) as usize,
            ),
            narrow: Vec::new(),
            held: Vec::with_capacity(2 * FRAME_SAMPLES),
            fed: false,
        }
    }

    fn push(&mut self, pcm: &[f32], mut each: impl FnMut(&[u16])) -> Result<(), VocoderError> {
        self.fed |= !pcm.is_empty();
        self.lowpass.process(pcm, &mut self.narrow);
        let scale = f32::from(i16::MAX) / PRESENTATION_GAIN;
        self.held
            .extend(self.narrow.iter().map(|sample| (sample * scale) as i16));
        let whole = self.held.len() - self.held.len() % FRAME_SAMPLES;
        for frame in self.held.as_chunks::<FRAME_SAMPLES>().0 {
            each(&self.vocoder.encode_info(frame)?);
        }
        self.held.drain(..whole);
        Ok(())
    }

    fn flush(&mut self, mut each: impl FnMut(&[u16])) -> Result<(), VocoderError> {
        if !std::mem::take(&mut self.fed) {
            return Ok(());
        }
        if !self.held.is_empty() {
            self.held.resize(FRAME_SAMPLES, 0);
            each(&self.vocoder.encode_info(&self.held)?);
            self.held.clear();
        }
        each(&self.vocoder.encode_info(&[0; FRAME_SAMPLES])?);
        self.vocoder.reset();
        self.lowpass.reset();
        Ok(())
    }
}

fn half_info(info: &[u16]) -> HalfRateInfo {
    info.first_chunk::<4>()
        .map_or([0; 7], halfrate::pack_natural)
}

fn full_info(info: &[u16]) -> FullRateInfo {
    info.first_chunk::<8>().map_or([0; 11], pack_full)
}

macro_rules! speech_encoder {
    ($(#[$doc:meta])* $name:ident, $info:ty, $rate:expr, $pack:ident) => {
        $(#[$doc])*
        pub struct $name(Analysis);

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl $name {
            #[must_use]
            pub fn new() -> Self {
                Self(Analysis::new($rate))
            }

            /// Appends the frames that speech at [`OUTPUT_RATE`] completes, one frame late.
            pub fn push(&mut self, pcm: &[f32], out: &mut Vec<$info>) -> Result<(), VocoderError> {
                self.0.push(pcm, |info| out.push($pack(info)))
            }

            /// Appends what is still held and starts over; nothing when nothing was pushed since.
            pub fn flush(&mut self, out: &mut Vec<$info>) -> Result<(), VocoderError> {
                self.0.flush(|info| out.push($pack(info)))
            }

            /// Whether speech was pushed since the last flush.
            #[must_use]
            pub const fn holds(&self) -> bool {
                self.0.fed
            }
        }
    };
}

speech_encoder! {
    /// AMBE+2 half rate, as DMR, NXDN and P25 Phase 2 carry it.
    HalfRateEncoder, HalfRateInfo, Rate::HalfRate2450x2450, half_info
}
speech_encoder! {
    /// IMBE full rate, as P25 Phase 1 carries it.
    FullRateEncoder, FullRateInfo, Rate::FullRate4400x4400, full_info
}

/// The 72 dibits a P25 voice frame sends for `info`, error correction included.
#[must_use]
pub fn full_rate_air(info: &FullRateInfo) -> [u8; 72] {
    blip25_vocoder::fullrate::frame::encode_frame(&super::unpack_full(info))
}

#[cfg(test)]
mod tests {
    use std::f32::consts::TAU;

    use super::*;
    use crate::voice::{MbeDecoder, SpeechSink};

    #[derive(Default)]
    struct Heard(Vec<f32>);

    impl SpeechSink for Heard {
        fn speak(&mut self, pcm: &[f32]) {
            self.0.extend_from_slice(pcm);
        }

        fn vocoder(&mut self, _readout: &str) {}
    }

    /// A voice around 150 Hz, three syllables a second. A steady one the vocoder takes for
    /// background noise.
    fn voice(seconds: f32) -> Vec<f32> {
        let mut turn = 0.0;
        (0..(seconds * OUTPUT_RATE as f32) as usize)
            .map(|i| {
                let t = i as f32 / OUTPUT_RATE as f32;
                turn = (turn + pitch(t) / OUTPUT_RATE as f32) % 1.0;
                let syllable = 0.5 - 0.5 * (TAU * 3.0 * t).cos();
                let tone: f32 = (1..=8).map(|k| (TAU * turn * k as f32).sin()).sum();
                0.1 * syllable * tone
            })
            .collect()
    }

    fn pitch(t: f32) -> f32 {
        150.0 + 8.0 * (TAU * 2.0 * t).sin()
    }

    /// How well `pcm` repeats itself after one period of the voice's middle pitch.
    fn voicing(pcm: &[f32]) -> f32 {
        let around = OUTPUT_RATE as usize / 160..OUTPUT_RATE as usize / 140;
        let energy: f32 = pcm.iter().map(|s| s * s).sum();
        around
            .map(|lag| pcm[lag..].iter().zip(pcm).map(|(a, b)| a * b).sum::<f32>() / energy)
            .fold(0.0, f32::max)
    }

    fn rms(pcm: &[f32]) -> f32 {
        (pcm.iter().map(|s| s * s).sum::<f32>() / pcm.len() as f32).sqrt()
    }

    fn assert_same_voice(said: &[f32], heard: &[f32]) {
        let ratio = rms(&heard[heard.len() / 2..]) / rms(said);
        assert!(
            (0.5..2.0).contains(&ratio),
            "heard at {ratio} of what was said"
        );
        let voicing = voicing(heard);
        assert!(voicing > 0.25, "the pitch was lost: {voicing}");
    }

    #[test]
    fn half_rate_speech_comes_back_in_pitch_and_as_loud() {
        let said = voice(1.0);
        let mut frames = Vec::new();
        let mut encoder = HalfRateEncoder::new();
        for block in said.chunks(777) {
            encoder.push(block, &mut frames).expect("encodes");
        }
        encoder.flush(&mut frames).expect("flushes");
        assert_eq!(frames.len(), 51);
        let mut decoder = MbeDecoder::half_rate();
        let mut heard = Heard::default();
        for frame in frames {
            let bits = std::array::from_fn(|i| frame[i / 8] >> (7 - i % 8) & 1 == 1);
            decoder.decode_half_info(&bits, false, &mut heard);
        }
        assert_same_voice(&said, &heard.0);
    }

    #[test]
    fn full_rate_speech_comes_back_in_pitch_and_as_loud() {
        let said = voice(1.0);
        let mut frames = Vec::new();
        let mut encoder = FullRateEncoder::new();
        encoder.push(&said, &mut frames).expect("encodes");
        encoder.flush(&mut frames).expect("flushes");
        let mut decoder = MbeDecoder::full_rate();
        let mut heard = Heard::default();
        for frame in frames {
            decoder.decode_full_dibits(&full_rate_air(&frame), false, &mut heard);
        }
        assert_same_voice(&said, &heard.0);
    }

    #[test]
    fn a_flush_with_nothing_pushed_makes_no_frame() {
        let mut frames = Vec::new();
        let mut encoder = HalfRateEncoder::new();
        encoder.flush(&mut frames).expect("flushes");
        assert!(frames.is_empty());
        encoder.push(&[0.0; 10], &mut frames).expect("encodes");
        assert!(encoder.holds());
        encoder.flush(&mut frames).expect("flushes");
        assert!(!encoder.holds() && !frames.is_empty());
    }
}
