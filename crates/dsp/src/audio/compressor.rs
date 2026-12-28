//! Evens one talker out: what rises over the threshold comes down by the ratio, what sits
//! under it is left alone.

use crate::{filter::iir::one_pole_coeff, math::db::Decibels};

/// How quickly the level detector follows a rising signal: fast enough to catch the front of a
/// syllable, slow enough to leave the shape of the word alone.
const ATTACK_S: f64 = 5e-3;

/// How quickly it lets go. Syllables run into each other faster than this, so the gain holds
/// inside a word and comes back between two of them.
const RELEASE_S: f64 = 120e-3;

/// The span either side of the threshold over which the ratio comes in, so a syllable that only
/// brushes the threshold is not flattened by the first sample over it.
const KNEE_DB: f32 = 6.0;

/// A soft-knee compressor on the peak a talker reaches.
#[derive(Clone, Debug)]
pub struct Compressor {
    threshold_db: f32,
    slope: f32,
    level: f32,
    gain: f32,
    attack_coeff: f32,
    release_coeff: f32,
}

impl Compressor {
    #[must_use]
    pub fn new(rate: f64, threshold_db: f32, ratio: f32) -> Self {
        assert!(rate > 0.0, "compressor rate must be positive");
        let mut compressor = Self {
            threshold_db: 0.0,
            slope: 0.0,
            level: 0.0,
            gain: 1.0,
            attack_coeff: one_pole_coeff(rate, ATTACK_S),
            release_coeff: one_pole_coeff(rate, RELEASE_S),
        };
        compressor.set_curve(threshold_db, ratio);
        compressor
    }

    /// Moves the curve where the operator put it, keeping the gain it has reached so a setting
    /// under the hand does not click.
    pub fn set_curve(&mut self, threshold_db: f32, ratio: f32) {
        self.threshold_db = if threshold_db.is_finite() {
            threshold_db
        } else {
            0.0
        };
        let ratio = if ratio.is_finite() {
            ratio.max(1.0)
        } else {
            1.0
        };
        self.slope = 1.0 - 1.0 / ratio;
    }

    #[must_use]
    pub fn gain(&self) -> f32 {
        self.gain
    }

    pub fn reset(&mut self) {
        self.level = 0.0;
        self.gain = 1.0;
    }

    pub fn process(&mut self, samples: &mut [f32]) {
        if !self.level.is_finite() || !self.gain.is_finite() {
            self.reset();
        }
        for s in samples {
            if !s.is_finite() {
                *s = 0.0;
            }
            let loud = s.abs();
            let coeff = if loud > self.level {
                self.attack_coeff
            } else {
                self.release_coeff
            };
            self.level += coeff * (loud - self.level);
            self.gain = (-self.reduction_db(self.level)).db_to_amplitude();
            *s *= self.gain;
        }
    }

    /// What comes off a peak at `level`, over a knee so the curve has no corner in it.
    fn reduction_db(&self, level: f32) -> f32 {
        if self.slope <= 0.0 {
            return 0.0;
        }
        let over = level.max(f32::MIN_POSITIVE).amplitude_to_db() - self.threshold_db;
        if over <= -KNEE_DB / 2.0 {
            0.0
        } else if over >= KNEE_DB / 2.0 {
            self.slope * over
        } else {
            self.slope * (over + KNEE_DB / 2.0).powi(2) / (2.0 * KNEE_DB)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{real_tone, rms_r};

    const RATE: f64 = 48_000.0;
    const LEN: usize = 48_000;

    /// A tone whose peak sits at `peak_db`.
    fn tone(peak_db: f32, len: usize) -> Vec<f32> {
        let amplitude = peak_db.db_to_amplitude();
        real_tone(1_000.0 / RATE, len)
            .iter()
            .map(|v| v * amplitude)
            .collect()
    }

    fn settled_peak_db(x: &[f32]) -> f32 {
        (rms_r(&x[x.len() * 3 / 4..]) * std::f32::consts::SQRT_2).amplitude_to_db()
    }

    #[test]
    fn a_talker_under_the_threshold_is_left_alone() {
        let mut compressor = Compressor::new(RATE, -20.0, 4.0);
        let mut x = tone(-40.0, LEN);

        compressor.process(&mut x);

        let out = settled_peak_db(&x);
        assert!(
            (out + 40.0).abs() < 0.5,
            "a quiet talker came out at {out} dBFS"
        );
    }

    #[test]
    fn what_rises_over_the_threshold_comes_down_by_the_ratio() {
        let mut compressor = Compressor::new(RATE, -30.0, 4.0);
        let mut x = tone(-10.0, LEN);

        compressor.process(&mut x);

        let out = settled_peak_db(&x);
        assert!(
            (out + 25.0).abs() < 1.0,
            "20 dB over a 4:1 threshold came out at {out} dBFS"
        );
    }

    #[test]
    fn a_ratio_of_one_compresses_nothing() {
        let mut compressor = Compressor::new(RATE, -30.0, 1.0);
        let mut x = tone(-6.0, LEN);

        compressor.process(&mut x);

        let out = settled_peak_db(&x);
        assert!(
            (out + 6.0).abs() < 0.2,
            "a 1:1 curve changed the level to {out} dBFS"
        );
    }

    #[test]
    fn the_gain_comes_back_after_the_word_that_pulled_it_down() {
        let mut compressor = Compressor::new(RATE, -30.0, 8.0);
        let mut loud = tone(-6.0, LEN / 2);
        compressor.process(&mut loud);
        assert!(
            compressor.gain() < 0.3,
            "a loud word left the gain at {}",
            compressor.gain()
        );

        let mut quiet = tone(-40.0, LEN);
        compressor.process(&mut quiet);

        let out = settled_peak_db(&quiet);
        assert!(
            (out + 40.0).abs() < 0.5,
            "the quiet after a loud word came out at {out} dBFS"
        );
    }

    #[test]
    fn a_non_finite_sample_is_survived() {
        let mut compressor = Compressor::new(RATE, -30.0, 4.0);
        let mut block = vec![0.2f32; 480];
        block[0] = f32::NAN;

        compressor.process(&mut block);

        assert!(block.iter().all(|v| v.is_finite()), "{:?}", block[0]);
        assert!(compressor.gain().is_finite());
    }
}
