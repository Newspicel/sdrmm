//! Plays stereo sound slightly faster or slower, so a player can follow its source's clock.

use num_complex::Complex;
use sdrmm_dsp::{FixedRatio, FracResampler};

/// The most playout speed is bent: 3.5 cents.
pub const MAX_TRIM: f64 = 0.002;
/// Stereo frames resampled at a time.
const CHUNK: usize = 1152;
/// The share of the band kept flat: 21.6 kHz at 48 kHz.
const KEEP: f64 = 0.9;

/// Plays interleaved stereo at a speed that may change between calls, without a seam.
pub struct Trim {
    resampler: FracResampler,
    fresh: Vec<Complex<f32>>,
    trimmed: Vec<Complex<f32>>,
}

impl Default for Trim {
    fn default() -> Self {
        Self::new()
    }
}

impl Trim {
    #[must_use]
    pub fn new() -> Self {
        Self {
            resampler: FracResampler::trimmable(KEEP),
            fresh: Vec::with_capacity(CHUNK),
            trimmed: Vec::with_capacity(CHUNK + CHUNK / 100 + 2),
        }
    }

    /// Forgets the sound played so far.
    pub fn reset(&mut self) {
        self.resampler.reset();
    }

    /// Appends `pcm` played at `speed` to `out`. The buffers hold for speeds within 1 % of 1.
    pub fn play(&mut self, pcm: &[f32], speed: f64, out: &mut Vec<f32>) -> Result<(), FixedRatio> {
        self.resampler.set_ratio(speed.recip())?;
        for chunk in pcm.as_chunks::<2>().0.chunks(CHUNK) {
            self.fresh.clear();
            self.fresh
                .extend(chunk.iter().map(|&[left, right]| Complex::new(left, right)));
            self.resampler.process(&self.fresh, &mut self.trimmed);
            out.extend(self.trimmed.iter().flat_map(|frame| [frame.re, frame.im]));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use super::*;

    const RATE: f64 = 48_000.0;

    fn tone(frames: usize) -> Vec<f32> {
        (0..frames)
            .flat_map(|n| [(TAU * 1_000.0 * n as f64 / RATE).sin() as f32 * 0.5, 0.0])
            .collect()
    }

    fn left(pcm: &[f32]) -> Vec<f32> {
        pcm.iter().step_by(2).copied().collect()
    }

    /// The mean frequency between the first and last rising zero crossing.
    fn frequency(samples: &[f32]) -> f64 {
        let crossings: Vec<f64> = samples
            .windows(2)
            .enumerate()
            .filter(|(_, pair)| pair[0] < 0.0 && pair[1] >= 0.0)
            .map(|(at, pair)| at as f64 + f64::from(pair[0] / (pair[0] - pair[1])))
            .collect();
        (crossings.len() - 1) as f64 * RATE / (crossings[crossings.len() - 1] - crossings[0])
    }

    #[test]
    fn length_follows_the_speed() {
        let input = vec![0.0; 2 * 1152 * 2500];
        for speed in [1.0 - MAX_TRIM, 1.0, 1.0 + MAX_TRIM] {
            let mut out = Vec::new();
            Trim::new().play(&input, speed, &mut out).unwrap();
            let expected = 1152.0 * 2500.0 / speed;
            assert!((out.len() as f64 / 2.0 - expected).abs() <= 2.0, "{speed}");
        }
    }

    #[test]
    fn a_speed_change_leaves_no_seam_and_stays_within_its_pitch_bound() {
        let input = tone(1152 * 200);
        let mut trim = Trim::new();
        let mut out = Vec::new();
        for (index, frame) in input.chunks(2 * 1152).enumerate() {
            let speed = 1.0 + MAX_TRIM * (index as f64 * 0.7).sin();
            trim.play(frame, speed, &mut out).unwrap();
        }
        let samples = left(&out);
        let bend = (TAU * 1_000.0 * (1.0 + MAX_TRIM) / RATE).powi(2) as f32 * 0.5;
        for window in samples[200..].windows(3) {
            let second = (window[0] - 2.0 * window[1] + window[2]).abs();
            assert!(second < bend * 1.02, "{second} over {bend}");
        }
        for block in samples[200..].as_chunks::<4800>().0 {
            let cents = 1200.0 * (frequency(block) / 1_000.0).log2();
            assert!(cents.abs() < 3.5, "{cents} cents");
        }
    }

    #[test]
    fn full_trim_bends_pitch_by_three_and_a_half_cents() {
        let mut out = Vec::new();
        Trim::new()
            .play(&tone(48_000), 1.0 + MAX_TRIM, &mut out)
            .unwrap();
        let measured = frequency(&left(&out)[200..]);
        assert!((measured - 1_002.0).abs() < 0.05, "{measured} Hz");
    }

    #[test]
    fn left_and_right_stay_apart() {
        let mut out = Vec::new();
        Trim::new().play(&tone(4800), 1.001, &mut out).unwrap();
        assert!(out.iter().skip(1).step_by(2).all(|&right| right == 0.0));
        assert!(left(&out).iter().any(|&sample| sample > 0.4));
    }

    #[test]
    fn a_reset_leaves_no_tail() {
        let mut trim = Trim::new();
        let mut out = Vec::new();
        trim.play(&[0.7; 2 * 1000], 1.0, &mut out).unwrap();
        trim.reset();
        out.clear();
        trim.play(&[0.0; 2 * 1000], 1.0, &mut out).unwrap();
        assert!(out.iter().all(|&sample| sample == 0.0));
    }

    #[test]
    fn playing_allocates_nothing() {
        let mut trim = Trim::new();
        let input = tone(3 * 1152 + 7);
        let mut out = Vec::with_capacity(4 * input.len());
        let room = (
            trim.fresh.capacity(),
            trim.trimmed.capacity(),
            out.capacity(),
        );
        for speed in [1.0 - MAX_TRIM, 1.0 + MAX_TRIM] {
            trim.play(&input, speed, &mut out).unwrap();
        }
        assert_eq!(
            room,
            (
                trim.fresh.capacity(),
                trim.trimmed.capacity(),
                out.capacity()
            )
        );
    }

    #[test]
    fn a_speed_of_zero_is_refused() {
        assert!(Trim::new().play(&[0.0; 2], 0.0, &mut Vec::new()).is_err());
    }
}
