use super::{CODEWORD, INVERTED_SYNC, PACKET, PunctureRate, SYNC};
use num_complex::Complex;
use sdrmm_dsp::{
    CONFIDENT, ConvCode, ConvolutionalInterleaver, Depuncturer, ERASURE, GF256_PRIMITIVE, Prbs,
    ReedSolomon, Soft, StreamViterbiK7, ViterbiK7, word_msb,
};

pub const GROUP: usize = 8;
pub const GENERATORS: [u16; 2] = [0o171, 0o133];

const BRANCHES: usize = 12;
const BRANCH_DEPTH: usize = 17;
const TRACEBACK: usize = 96;
const TRIAL_SYMBOLS: usize = 8_192;
const SCORE_SYMBOLS: usize = 512;
const VERIFIED: usize = 6;
const SYNC_PACKETS: usize = 5;
const ACCEPT_METRIC: f32 = 0.86;
const SYNC_ERRORS: u32 = 1;
const MAX_SYNC_LOSS: u32 = 16;
const ALIGN_WINDOW: usize = CODEWORD * 8 * (SYNC_PACKETS + 3);
const ALIGN_BUDGET: usize = CODEWORD * 8 * 40;

pub const RATES: [PunctureRate; 5] = [
    PunctureRate::Half,
    PunctureRate::TwoThirds,
    PunctureRate::ThreeQuarters,
    PunctureRate::FiveSixths,
    PunctureRate::SevenEighths,
];

#[must_use]
pub fn puncturing(rate: PunctureRate) -> &'static [bool] {
    const HALF: [bool; 2] = [true, true];
    const TWO_THIRDS: [bool; 4] = [true, true, false, true];
    const THREE_QUARTERS: [bool; 6] = [true, true, false, true, true, false];
    const FIVE_SIXTHS: [bool; 10] = [
        true, true, false, true, true, false, false, true, true, false,
    ];
    const SEVEN_EIGHTHS: [bool; 14] = [
        true, true, false, true, false, true, false, true, true, false, false, true, true, false,
    ];
    match rate {
        PunctureRate::Half => &HALF,
        PunctureRate::TwoThirds => &TWO_THIRDS,
        PunctureRate::ThreeQuarters => &THREE_QUARTERS,
        PunctureRate::FiveSixths => &FIVE_SIXTHS,
        PunctureRate::SevenEighths => &SEVEN_EIGHTHS,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PuncturePhase {
    pub pattern: Vec<bool>,
    pub prefix: usize,
}

#[must_use]
pub fn puncture_phases(rate: PunctureRate) -> Vec<PuncturePhase> {
    let pattern = puncturing(rate);
    pattern
        .iter()
        .enumerate()
        .filter(|&(_index, &kept)| kept)
        .map(|(index, &_kept)| PuncturePhase {
            pattern: pattern[index..]
                .iter()
                .chain(&pattern[..index])
                .copied()
                .collect(),
            prefix: index % 2,
        })
        .collect()
}

#[must_use]
pub fn soft_pair(symbol: Complex<f32>, rotation: u8, scale: f32) -> [Soft; 2] {
    let (i, q) = (symbol.re * scale, symbol.im * scale);
    let (a, b) = match rotation & 3 {
        0 => (-i, -q),
        1 => (q, -i),
        2 => (i, q),
        _ => (-q, i),
    };
    [clamp(a), clamp(b)]
}

fn clamp(value: f32) -> Soft {
    let limit = f32::from(CONFIDENT);
    (value * limit).clamp(-limit, limit) as Soft
}

fn normalize(symbols: &[Complex<f32>]) -> f32 {
    let power: f64 = symbols
        .iter()
        .map(|symbol| f64::from(symbol.norm_sqr()))
        .sum();
    let mean = (power / symbols.len().max(1) as f64).max(1e-12);
    (1.0 / mean.sqrt()) as f32
}

pub struct Interleaver(ConvolutionalInterleaver<u8>);

impl Interleaver {
    #[must_use]
    pub fn new() -> Self {
        Self(ConvolutionalInterleaver::interleaver(
            BRANCHES,
            BRANCH_DEPTH,
        ))
    }

    pub fn push(&mut self, byte: u8) -> u8 {
        self.0.push(byte)
    }
}

impl Default for Interleaver {
    fn default() -> Self {
        Self::new()
    }
}

fn deinterleaver() -> ConvolutionalInterleaver<u8> {
    ConvolutionalInterleaver::deinterleaver(BRANCHES, BRANCH_DEPTH)
}

pub struct Dispersal {
    prbs: Prbs,
    packets: usize,
}

impl Dispersal {
    #[must_use]
    pub fn new() -> Self {
        Self {
            prbs: Prbs::new(crate::dvb::DISPERSAL),
            packets: 0,
        }
    }

    pub fn scramble(&mut self, packet: &mut [u8; PACKET]) {
        if self.packets == 0 {
            self.prbs.reset();
            packet[0] = INVERTED_SYNC;
        } else {
            packet[0] = SYNC;
            self.prbs.skip_bytes(1);
        }
        self.prbs.apply_bytes(&mut packet[1..]);
        self.packets = (self.packets + 1) % GROUP;
    }
}

impl Default for Dispersal {
    fn default() -> Self {
        Self::new()
    }
}

struct Derandomizer {
    prbs: Prbs,
    started: bool,
    position: usize,
}

impl Derandomizer {
    fn new() -> Self {
        Self {
            prbs: Prbs::new(crate::dvb::DISPERSAL),
            started: false,
            position: 0,
        }
    }

    fn reset(&mut self) {
        self.prbs.reset();
        self.started = false;
        self.position = 0;
    }

    fn apply(&mut self, packet: &mut [u8; PACKET]) -> bool {
        if packet[0] == INVERTED_SYNC {
            self.started = true;
            self.position = 0;
        } else if !self.started {
            return false;
        }
        self.pass_sync();
        packet[0] = SYNC;
        self.prbs.apply_bytes(&mut packet[1..]);
        true
    }

    /// Runs past a packet that was lost, so those after it in its group still line up.
    fn skip(&mut self) {
        if self.started {
            self.pass_sync();
            self.prbs.skip_bytes(PACKET - 1);
        }
    }

    /// The first sync byte of a group restarts the sequence; the others clock it.
    fn pass_sync(&mut self) {
        if self.position == 0 {
            self.prbs.reset();
        } else {
            self.prbs.skip_bytes(1);
        }
        self.position = (self.position + 1) % GROUP;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DvbsLock {
    pub rate: PunctureRate,
    pub rotation: u8,
    pub phase: usize,
    pub inverted: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct DvbsMetrics {
    pub packets_ok: u32,
    pub packets_bad: u32,
    pub corrected_symbols: u32,
}

impl DvbsMetrics {
    #[must_use]
    pub fn byte_error_rate(&self) -> Option<f32> {
        let seen = (self.packets_ok + self.packets_bad) as f32 * CODEWORD as f32;
        (seen > 0.0).then(|| {
            (self.corrected_symbols as f32
                + self.packets_bad as f32 * (CODEWORD - PACKET) as f32 / 2.0)
                / seen
        })
    }
}

fn pack_byte(bits: &[bool], start: usize) -> u8 {
    word_msb(&bits[start..start + 8]) as u8
}

fn sync_offset(bits: &[bool]) -> Option<(usize, bool)> {
    let span = CODEWORD * 8 * (SYNC_PACKETS - 1) + 8;
    if bits.len() < span {
        return None;
    }
    for offset in 0..=bits.len() - span {
        let mut normal = 0usize;
        let mut inverted = 0usize;
        let mut errors = 0;
        for packet in 0..SYNC_PACKETS {
            let byte = pack_byte(bits, offset + packet * CODEWORD * 8);
            let (to_normal, to_inverted) = (
                (byte ^ SYNC).count_ones(),
                (byte ^ INVERTED_SYNC).count_ones(),
            );
            if to_normal <= to_inverted {
                normal += 1;
                errors += to_normal;
            } else {
                inverted += 1;
                errors += to_inverted;
            }
            if errors > SYNC_ERRORS {
                break;
            }
        }
        if errors <= SYNC_ERRORS && normal + inverted == SYNC_PACKETS {
            return Some((offset, inverted > normal));
        }
    }
    None
}

struct Trial {
    viterbi: ViterbiK7,
    depuncturer: Depuncturer,
    mother: Vec<Soft>,
    decoded: Vec<bool>,
}

impl Trial {
    fn new() -> Self {
        Self {
            viterbi: ViterbiK7::new(ConvCode::new(&GENERATORS)),
            depuncturer: depuncturer(),
            mother: Vec::new(),
            decoded: Vec::new(),
        }
    }

    /// A trial with room for `softs` received soft bits, so none grows a buffer.
    fn holding(softs: usize) -> Self {
        let mother = mother_softs(softs);
        let steps = mother / GENERATORS.len();
        Self {
            viterbi: ViterbiK7::with_capacity(ConvCode::new(&GENERATORS), steps),
            depuncturer: depuncturer(),
            mother: Vec::with_capacity(mother),
            decoded: Vec::with_capacity(steps),
        }
    }

    fn depuncture(&mut self, received: &[Soft], phase: &PuncturePhase) {
        self.mother.clear();
        self.mother.resize(phase.prefix, ERASURE);
        self.depuncturer.set_pattern(&phase.pattern);
        self.depuncturer.process(received, &mut self.mother);
    }

    fn carries_sync(&mut self, received: &[Soft], phase: &PuncturePhase) -> bool {
        self.depuncture(received, phase);
        self.decoded.clear();
        self.viterbi.decode(&self.mother, &mut self.decoded);
        sync_offset(&self.decoded).is_some()
    }

    fn score(&mut self, received: &[Soft], phase: &PuncturePhase) -> f32 {
        self.depuncture(received, phase);
        self.decoded.clear();
        let metric = self.viterbi.decode(&self.mother, &mut self.decoded);
        let energy: i64 = received.iter().map(|&value| i64::from(value.abs())).sum();
        if energy == 0 {
            return 0.0;
        }
        (f64::from(metric) / energy as f64) as f32
    }
}

enum Stage {
    Search,
    Align,
    Run,
}

/// The longest puncturing pattern, rate 7/8's.
const LONGEST_PATTERN: usize = 14;
/// The most bits the stream decoder holds back and then releases at once.
const RELEASE_BITS: usize = 8 * TRACEBACK;

/// The most soft bits of the mother code `softs` received ones depuncture to, whatever the
/// rate and the phase.
const fn mother_softs(softs: usize) -> usize {
    (softs / 8 + 2) * LONGEST_PATTERN + 1
}

/// The symbols a search holds at most before it tries them: [`DvbsDecoder::push`] keeps four
/// trials' worth and one block more.
const SEARCH_SYMBOLS: usize = 5 * TRIAL_SYMBOLS;
/// The phases of every rate, each a candidate at each of the four rotations.
const CANDIDATES: usize = 4 * 23;

/// Where `rate` stands in [`RATES`].
const fn rate_index(rate: PunctureRate) -> usize {
    match rate {
        PunctureRate::Half => 0,
        PunctureRate::TwoThirds => 1,
        PunctureRate::ThreeQuarters => 2,
        PunctureRate::FiveSixths => 3,
        PunctureRate::SevenEighths => 4,
    }
}

/// A depuncturer on the rate 1/2 pattern, with room for the longest.
fn depuncturer() -> Depuncturer {
    let mut depuncturer = Depuncturer::new(puncturing(PunctureRate::SevenEighths));
    depuncturer.set_pattern(puncturing(PunctureRate::Half));
    depuncturer
}

pub struct DvbsDecoder {
    requested: Option<PunctureRate>,
    cooldown: usize,
    since_attempt: usize,
    stage: Stage,
    lock: Option<DvbsLock>,
    stream: StreamViterbiK7,
    depuncturer: Depuncturer,
    prefix: usize,
    trial: Trial,
    /// The puncture phases of each of [`RATES`], in its order.
    phases: [Vec<PuncturePhase>; RATES.len()],
    ranked: Vec<(f32, PunctureRate, u8, usize)>,
    symbols: Vec<Complex<f32>>,
    received: Vec<Soft>,
    mother: Vec<Soft>,
    bits: Vec<bool>,
    deinterleaver: ConvolutionalInterleaver<u8>,
    derandomizer: Derandomizer,
    reed_solomon: ReedSolomon,
    codeword: [u8; CODEWORD],
    filled: usize,
    losses: u32,
    aligning: usize,
    metrics: DvbsMetrics,
}

impl DvbsDecoder {
    #[must_use]
    /// `requested` of `None` searches every rate.
    pub fn new(requested: Option<PunctureRate>, symbol_rate: f64) -> Self {
        Self {
            requested,
            cooldown: (symbol_rate / 4.0).max(TRIAL_SYMBOLS as f64) as usize,
            since_attempt: usize::MAX / 2,
            stage: Stage::Search,
            lock: None,
            stream: StreamViterbiK7::new(ConvCode::new(&GENERATORS), TRACEBACK),
            depuncturer: depuncturer(),
            prefix: 0,
            trial: Trial::new(),
            phases: RATES.map(puncture_phases),
            ranked: Vec::new(),
            symbols: Vec::with_capacity(SEARCH_SYMBOLS),
            received: Vec::new(),
            mother: Vec::new(),
            bits: Vec::new(),
            deinterleaver: deinterleaver(),
            derandomizer: Derandomizer::new(),
            reed_solomon: ReedSolomon::new(GF256_PRIMITIVE, 0, CODEWORD - PACKET),
            codeword: [0; CODEWORD],
            filled: 0,
            losses: 0,
            aligning: 0,
            metrics: DvbsMetrics::default(),
        }
    }

    /// Holds room for [`Self::push`] to search and then follow a carrier, so neither a trial
    /// nor a block grows a buffer.
    #[must_use]
    pub fn holding(mut self) -> Self {
        let softs = 2 * SEARCH_SYMBOLS;
        self.trial = Trial::holding(softs);
        self.ranked.reserve(CANDIDATES);
        self.received.reserve(softs);
        self.holding_soft(softs)
    }

    /// Holds room for [`Self::push_soft`] calls of up to `softs` soft bits each, so none grows
    /// a buffer.
    #[must_use]
    pub fn holding_soft(mut self, softs: usize) -> Self {
        let mother = mother_softs(softs).max(2 * (softs + LONGEST_PATTERN));
        self.mother.reserve(mother);
        self.bits
            .reserve(ALIGN_WINDOW + mother / GENERATORS.len() + RELEASE_BITS);
        self
    }

    #[must_use]
    pub const fn lock(&self) -> Option<DvbsLock> {
        self.lock
    }

    #[must_use]
    pub const fn metrics(&self) -> DvbsMetrics {
        self.metrics
    }

    #[must_use]
    pub const fn running(&self) -> bool {
        matches!(self.stage, Stage::Run)
    }

    pub fn reset(&mut self) {
        self.stage = Stage::Search;
        self.lock = None;
        self.since_attempt = 0;
        self.aligning = 0;
        self.stream.reset();
        self.symbols.clear();
        self.bits.clear();
        self.filled = 0;
        self.losses = 0;
        self.deinterleaver.reset();
        self.derandomizer.reset();
        self.metrics = DvbsMetrics::default();
    }

    fn candidates(&self) -> &'static [PunctureRate] {
        match self.requested {
            None => &RATES,
            Some(PunctureRate::Half) => &RATES[..1],
            Some(PunctureRate::TwoThirds) => &RATES[1..2],
            Some(PunctureRate::ThreeQuarters) => &RATES[2..3],
            Some(PunctureRate::FiveSixths) => &RATES[3..4],
            Some(PunctureRate::SevenEighths) => &RATES[4..],
        }
    }

    fn soften(&mut self, rotation: u8) {
        let scale = normalize(&self.symbols);
        self.received.clear();
        self.received.reserve(2 * self.symbols.len());
        for &symbol in &self.symbols {
            self.received
                .extend_from_slice(&soft_pair(symbol, rotation, scale));
        }
    }

    /// Scores every candidate rate, phase and rotation on the head of the symbols held, best
    /// first into `self.ranked`.
    fn rank(&mut self) {
        self.ranked.clear();
        for rotation in 0..4u8 {
            self.soften(rotation);
            let window = &self.received[..self.received.len().min(2 * SCORE_SYMBOLS)];
            for &rate in self.candidates() {
                for (index, phase) in self.phases[rate_index(rate)].iter().enumerate() {
                    let score = self.trial.score(window, phase);
                    if score >= ACCEPT_METRIC {
                        self.ranked.push((score, rate, rotation, index));
                    }
                }
            }
        }
        self.ranked.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
    }

    fn acquire(&mut self) -> bool {
        self.rank();
        let mut verified = None;
        for candidate in 0..self.ranked.len().min(VERIFIED) {
            let (_, rate, rotation, index) = self.ranked[candidate];
            self.soften(rotation);
            if let Some(phase) = self.phases[rate_index(rate)].get(index)
                && self.trial.carries_sync(&self.received, phase)
            {
                verified = Some((rate, rotation, index));
                break;
            }
        }
        let Some((rate, rotation, phase)) = verified else {
            return false;
        };
        let Some(selected) = self.phases[rate_index(rate)].get(phase) else {
            return false;
        };
        self.depuncturer.set_pattern(&selected.pattern);
        self.prefix = selected.prefix;
        self.lock = Some(DvbsLock {
            rate,
            rotation,
            phase,
            inverted: false,
        });
        self.stage = Stage::Align;
        self.aligning = 0;
        self.stream.reset();
        self.deinterleaver.reset();
        self.derandomizer.reset();
        self.bits.clear();
        self.filled = 0;
        self.losses = 0;
        self.metrics = DvbsMetrics::default();
        true
    }

    pub fn push(&mut self, symbols: &[Complex<f32>], packets: &mut Vec<[u8; PACKET]>) {
        self.symbols.extend_from_slice(symbols);
        self.since_attempt += symbols.len();
        if self.lock.is_none() {
            if self.symbols.len() < TRIAL_SYMBOLS || self.since_attempt < self.cooldown {
                if self.symbols.len() > 4 * TRIAL_SYMBOLS {
                    self.symbols.drain(..self.symbols.len() - TRIAL_SYMBOLS);
                }
                return;
            }
            self.since_attempt = 0;
            if !self.acquire() {
                self.symbols.clear();
                return;
            }
        }
        let Some(lock) = self.lock else { return };
        self.soften(lock.rotation);
        self.symbols.clear();
        self.mother.clear();
        self.mother
            .resize(std::mem::take(&mut self.prefix), ERASURE);
        let received = std::mem::take(&mut self.received);
        self.depuncturer.process(&received, &mut self.mother);
        self.received = received;
        let mother = std::mem::take(&mut self.mother);
        let before = self.bits.len();
        self.stream.push(&mother, &mut self.bits);
        let produced = self.bits.len() - before;
        self.mother = mother;
        self.drain(produced, packets);
    }

    pub fn push_soft(
        &mut self,
        received: &[Soft],
        rate: PunctureRate,
        packets: &mut Vec<[u8; PACKET]>,
    ) {
        if self.lock.is_none_or(|lock| lock.rate != rate) {
            self.reset();
            self.depuncturer.set_pattern(puncturing(rate));
            self.lock = Some(DvbsLock {
                rate,
                rotation: 0,
                phase: 0,
                inverted: false,
            });
            self.stage = Stage::Align;
        }
        self.mother.clear();
        self.depuncturer.process(received, &mut self.mother);
        let before = self.bits.len();
        self.stream.push(&self.mother, &mut self.bits);
        self.drain(self.bits.len() - before, packets);
    }

    fn drain(&mut self, produced: usize, packets: &mut Vec<[u8; PACKET]>) {
        if matches!(self.stage, Stage::Align) {
            if let Some((offset, inverted)) = sync_offset(&self.bits) {
                if let Some(lock) = &mut self.lock {
                    lock.inverted = inverted;
                }
                self.bits.drain(..offset);
                self.aligning = 0;
                self.stage = Stage::Run;
            } else {
                self.aligning += produced;
                if self.bits.len() > ALIGN_WINDOW {
                    let excess = self.bits.len() - ALIGN_WINDOW;
                    self.bits.drain(..excess);
                }
                if self.aligning > ALIGN_BUDGET {
                    self.reset();
                }
                return;
            }
        }
        let mask = if self.lock.is_some_and(|lock| lock.inverted) {
            0xFF
        } else {
            0x00
        };
        let whole = self.bits.len() / 8;
        for index in 0..whole {
            let byte = pack_byte(&self.bits, index * 8) ^ mask;
            self.codeword[self.filled] = self.deinterleaver.push(byte);
            self.filled += 1;
            if self.filled == CODEWORD {
                self.filled = 0;
                self.finish_codeword(packets);
            }
        }
        self.bits.drain(..whole * 8);
        if self.losses >= MAX_SYNC_LOSS {
            self.reset();
        }
    }

    fn finish_codeword(&mut self, packets: &mut Vec<[u8; PACKET]>) {
        let mut codeword = self.codeword;
        if let Some(corrected) = self.reed_solomon.decode(&mut codeword) {
            self.metrics.packets_ok += 1;
            self.metrics.corrected_symbols += corrected;
            self.losses = 0;
            let mut packet = [0u8; PACKET];
            packet.copy_from_slice(&codeword[..PACKET]);
            if self.derandomizer.apply(&mut packet) {
                packets.push(packet);
            }
        } else {
            self.metrics.packets_bad += 1;
            self.losses += 1;
            self.derandomizer.skip();
        }
    }
}

const SQRT_HALF: f32 = std::f32::consts::FRAC_1_SQRT_2;

#[must_use]
pub fn map_qpsk(first: bool, second: bool) -> Complex<f32> {
    Complex::new(
        if first { -SQRT_HALF } else { SQRT_HALF },
        if second { -SQRT_HALF } else { SQRT_HALF },
    )
}

pub struct DvbsEncoder {
    convolution_state: u8,
    pattern: &'static [bool],
    at: usize,
    state: Vec<bool>,
    interleaver: Interleaver,
    dispersal: Dispersal,
    reed_solomon: ReedSolomon,
    pending: Option<bool>,
    coded: Vec<bool>,
    codeword: Vec<u8>,
}

impl DvbsEncoder {
    #[must_use]
    pub fn new(rate: PunctureRate) -> Self {
        Self {
            convolution_state: 0,
            pattern: puncturing(rate),
            at: 0,
            state: Vec::new(),
            interleaver: Interleaver::new(),
            dispersal: Dispersal::new(),
            reed_solomon: ReedSolomon::new(GF256_PRIMITIVE, 0, CODEWORD - PACKET),
            pending: None,
            coded: Vec::new(),
            codeword: Vec::new(),
        }
    }

    pub fn packet(&mut self, packet: &[u8; PACKET], out: &mut Vec<Complex<f32>>) {
        let mut scrambled = *packet;
        self.dispersal.scramble(&mut scrambled);
        self.codeword.clear();
        self.reed_solomon.encode(&scrambled, &mut self.codeword);
        self.state.clear();
        for index in 0..self.codeword.len() {
            let byte = self.interleaver.push(self.codeword[index]);
            for shift in (0..8).rev() {
                self.state.push(byte >> shift & 1 == 1);
            }
        }
        self.coded.clear();
        for &bit in &self.state {
            self.convolution_state = (self.convolution_state >> 1) | (u8::from(bit) << 6);
            for generator in GENERATORS {
                self.coded
                    .push((u16::from(self.convolution_state) & generator).count_ones() % 2 == 1);
            }
        }
        for &bit in &self.coded {
            let kept = self.pattern[self.at];
            self.at = (self.at + 1) % self.pattern.len();
            if !kept {
                continue;
            }
            match self.pending.take() {
                Some(first) => out.push(map_qpsk(first, bit)),
                None => self.pending = Some(bit),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transport(count: usize, seed: u32) -> Vec<[u8; PACKET]> {
        let mut state = seed | 1;
        (0..count)
            .map(|index| {
                let mut packet = [0u8; PACKET];
                packet[0] = SYNC;
                packet[1] = 0x40 | (index as u8 >> 4);
                packet[2] = index as u8;
                packet[3] = 0x10 | (index as u8 & 0x0F);
                for byte in &mut packet[4..] {
                    state ^= state << 13;
                    state ^= state >> 17;
                    state ^= state << 5;
                    *byte = state as u8;
                }
                packet
            })
            .collect()
    }

    #[test]
    fn every_puncture_pattern_has_the_rate_it_names() {
        for (rate, (inputs, kept)) in
            RATES
                .into_iter()
                .zip([(1usize, 2usize), (2, 3), (3, 4), (5, 6), (7, 8)])
        {
            let pattern = puncturing(rate);
            assert_eq!(pattern.len(), 2 * inputs, "{rate:?}");
            assert_eq!(
                pattern.iter().filter(|&&keep| keep).count(),
                kept,
                "{rate:?}"
            );
            assert_eq!(puncture_phases(rate).len(), kept, "{rate:?}");
        }
    }

    #[test]
    fn the_interleaver_and_deinterleaver_restore_the_byte_order() {
        let mut interleaver = Interleaver::new();
        let mut deinterleaver = deinterleaver();
        let source: Vec<u8> = (0..CODEWORD * 20)
            .map(|index| (index % 251) as u8)
            .collect();
        let restored: Vec<u8> = source
            .iter()
            .map(|&byte| deinterleaver.push(interleaver.push(byte)))
            .collect();
        let delay = (BRANCHES - 1) * BRANCH_DEPTH * BRANCHES;
        assert_eq!(restored[delay..], source[..source.len() - delay]);
    }

    #[test]
    fn dispersal_marks_every_eighth_packet_and_is_reversible() {
        let mut dispersal = Dispersal::new();
        let mut derandomizer = Derandomizer::new();
        let packets = transport(24, 3);
        for (index, packet) in packets.iter().enumerate() {
            let mut scrambled = *packet;
            dispersal.scramble(&mut scrambled);
            assert_eq!(
                scrambled[0],
                if index % GROUP == 0 {
                    INVERTED_SYNC
                } else {
                    SYNC
                }
            );
            assert!(derandomizer.apply(&mut scrambled));
            assert_eq!(scrambled, *packet);
        }
    }

    #[test]
    fn a_lost_packet_leaves_every_other_packet_of_its_group_intact() {
        let sent = transport(3 * GROUP, 5);
        let reed_solomon = ReedSolomon::new(GF256_PRIMITIVE, 0, CODEWORD - PACKET);
        for lost in GROUP..2 * GROUP {
            let mut dispersal = Dispersal::new();
            let mut decoder = DvbsDecoder::new(Some(PunctureRate::Half), 250_000.0);
            let mut received = Vec::new();
            for (index, packet) in sent.iter().enumerate() {
                let mut scrambled = *packet;
                dispersal.scramble(&mut scrambled);
                let mut codeword = Vec::new();
                reed_solomon.encode(&scrambled, &mut codeword);
                if index == lost {
                    for byte in codeword.iter_mut().step_by(5) {
                        *byte ^= 0x5A;
                    }
                }
                decoder.codeword.copy_from_slice(&codeword);
                decoder.finish_codeword(&mut received);
            }
            assert_eq!(decoder.metrics.packets_bad, 1, "packet {lost}");
            let mut expected = sent.clone();
            expected.remove(lost);
            assert_eq!(received, expected, "packet {lost}");
        }
    }

    #[test]
    fn the_sync_search_finds_the_packet_boundary_and_its_polarity() {
        let mut bits = vec![true, false, true, true, false, false, false];
        for packet in 0..SYNC_PACKETS {
            let sync = if packet == 0 { INVERTED_SYNC } else { SYNC };
            for shift in (0..8).rev() {
                bits.push(sync >> shift & 1 == 1);
            }
            bits.extend(std::iter::repeat_n(false, (CODEWORD - 1) * 8));
        }
        assert_eq!(sync_offset(&bits), Some((7, false)));
        let flipped: Vec<bool> = bits.iter().map(|&bit| !bit).collect();
        assert_eq!(sync_offset(&flipped), Some((7, true)));
    }

    fn round_trip(
        rate: PunctureRate,
        requested: Option<PunctureRate>,
    ) -> (Vec<[u8; PACKET]>, Vec<[u8; PACKET]>) {
        let sent = transport(220, 11);
        let mut encoder = DvbsEncoder::new(rate);
        let mut symbols = Vec::new();
        for packet in &sent {
            encoder.packet(packet, &mut symbols);
        }
        let mut decoder = DvbsDecoder::new(requested, 250_000.0);
        let mut received = Vec::new();
        for chunk in symbols.chunks(997) {
            decoder.push(chunk, &mut received);
        }
        (sent, received)
    }

    #[test]
    fn a_rate_one_half_transmission_round_trips_through_the_whole_chain() {
        let (sent, received) = round_trip(PunctureRate::Half, Some(PunctureRate::Half));
        assert!(received.len() > 100, "only {} packets", received.len());
        let start = sent
            .iter()
            .position(|packet| packet[..4] == received[0][..4])
            .expect("a decoded packet must come from the transmission");
        assert_eq!(received[..], sent[start..start + received.len()]);
    }

    #[test]
    fn every_punctured_rate_round_trips() {
        for rate in RATES {
            let (sent, received) = round_trip(rate, Some(rate));
            assert!(received.len() > 50, "{rate:?}: {} packets", received.len());
            let start = sent
                .iter()
                .position(|packet| packet[..4] == received[0][..4])
                .unwrap_or_else(|| panic!("{rate:?} decoded a packet nothing sent"));
            assert_eq!(
                received[..],
                sent[start..start + received.len()],
                "{rate:?}"
            );
        }
    }

    #[test]
    fn the_code_rate_is_recovered_when_it_is_not_configured() {
        for rate in RATES {
            let (_, received) = round_trip(rate, None);
            assert!(received.len() > 50, "{rate:?}: {} packets", received.len());
        }
    }

    #[test]
    fn a_quarter_turn_of_the_constellation_is_recovered() {
        let sent = transport(200, 19);
        let mut encoder = DvbsEncoder::new(PunctureRate::ThreeQuarters);
        let mut symbols = Vec::new();
        for packet in &sent {
            encoder.packet(packet, &mut symbols);
        }
        for rotation in 0..4u8 {
            let turned: Vec<Complex<f32>> = symbols
                .iter()
                .map(|&symbol| {
                    symbol
                        * Complex::from_polar(
                            1.0,
                            f32::from(rotation) * std::f32::consts::FRAC_PI_2,
                        )
                })
                .collect();
            let mut decoder = DvbsDecoder::new(Some(PunctureRate::ThreeQuarters), 250_000.0);
            let mut received = Vec::new();
            decoder.push(&turned, &mut received);
            assert!(
                received.len() > 50,
                "rotation {rotation}: {} packets",
                received.len()
            );
            let start = sent
                .iter()
                .position(|packet| packet[..4] == received[0][..4])
                .unwrap_or_else(|| panic!("rotation {rotation} decoded a stray packet"));
            assert_eq!(received[..], sent[start..start + received.len()]);
        }
    }

    #[test]
    fn noise_never_reports_a_lock() {
        let mut decoder = DvbsDecoder::new(None, 250_000.0);
        let mut state = 0x1234_5678u32;
        let noise: Vec<Complex<f32>> = (0..200_000)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                let a = (state >> 16) as f32 / 32_768.0 - 1.0;
                let b = (state & 0xFFFF) as f32 / 32_768.0 - 1.0;
                Complex::new(a, b)
            })
            .collect();
        let mut received = Vec::new();
        decoder.push(&noise, &mut received);
        assert!(decoder.lock().is_none());
        assert!(received.is_empty());
    }
}
