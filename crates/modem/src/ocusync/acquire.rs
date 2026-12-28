use num_complex::Complex;

use super::{BURST, FFT, PREFIX, SYMBOL, SYMBOL_STARTS};

/// Samples per step of the search. Every symbol starts on a whole number of steps.
pub(super) const STRIDE: usize = 4;
const WINDOW: usize = PREFIX / STRIDE;
/// Share of the prefix energy that has to repeat, squared.
const THRESHOLD: f32 = 0.2 * 0.2;
/// Steps without a better match before the best one is taken.
const HOLD: usize = 2 * SYMBOL / STRIDE;
/// Steps a burst reaches past its start.
const REACH: usize = SYMBOL_STARTS[7] / STRIDE;

/// The most history a search looks back on.
pub(super) const LOOKBACK: usize = SYMBOL + BURST + 2 * HOLD * STRIDE;

#[derive(Clone, Copy, Default)]
struct Match {
    repeat: Complex<f32>,
    energy: f32,
}

impl Match {
    fn add(self, other: Self) -> Self {
        Self {
            repeat: self.repeat + other.repeat,
            energy: self.energy + other.energy,
        }
    }

    fn repeats(self) -> bool {
        self.repeat.norm_sqr() > THRESHOLD * self.energy * self.energy
    }

    /// The power that repeats, so a window half off the burst falls behind one full of it.
    fn power(self) -> f32 {
        self.repeat.norm_sqr() / self.energy
    }
}

/// A burst, perhaps found one symbol early or late.
#[derive(Clone, Copy)]
pub(super) struct Candidate {
    pub start: usize,
    /// Offset from the centre in carriers, within half of one.
    pub fraction: f32,
}

#[derive(Clone, Copy)]
struct Best {
    step: usize,
    power: f32,
    fraction: f32,
}

/// Finds bursts by the cyclic prefixes of all eight symbols at once.
#[derive(Default)]
pub(super) struct Acquire {
    steps: Vec<Match>,
    windows: Vec<Match>,
    cursor: usize,
    best: Option<Best>,
}

impl Acquire {
    pub(super) fn hold(&mut self, samples: usize) {
        self.steps.reserve(samples / STRIDE + 1);
        self.windows.reserve(samples / STRIDE + 1);
    }

    pub(super) fn reset(&mut self) {
        self.steps.clear();
        self.windows.clear();
        self.cursor = 0;
        self.best = None;
    }

    pub(super) fn extend(&mut self, history: &[Complex<f32>]) {
        while (self.steps.len() + 1) * STRIDE + FFT <= history.len() {
            let at = self.steps.len() * STRIDE;
            self.steps.push(measure(
                &history[at..at + STRIDE],
                &history[at + FFT..at + FFT + STRIDE],
            ));
        }
        while self.windows.len() + WINDOW <= self.steps.len() {
            let at = self.windows.len();
            self.windows.push(
                self.steps[at..at + WINDOW]
                    .iter()
                    .fold(Match::default(), |sum, &step| sum.add(step)),
            );
        }
    }

    pub(super) fn next(&mut self) -> Option<Candidate> {
        while self.cursor + REACH < self.windows.len() {
            let step = self.cursor;
            self.cursor += 1;
            let found = SYMBOL_STARTS.iter().fold(Match::default(), |sum, start| {
                sum.add(self.windows[step + start / STRIDE])
            });
            if found.repeats() && self.best.is_none_or(|best| found.power() > best.power) {
                self.best = Some(Best {
                    step,
                    power: found.power(),
                    fraction: found.repeat.arg() / std::f32::consts::TAU,
                });
            }
            if let Some(best) = self.best.take_if(|best| step - best.step >= HOLD) {
                return Some(Candidate {
                    start: best.step * STRIDE,
                    fraction: best.fraction,
                });
            }
        }
        None
    }

    /// Goes on after a burst that started at `start`.
    pub(super) fn skip(&mut self, start: usize) {
        self.cursor = self.cursor.max((start + BURST) / STRIDE);
        self.best = None;
    }

    /// Forgets what no open search needs and says how many samples that frees.
    pub(super) fn trim(&mut self) -> usize {
        let kept = self.best.map_or(self.cursor, |best| best.step);
        let steps = kept.saturating_sub(SYMBOL / STRIDE).min(self.windows.len());
        self.steps.drain(..steps);
        self.windows.drain(..steps);
        self.cursor -= steps;
        if let Some(best) = &mut self.best {
            best.step -= steps;
        }
        steps * STRIDE
    }
}

fn measure(early: &[Complex<f32>], late: &[Complex<f32>]) -> Match {
    early
        .iter()
        .zip(late)
        .fold(Match::default(), |sum, (&early, &late)| {
            sum.add(Match {
                repeat: late * early.conj(),
                energy: f32::midpoint(early.norm_sqr(), late.norm_sqr()),
            })
        })
}
