use num_complex::Complex;

use super::{MAX_BITS, llr, signed};

/// One axis of a 1D non-uniform constellation (A/322 6.3.4.3, tables C.3.1 to C.3.4): the real
/// part takes the odd label bits `y_1, y_3, ..`, the imaginary part the even ones. On each axis
/// the first bit is the sign and the rest, Gray coded, pick the level: bits `g` give `u_k` with
/// `k = levels - 1 - gray_inverse(g)`. Both signs carry the same labels, so the search runs on
/// `|x|` against the positive levels.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Axis {
    bits: usize,
    levels: Box<[f32]>,
    sorted: Box<[f32]>,
    labels: Box<[u8]>,
    picks: Box<[[Pick; 2]]>,
}

/// For one gap between sorted levels and one bit value: the nearest level holding that value
/// below the gap, above it, and the point between them where the nearer one changes.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pick {
    below: f32,
    above: f32,
    split: f32,
}

impl Pick {
    fn new(below: Option<f32>, above: Option<f32>) -> Self {
        let (below, above) = match (below, above) {
            (Some(below), Some(above)) => (below, above),
            (Some(only), None) | (None, Some(only)) => (only, only),
            (None, None) => (f32::INFINITY, f32::INFINITY),
        };
        Self {
            below,
            above,
            split: f32::midpoint(below, above),
        }
    }

    fn distance(self, x: f32) -> f32 {
        let level = if x < self.split {
            self.below
        } else {
            self.above
        };
        (x - level) * (x - level)
    }
}

impl Axis {
    pub(super) fn new(levels: &[f32]) -> Self {
        let count = levels.len();
        let bits = count.trailing_zeros() as usize;
        let mut order: Vec<(f32, u8)> = levels
            .iter()
            .enumerate()
            .map(|(k, &u)| (u, gray(count - 1 - k) as u8))
            .collect();
        order.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut picks = Vec::with_capacity((count + 1) * bits);
        for gap in 0..=count {
            for j in 0..bits {
                let pick = |value: u8| {
                    let holds = |entry: &&(f32, u8)| entry.1 >> (bits - 1 - j) & 1 == value;
                    let below = order[..gap].iter().rev().find(holds).map(|e| e.0);
                    let above = order[gap..].iter().find(holds).map(|e| e.0);
                    Pick::new(below, above)
                };
                picks.push([pick(0), pick(1)]);
            }
        }
        Self {
            bits,
            levels: levels.into(),
            sorted: order.iter().map(|e| e.0).collect(),
            labels: order.iter().map(|e| e.1).collect(),
            picks: picks.into(),
        }
    }

    fn width(&self) -> usize {
        2 * (self.bits + 1)
    }

    pub(super) fn point(&self, label: u16) -> Complex<f32> {
        let width = self.width();
        Complex::new(
            self.level(axis_bits(label, width, 1)),
            self.level(axis_bits(label, width, 0)),
        )
    }

    fn level(&self, bits: u16) -> f32 {
        let count = self.levels.len();
        let magnitude = self.levels[count - 1 - gray_inverse(usize::from(bits) & (count - 1))];
        if bits >> self.bits & 1 == 1 {
            -magnitude
        } else {
            magnitude
        }
    }

    pub(super) fn nearest(&self, y: Complex<f32>) -> u16 {
        let width = self.width();
        spread(self.nearest_on(y.re), width, 1) | spread(self.nearest_on(y.im), width, 0)
    }

    fn nearest_on(&self, x: f32) -> u16 {
        let fx = x.abs();
        let gap = self.gap(fx);
        let last = self.sorted.len() - 1;
        let at = if gap == 0 {
            0
        } else if gap > last || fx - self.sorted[gap - 1] <= self.sorted[gap] - fx {
            gap - 1
        } else {
            gap
        };
        u16::from(x < 0.0) << self.bits | u16::from(self.labels[at])
    }

    /// Unscaled soft bits in label order.
    pub(super) fn soft(&self, y: Complex<f32>, out: &mut [f32; MAX_BITS]) {
        self.soft_on(y.re, 1, out);
        self.soft_on(y.im, 0, out);
    }

    fn soft_on(&self, x: f32, first: usize, out: &mut [f32; MAX_BITS]) {
        let fx = x.abs();
        let start = self.gap(fx) * self.bits;
        let mut best = f32::INFINITY;
        for (j, [zero, one]) in self.picks[start..start + self.bits].iter().enumerate() {
            let (zero, one) = (zero.distance(fx), one.distance(fx));
            best = best.min(zero.min(one));
            out[first + 2 * (j + 1)] = llr(zero, one);
        }
        let across = fx + self.sorted[0];
        out[first] = signed(x, best, across * across);
    }

    /// How many sorted levels lie at or below `x`, by a branch-free binary search.
    fn gap(&self, x: f32) -> usize {
        let mut gap = 0;
        let mut step = self.sorted.len() / 2;
        while step > 0 {
            gap += usize::from(self.sorted[gap + step - 1] <= x) * step;
            step /= 2;
        }
        gap + usize::from(self.sorted[gap] <= x)
    }
}

fn gray(n: usize) -> usize {
    n ^ (n >> 1)
}

fn gray_inverse(mut g: usize) -> usize {
    let mut shift = g >> 1;
    while shift > 0 {
        g ^= shift;
        shift >>= 1;
    }
    g
}

/// The bits of one axis, sign first, gathered from every other label bit from `y_first`.
fn axis_bits(label: u16, width: usize, first: usize) -> u16 {
    (0..width / 2).fold(0, |bits, n| {
        bits << 1 | (label >> (width - 1 - (2 * n + first)) & 1)
    })
}

/// The inverse of [`axis_bits`].
fn spread(bits: u16, width: usize, first: usize) -> u16 {
    let half = width / 2;
    (0..half).fold(0, |label, n| {
        label | (bits >> (half - 1 - n) & 1) << (width - 1 - (2 * n + first))
    })
}
