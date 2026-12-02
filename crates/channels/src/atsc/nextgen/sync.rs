//! Finds a bootstrap in a stream: every bootstrap symbol repeats the tail of its part A one
//! part-A length earlier, and no other ATSC 3.0 symbol repeats at that lag. The four symbols'
//! correlations add coherently, as one carrier offset turns them all alike.

use std::collections::VecDeque;

use num_complex::Complex;

/// Part A, an FFT of 2048 at 6.144 MS/s, at the 6.912 MS/s post-bootstrap rate.
pub const PART_A: usize = 2_304;
/// Part C, the copy of part A's tail.
pub const PART_C: usize = 585;
/// Part B.
pub const PART_B: usize = 567;
/// One bootstrap symbol.
pub const SYMBOL: usize = PART_A + PART_B + PART_C;
/// The bootstrap symbols A/321 version 0 sends.
pub const SYMBOLS: usize = 4;
/// Where each symbol's part C starts, from the start of the bootstrap: symbol 0 is C-A-B, the
/// rest B-C-A.
const PLATEAUS: [usize; SYMBOLS] = [0, SYMBOL + PART_B, 2 * SYMBOL + PART_B, 3 * SYMBOL + PART_B];
const SPAN: usize = PLATEAUS[SYMBOLS - 1] + 1;
/// Correlation, against the energy it could have, that marks a bootstrap. Noise alone scores
/// about `1 / (4 × 585)`; a bootstrap at 0 dB SNR about 0.25.
const THRESHOLD: f64 = 0.12;
/// Samples a score must stay the best for before it is taken. A start one symbol off still
/// lines up three of the four symbols, so the best is only known once every such start passed.
const HOLD: usize = SPAN;

/// A bootstrap found: where it starts and how far the carrier sits off, in radians a sample.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Found {
    pub start: u64,
    pub frequency: f32,
    pub score: f32,
}

#[derive(Clone, Copy, Default)]
struct Window {
    product: Complex<f64>,
    early: f64,
    late: f64,
}

/// The running correlation and the scores it gives, one per sample.
pub struct BootstrapSearch {
    history: VecDeque<Complex<f32>>,
    products: VecDeque<Window>,
    sums: Window,
    windows: VecDeque<Window>,
    next: u64,
    best: Option<Found>,
}

impl Default for BootstrapSearch {
    fn default() -> Self {
        Self::new()
    }
}

impl BootstrapSearch {
    /// Samples behind [`Self::position`] a bootstrap found may start.
    pub const LOOKBACK: usize = SPAN + PART_A + PART_C + HOLD;

    #[must_use]
    pub fn new() -> Self {
        Self {
            history: VecDeque::with_capacity(PART_A + 1),
            products: VecDeque::with_capacity(PART_C + 1),
            sums: Window::default(),
            windows: VecDeque::with_capacity(SPAN + 1),
            next: 0,
            best: None,
        }
    }

    /// Forgets the stream; the next sample pushed is sample `origin`.
    pub fn reset(&mut self, origin: u64) {
        self.history.clear();
        self.products.clear();
        self.sums = Window::default();
        self.windows.clear();
        self.next = origin;
        self.best = None;
    }

    /// Reads `samples`, the stream's samples from `self.next` on, and returns the first
    /// bootstrap that has stayed the best for a whole bootstrap's span.
    pub fn push(&mut self, samples: &[Complex<f32>]) -> Option<Found> {
        for (index, &sample) in samples.iter().enumerate() {
            self.next += 1;
            if let Some(found) = self.step(sample) {
                self.skip(&samples[index + 1..]);
                return Some(found);
            }
        }
        None
    }

    /// The stream position the next sample takes.
    #[must_use]
    pub const fn position(&self) -> u64 {
        self.next
    }

    fn skip(&mut self, rest: &[Complex<f32>]) {
        self.reset(self.next + rest.len() as u64);
    }

    fn step(&mut self, sample: Complex<f32>) -> Option<Found> {
        self.history.push_back(sample);
        if self.history.len() <= PART_A {
            return None;
        }
        let early = self.history.pop_front().unwrap_or_default();
        let product = Window {
            product: Complex::new(f64::from(early.re), f64::from(early.im))
                * Complex::new(f64::from(sample.re), -f64::from(sample.im)),
            early: f64::from(early.norm_sqr()),
            late: f64::from(sample.norm_sqr()),
        };
        self.add(product);
        if self.products.len() < PART_C {
            return None;
        }
        self.windows.push_back(self.sums);
        if self.windows.len() > SPAN {
            self.windows.pop_front();
        }
        if self.windows.len() < SPAN {
            return None;
        }
        self.judge()
    }

    fn add(&mut self, product: Window) {
        self.products.push_back(product);
        self.sums.product += product.product;
        self.sums.early += product.early;
        self.sums.late += product.late;
        if self.products.len() > PART_C
            && let Some(old) = self.products.pop_front()
        {
            self.sums.product -= old.product;
            self.sums.early -= old.early;
            self.sums.late -= old.late;
        }
    }

    /// Scores the bootstrap that would start at the oldest window held, and takes the best
    /// one once no later start has beaten it for `HOLD` samples.
    fn judge(&mut self) -> Option<Found> {
        let start = self.next - (SPAN + PART_A + PART_C - 1) as u64;
        let mut total = Window::default();
        for plateau in PLATEAUS {
            let window = self.windows[plateau];
            total.product += window.product;
            total.early += window.early.max(0.0);
            total.late += window.late.max(0.0);
        }
        let energy = total.early * total.late;
        let score = if energy > 0.0 {
            total.product.norm_sqr() / energy
        } else {
            0.0
        };
        if score >= THRESHOLD && self.best.is_none_or(|best| score > f64::from(best.score)) {
            self.best = Some(Found {
                start,
                frequency: (-total.product.arg() / PART_A as f64) as f32,
                score: score as f32,
            });
        }
        let best = self.best?;
        (start >= best.start + HOLD as u64).then(|| {
            self.best = None;
            best
        })
    }
}

#[cfg(test)]
mod tests;
