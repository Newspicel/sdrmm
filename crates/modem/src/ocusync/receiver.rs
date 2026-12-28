use std::f32::consts::TAU;

use num_complex::Complex;
use sdrmm_dsp::{IqDcBlocker, math::complex::mean_power, math::fft::Transform, power_db};

use super::{
    BURST, CARRIER_HZ, CARRIERS, DATA_SYMBOLS, FFT, FIRST_REFERENCE, FIRST_ROOT, Frame, HALF,
    PREFIX, RATE_HZ, SECOND_REFERENCE, SECOND_ROOT, SYMBOL, SYMBOL_STARTS, Sink,
    acquire::{Acquire, Candidate, LOOKBACK, STRIDE},
    bin, carrier,
    coding::{CHANNEL_BITS, Decoder},
    reference,
};
use crate::wifi::{Grid, Points};

const DC_CORNER_HZ: f64 = 777.0;
/// Whole carriers a burst may sit off the centre: 20 ppm at 5.8 GHz and some room.
const MAX_SHIFT: i32 = 10;
/// Samples each transform starts ahead of the symbol, for echoes and a loose start.
const BACKOFF: usize = 8;
/// How much of the first reference has to match.
const REFERENCE_THRESHOLD: f32 = 0.2;
/// How far the slopes of the two references may lie apart, in radians per carrier.
const SLOPE_TOLERANCE: f32 = 0.1;
/// Carriers on each side that share one channel estimate.
const SMOOTHING: usize = 4;
const LEVEL_FLOOR_DBFS: f32 = -200.0;
const POINT_RATE_HZ: f64 = RATE_HZ / (FFT + PREFIX) as f64 * CARRIERS as f64;
/// The neighbours of the first reference, which tell whole-carrier shifts apart.
const PROBES: [usize; 2] = [1, 3];

type Spectrum = [Complex<f32>; FFT];
type Carriers = [Complex<f32>; CARRIERS];

const SILENT: Complex<f32> = Complex::new(0.0, 0.0);

pub struct Receiver {
    dc: IqDcBlocker,
    history: Vec<Complex<f32>>,
    consumed: u64,
    acquire: Acquire,
    burst: Box<Burst>,
    decoder: Decoder,
    rejected: u32,
}

/// One burst's symbols in the frequency domain and what reading them takes.
struct Burst {
    fft: Transform,
    references: [Vec<Complex<f32>>; 2],
    spectra: Vec<Spectrum>,
    raw: Carriers,
    channel: Carriers,
    points: Vec<Complex<f32>>,
    soft: Vec<f32>,
}

fn direction(value: Complex<f32>) -> Complex<f32> {
    let size = value.norm();
    if size > 0.0 { value / size } else { SILENT }
}

#[derive(Clone, Copy)]
struct Tuning {
    shift: i32,
    /// Phase the whole symbol turns by per sample, left over after the coarse correction.
    drift: f32,
    /// Whether both references put the burst at the same time. One on another frequency
    /// passes for either, each at a time of its own.
    whole: bool,
}

impl Default for Receiver {
    fn default() -> Self {
        Self::new()
    }
}

impl Receiver {
    #[must_use]
    pub fn new() -> Self {
        Self {
            dc: IqDcBlocker::new(RATE_HZ, DC_CORNER_HZ),
            history: Vec::new(),
            consumed: 0,
            acquire: Acquire::default(),
            burst: Box::new(Burst::new()),
            decoder: Decoder::new(),
            rejected: 0,
        }
    }

    /// Holds room for blocks of up to `block` samples, so the first one grows nothing.
    #[must_use]
    pub fn holding(mut self, block: usize) -> Self {
        let samples = LOOKBACK + STRIDE + block;
        self.history.reserve(samples);
        self.acquire.hold(samples);
        self
    }

    pub fn reset(&mut self) {
        self.dc.reset();
        self.history.clear();
        self.consumed = 0;
        self.acquire.reset();
    }

    /// Bursts found whose checksum failed.
    #[must_use]
    pub fn rejected(&self) -> u32 {
        self.rejected
    }

    pub fn process(&mut self, iq: &[Complex<f32>], sink: &mut impl Sink) {
        let fresh = self.history.len();
        self.history.extend_from_slice(iq);
        self.dc.process(&mut self.history[fresh..]);
        self.acquire.extend(&self.history);
        while let Some(candidate) = self.acquire.next() {
            self.attempt(candidate, sink);
        }
        let done = self.acquire.trim();
        self.history.drain(..done);
        self.consumed += done as u64;
    }

    fn attempt(&mut self, candidate: Candidate, sink: &mut impl Sink) {
        let near = [
            candidate.start.checked_sub(SYMBOL),
            Some(candidate.start + SYMBOL),
        ];
        let Some((start, _)) = std::iter::once(candidate.start)
            .chain(near.into_iter().flatten())
            .filter_map(|start| {
                let samples = self.history.get(start..start + BURST)?;
                Some((start, self.burst.find(samples, candidate.fraction)))
            })
            .filter(|&(_, heard)| heard >= REFERENCE_THRESHOLD)
            .max_by(|(_, a), (_, b)| a.total_cmp(b))
        else {
            return;
        };
        let samples = &self.history[start..start + BURST];
        let tuning = self.burst.read(samples, candidate.fraction);
        let Some(payload) = self.decoder.decode(&mut self.burst.soft) else {
            self.rejected = self.rejected.saturating_add(u32::from(tuning.whole));
            return;
        };
        let residual = tuning.drift * FFT as f32 / TAU;
        let carriers = f64::from(candidate.fraction + residual) + f64::from(tuning.shift);
        let offset_hz = carriers * CARRIER_HZ;
        sink.frame(Frame {
            payload,
            level_dbfs: power_db(mean_power(samples), LEVEL_FLOOR_DBFS),
            offset_hz,
            sample: self.consumed + start as u64,
        });
        sink.points(Points {
            symbols: &self.burst.points,
            grid: Grid::Qpsk,
            rate_hz: POINT_RATE_HZ,
            offset_hz,
            multicarrier: true,
        });
        self.acquire.skip(start);
    }
}

impl Burst {
    fn new() -> Self {
        Self {
            fft: Transform::forward(FFT),
            references: [reference(FIRST_ROOT), reference(SECOND_ROOT)],
            spectra: vec![[SILENT; FFT]; SYMBOL_STARTS.len()],
            raw: [SILENT; CARRIERS],
            channel: [SILENT; CARRIERS],
            points: Vec::with_capacity(CARRIERS * DATA_SYMBOLS.len()),
            soft: Vec::with_capacity(CHANNEL_BITS),
        }
    }

    /// How well the first reference sits where a burst at the start of `samples` has it.
    fn find(&mut self, samples: &[Complex<f32>], fraction: f32) -> f32 {
        self.transform(FIRST_REFERENCE, samples, fraction);
        (-MAX_SHIFT..=MAX_SHIFT)
            .map(|shift| self.estimate(FIRST_REFERENCE, 0, shift).1)
            .fold(0.0, f32::max)
    }

    /// Fills the soft bits.
    fn read(&mut self, samples: &[Complex<f32>], fraction: f32) -> Tuning {
        for symbol in 0..SYMBOL_STARTS.len() {
            self.transform(symbol, samples, fraction);
        }
        let mut best = (0, 0.0);
        for shift in -MAX_SHIFT..=MAX_SHIFT {
            let consistency = self.consistency(shift);
            if consistency > best.1 {
                best = (shift, consistency);
            }
        }
        let tuning = self.tune(best.0);
        self.demodulate(tuning);
        tuning
    }

    fn transform(&mut self, symbol: usize, samples: &[Complex<f32>], fraction: f32) {
        let start = SYMBOL_STARTS[symbol] + PREFIX - BACKOFF;
        let spectrum = &mut self.spectra[symbol];
        let step = Complex::from_polar(1.0, -TAU * fraction / FFT as f32);
        let mut turn = Complex::from_polar(1.0, -TAU * fraction * start as f32 / FFT as f32);
        for (slot, &sample) in spectrum.iter_mut().zip(&samples[start..start + FFT]) {
            *slot = sample * turn;
            turn *= step;
        }
        self.fft.process(spectrum);
    }

    /// Reads a reference as a raw channel estimate and gives its slope and how well it matched,
    /// every carrier counting the same so a narrow signal cannot pass for a reference.
    fn estimate(&mut self, symbol: usize, which: usize, shift: i32) -> (f32, f32) {
        let spectrum = &self.spectra[symbol];
        for (index, (slot, sent)) in self.raw.iter_mut().zip(&self.references[which]).enumerate() {
            *slot = spectrum[bin(carrier(index) + shift)] * sent.conj();
        }
        let (low, high) = self.raw.split_at(HALF);
        let (turned, agreed) = [low, high]
            .iter()
            .flat_map(|side| side.windows(2))
            .map(|pair| pair[1] * pair[0].conj())
            .fold((SILENT, SILENT), |(turned, agreed), turn| {
                (turned + turn, agreed + direction(turn))
            });
        (turned.arg(), agreed.norm() / CARRIERS as f32)
    }

    /// Averages the raw estimate over neighbouring carriers along its slope.
    fn smooth(&mut self, slope: f32) {
        let level = |index: usize| Complex::from_polar(1.0, -slope * carrier(index) as f32);
        for (index, value) in self.raw.iter_mut().enumerate() {
            *value *= level(index);
        }
        for (index, slot) in self.channel.iter_mut().enumerate() {
            let near = index.saturating_sub(SMOOTHING)..(index + SMOOTHING + 1).min(CARRIERS);
            let sum: Complex<f32> = self.raw[near].iter().sum();
            *slot = sum * level(index).conj();
        }
    }

    /// How much the data beside the first reference looks like QPSK at a whole-carrier shift.
    fn consistency(&mut self, shift: i32) -> f32 {
        let (slope, _) = self.estimate(FIRST_REFERENCE, 0, shift);
        self.smooth(slope);
        let (sum, weight) = PROBES
            .iter()
            .flat_map(|&symbol| self.equalized(symbol, shift, 0.0))
            .fold((SILENT, 0.0f32), |(sum, weight), point| {
                let square = point * point;
                let fourth = square * square;
                let size = point.norm();
                (sum + direction(fourth) * size, weight + size)
            });
        if weight > 0.0 {
            sum.norm() / weight
        } else {
            0.0
        }
    }

    fn equalized(
        &self,
        symbol: usize,
        shift: i32,
        drift: f32,
    ) -> impl Iterator<Item = Complex<f32>> + '_ {
        let spectrum = &self.spectra[symbol];
        let turn = turn_since_reference(symbol, shift, drift);
        self.channel
            .iter()
            .enumerate()
            .map(move |(index, channel)| {
                spectrum[bin(carrier(index) + shift)] * channel.conj() * turn
            })
    }

    /// Joins both references into the final channel estimate.
    fn tune(&mut self, shift: i32) -> Tuning {
        let (later, matched) = self.estimate(SECOND_REFERENCE, 1, shift);
        let second = self.raw;
        let (slope, _) = self.estimate(FIRST_REFERENCE, 0, shift);
        let turn = turn_since_reference(SECOND_REFERENCE, shift, 0.0);
        let between: Complex<f32> = second
            .iter()
            .zip(&self.raw)
            .map(|(second, first)| second * turn * first.conj())
            .sum();
        let phase = between.arg();
        let turn = turn * Complex::from_polar(1.0, -phase);
        for (first, second) in self.raw.iter_mut().zip(second) {
            *first += second * turn;
        }
        self.smooth(slope);
        let apart = Complex::from_polar(1.0, later - slope).arg();
        let span = SYMBOL_STARTS[SECOND_REFERENCE] - SYMBOL_STARTS[FIRST_REFERENCE];
        Tuning {
            shift,
            drift: phase / span as f32,
            whole: matched >= REFERENCE_THRESHOLD && apart.abs() <= SLOPE_TOLERANCE,
        }
    }

    fn demodulate(&mut self, tuning: Tuning) {
        let mut points = std::mem::take(&mut self.points);
        points.clear();
        for symbol in DATA_SYMBOLS {
            points.extend(self.equalized(symbol, tuning.shift, tuning.drift));
        }
        self.soft.clear();
        self.soft
            .extend(points.iter().flat_map(|point| [-point.re, -point.im]));
        let total: f32 = points.iter().map(|point| point.norm()).sum();
        let mean = total / points.len() as f32;
        if mean > 0.0 {
            for point in &mut points {
                *point /= mean;
            }
        }
        self.points = points;
    }
}

/// Undoes what a whole-carrier shift and the drift turn a symbol by since the first
/// reference.
fn turn_since_reference(symbol: usize, shift: i32, drift: f32) -> Complex<f32> {
    let since = SYMBOL_STARTS[symbol] as i32 - SYMBOL_STARTS[FIRST_REFERENCE] as i32;
    let wrapped = (shift * since).rem_euclid(FFT as i32);
    Complex::from_polar(
        1.0,
        -TAU * wrapped as f32 / FFT as f32 - drift * since as f32,
    )
}
