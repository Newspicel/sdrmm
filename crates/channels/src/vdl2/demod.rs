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
/// The dropout gate's block, in symbols: short enough that a false lock whose tail decays into
/// silence is caught within a block or two, not at the length its header claims.
const DROPOUT_BLOCK_SYMS: u32 = 32;
/// A collection is abandoned once `DROPOUT_BLOCKS` blocks in a row average below this many
/// times the hunt's noise floor at lock. Real bursts measured at least 29 times it; tail and
/// noise locks sit within 1 to 2 times it.
const DROPOUT_RATIO: f32 = 8.0;
const DROPOUT_BLOCKS: u32 = 2;
const NOISE_ALPHA: f32 = 1e-4;
/// Channel samples per noise floor block: a 5 ms gap between bursts holds several.
const FLOOR_BLOCK: usize = 64;
/// The floor reads every fourth sample: the channel is oversampled about five times against
/// its noise bandwidth.
const FLOOR_STEP: usize = 4;
/// The window of block means the reference floor is a low percentile of.
const FLOOR_WINDOW_S: f64 = 1.0;
/// The reference floor stays on noise while more than this share of the window is idle.
const FLOOR_PERCENTILE: f64 = 0.05;
/// The tracking floor's ceiling over the reference: it engages only when bursts have dragged
/// the tracking floor toward their own power.
const FLOOR_CEILING_RATIO: f32 = 8.0;
/// The blocks whose minimum seeds the tracking floor, so a cold start does not hunt noise.
const FLOOR_SEED_BLOCKS: usize = 8;
/// A seed this far above the later reference floor was taken on a transmission: the stream
/// opened on a burst, and is hunted again.
const STARTUP_SIGNAL_RATIO: f32 = 4.0;
/// How long the startup samples are kept for that second hunt: past the longest burst a
/// header may announce.
const STARTUP_RETAIN_S: f64 = 0.6;
/// The floor histogram: 0.25 dB bins over -160 to +40 dB.
const FLOOR_BINS_PER_DB: f32 = 4.0;
const FLOOR_DB_MIN: f32 = -160.0;
const FLOOR_BINS: usize = 800;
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
    fcs_arbitrates: true,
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
    /// Steps the carrier loop over a symbol whose phase step is known, as the unique word's
    /// are. Trained through the unique word, the loop meets the header on the carrier's latest
    /// phase, not on the preamble fit's line, which a carrier that fades or turns within the
    /// word leaves behind. Off air, a receiver's AGC does both at a burst's start.
    fn train(&mut self, s: Complex<f32>, delta: u8) {
        if let Detector::Coherent {
            carrier_gain,
            frequency_gain,
        } = self.detector
        {
            let predicted = self.reference + self.theta;
            let step = f32::from(delta) * (PI / 4.0);
            let residual = wrap(fast_arg(s) - predicted - step);
            self.reference = wrap(predicted + step + carrier_gain * residual);
            self.theta += frequency_gain * residual;
        }
    }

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
    /// The dropout gate: the power of the block so far, its symbols, and the low blocks in a
    /// row.
    dropout_energy: f32,
    dropout_syms: u32,
    dropout_low_run: u32,
    /// Other readings of the header, the next to try last.
    fallbacks: Vec<BurstLength>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct BurstLength {
    tl_bits: usize,
    total_bits: usize,
}

impl Collecting {
    /// Adds one symbol's power to the dropout gate: true once the burst has faded to the
    /// noise its lock heard for `DROPOUT_BLOCKS` blocks. A real burst holds its power to the
    /// end; a false lock that passed the header's FEC does not.
    fn faded(&mut self, s: Complex<f32>) -> bool {
        self.dropout_energy += s.norm_sqr();
        self.dropout_syms += 1;
        if self.dropout_syms < DROPOUT_BLOCK_SYMS {
            return false;
        }
        let mean = self.dropout_energy / DROPOUT_BLOCK_SYMS as f32;
        self.dropout_low_run = if mean < DROPOUT_RATIO * self.lock.noise {
            self.dropout_low_run + 1
        } else {
            0
        };
        self.dropout_energy = 0.0;
        self.dropout_syms = 0;
        self.dropout_low_run >= DROPOUT_BLOCKS
    }

    /// Buffers with room for the longest burst, so reading one allocates nothing.
    fn roomy() -> Self {
        let bits = longest_burst().map_or(0, |length| length.total_bits);
        let symbols = bits.div_ceil(3) + 1;
        Self {
            lock: Lock {
                uw_pos: 0.0,
                theta: 0.0,
                phase: 0.0,
                noise: 0.0,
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
            dropout_energy: 0.0,
            dropout_syms: 0,
            dropout_low_run: 0,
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
        self.dropout_energy = 0.0;
        self.dropout_syms = 0;
        self.dropout_low_run = 0;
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
    Faded,
    Complete(BurstLength),
}

enum State {
    Hunt,
    Collect(Box<Collecting>),
}

/// Whether samples hunted against the floor's startup seed may need hunting again.
#[derive(Clone, Copy)]
enum Startup {
    /// No seed yet: the gate is still open.
    Seeding,
    /// Seeded while the hunt stood at `from`: samples from there on are kept until the seed
    /// proves to be noise, ages out, or proves to be signal and they are hunted again.
    Watching {
        seed: f32,
        from: f64,
    },
    Settled,
}

/// A dip-robust reference noise floor: a low percentile of block mean powers over the last
/// `FLOOR_WINDOW_S`. Block means drop the deep single-sample dips a minimum would catch, and
/// the percentile ignores bursts. Means live in a ring and a log histogram, so a block costs
/// one increment and one decrement. Exactly zero samples, a zero-padded start, are skipped.
struct NoiseFloor {
    block_sum: f32,
    block_len: usize,
    /// The input position modulo `FLOOR_STEP`, keeping the subsample grid across blocks.
    phase: usize,
    /// Each completed block's histogram bin, in arrival order.
    ring: Box<[u16]>,
    next: usize,
    filled: usize,
    hist: Box<[u32]>,
    seed_min: f32,
    /// The tracking floor's seed, until taken.
    seed: Option<f32>,
    /// The percentile, in linear power, once `FLOOR_SEED_BLOCKS` blocks are in.
    value: Option<f32>,
    /// Exact zero samples read since the seed was taken.
    silent_samples: usize,
}

impl NoiseFloor {
    fn new(channel_rate: f64) -> Self {
        let blocks = (FLOOR_WINDOW_S * channel_rate / FLOOR_BLOCK as f64)
            .ceil()
            .max(1.0) as usize;
        Self {
            block_sum: 0.0,
            block_len: 0,
            phase: 0,
            ring: vec![0; blocks].into_boxed_slice(),
            next: 0,
            filled: 0,
            hist: vec![0; FLOOR_BINS].into_boxed_slice(),
            seed_min: f32::MAX,
            seed: None,
            value: None,
            silent_samples: 0,
        }
    }

    fn push(&mut self, input: &[Complex<f32>]) {
        let start = (FLOOR_STEP - self.phase) % FLOOR_STEP;
        for x in input.iter().skip(start).step_by(FLOOR_STEP) {
            let p = x.norm_sqr();
            if p == 0.0 {
                if self.filled >= FLOOR_SEED_BLOCKS {
                    self.silent_samples += 1;
                }
                continue;
            }
            self.block_sum += p;
            self.block_len += 1;
            if self.block_len == FLOOR_BLOCK / FLOOR_STEP {
                self.complete_block();
            }
        }
        self.phase = (self.phase + input.len()) % FLOOR_STEP;
        self.refresh();
    }

    fn complete_block(&mut self) {
        let mean = self.block_sum / (FLOOR_BLOCK / FLOOR_STEP) as f32;
        self.block_sum = 0.0;
        self.block_len = 0;
        if self.filled < FLOOR_SEED_BLOCKS {
            self.seed_min = self.seed_min.min(mean);
            if self.filled + 1 == FLOOR_SEED_BLOCKS {
                self.seed = Some(self.seed_min);
            }
        }
        let bin = ((10.0 * mean.log10() - FLOOR_DB_MIN) * FLOOR_BINS_PER_DB)
            .clamp(0.0, (FLOOR_BINS - 1) as f32) as usize;
        if self.filled == self.ring.len() {
            self.hist[usize::from(self.ring[self.next])] -= 1;
        } else {
            self.filled += 1;
        }
        self.ring[self.next] = bin as u16;
        self.next = (self.next + 1) % self.ring.len();
        self.hist[bin] += 1;
    }

    fn refresh(&mut self) {
        if self.filled < FLOOR_SEED_BLOCKS {
            return;
        }
        let target = ((self.filled - 1) as f64 * FLOOR_PERCENTILE).round() as u32;
        let mut acc = 0u32;
        for (b, &n) in self.hist.iter().enumerate() {
            acc += n;
            if acc > target {
                let db = FLOOR_DB_MIN + (b as f32 + 0.5) / FLOOR_BINS_PER_DB;
                self.value = Some(10f32.powf(db / 10.0));
                return;
            }
        }
    }
}

pub struct Vdl2Demod {
    last_rs_fail: f64,
    sps: f64,
    buf: Vec<Complex<f32>>,
    start_abs: f64,
    cursor: f64,
    noise: f32,
    floor: NoiseFloor,
    startup: Startup,
    /// The samples kept for a second hunt of the stream's start.
    startup_retain: f64,
    /// The unique word's expected phase steps, conjugated, and its phase ramp.
    uw_ref_conj: [Complex<f32>; 16],
    uw_ramp: [f32; 16],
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
    /// The hunt's noise floor when it locked, which the dropout gate compares the burst to.
    noise: f32,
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
        self.buf
            .reserve(block + burst + self.startup_retain.ceil() as usize);
        self.points.reserve(symbols);
    }

    pub fn new(channel_rate: f64) -> Self {
        let uw_ramp = uw_ramp();
        let mut uw_ref_conj = [Complex::new(0.0f32, 0.0); 16];
        for (reference, &delta) in uw_ref_conj.iter_mut().zip(&UW_DELTAS).skip(1) {
            *reference = Complex::from_polar(1.0, f32::from(delta) * PI / 4.0).conj();
        }
        Self {
            sps: channel_rate / SYMBOL_RATE,
            buf: Vec::new(),
            start_abs: 0.0,
            cursor: 0.0,
            noise: INITIAL_NOISE,
            floor: NoiseFloor::new(channel_rate),
            startup: Startup::Seeding,
            startup_retain: STARTUP_RETAIN_S * channel_rate,
            uw_ref_conj,
            uw_ramp,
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
        for (j, &expected_conj) in self.uw_ref_conj.iter().enumerate().skip(1) {
            let s = self.sample(pos + j as f64 * self.sps)?;
            let d = s * prev.conj();
            prev = s;
            corr += d * expected_conj;
            let dn = d.norm();
            norm += dn;
            min_d = min_d.min(dn);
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
        let ramp = &self.uw_ramp;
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
                return Some(self.lock(uw_pos, &fit));
            }
        }
        None
    }

    /// The lock a preamble fit at `uw_pos` gives, its phase that of the unique word's last
    /// symbol.
    fn lock(&self, uw_pos: f64, fit: &Fit) -> Lock {
        let last = UW_DELTAS.len() - 1;
        Lock {
            uw_pos,
            theta: fit.slope,
            phase: fit.intercept + fit.slope * last as f32 + self.uw_ramp[last],
            noise: self.noise,
        }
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
            if c.length.is_some() && c.faded(s) {
                return Collected::Faded;
            }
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
        let Some(tracker) = self.tracker(lock, detector) else {
            return false;
        };
        let mut c = self
            .spare
            .take()
            .unwrap_or_else(|| Box::new(Collecting::roomy()));
        c.restart(lock, profile, tracker, last_uw + self.sps);
        self.state = State::Collect(c);
        true
    }

    /// A tracker for the burst at `lock`, standing on its unique word's last symbol. A
    /// coherent one starts on the preamble fit's phase at the first symbol and is trained
    /// through the rest.
    fn tracker(&self, lock: Lock, detector: Detector) -> Option<Tracker> {
        let last = UW_DELTAS.len() - 1;
        let prev = self.sample(lock.uw_pos + last as f64 * self.sps)?;
        let Detector::Coherent { .. } = detector else {
            return Some(Tracker {
                detector,
                reference: wrap(lock.phase),
                prev,
                theta: lock.theta,
            });
        };
        let mut tracker = Tracker {
            detector,
            reference: wrap(lock.phase - last as f32 * lock.theta - self.uw_ramp[last]),
            prev,
            theta: lock.theta,
        };
        for (k, &delta) in UW_DELTAS.iter().enumerate().skip(1) {
            tracker.train(self.sample(lock.uw_pos + k as f64 * self.sps)?, delta);
        }
        Some(tracker)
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
        self.track_floor(input);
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
                    Collected::Faded => {
                        self.last_rs_fail = c.uw_start;
                        self.cursor = c.uw_start + 1.0;
                        self.spare = Some(c);
                    }
                    Collected::Complete(length) => match self.finish(&c, length, rs) {
                        Some(burst) => {
                            out.push(burst);
                            self.spare = Some(c);
                            if matches!(self.startup, Startup::Watching { .. }) {
                                self.startup = Startup::Settled;
                            }
                        }
                        None => self.reject(c),
                    },
                },
            }
        }
        self.trim();
    }

    /// Seeds the hunt's floor from the first blocks, hunts the start again when that seed
    /// proves to have been a burst, and caps the floor at a multiple of the reference.
    fn track_floor(&mut self, input: &[Complex<f32>]) {
        self.floor.push(input);
        if let Some(seed) = self.floor.seed.take() {
            self.noise = self.noise.max(seed);
            self.startup = Startup::Watching {
                seed,
                from: self.active(),
            };
        }
        if let Startup::Watching { seed, from } = self.startup {
            self.watch_startup(seed, from);
        }
        if let Some(f) = self.floor.value {
            self.noise = self.noise.min(f * FLOOR_CEILING_RATIO);
        }
    }

    /// While the samples after the seed are kept: when the reference floor has fallen far
    /// below the seed, the stream opened on a transmission whose preamble the seeded gate may
    /// have hidden, so the hunt starts again where the seed took effect. Silence of exact
    /// zeros after the seed, which the reference skips, proves it too: the hunt then starts
    /// again with the gate open, as before the seed.
    fn watch_startup(&mut self, seed: f32, from: f64) {
        let reference = self
            .floor
            .value
            .filter(|&f| seed > f * STARTUP_SIGNAL_RATIO);
        let silent = (self.floor.silent_samples >= FLOOR_SEED_BLOCKS * FLOOR_BLOCK / FLOOR_STEP)
            .then_some(INITIAL_NOISE);
        if let Some(f) = reference.or(silent) {
            let from = from.min(self.active());
            if let State::Collect(c) = std::mem::replace(&mut self.state, State::Hunt) {
                self.spare = Some(c);
            }
            self.noise = f;
            self.cursor = from;
            self.last_rs_fail = f64::NEG_INFINITY;
            self.startup = Startup::Settled;
        } else if self.buf.len() as f64 > self.startup_retain {
            self.startup = Startup::Settled;
        }
    }

    /// The earliest sample still needed: the hunt cursor, or the burst being read.
    fn active(&self) -> f64 {
        match &self.state {
            State::Collect(c) => c.uw_start.min(c.next_pos),
            State::Hunt => self.cursor,
        }
    }

    fn trim(&mut self) {
        let active = match self.startup {
            Startup::Watching { from, .. } => self.active().min(from),
            Startup::Seeding | Startup::Settled => self.active(),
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

    /// A demodulator holding a unique word read at the middle of each symbol, its carrier
    /// fading from full to `fade` and turning by `turn` radians from symbol `from` on, and
    /// the lock its preamble fit gives with the carrier's true phase at the last symbol.
    fn faded_unique_word(fade: f32, turn: f32, from: usize) -> (Vdl2Demod, Lock, f32) {
        const DRIFT: f32 = 0.03;
        let mut demod = Vdl2Demod::new(100_000.0);
        let ramp = demod.uw_ramp;
        let last = UW_DELTAS.len() - 1;
        let phase = |k: usize| {
            let turned = if k >= from { turn } else { 0.0 };
            ramp[k.min(last)] + DRIFT * k as f32 + turned
        };
        let amplitude = |k: usize| 1.0 - (1.0 - fade) * k.min(last) as f32 / last as f32;
        let samples = ((UW_DELTAS.len() + 2) as f64 * demod.sps) as usize;
        demod.buf = (0..samples)
            .map(|n| {
                let k = (n as f64 / demod.sps) as usize;
                Complex::from_polar(amplitude(k), phase(k))
            })
            .collect();
        let uw_pos = demod.sps / 2.0;
        let mut r = [0.0f32; 16];
        let mut w = [0.0f32; 16];
        for k in 0..UW_DELTAS.len() {
            let s = demod.sample(uw_pos + k as f64 * demod.sps).expect("held");
            r[k] = s.arg() - demod.uw_ramp[k];
            w[k] = s.norm_sqr();
        }
        let fit = line_fit(&mut r, &w).expect("fit");
        let lock = demod.lock(uw_pos, &fit);
        (demod, lock, phase(last))
    }

    const COHERENT: Detector = PROFILES[0];

    #[test]
    fn a_steady_unique_word_trains_the_tracker_onto_its_carrier() {
        let (demod, lock, truth) = faded_unique_word(1.0, 0.0, 0);
        let tracker = demod.tracker(lock, COHERENT).expect("tracker");
        assert!(wrap(lock.phase - truth).abs() < 0.01);
        assert!(wrap(tracker.reference - truth).abs() < 0.01);
    }

    #[test]
    fn the_tracker_follows_a_carrier_that_turns_as_it_fades() {
        let (demod, lock, truth) = faded_unique_word(0.1, 0.4, 11);
        let tracker = demod.tracker(lock, COHERENT).expect("tracker");
        let (fit, trained) = (wrap(lock.phase - truth), wrap(tracker.reference - truth));
        assert!(fit.abs() > 0.15, "the fit alone is off by {fit}");
        assert!(trained.abs() < 0.05, "trained off by {trained}");
    }

    #[test]
    fn a_clean_header_is_tried_first() {
        let bits = header::encode(489);
        let mut doubts = [doubt(0.35, 1), doubt(0.34, 4)];
        let lengths = lengths(&bits, &mut doubts, 3);
        assert_eq!(lengths.last(), burst_length(&bits).as_ref());
    }
}
