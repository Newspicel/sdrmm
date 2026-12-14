use std::f64::consts::PI;
use std::ops::{Add, Mul};

/// Plays levels one after another, each held for its own length, and crossfades from one to
/// the next over a raised cosine so no step splatters. Every crossfade starts on its boundary,
/// so each level is delayed alike and every length comes out as asked.
///
/// A crossfade as long as the symbol it leads is the cosine amplitude shaping of PSK31; a short
/// one gives a keyed carrier clickless edges or an FSK tone a smooth turn.
#[derive(Clone, Debug)]
pub struct Shaper<T> {
    rest: T,
    ramp: usize,
    from: T,
    to: T,
    value: T,
    step: usize,
    left: f64,
    keyed: bool,
}

impl<T> Shaper<T>
where
    T: Copy + PartialEq + Add<Output = T> + Mul<f32, Output = T>,
{
    /// A shaper settled on `rest`, crossfading over `ramp` samples.
    #[must_use]
    pub fn new(rest: T, ramp: usize) -> Self {
        let ramp = ramp.max(1);
        Self {
            rest,
            ramp,
            from: rest,
            to: rest,
            value: rest,
            step: ramp,
            left: 0.0,
            keyed: false,
        }
    }

    #[must_use]
    pub const fn ramp(&self) -> usize {
        self.ramp
    }

    /// True once nothing plays: no level held and nothing left of the settling.
    #[must_use]
    pub fn settled(&self) -> bool {
        !self.keyed && self.left <= 0.0
    }

    /// The next sample. At each boundary it takes the next level and its length in samples from
    /// `upcoming`; once that runs dry it settles back to rest over one ramp and then yields
    /// `None` until another level comes.
    pub fn next(&mut self, upcoming: impl FnOnce() -> Option<(T, f64)>) -> Option<T> {
        if self.left <= 0.0 {
            match upcoming() {
                Some((level, samples)) => {
                    self.turn(level);
                    self.left += samples;
                    self.keyed = true;
                }
                None if self.keyed && self.value != self.rest => {
                    self.turn(self.rest);
                    self.left = self.ramp as f64;
                    self.keyed = false;
                }
                None => {
                    self.keyed = false;
                    self.left = 0.0;
                    return None;
                }
            }
        }
        self.left -= 1.0;
        let weight = self.weight();
        self.step = self.step.saturating_add(1);
        self.value = self.from * (1.0 - weight) + self.to * weight;
        Some(self.value)
    }

    fn turn(&mut self, level: T) {
        self.from = self.value;
        self.to = level;
        self.step = 0;
    }

    fn weight(&self) -> f32 {
        if self.step >= self.ramp {
            return 1.0;
        }
        (0.5 * (1.0 - (PI * (self.step + 1) as f64 / self.ramp as f64).cos())) as f32
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    fn play(shaper: &mut Shaper<f32>, levels: &[(f32, f64)]) -> Vec<f32> {
        let mut queue: VecDeque<(f32, f64)> = levels.iter().copied().collect();
        std::iter::from_fn(|| shaper.next(|| queue.pop_front())).collect()
    }

    #[test]
    fn nothing_queued_plays_nothing() {
        let mut shaper = Shaper::new(0.0_f32, 8);
        assert!(play(&mut shaper, &[]).is_empty());
    }

    #[test]
    fn a_level_rises_holds_and_settles_back_to_rest() {
        let mut shaper = Shaper::new(0.0_f32, 8);
        let out = play(&mut shaper, &[(1.0, 32.0)]);
        assert_eq!(out.len(), 32 + 8);
        assert!(out[0] < 0.05, "first {}", out[0]);
        assert!(out[..8].windows(2).all(|p| p[1] > p[0]), "rise");
        assert!(out[7..32].iter().all(|&v| (v - 1.0).abs() < 1e-6), "hold");
        assert!(out[32..].windows(2).all(|p| p[1] < p[0]), "fall");
        assert!(out[39].abs() < 1e-6, "last {}", out[39]);
    }

    #[test]
    fn half_level_points_keep_each_length() {
        let mut shaper = Shaper::new(0.0_f32, 9);
        let out = play(&mut shaper, &[(1.0, 40.0), (0.0, 20.0), (1.0, 40.0)]);
        let crossings: Vec<usize> = out
            .windows(2)
            .enumerate()
            .filter(|(_, p)| (p[0] < 0.5) != (p[1] < 0.5))
            .map(|(at, _)| at)
            .collect();
        let gaps: Vec<usize> = crossings.windows(2).map(|p| p[1] - p[0]).collect();
        assert_eq!(gaps, [40, 20, 40]);
    }

    #[test]
    fn fractional_lengths_keep_the_average_rate() {
        let mut shaper = Shaper::new(1.0_f32, 4);
        let levels: Vec<(f32, f64)> = (0..100).map(|_| (1.0, 88.008)).collect();
        assert_eq!(play(&mut shaper, &levels).len(), 8_801);
    }

    #[test]
    fn a_ramp_as_long_as_the_symbol_reverses_through_zero() {
        let mut shaper = Shaper::new(0.0_f32, 16);
        let out = play(&mut shaper, &[(1.0, 16.0), (-1.0, 16.0)]);
        assert!((out[15] - 1.0).abs() < 1e-6);
        assert!(out[23].abs() < 0.1, "midway {}", out[23]);
        assert!((out[31] + 1.0).abs() < 1e-6);
    }

    #[test]
    fn a_new_level_after_settling_starts_again() {
        let mut shaper = Shaper::new(0.0_f32, 4);
        assert_eq!(play(&mut shaper, &[(1.0, 8.0)]).len(), 12);
        assert_eq!(play(&mut shaper, &[(1.0, 8.0)]).len(), 12);
    }
}
