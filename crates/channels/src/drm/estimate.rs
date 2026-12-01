use std::f32::consts::{PI, SQRT_2};

use num_complex::Complex;

use super::mode::Robustness;

#[derive(Clone, Copy, Debug, Default)]
struct Occurrence {
    time: u64,
    value: Complex<f32>,
    seen: bool,
}

pub struct Estimator {
    mode: Robustness,
    low: i32,
    width: usize,
    pilot_low: i32,
    pilot_high: i32,
    /// The gain references of every symbol end to end, as their place in `grid` and value.
    pilots: Vec<(usize, Complex<f32>)>,
    /// Where each symbol's references start in `pilots`, and where the last end.
    starts: Vec<usize>,
    grid: Vec<i32>,
    latest: Vec<Occurrence>,
    previous: Vec<Occurrence>,
    ring: Vec<Complex<f32>>,
    ring_symbols: Vec<usize>,
    channel: Vec<Complex<f32>>,
    response: Vec<Complex<f32>>,
    time: u64,
    pub equalized: Vec<Complex<f32>>,
    pub weights: Vec<f32>,
    pub symbol: usize,
}

fn reference(mode: Robustness, occupancy: u8, symbol: usize, k: i32) -> Complex<f32> {
    let amplitude = if mode.boosted(occupancy).contains(&k) {
        2.0
    } else {
        SQRT_2
    };
    let phase = mode.pilot_phase(symbol, k);
    Complex::from_polar(amplitude, 2.0 * PI * f32::from(phase) / 1024.0)
}

impl Estimator {
    /// An estimator for `mode` at `occupancy`, with room for any occupancy of the mode.
    #[must_use]
    pub fn new(mode: Robustness, occupancy: u8) -> Self {
        let (low, _) = mode.span();
        let width = mode.width();
        let (x, y, _) = mode.gain_grid();
        let grid = width / x as usize + 1;
        let depth = y as usize;
        let mut estimator = Self {
            mode,
            low,
            width,
            pilot_low: 0,
            pilot_high: 0,
            pilots: Vec::with_capacity(mode.symbols() * grid),
            starts: Vec::with_capacity(mode.symbols() + 1),
            grid: Vec::with_capacity(grid),
            latest: Vec::with_capacity(grid),
            previous: Vec::with_capacity(grid),
            ring: vec![Complex::default(); depth * width],
            ring_symbols: vec![0; depth],
            channel: vec![Complex::default(); width],
            response: Vec::with_capacity(grid),
            time: 0,
            equalized: vec![Complex::default(); width],
            weights: vec![0.0; width],
            symbol: 0,
        };
        estimator.set_occupancy(occupancy);
        estimator
    }

    /// Starts over on `occupancy`, in the room held: its gain references laid anew and
    /// everything heard forgotten.
    pub fn set_occupancy(&mut self, occupancy: u8) {
        let mode = self.mode;
        let (x, _, k0) = mode.gain_grid();
        let widest = mode.carriers(mode.widest()).unwrap_or_else(|| mode.span());
        (self.pilot_low, self.pilot_high) = mode.carriers(occupancy).unwrap_or(widest);
        self.grid.clear();
        self.grid
            .extend((self.pilot_low..=self.pilot_high).filter(|k| (k - k0).rem_euclid(x) == 0));
        self.pilots.clear();
        self.starts.clear();
        for symbol in 0..mode.symbols() {
            self.starts.push(self.pilots.len());
            let references = self.grid.iter().enumerate();
            let references = references.filter(|&(_, &k)| mode.is_gain_ref(symbol, k));
            self.pilots.extend(
                references.map(|(index, &k)| (index, reference(mode, occupancy, symbol, k))),
            );
        }
        self.starts.push(self.pilots.len());
        self.latest.clear();
        self.latest.resize(self.grid.len(), Occurrence::default());
        self.previous.clear();
        self.previous.resize(self.grid.len(), Occurrence::default());
        self.ring.fill(Complex::default());
        self.ring_symbols.fill(0);
        self.channel.fill(Complex::default());
        self.response.clear();
        self.time = 0;
        self.equalized.fill(Complex::default());
        self.weights.fill(0.0);
        self.symbol = 0;
    }

    pub fn reset(&mut self) {
        self.latest.fill(Occurrence::default());
        self.previous.fill(Occurrence::default());
        self.time = 0;
    }

    fn depth(&self) -> usize {
        self.mode.gain_grid().1 as usize
    }

    pub fn push(&mut self, bins: &[Complex<f32>], symbol: usize) -> bool {
        let depth = self.depth();
        let slot = (self.time % depth as u64) as usize;
        self.ring[slot * self.width..(slot + 1) * self.width].copy_from_slice(bins);
        self.ring_symbols[slot] = symbol;
        let symbol_slot = symbol % self.mode.symbols();
        let references = self.starts[symbol_slot]..self.starts[symbol_slot + 1];
        for &(index, reference) in &self.pilots[references] {
            let k = self.grid[index];
            let value = bins[(k - self.low) as usize] / reference;
            self.previous[index] = self.latest[index];
            self.latest[index] = Occurrence {
                time: self.time,
                value,
                seen: true,
            };
        }
        self.time += 1;
        if self.time < depth as u64 {
            return false;
        }
        let target = self.time - depth as u64;
        self.interpolate_time(target);
        self.interpolate_frequency();
        let slot = (target % depth as u64) as usize;
        self.symbol = self.ring_symbols[slot];
        for index in 0..self.width {
            let channel = self.channel[index];
            let power = channel.norm_sqr();
            let raw = self.ring[slot * self.width + index];
            self.equalized[index] = if power > f32::EPSILON {
                raw / channel
            } else {
                Complex::default()
            };
            self.weights[index] = power;
        }
        true
    }

    fn interpolate_time(&mut self, target: u64) {
        self.response.clear();
        for (latest, previous) in self.latest.iter().zip(&self.previous) {
            let value = match (latest.seen, previous.seen) {
                (true, true) if latest.time > previous.time && latest.time > target => {
                    let fraction = (target.saturating_sub(previous.time)) as f32
                        / (latest.time - previous.time) as f32;
                    previous.value + (latest.value - previous.value) * fraction
                }
                (true, _) => latest.value,
                _ => Complex::default(),
            };
            self.response.push(value);
        }
    }

    fn interpolate_frequency(&mut self) {
        let (x, _, _) = self.mode.gain_grid();
        let slope: Complex<f32> = self
            .response
            .windows(2)
            .map(|pair| pair[1] * pair[0].conj())
            .sum();
        let step = if slope.norm() > f32::EPSILON {
            slope.arg()
        } else {
            0.0
        };
        let last = self.grid.len().saturating_sub(1);
        for (index, channel) in self.channel.iter_mut().enumerate() {
            let k = self.low + index as i32;
            let position =
                (k - self.grid.first().copied().unwrap_or(self.pilot_low)) as f32 / x as f32;
            let clamped = position.clamp(0.0, last as f32);
            let lower = (clamped.floor() as usize).min(last);
            let upper = (lower + 1).min(last);
            let fraction = clamped - lower as f32;
            let derotate = |grid: usize| {
                self.response.get(grid).copied().unwrap_or_default()
                    * Complex::from_polar(1.0, -step * grid as f32)
            };
            let base = derotate(lower) * (1.0 - fraction) + derotate(upper) * fraction;
            *channel = base * Complex::from_polar(1.0, step * position);
            if k < self.pilot_low - x || k > self.pilot_high + x {
                *channel = Complex::default();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bins(width: usize, time: usize) -> Vec<Complex<f32>> {
        (0..width)
            .map(|k| Complex::from_polar(1.0, 0.01 * k as f32 + 0.3 * time as f32))
            .collect()
    }

    fn heard(estimator: &mut Estimator, symbols: usize) -> Vec<(bool, Vec<Complex<f32>>)> {
        (0..symbols)
            .map(|time| {
                let ready = estimator.push(&bins(estimator.width, time), time);
                (ready, estimator.equalized.clone())
            })
            .collect()
    }

    #[test]
    fn a_new_occupancy_is_laid_in_the_room_held_and_hears_as_a_fresh_estimator() {
        for mode in Robustness::ALL {
            let symbols = 2 * mode.symbols();
            let mut kept = Estimator::new(mode, mode.widest());
            heard(&mut kept, symbols);
            for occupancy in 0..8 {
                sdrmm_test_support::assert_no_alloc("a new occupancy", || {
                    kept.set_occupancy(occupancy);
                });
                let mut fresh = Estimator::new(mode, occupancy);
                assert_eq!(
                    heard(&mut kept, symbols),
                    heard(&mut fresh, symbols),
                    "{mode:?} {occupancy}"
                );
            }
        }
    }

    #[test]
    fn a_symbol_is_equalised_without_allocating() {
        let mode = Robustness::B;
        let mut estimator = Estimator::new(mode, 3);
        let bins = bins(estimator.width, 0);
        sdrmm_test_support::assert_no_alloc("equalising", || {
            for symbol in 0..3 * mode.symbols() {
                estimator.push(&bins, symbol);
            }
        });
    }
}
