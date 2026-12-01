use super::HeadingSample;
use crate::math::special::{norm_deg, wrap_deg};

const HEADING_CAPACITY: usize = 2048;
/// How far from its nearest heading a level may be placed between two headings.
const HEADING_REACH_S: f64 = 0.5;

/// Where a moment falls among the headings held.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Placed {
    /// The unwrapped heading and its sigma at that moment.
    At(f64, f32),
    /// Newer than every heading: the one that covers it may still come in.
    Ahead,
    /// No heading lies close enough, and none that comes later can.
    Never,
}

/// Recent headings, unwrapped so a turn through north keeps counting instead of jumping back.
pub(super) struct HeadingRing {
    t: [f64; HEADING_CAPACITY],
    heading: [f64; HEADING_CAPACITY],
    sigma: [f32; HEADING_CAPACITY],
    start: usize,
    len: usize,
    last_raw: f64,
    pub(super) stale: u64,
}

impl HeadingRing {
    pub(super) fn new() -> Self {
        Self {
            t: [0.0; HEADING_CAPACITY],
            heading: [0.0; HEADING_CAPACITY],
            sigma: [0.0; HEADING_CAPACITY],
            start: 0,
            len: 0,
            last_raw: 0.0,
            stale: 0,
        }
    }

    pub(super) fn clear(&mut self) {
        self.start = 0;
        self.len = 0;
    }

    pub(super) fn push(&mut self, sample: HeadingSample) {
        let valid = sample.t_s.is_finite() && sample.heading_deg.is_finite();
        let newest = self.len.checked_sub(1).map(|last| self.t[self.slot(last)]);
        if !valid || newest.is_some_and(|newest| sample.t_s <= newest) {
            self.stale += 1;
            return;
        }
        let unwrapped = match self.len.checked_sub(1) {
            None => norm_deg(sample.heading_deg),
            Some(last) => {
                self.heading[self.slot(last)] + wrap_deg(sample.heading_deg - self.last_raw)
            }
        };
        self.last_raw = sample.heading_deg;
        if self.len == HEADING_CAPACITY {
            self.start = (self.start + 1) % HEADING_CAPACITY;
            self.len -= 1;
        }
        let slot = self.slot(self.len);
        self.t[slot] = sample.t_s;
        self.heading[slot] = unwrapped;
        self.sigma[slot] = sample.sigma_deg;
        self.len += 1;
    }

    pub(super) fn place(&self, t_s: f64) -> Placed {
        let Some(last) = self.len.checked_sub(1) else {
            return Placed::Never;
        };
        let (t_first, h_first, s_first) = self.at(0);
        if t_s > self.at(last).0 {
            return Placed::Ahead;
        }
        if t_s <= t_first {
            return if t_first - t_s <= HEADING_REACH_S {
                Placed::At(h_first, s_first)
            } else {
                Placed::Never
            };
        }
        let (mut low, mut high) = (0, last);
        while high - low > 1 {
            let mid = usize::midpoint(low, high);
            if self.at(mid).0 <= t_s {
                low = mid;
            } else {
                high = mid;
            }
        }
        let (t0, h0, s0) = self.at(low);
        let (t1, h1, s1) = self.at(high);
        if (t_s - t0).min(t1 - t_s) > HEADING_REACH_S {
            return Placed::Never;
        }
        let weight = (t_s - t0) / (t1 - t0);
        let sigma = f64::from(s0) + weight * (f64::from(s1) - f64::from(s0));
        Placed::At(h0 + weight * (h1 - h0), sigma as f32)
    }

    fn slot(&self, index: usize) -> usize {
        (self.start + index) % HEADING_CAPACITY
    }

    fn at(&self, index: usize) -> (f64, f64, f32) {
        let slot = self.slot(index);
        (self.t[slot], self.heading[slot], self.sigma[slot])
    }
}
