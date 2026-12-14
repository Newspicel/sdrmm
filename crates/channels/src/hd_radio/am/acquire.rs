use std::f32::consts::{FRAC_PI_2, TAU};

use num_complex::Complex;
use sdrmm_dsp::{design_lowpass, math::fft::Transform};

use super::layout::{BLOCK, CENTRE, CP, FFT, INPUT_RATE_HZ, PIDS_OUTER, SYMBOL};

/// One block of symbols and one more, so a block found anywhere in the window still fits.
const WINDOW: usize = SYMBOL * (BLOCK + 1);
const SEARCH_TAPS: usize = 63;
/// The search filter passes the secondary and primary sidebands, clear of the analog audio.
const SIDEBAND_CENTRE_HZ: f64 = 10_000.0;
const SIDEBAND_HALF_WIDTH_HZ: f64 = 4_800.0;
const SEARCH_DELAY: usize = (SEARCH_TAPS - 1) / 2;
/// Where the folded symbol starts in the transform, so the window sits centred on the symbol
/// with half the cyclic extension either side (nrsc5 acquire.c).
const FOLD: usize = (FFT - CP) / 2;
/// The middle of a block in symbols, about which the carrier's phase is fitted.
const MIDDLE: f32 = (BLOCK - 1) as f32 / 2.0;

/// Collects one block of input, finds where its symbols start, and transforms each symbol
/// with the analog carrier held at zero phase: symbol timing from the cyclic prefix until the
/// training symbols track it, whole subcarriers of offset from where the carrier stands, and
/// the rest from how fast the carrier's phase turns (nrsc5 acquire.c).
pub struct Acquire {
    window: Vec<Complex<f32>>,
    filled: usize,
    filtered: Vec<Complex<f32>>,
    search: Vec<f32>,
    sums: Vec<Complex<f32>>,
    shape: Vec<f32>,
    transform: Transform,
    folded: Vec<Complex<f32>>,
    carrier: [Complex<f32>; BLOCK],
    magnitudes: Vec<f32>,
    phase: Complex<f32>,
    angle: f32,
    cfo: i32,
    keep_extra: usize,
}

impl Acquire {
    pub fn new() -> Self {
        Self {
            window: vec![Complex::default(); WINDOW],
            filled: 0,
            filtered: vec![Complex::default(); WINDOW],
            search: search_taps(),
            sums: vec![Complex::default(); SYMBOL],
            shape: shape(),
            transform: Transform::forward(FFT),
            folded: vec![Complex::default(); FFT],
            carrier: [Complex::default(); BLOCK],
            magnitudes: vec![0.0; FFT],
            phase: Complex::new(1.0, 0.0),
            angle: 0.0,
            cfo: 0,
            keep_extra: 0,
        }
    }

    /// Takes samples until the window is full; returns how many it took.
    pub fn push(&mut self, iq: &[Complex<f32>]) -> usize {
        let take = (WINDOW - self.filled).min(iq.len());
        self.window[self.filled..self.filled + take].copy_from_slice(&iq[..take]);
        self.filled += take;
        take
    }

    pub const fn full(&self) -> bool {
        self.filled == WINDOW
    }

    /// Starts the next block `symbols` symbols earlier than timing alone would.
    pub fn delay(&mut self, symbols: usize) {
        self.keep_extra = symbols * SYMBOL;
    }

    /// The signal's offset from the channel frequency, in Hz.
    pub fn offset_hz(&self) -> f64 {
        let angle = f64::from(self.angle) - f64::from(TAU) * f64::from(self.cfo);
        -angle * INPUT_RATE_HZ / (f64::from(TAU) * FFT as f64)
    }

    /// Transforms the window's block into `bins`, `BLOCK` symbols per subcarrier, centred.
    /// `tracking` holds the training symbols' timing correction while locked; without it the
    /// cyclic prefix sets the timing and the carrier's place the whole-subcarrier offset.
    pub fn process(&mut self, tracking: Option<i32>, bins: &mut [Complex<f32>]) {
        let start = match tracking {
            Some(samples) => (SYMBOL / 2) as i32 + samples,
            None => self.search_prefix(),
        }
        .clamp(0, SYMBOL as i32 - 1);
        let step = (SYMBOL / 2) as i32 - start;
        let angle = self.angle - TAU * self.cfo as f32;
        self.phase *= Complex::from_polar(1.0, -(step as f32) * angle / FFT as f32);
        let increment = Complex::from_polar(1.0, angle / FFT as f32);
        for symbol in 0..BLOCK {
            self.fold(symbol * SYMBOL + start as usize, increment);
            self.transform.process(&mut self.folded);
            for (bin, value) in self.folded.iter().enumerate() {
                bins[((bin + FFT / 2) % FFT) * BLOCK + symbol] = *value;
            }
        }
        let moved = tracking.is_none() && self.centre_carrier(bins);
        let slope = self.hold_carrier(bins);
        if !moved {
            self.angle -= slope * FFT as f32 / SYMBOL as f32;
        }
        let keep = SYMBOL as i32 + step + self.keep_extra as i32;
        let keep = keep.clamp(0, WINDOW as i32) as usize;
        self.keep_extra = 0;
        self.window.copy_within(WINDOW - keep.., 0);
        self.filled = keep;
    }

    fn fold(&mut self, from: usize, increment: Complex<f32>) {
        for (offset, &raw) in self.window[from..from + SYMBOL].iter().enumerate() {
            let sample = self.phase * raw;
            let at = (offset + FOLD) % FFT;
            if offset < CP {
                self.folded[at] = sample * self.shape[offset];
            } else if offset < FFT {
                self.folded[at] = sample;
            } else {
                self.folded[at] += sample * self.shape[offset];
            }
            self.phase *= increment;
        }
        self.phase /= self.phase.norm();
    }

    /// Moves the strongest subcarrier near the middle, the analog carrier, onto the centre;
    /// returns whether it moved.
    fn centre_carrier(&mut self, bins: &[Complex<f32>]) -> bool {
        self.magnitudes.fill(0.0);
        for carrier in CENTRE - PIDS_OUTER..=CENTRE + PIDS_OUTER {
            self.magnitudes[carrier] = (0..BLOCK)
                .map(|symbol| bins[carrier * BLOCK + symbol].norm())
                .sum();
        }
        let strongest = (CENTRE - PIDS_OUTER..=CENTRE + PIDS_OUTER)
            .max_by(|&a, &b| self.magnitudes[a].total_cmp(&self.magnitudes[b]))
            .unwrap_or(CENTRE);
        let bins = strongest as i32 - CENTRE as i32;
        self.cfo += bins;
        bins != 0
    }

    /// Turns each symbol so the carrier's fitted phase is zero; returns the phase it gains a
    /// symbol, the frequency left over.
    fn hold_carrier(&mut self, bins: &mut [Complex<f32>]) -> f32 {
        let row = CENTRE * BLOCK;
        self.carrier.copy_from_slice(&bins[row..row + BLOCK]);
        let mut unwrapped = [0.0f32; BLOCK];
        let mut phase = self.carrier[0].arg();
        unwrapped[0] = phase;
        for symbol in 1..BLOCK {
            phase += (self.carrier[symbol] * self.carrier[symbol - 1].conj()).arg();
            unwrapped[symbol] = phase;
        }
        let mean = unwrapped.iter().sum::<f32>() / BLOCK as f32;
        let (mut sum_xy, mut sum_x2) = (0.0f32, 0.0f32);
        for (symbol, &y) in unwrapped.iter().enumerate() {
            let x = symbol as f32 - MIDDLE;
            sum_xy += x * y;
            sum_x2 += x * x;
        }
        let slope = sum_xy / sum_x2;
        for symbol in 0..BLOCK {
            let turn = Complex::from_polar(1.0, -(mean + slope * (symbol as f32 - MIDDLE)));
            for carrier in 0..FFT {
                bins[carrier * BLOCK + symbol] *= turn;
            }
        }
        slope
    }

    /// The block start the cyclic prefixes agree on.
    fn search_prefix(&mut self) -> i32 {
        self.filter();
        self.sums.fill(Complex::default());
        for (offset, sum) in self.sums.iter_mut().enumerate() {
            for symbol in 0..BLOCK {
                let at = offset + symbol * SYMBOL;
                *sum += self.filtered[at] * self.filtered[at + FFT].conj();
            }
        }
        let mut best = (-1.0f32, 0usize);
        for offset in 0..SYMBOL {
            let value: Complex<f32> = (0..CP)
                .map(|j| self.sums[(offset + j) % SYMBOL] * self.shape[j] * self.shape[j + FFT])
                .sum();
            if value.norm_sqr() > best.0 {
                best = (value.norm_sqr(), offset);
            }
        }
        ((best.1 + SYMBOL - SEARCH_DELAY) % SYMBOL) as i32
    }

    fn filter(&mut self) {
        for (at, out) in self.filtered.iter_mut().enumerate() {
            let reach = (at + 1).min(SEARCH_TAPS);
            *out = (0..reach)
                .map(|tap| self.window[at - tap] * self.search[tap])
                .sum();
        }
    }
}

/// The raised-sine edges each symbol is shaped with, so folding the cyclic extension back
/// onto the symbol sums to one.
fn shape() -> Vec<f32> {
    (0..SYMBOL)
        .map(|i| {
            if i < CP {
                (FRAC_PI_2 * i as f32 / CP as f32).sin()
            } else if i < FFT {
                1.0
            } else {
                (FRAC_PI_2 * (i - FFT) as f32 / CP as f32).cos()
            }
        })
        .collect()
}

fn search_taps() -> Vec<f32> {
    let centre = SIDEBAND_CENTRE_HZ / INPUT_RATE_HZ;
    design_lowpass(SEARCH_TAPS, SIDEBAND_HALF_WIDTH_HZ / INPUT_RATE_HZ)
        .iter()
        .enumerate()
        .map(|(k, &tap)| {
            let t = k as f64 - SEARCH_DELAY as f64;
            (2.0 * (std::f64::consts::TAU * centre * t).cos() * f64::from(tap)) as f32
        })
        .collect()
}
