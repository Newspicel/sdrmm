use sdrmm_decoder::Tally;
use std::f32::consts::PI;

use num_complex::Complex;
use sdrmm_dsp::{HdlcDeframer, Prbs, ReedSolomon, fast_arg};

use super::avlc::{self, AvlcFrame};
use super::header::{self, HEADER_BITS};
use super::interleave::{self, Erasures, Read, Scratch};
use super::scramble::scrambler;

pub const SYMBOL_RATE: f64 = 10_500.0;

pub const UW_DELTAS: [u8; 16] = [0, 3, 2, 4, 0, 1, 6, 4, 1, 7, 2, 5, 6, 5, 7, 3];

#[cfg(test)]
pub const GRAY_FWD: [u8; 8] = [0, 7, 3, 4, 1, 6, 2, 5];
const GRAY_INV: [(u8, u8, u8); 8] = [
    (0, 0, 0),
    (0, 0, 1),
    (0, 1, 1),
    (0, 1, 0),
    (1, 1, 0),
    (1, 1, 1),
    (1, 0, 1),
    (1, 0, 0),
];

const CORR_THRESHOLD: f32 = 0.6;
const FIT_COST_MAX: f32 = 0.25;
const ENERGY_FACTOR: f32 = 12.0;
const NOISE_ALPHA: f32 = 1e-4;
const INITIAL_NOISE: f32 = 1e-6;
const DIFFERENTIAL_GAIN: f32 = 0.1;
const MAX_TL_BITS: u32 = 16_000;
/// The header readings a burst may be tried with: its own, and one for each doubted symbol.
const MOST_READINGS: usize = 8;
const MIN_EDGE_ENERGY: f32 = 0.01;
const FIT_STEP: f64 = 0.25;
/// Symbols held around a burst beyond its own: those kept before its unique word, and the
/// hunt's reach past it.
const KEPT_SYMBOLS: usize = 24;
const PROFILES: [Detector; 3] = [
    Detector::Coherent {
        carrier_gain: 0.3,
        frequency_gain: 0.02,
    },
    Detector::Coherent {
        carrier_gain: 0.15,
        frequency_gain: 0.005,
    },
    Detector::Differential,
];

struct Strategy {
    profiles: &'static [Detector],
    ladder: &'static [Erasures],
    fcs_arbitrates: bool,
    /// How many of the least certain header symbols get read as their nearest other point
    /// when the header holds more errors than its code mends.
    header_doubts: usize,
}

const RECOVERY: Strategy = Strategy {
    profiles: &PROFILES,
    ladder: &[Erasures::Doubtful, Erasures::Least(2), Erasures::Least(4)],
    fcs_arbitrates: true,
    header_doubts: 3,
};

#[cfg(test)]
const XNG: Strategy = Strategy {
    profiles: &[Detector::Differential],
    ladder: &[Erasures::Doubtful],
    fcs_arbitrates: false,
    header_doubts: 0,
};

#[derive(Clone, Copy)]
enum Detector {
    Coherent {
        carrier_gain: f32,
        frequency_gain: f32,
    },
    Differential,
}

struct Tracker {
    detector: Detector,
    reference: f32,
    prev: Complex<f32>,
    theta: f32,
}

impl Tracker {
    fn step(&mut self, s: Complex<f32>) -> (usize, f32) {
        let (ph, predicted) = match self.detector {
            Detector::Coherent { .. } => {
                let predicted = self.reference + self.theta;
                (wrap(fast_arg(s) - predicted), predicted)
            }
            Detector::Differential => {
                let d = s * self.prev.conj();
                self.prev = s;
                (fast_arg(d) - self.theta, 0.0)
            }
        };
        let idx_f = (ph / (PI / 4.0)).round();
        let residual = ph - idx_f * (PI / 4.0);
        match self.detector {
            Detector::Coherent {
                carrier_gain,
                frequency_gain,
            } => {
                self.reference = wrap(predicted + idx_f * (PI / 4.0) + carrier_gain * residual);
                self.theta += frequency_gain * residual;
            }
            Detector::Differential => self.theta += DIFFERENTIAL_GAIN * residual,
        }
        ((idx_f as i32).rem_euclid(8) as usize, residual)
    }
}

struct Collecting {
    lock: Lock,
    profile: usize,
    uw_start: f64,
    next_pos: f64,
    tracker: Tracker,
    bits: Vec<u8>,
    conf: Vec<f32>,
    doubts: Vec<Doubt>,
    points: Vec<Complex<f32>>,
    scr: Prbs,
    length: Option<BurstLength>,
    /// Other readings of the header, the next to try last.
    fallbacks: Vec<BurstLength>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct BurstLength {
    tl_bits: usize,
    total_bits: usize,
}

impl Collecting {
    /// Buffers with room for the longest burst, so reading one allocates nothing.
    fn roomy() -> Self {
        let bits = longest_burst().map_or(0, |length| length.total_bits);
        let symbols = bits.div_ceil(3) + 1;
        Self {
            lock: Lock {
                uw_pos: 0.0,
                theta: 0.0,
                phase: 0.0,
            },
            profile: 0,
            uw_start: 0.0,
            next_pos: 0.0,
            tracker: Tracker {
                detector: Detector::Differential,
                reference: 0.0,
                prev: Complex::new(0.0, 0.0),
                theta: 0.0,
            },
            bits: Vec::with_capacity(3 * symbols),
            conf: Vec::with_capacity(symbols),
            doubts: Vec::with_capacity(HEADER_BITS),
            points: Vec::with_capacity(symbols),
            scr: scrambler(),
            length: None,
            fallbacks: Vec::with_capacity(MOST_READINGS),
        }
    }

    /// Starts over on the burst at `lock`, read by `tracker` from sample `next_pos` on.
    fn restart(&mut self, lock: Lock, profile: usize, tracker: Tracker, next_pos: f64) {
        self.lock = lock;
        self.profile = profile;
        self.uw_start = lock.uw_pos;
        self.next_pos = next_pos;
        self.tracker = tracker;
        self.bits.clear();
        self.conf.clear();
        self.doubts.clear();
        self.points.clear();
        self.scr = scrambler();
        self.length = None;
        self.fallbacks.clear();
    }
}

/// The longest burst a header may announce.
fn longest_burst() -> Option<BurstLength> {
    let tl_bits = MAX_TL_BITS as usize;
    let layout = interleave::layout(tl_bits)?;
    Some(BurstLength {
        tl_bits,
        total_bits: HEADER_BITS + layout.total_tx_bits,
    })
}

enum Collected {
    Pending,
    BadHeader,
    Complete(BurstLength),
}

enum State {
    Hunt,
    Collect(Box<Collecting>),
}

pub struct Vdl2Demod {
    last_rs_fail: f64,
    sps: f64,
    buf: Vec<Complex<f32>>,
    start_abs: f64,
    cursor: f64,
    noise: f32,
    state: State,
    strategy: &'static Strategy,
    deframer: HdlcDeframer,
    /// The buffers a burst is read into, here whenever none is being read.
    spare: Option<Box<Collecting>>,
    scratch: Scratch,
    points: Vec<Complex<f32>>,
    pub(crate) lost: Tally,
}

pub struct Burst {
    pub frames: Vec<AvlcFrame>,
    pub rs_corrected: usize,
    pub freq_skew_hz: f32,
    pub snr_db: f32,
}

#[derive(Clone, Copy)]
struct Lock {
    uw_pos: f64,
    theta: f32,
    phase: f32,
}

struct Fit {
    cost: f32,
    slope: f32,
    intercept: f32,
}

impl Vdl2Demod {
    /// Makes room for blocks of up to `block` samples and the longest burst they can add to,
    /// so neither the first block nor a burst being read grows anything.
    pub fn hold(&mut self, block: usize) {
        let symbols = longest_burst().map_or(0, |length| length.total_bits.div_ceil(3));
        let burst = ((UW_DELTAS.len() + symbols + KEPT_SYMBOLS) as f64 * self.sps).ceil() as usize;
        self.buf.reserve(block + burst);
        self.points.reserve(symbols);
    }

    pub fn new(channel_rate: f64) -> Self {
        Self {
            sps: channel_rate / SYMBOL_RATE,
            buf: Vec::new(),
            start_abs: 0.0,
            cursor: 0.0,
            noise: INITIAL_NOISE,
            state: State::Hunt,
            strategy: &RECOVERY,
            last_rs_fail: f64::NEG_INFINITY,
            deframer: avlc::deframer(),
            spare: Some(Box::new(Collecting::roomy())),
            scratch: Scratch::holding(MAX_TL_BITS as usize),
            points: Vec::new(),
            lost: Tally::default(),
        }
    }

    /// The samples it holds room for.
    #[cfg(test)]
    pub fn room(&self) -> usize {
        self.buf.capacity()
    }

    /// The symbol phase steps of the bursts this block decoded, over their mean amplitude:
    /// D8PSK points on the unit circle at multiples of 45 degrees.
    pub fn points(&self) -> &[Complex<f32>] {
        &self.points
    }

    fn show(&mut self, c: &Collecting) {
        let amplitude =
            c.points.iter().map(|p| p.norm()).sum::<f32>() / c.points.len().max(1) as f32;
        let scale = 1.0 / amplitude.max(f32::MIN_POSITIVE);
        self.points.extend(c.points.iter().map(|&p| p * scale));
    }

    #[cfg(test)]
    pub fn differential(channel_rate: f64) -> Self {
        Self {
            strategy: &XNG,
            ..Self::new(channel_rate)
        }
    }

    fn sample(&self, abs_pos: f64) -> Option<Complex<f32>> {
        let rel = abs_pos - self.start_abs;
        if rel < 0.0 {
            return None;
        }
        let i = rel.floor() as usize;
        if i + 1 >= self.buf.len() {
            return None;
        }
        let frac = (rel - i as f64) as f32;
        Some(self.buf[i] * (1.0 - frac) + self.buf[i + 1] * frac)
    }

    fn uw_correlate(&self, pos: f64) -> Option<f32> {
        let mut corr = Complex::new(0.0f32, 0.0);
        let mut norm = 0.0f32;
        let mut min_d = f32::MAX;
        let mut prev = self.sample(pos)?;
        for (j, &delta) in UW_DELTAS.iter().enumerate().skip(1) {
            let s = self.sample(pos + j as f64 * self.sps)?;
            let d = s * prev.conj();
            prev = s;
            let expected = Complex::from_polar(1.0, f32::from(delta) * PI / 4.0);
            corr += d * expected.conj();
            norm += d.norm();
            min_d = min_d.min(d.norm());
        }
        if norm < 1e-9 {
            return None;
        }
        let mean_d = norm / (UW_DELTAS.len() - 1) as f32;
        if min_d < MIN_EDGE_ENERGY * mean_d {
            return Some(0.0);
        }
        Some(corr.norm() / norm)
    }

    fn preamble_fit(&self, pos: f64) -> Option<(f64, Fit)> {
        let ramp = uw_ramp();
        let mut best: Option<(f64, Fit)> = None;
        let half = (0.63 * self.sps).max(3.0);
        let mut t = -half;
        while t <= half {
            let cand = pos + t;
            t += FIT_STEP;
            if cand < self.start_abs {
                continue;
            }
            let mut r = [0.0f32; 16];
            let mut w = [0.0f32; 16];
            for k in 0..16 {
                let s = self.sample(cand + k as f64 * self.sps)?;
                r[k] = s.arg() - ramp[k];
                w[k] = s.norm_sqr();
            }
            let Some(fit) = line_fit(&mut r, &w) else {
                continue;
            };
            if best.as_ref().is_none_or(|(_, b)| fit.cost < b.cost) {
                best = Some((cand, fit));
            }
        }
        best
    }

    fn hunt(&mut self) -> Option<Lock> {
        let span = 19.0 * self.sps;
        let end_abs = self.start_abs + self.buf.len() as f64 - span - 4.0;
        while self.cursor < end_abs {
            let pos = self.cursor;
            self.cursor += 1.0;
            let rel = (pos - self.start_abs) as usize;
            let p = self.buf[rel].norm_sqr();
            if p < self.noise * ENERGY_FACTOR {
                self.noise += NOISE_ALPHA * (p - self.noise);
                continue;
            }
            self.noise *= 1.0 + NOISE_ALPHA * 0.1;
            if !self.uw_correlate(pos).is_some_and(|m| m > CORR_THRESHOLD) {
                continue;
            }
            if let Some((uw_pos, fit)) = self.preamble_fit(pos)
                && fit.cost < FIT_COST_MAX
            {
                let last = (UW_DELTAS.len() - 1) as f32;
                return Some(Lock {
                    uw_pos,
                    theta: fit.slope,
                    phase: fit.intercept + fit.slope * last + uw_ramp()[UW_DELTAS.len() - 1],
                });
            }
        }
        None
    }

    fn collect(&self, c: &mut Collecting) -> Collected {
        loop {
            if c.length.is_none() && c.bits.len() >= HEADER_BITS {
                let tries = self.strategy.header_doubts;
                burst_lengths(&c.bits, &mut c.doubts, tries, &mut c.fallbacks);
                match c.fallbacks.pop() {
                    Some(length) => c.length = Some(length),
                    None => return Collected::BadHeader,
                }
            }
            if let Some(length) = c.length
                && c.bits.len() >= length.total_bits
            {
                return Collected::Complete(length);
            }
            let Some(s) = self.sample(c.next_pos) else {
                return Collected::Pending;
            };
            c.next_pos += self.sps;
            let (idx, residual) = c.tracker.step(s);
            c.conf.push(residual.abs());
            c.points.push(Complex::from_polar(
                s.norm(),
                idx as f32 * PI / 4.0 + residual,
            ));
            if c.bits.len() < HEADER_BITS {
                c.doubts.push(Doubt::of(idx, residual, c.bits.len()));
            }
            let (x, y, z) = GRAY_INV[idx];
            for b in [x, y, z] {
                c.bits.push(b ^ u8::from(c.scr.next_bit()));
            }
        }
    }

    fn start_collect(&mut self, lock: Lock) -> bool {
        if (lock.uw_pos - self.last_rs_fail).abs() < 1.5 {
            self.cursor = lock.uw_pos + 17.0 * self.sps;
            return true;
        }
        self.begin(lock, 0)
    }

    /// Starts reading the burst at `lock` with the strategy's detector `profile`, in the
    /// buffers the last burst left. False when the strategy has no such detector or the
    /// burst's first symbol has not come yet.
    fn begin(&mut self, lock: Lock, profile: usize) -> bool {
        let Some(&detector) = self.strategy.profiles.get(profile) else {
            return false;
        };
        let last_uw = lock.uw_pos + 15.0 * self.sps;
        let Some(prev) = self.sample(last_uw) else {
            return false;
        };
        let tracker = Tracker {
            detector,
            reference: wrap(lock.phase),
            prev,
            theta: lock.theta,
        };
        let mut c = self
            .spare
            .take()
            .unwrap_or_else(|| Box::new(Collecting::roomy()));
        c.restart(lock, profile, tracker, last_uw + self.sps);
        self.state = State::Collect(c);
        true
    }

    /// Starts the burst `c` read over with the next detector, if the strategy has one.
    fn retry(&mut self, c: Box<Collecting>) -> bool {
        let (lock, profile) = (c.lock, c.profile + 1);
        self.spare = Some(c);
        self.begin(lock, profile)
    }

    /// Tries the header's next reading on the same symbols, then the next detector, then gives
    /// the burst up.
    fn reject(&mut self, mut c: Box<Collecting>) {
        if let Some(length) = c.fallbacks.pop() {
            c.length = Some(length);
            self.state = State::Collect(c);
            return;
        }
        let uw_start = c.uw_start;
        if !self.retry(c) {
            self.last_rs_fail = uw_start;
            self.cursor = uw_start + 1.0;
            self.lost.reject(1);
        }
    }

    fn burst_end(&self, c: &Collecting, length: BurstLength) -> f64 {
        c.uw_start + (UW_DELTAS.len() + length.total_bits.div_ceil(3)) as f64 * self.sps
    }

    fn finish(&mut self, c: &Collecting, length: BurstLength, rs: &ReedSolomon) -> Option<Burst> {
        let strategy = self.strategy;
        let read = Read {
            tx_bits: &c.bits[HEADER_BITS..length.total_bits],
            sym_conf: &c.conf,
            bit_offset: HEADER_BITS,
            tl_bits: length.tl_bits,
        };
        let decoded = strategy.ladder.iter().find_map(|&erasures| {
            let fixed = interleave::deinterleave_soft(&read, rs, erasures, &mut self.scratch)?;
            let frames = avlc::scan(&mut self.deframer, self.scratch.bits());
            (!strategy.fcs_arbitrates || !frames.is_empty()).then_some((fixed, frames))
        });
        let (decoded, frames) = decoded?;
        self.show(c);
        if decoded.soft_assisted {
            self.last_rs_fail = c.uw_start;
            self.cursor = c.uw_start + 1.0;
        } else {
            self.cursor = self.burst_end(c, length);
        }
        Some(Burst {
            frames,
            rs_corrected: decoded.corrected,
            freq_skew_hz: (f64::from(c.lock.theta) * SYMBOL_RATE / std::f64::consts::TAU) as f32,
            snr_db: evm_snr_db(&c.conf),
        })
    }

    pub fn process(&mut self, input: &[Complex<f32>], rs: &ReedSolomon, out: &mut Vec<Burst>) {
        self.points.clear();
        self.buf.extend_from_slice(input);
        loop {
            match std::mem::replace(&mut self.state, State::Hunt) {
                State::Hunt => match self.hunt() {
                    Some(lock) => {
                        if !self.start_collect(lock) {
                            break;
                        }
                    }
                    None => break,
                },
                State::Collect(mut c) => match self.collect(&mut c) {
                    Collected::Pending => {
                        self.state = State::Collect(c);
                        break;
                    }
                    Collected::BadHeader => {
                        self.retry(c);
                    }
                    Collected::Complete(length) => match self.finish(&c, length, rs) {
                        Some(burst) => {
                            out.push(burst);
                            self.spare = Some(c);
                        }
                        None => self.reject(c),
                    },
                },
            }
        }
        self.trim();
    }

    fn trim(&mut self) {
        let active = match &self.state {
            State::Collect(c) => c.uw_start.min(c.next_pos),
            State::Hunt => self.cursor,
        };
        let keep_from = (active - self.start_abs - 4.0 * self.sps).max(0.0) as usize;
        if keep_from > 0 && keep_from <= self.buf.len() {
            self.buf.drain(..keep_from);
            self.start_abs += keep_from as f64;
        }
    }
}

/// The header bit a symbol flips had it been its nearest other point, and how far it sat from
/// its own.
#[derive(Clone, Copy)]
struct Doubt {
    residual: f32,
    bit: usize,
}

impl Doubt {
    fn of(idx: usize, residual: f32, first_bit: usize) -> Self {
        let step = if residual < 0.0 { 7 } else { 1 };
        let (a, b) = (GRAY_INV[idx], GRAY_INV[(idx + step) % 8]);
        let offset = [a.0 != b.0, a.1 != b.1, a.2 != b.2]
            .iter()
            .position(|&differs| differs)
            .unwrap_or(0);
        Self {
            residual: residual.abs(),
            bit: first_bit + offset,
        }
    }
}

/// The burst lengths the header may hold, the likeliest last: its hard decisions, then each
/// reading with one of its `tries` least certain symbols as its nearest other point. The
/// burst's FEC picks between them.
fn burst_lengths(bits: &[u8], doubts: &mut [Doubt], tries: usize, lengths: &mut Vec<BurstLength>) {
    lengths.clear();
    let Some(header) = bits
        .get(..HEADER_BITS)
        .and_then(|h| <[u8; HEADER_BITS]>::try_from(h).ok())
    else {
        return;
    };
    doubts.sort_by(|a, b| b.residual.total_cmp(&a.residual));
    let readings = doubts
        .iter()
        .filter(|doubt| doubt.bit < HEADER_BITS)
        .take(tries)
        .map(|doubt| {
            let mut reading = header;
            reading[doubt.bit] ^= 1;
            reading
        });
    for reading in std::iter::once(header).chain(readings) {
        if let Some(length) = burst_length(&reading)
            && !lengths.contains(&length)
        {
            lengths.push(length);
        }
    }
    lengths.reverse();
}

fn burst_length(header: &[u8; HEADER_BITS]) -> Option<BurstLength> {
    let tl_bits = header::decode(header).filter(|&tl| tl <= MAX_TL_BITS)? as usize;
    let layout = interleave::layout(tl_bits)?;
    Some(BurstLength {
        tl_bits,
        total_bits: HEADER_BITS + layout.total_tx_bits,
    })
}

fn uw_ramp() -> [f32; 16] {
    let mut ramp = [0.0f32; 16];
    for k in 1..16 {
        ramp[k] = ramp[k - 1] + f32::from(UW_DELTAS[k]) * PI / 4.0;
    }
    ramp
}

fn wrap(phase: f32) -> f32 {
    (phase + PI).rem_euclid(2.0 * PI) - PI
}

fn line_fit(r: &mut [f32; 16], w: &[f32; 16]) -> Option<Fit> {
    for k in 1..16 {
        let mut d = r[k] - r[k - 1];
        while d > PI {
            r[k] -= 2.0 * PI;
            d = r[k] - r[k - 1];
        }
        while d < -PI {
            r[k] += 2.0 * PI;
            d = r[k] - r[k - 1];
        }
    }
    let sw: f32 = w.iter().sum();
    if sw < 1e-12 {
        return None;
    }
    let kbar = w
        .iter()
        .enumerate()
        .map(|(k, &wk)| wk * k as f32)
        .sum::<f32>()
        / sw;
    let rbar = w
        .iter()
        .zip(r.iter())
        .map(|(&wk, &rk)| wk * rk)
        .sum::<f32>()
        / sw;
    let mut num = 0.0f32;
    let mut den = 0.0f32;
    for k in 0..16 {
        let dk = k as f32 - kbar;
        num += w[k] * dk * (r[k] - rbar);
        den += w[k] * dk * dk;
    }
    if den < 1e-12 {
        return None;
    }
    let b = num / den;
    let a = rbar - b * kbar;
    let mut cost = 0.0f32;
    for k in 0..16 {
        let e = r[k] - a - b * k as f32;
        cost += w[k] * e * e;
    }
    Some(Fit {
        cost: cost / sw,
        slope: b,
        intercept: a,
    })
}

fn evm_snr_db(residuals: &[f32]) -> f32 {
    if residuals.is_empty() {
        return 0.0;
    }
    let evm2 = residuals.iter().map(|r| r * r).sum::<f32>() / residuals.len() as f32;
    -10.0 * evm2.max(1e-9).log10()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doubt(residual: f32, bit: usize) -> Doubt {
        Doubt { residual, bit }
    }

    fn lengths(bits: &[u8], doubts: &mut [Doubt], tries: usize) -> Vec<BurstLength> {
        let mut lengths = Vec::new();
        burst_lengths(bits, doubts, tries, &mut lengths);
        lengths
    }

    #[test]
    fn a_doubt_names_the_bit_its_neighbour_differs_in() {
        for (idx, &(x, y, z)) in GRAY_INV.iter().enumerate() {
            for (residual, neighbour) in [(0.3, (idx + 1) % 8), (-0.3, (idx + 7) % 8)] {
                let bit = Doubt::of(idx, residual, 0).bit;
                let mut bits = [x, y, z];
                bits[bit] ^= 1;
                let (a, b, c) = GRAY_INV[neighbour];
                assert_eq!(bits, [a, b, c], "{idx} {residual}");
            }
        }
    }

    #[test]
    fn two_doubtful_header_errors_still_give_the_length() {
        let mut bits = header::encode(489).to_vec();
        bits[4] ^= 1;
        bits[9] ^= 1;
        let mut doubts = [
            doubt(0.35, 1),
            doubt(0.34, 4),
            doubt(0.3, 9),
            doubt(0.05, 12),
        ];
        let want = burst_length(&header::encode(489)).expect("length");
        let mut unread = doubts;
        assert!(!lengths(&bits, &mut unread, 0).contains(&want));
        let lengths = lengths(&bits, &mut doubts, 3);
        assert!(lengths.contains(&want), "{lengths:?}");
    }

    #[test]
    fn a_clean_header_is_tried_first() {
        let bits = header::encode(489);
        let mut doubts = [doubt(0.35, 1), doubt(0.34, 4)];
        let lengths = lengths(&bits, &mut doubts, 3);
        assert_eq!(lengths.last(), burst_length(&bits).as_ref());
    }
}
