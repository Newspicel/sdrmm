use std::f32::consts::{PI, TAU};

use num_complex::Complex;
use sdrmm_dsp::Soft;

use super::{
    acquire::Tracking,
    layout::{
        BLOCK, CENTRE, CP, DATA_CARRIERS, FFT, LANE_BITS, LANES, LOWER_EDGE, MAIN_BITS,
        MAIN_PARTITIONS, MAX_PARTITIONS, PARTITION, UPPER_EDGE, lanes, partitions,
    },
};

/// The reference subcarrier ID of the subcarrier at the middle of the sideband's table.
pub const MIDDLE_REFERENCE: usize = 30;
const LOOP_BANDWIDTH: f32 = 0.05;
const DAMPING: f32 = std::f32::consts::FRAC_1_SQRT_2;
const MAX_LOOP_FREQUENCY: f32 = 0.5;
/// References that must agree before a block's control word is trusted.
const MIN_REFERENCES: usize = 4;
const MIN_CFO_VOTES: usize = 3;
/// Blocks to wait after moving the carriers before measuring again.
const CFO_WAIT: u8 = 8;
const MAX_SOFT: f32 = 127.0;
/// Whole subcarriers either way the search looks.
const CFO_REACH: usize = 2 * PARTITION;
/// Subcarriers of one sideband the search reads.
const CFO_SPAN: usize = MAIN_PARTITIONS * PARTITION + 2 * CFO_REACH;
/// The likeliest offsets, tested with a loop on every reference.
const CFO_LIKELY: usize = 4;
/// How well a reference must agree with the sync pattern to speak for an offset at all.
const CFO_AGREEMENT: f32 = 0.5;

/// The differentially coded sync and parity pattern every reference block opens with.
const SYNC: [i8; BLOCK] = [
    -1, 1, -1, -1, -1, 1, 1, 0, 1, -1, 0, 0, 0, -1, -1, 0, 0, 0, 0, 0, -1, 1, -1, 0, 0, 0, 0, 0, 0,
    0, 0, -1,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Searching,
    Coarse,
    Locked,
}

/// What a block taught the tracker.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Outcome {
    /// The block's index in its P1 frame, when its soft bits are in `Sync::soft`.
    pub block: Option<usize>,
    /// Whole subcarriers to move by and symbols to delay, found by the reference search.
    pub shift: Option<(i32, usize)>,
}

/// Tracks the reference subcarriers block by block: their phase, the sync pattern that marks
/// where a block starts, the block count and service mode they carry, and from them the
/// equalised data subcarriers as soft bits.
pub struct Sync {
    pub bins: Vec<Complex<f32>>,
    phases: Vec<f32>,
    loop_phase: Vec<f32>,
    loop_frequency: Vec<f32>,
    alpha: f32,
    beta: f32,
    pub state: State,
    pub psmi: u8,
    pub block: usize,
    pub tracking: Option<Tracking>,
    cfo_wait: u8,
    /// How each subcarrier the search reads turned from symbol to symbol, over its mean power.
    turns: Vec<[Complex<f32>; BLOCK]>,
    /// The turn each reference's sync pattern asks for, 1 or -1, 0 where it carries data.
    patterns: [[f32; BLOCK]; 4],
    pub mer_db: f32,
    pub soft: Vec<Soft>,
    /// Each extended lane's soft bits of the block, empty when the mode has no such lane.
    pub extended: [Vec<Soft>; LANES],
}

impl Sync {
    pub fn new() -> Self {
        let denominator = 1.0 + 2.0 * DAMPING * LOOP_BANDWIDTH + LOOP_BANDWIDTH * LOOP_BANDWIDTH;
        Self {
            bins: vec![Complex::default(); FFT * BLOCK],
            phases: vec![0.0; FFT * BLOCK],
            loop_phase: vec![0.0; FFT],
            loop_frequency: vec![0.0; FFT],
            alpha: 4.0 * DAMPING * LOOP_BANDWIDTH / denominator,
            beta: 4.0 * LOOP_BANDWIDTH * LOOP_BANDWIDTH / denominator,
            state: State::Searching,
            psmi: 1,
            block: 0,
            tracking: None,
            cfo_wait: 0,
            turns: vec![[Complex::default(); BLOCK]; 2 * CFO_SPAN],
            patterns: std::array::from_fn(turn_pattern),
            mer_db: 0.0,
            soft: vec![0; MAIN_BITS],
            extended: std::array::from_fn(|_| Vec::with_capacity(LANE_BITS)),
        }
    }

    /// Turns each tracked subcarrier's phase for a block that starts `samples` later.
    pub fn retime(&mut self, samples: i32) {
        for i in 0..=MAX_PARTITIONS * PARTITION {
            for carrier in [LOWER_EDGE + i, UPPER_EDGE - i] {
                self.loop_phase[carrier] -=
                    samples as f32 * (carrier as f32 - CENTRE as f32) * TAU / FFT as f32;
            }
        }
    }

    fn references(&self) -> impl Iterator<Item = (usize, usize)> + use<> {
        let count = partitions(self.psmi);
        (0..=count).flat_map(|i| {
            let id = (MIDDLE_REFERENCE - i) & 3;
            [
                (LOWER_EDGE + i * PARTITION, id),
                (UPPER_EDGE - i * PARTITION, id),
            ]
        })
    }

    /// Processes the block now in `bins`.
    pub fn process(&mut self) -> Outcome {
        self.process_with(Self::detect_cfo)
    }

    fn process_with(&mut self, detect: fn(&mut Self) -> Option<(i32, usize)>) -> Outcome {
        let mut outcome = Outcome::default();
        for (carrier, _) in self.references() {
            self.track_reference(carrier, 0);
        }
        if self.state == State::Coarse {
            if self.find_control() {
                self.state = State::Locked;
            } else if self.cfo_wait == 0 {
                outcome.shift = detect(self);
            } else {
                self.cfo_wait -= 1;
            }
        }
        if self.state == State::Locked {
            self.equalise_and_track();
            self.demodulate();
            outcome.block = Some(self.block);
            self.block = (self.block + 1) % super::layout::BLOCKS;
        } else {
            self.tracking = None;
        }
        outcome
    }

    fn at(carrier: usize, symbol: usize) -> usize {
        carrier * BLOCK + symbol
    }

    /// A Costas loop along one reference subcarrier's block, then the half turn its sync
    /// pattern resolves.
    fn track_reference(&mut self, carrier: usize, cfo: i32) {
        let step = symbol_turn(cfo);
        for symbol in 0..BLOCK {
            let at = Self::at(carrier, symbol);
            let phase = self.loop_phase[carrier];
            let error = phase_error(self.bins[at], phase);
            self.phases[at] = phase;
            self.bins[at] *= Complex::from_polar(1.0, -phase);
            let frequency = (self.loop_frequency[carrier] + self.beta * error)
                .clamp(-MAX_LOOP_FREQUENCY, MAX_LOOP_FREQUENCY);
            self.loop_frequency[carrier] = frequency;
            self.loop_phase[carrier] = wrap(phase + frequency + step + self.alpha * error);
        }
        let agreement: f32 = (0..BLOCK)
            .map(|symbol| self.bins[Self::at(carrier, symbol)].re * f32::from(SYNC[symbol]))
            .sum();
        if agreement < 0.0 {
            for symbol in 0..BLOCK {
                let at = Self::at(carrier, symbol);
                self.phases[at] += PI;
                self.bins[at] = -self.bins[at];
            }
            self.loop_phase[carrier] += PI;
        }
    }

    fn untrack_reference(&mut self, carrier: usize) {
        for symbol in 0..BLOCK {
            let at = Self::at(carrier, symbol);
            self.bins[at] *= Complex::from_polar(1.0, self.phases[at]);
        }
    }

    fn hard_bits(&self, carrier: usize) -> [u8; BLOCK] {
        std::array::from_fn(|symbol| u8::from(self.bins[Self::at(carrier, symbol)].re > 0.0))
    }

    /// Reads the block count and service mode from every reference whose sync pattern holds,
    /// and locks once a majority agree.
    fn find_control(&mut self) -> bool {
        let mut good = 0usize;
        let mut counts = [0usize; 16];
        let mut modes = [0usize; 64];
        for (carrier, id) in self.references() {
            let bits = self.hard_bits(carrier);
            if !matches(&needle(id), &bits, 0) {
                continue;
            }
            let data = differential(&bits);
            let count = data[16..20].iter().fold(0, |acc, &bit| acc << 1 | bit);
            let mode = data[25..31].iter().fold(0, |acc, &bit| acc << 1 | bit);
            good += 1;
            counts[usize::from(count)] += 1;
            modes[usize::from(mode)] += 1;
        }
        if good < MIN_REFERENCES {
            return false;
        }
        let majority = |votes: &[usize]| votes.iter().position(|&n| n > good / 2);
        match (majority(&counts), majority(&modes[..16])) {
            (Some(count), Some(mode)) => {
                self.block = count;
                self.psmi = mode as u8;
                true
            }
            _ => false,
        }
    }

    /// Finds the whole-subcarrier offset at which enough references show the sync pattern at
    /// one shared position, which is also where the block starts. The turns from symbol to
    /// symbol rank the offsets; only the likeliest are tracked to be sure.
    fn detect_cfo(&mut self) -> Option<(i32, usize)> {
        for (carrier, _) in self.references() {
            self.untrack_reference(carrier);
        }
        self.measure_turns();
        for cfo in self.likely_offsets() {
            let mut votes = [0usize; BLOCK];
            for (edge, id) in main_references() {
                let carrier = (edge as i32 + cfo) as usize;
                self.aim(carrier, cfo);
                self.track_reference(carrier, cfo);
                if let Some(offset) = self.find_reference(carrier, id) {
                    votes[offset] += 1;
                }
                self.untrack_reference(carrier);
            }
            let (offset, &count) = votes
                .iter()
                .enumerate()
                .max_by_key(|&(offset, &count)| (count, std::cmp::Reverse(offset)))?;
            if count >= MIN_CFO_VOTES {
                self.cfo_wait = CFO_WAIT;
                return Some((cfo, (BLOCK - offset) % BLOCK));
            }
        }
        None
    }

    fn measure_turns(&mut self) {
        let bases = [
            LOWER_EDGE - CFO_REACH,
            UPPER_EDGE - MAIN_PARTITIONS * PARTITION - CFO_REACH,
        ];
        for (side, base) in bases.into_iter().enumerate() {
            for (k, turns) in self.turns[side * CFO_SPAN..][..CFO_SPAN]
                .iter_mut()
                .enumerate()
            {
                let symbols = &self.bins[Self::at(base + k, 0)..][..BLOCK];
                let power: f32 = symbols.iter().map(Complex::norm_sqr).sum();
                let scale = BLOCK as f32 / power.max(f32::MIN_POSITIVE);
                for (turn, pair) in turns[1..].iter_mut().zip(symbols.windows(2)) {
                    *turn = pair[1] * pair[0].conj() * scale;
                }
            }
        }
    }

    /// The offsets whose references agree best with their sync patterns, best first. Each
    /// reference counts by the fourth power of its agreement, so three clean ones among
    /// many drowned stand out from chance.
    fn likely_offsets(&self) -> [i32; CFO_LIKELY] {
        let mut best = [(f32::NEG_INFINITY, 0); CFO_LIKELY];
        for shift in 0..2 * CFO_REACH {
            let cfo = shift as i32 - CFO_REACH as i32;
            let back = Complex::from_polar(1.0, -symbol_turn(cfo));
            let mut scores = [0.0f32; BLOCK];
            for (index, (_, id)) in main_references().enumerate() {
                let (i, side) = (index / 2, index % 2);
                let k = if side == 0 {
                    i * PARTITION
                } else {
                    (MAIN_PARTITIONS - i) * PARTITION
                };
                let turns = &self.turns[side * CFO_SPAN + k + shift];
                let agreements = agreements(turns, back, &self.patterns[id]);
                for (score, agreement) in scores.iter_mut().zip(agreements) {
                    if agreement > CFO_AGREEMENT {
                        *score += agreement.powi(4);
                    }
                }
            }
            let score = scores.into_iter().fold(0.0, f32::max);
            if let Some(place) = best.iter().position(|&(held, _)| score > held) {
                best[place..].rotate_right(1);
                best[place] = (score, cfo);
            }
        }
        best.map(|(_, cfo)| cfo)
    }

    /// Sets a reference's loop on the phase its whole block shows, so it holds from the first
    /// symbol.
    fn aim(&mut self, carrier: usize, cfo: i32) {
        let back = Complex::from_polar(1.0, -2.0 * symbol_turn(cfo));
        let mut turn = Complex::new(1.0, 0.0);
        let mut sum = Complex::<f32>::default();
        for symbol in &self.bins[Self::at(carrier, 0)..][..BLOCK] {
            sum += symbol * symbol * turn;
            turn *= back;
        }
        self.loop_phase[carrier] = 0.5 * sum.arg();
        self.loop_frequency[carrier] = 0.0;
    }

    fn find_reference(&self, carrier: usize, id: usize) -> Option<usize> {
        let pattern = needle(id);
        let mut bits = self.hard_bits(carrier);
        (0..BLOCK)
            .find(|&offset| matches(&pattern, &bits, offset))
            .or_else(|| {
                for bit in &mut bits {
                    *bit ^= 1;
                }
                (0..BLOCK).find(|&offset| matches(&pattern, &bits, offset))
            })
    }

    /// Equalises each partition's data subcarriers between its two references, and measures
    /// the timing and frequency drift the references show.
    fn equalise_and_track(&mut self) {
        let count = partitions(self.psmi);
        let mut samples = 0.0f32;
        for p in 0..count {
            let lower = LOWER_EDGE + p * PARTITION;
            self.equalise(lower, lower + PARTITION);
            let upper = UPPER_EDGE - p * PARTITION;
            self.equalise(upper - PARTITION, upper);
            samples += half_turn(
                self.phases[Self::at(lower, 0)],
                self.phases[Self::at(lower + PARTITION, 0)],
            );
            samples += half_turn(
                self.phases[Self::at(upper - PARTITION, 0)],
                self.phases[Self::at(upper, 0)],
            );
        }
        samples = samples / (count * 2) as f32 * FFT as f32 / PARTITION as f32 / TAU;
        let (mut angle, mut sum_xy, mut sum_x2) = (0.0f32, 0.0f32, 0.0f32);
        for (carrier, _) in self.references() {
            let x = carrier as f32 - CENTRE as f32;
            let y = self.loop_frequency[carrier];
            angle += y;
            sum_xy += x * y;
            sum_x2 += x * x;
        }
        samples -= sum_xy / sum_x2 * FFT as f32 / TAU * BLOCK as f32;
        angle /= ((count + 1) * 2) as f32;
        for (carrier, _) in self.references() {
            self.loop_frequency[carrier] -= angle;
        }
        self.tracking = Some(Tracking {
            samples: samples.round() as i32,
            angle,
        });
    }

    fn magnitude(&self, carrier: usize) -> f32 {
        (0..BLOCK)
            .map(|symbol| self.bins[Self::at(carrier, symbol)].re.abs())
            .sum::<f32>()
            / BLOCK as f32
    }

    fn equalise(&mut self, lower: usize, upper: usize) {
        let (low, high) = (self.magnitude(lower), self.magnitude(upper));
        let width = PARTITION as f32;
        for symbol in 0..BLOCK {
            let up = Complex::from_polar(high, self.phases[Self::at(upper, symbol)]);
            let down = Complex::from_polar(low, self.phases[Self::at(lower, symbol)]);
            for k in 1..PARTITION {
                let weight = up * k as f32 + down * (width - k as f32);
                if weight.norm_sqr() == 0.0 {
                    continue;
                }
                self.bins[Self::at(lower + k, symbol)] *= Complex::new(width, width) / weight;
            }
        }
    }

    /// Slices the primary main and extended data subcarriers to soft bits, scaled by each
    /// sideband's modulation error, in the order their deinterleavers read them.
    fn demodulate(&mut self) {
        let gains = self.sideband_gains();
        let mut out = 0;
        for symbol in 0..BLOCK {
            for (carrier, upper) in data_carriers(0, MAIN_PARTITIONS) {
                let c = self.bins[Self::at(carrier, symbol)];
                let gain = gains[usize::from(upper)];
                self.soft[out] = soft(c.re, gain);
                self.soft[out + 1] = soft(c.im, gain);
                out += 2;
            }
        }
        for (soft_bits, lane) in self.extended.iter_mut().zip(lanes(self.psmi)) {
            soft_bits.clear();
            let Some(lane) = lane else { continue };
            for symbol in 0..BLOCK {
                for (carrier, upper) in data_carriers(lane.first, lane.partitions) {
                    let c = self.bins[Self::at(carrier, symbol)];
                    let gain = gains[usize::from(upper)];
                    soft_bits.push(soft(c.re, gain));
                    soft_bits.push(soft(c.im, gain));
                }
            }
        }
    }

    /// The lower and upper sidebands' soft bit scales from their modulation error, which
    /// also sets the MER.
    fn sideband_gains(&mut self) -> [f32; 2] {
        let count = partitions(self.psmi);
        let error = |sync: &Self, start: usize| -> f32 {
            let mut total = 0.0;
            for symbol in 0..BLOCK {
                for p in 0..count {
                    for k in 1..PARTITION {
                        let c = sync.bins[Self::at(start + p * PARTITION + k, symbol)];
                        let ideal = Complex::new(1f32.copysign(c.re), 1f32.copysign(c.im));
                        total += (ideal - c).norm_sqr();
                    }
                }
            }
            total
        };
        let lower_error = error(self, LOWER_EDGE);
        let upper_error = error(self, UPPER_EDGE - count * PARTITION);
        let signal = 2.0 * BLOCK as f32 * (count * DATA_CARRIERS) as f32;
        let gain = |error: f32| (signal / error.max(f32::EPSILON) * 10.0).clamp(1.0, MAX_SOFT);
        self.mer_db = 10.0 * (2.0 * signal / (lower_error + upper_error).max(f32::EPSILON)).log10();
        [gain(lower_error), gain(upper_error)]
    }
}

/// The data subcarriers of partitions `first..first + count` of both sidebands, lowest
/// frequency first, each with whether it is in the upper sideband.
pub fn data_carriers(first: usize, count: usize) -> impl Iterator<Item = (usize, bool)> {
    let lower = (first..first + count)
        .flat_map(|p| (1..PARTITION).map(move |k| (LOWER_EDGE + p * PARTITION + k, false)));
    let upper = (first..first + count)
        .rev()
        .flat_map(|p| (1..PARTITION).map(move |k| (UPPER_EDGE - (p + 1) * PARTITION + k, true)));
    lower.chain(upper)
}

impl Sync {
    /// The first `symbols` symbols of the block's equalised data subcarriers, every partition
    /// in use, scaled from the ±1 ± j grid onto the unit circle.
    pub fn points(&self, symbols: usize) -> impl Iterator<Item = Complex<f32>> + '_ {
        let count = partitions(self.psmi);
        (0..symbols.min(BLOCK)).flat_map(move |symbol| {
            [LOWER_EDGE, UPPER_EDGE - count * PARTITION]
                .into_iter()
                .flat_map(move |start| {
                    (0..count * PARTITION)
                        .filter(|offset| offset % PARTITION != 0)
                        .map(move |offset| {
                            self.bins[Self::at(start + offset, symbol)]
                                * std::f32::consts::FRAC_1_SQRT_2
                        })
                })
        })
    }

    /// Data subcarriers each symbol carries in the partitions now in use.
    pub fn data_carriers(&self) -> usize {
        2 * partitions(self.psmi) * DATA_CARRIERS
    }
}

/// How far a subcarrier `cfo` places off turns over one symbol, by the cyclic prefix.
fn symbol_turn(cfo: i32) -> f32 {
    TAU * (cfo * CP as i32 % FFT as i32) as f32 / FFT as f32
}

/// The reference subcarriers of both main sidebands with their IDs, lower and upper in turn.
fn main_references() -> impl Iterator<Item = (usize, usize)> {
    (0..=MAIN_PARTITIONS).flat_map(|i| {
        let id = (MIDDLE_REFERENCE - i) & 3;
        [
            (LOWER_EDGE + i * PARTITION, id),
            (UPPER_EDGE - i * PARTITION, id),
        ]
    })
}

/// Whether each fixed bit of reference `id` repeats the one before it, as 1 or -1.
fn turn_pattern(id: usize) -> [f32; BLOCK] {
    let bits = needle(id);
    std::array::from_fn(|i| match (bits[(i + BLOCK - 1) % BLOCK], bits[i]) {
        (Some(before), Some(bit)) if before == bit => 1.0,
        (Some(_), Some(_)) => -1.0,
        _ => 0.0,
    })
}

/// How well one reference's turns fit `pattern` at each place its block may start: 1 for a
/// clean match, about 0 for noise.
fn agreements(
    turns: &[Complex<f32>; BLOCK],
    back: Complex<f32>,
    pattern: &[f32; BLOCK],
) -> [f32; BLOCK] {
    let mut twice = [0.0f32; 2 * BLOCK];
    for (i, turn) in turns.iter().enumerate() {
        let real = turn.re * back.re - turn.im * back.im;
        (twice[i], twice[i + BLOCK]) = (real, real);
    }
    let mut sums = [0.0f32; BLOCK];
    let mut known = 0.0;
    for (i, &want) in pattern.iter().enumerate() {
        if want != 0.0 {
            known += 1.0;
            for (sum, &turn) in sums.iter_mut().zip(&twice[i..]) {
                *sum += want * turn;
            }
        }
    }
    sums.map(|sum| sum / known)
}

fn soft(value: f32, gain: f32) -> Soft {
    (value.clamp(-1.0, 1.0) * gain).round() as Soft
}

/// How far a reference symbol sits from `phase`, to a half turn. One that never came is zero and
/// says nothing, so the loop coasts over it.
fn phase_error(symbol: Complex<f32>, phase: f32) -> f32 {
    if symbol.norm_sqr() == 0.0 {
        return 0.0;
    }
    (symbol * symbol * Complex::from_polar(1.0, -2.0 * phase)).arg() * 0.5
}

fn wrap(phase: f32) -> f32 {
    if phase > PI {
        phase - TAU
    } else if phase < -PI {
        phase + TAU
    } else {
        phase
    }
}

fn half_turn(a: f32, b: f32) -> f32 {
    let mut diff = a - b;
    while diff > PI / 2.0 {
        diff -= PI;
    }
    while diff < -PI / 2.0 {
        diff += PI;
    }
    diff
}

/// The reference block's fixed bits as transmitted, before differential coding; `None`
/// where the block carries data.
pub fn needle(id: usize) -> [Option<u8>; BLOCK] {
    let id_high = (id >> 1) as u8;
    let id_low = id_high ^ (id & 1) as u8;
    let fixed: [i8; BLOCK] = [
        0, 1, 0, 0, 0, 1, 1, -1, 1, 0, -2, -3, -1, 0, 0, -1, -1, -1, -1, -1, 0, 1, 0, -1, -1, -1,
        -1, -1, -1, -1, -1, 0,
    ];
    fixed.map(|bit| match bit {
        -2 => Some(id_high),
        -3 => Some(id_low),
        bit if bit < 0 => None,
        bit => Some(bit as u8),
    })
}

fn matches(pattern: &[Option<u8>; BLOCK], bits: &[u8; BLOCK], offset: usize) -> bool {
    pattern
        .iter()
        .enumerate()
        .all(|(i, want)| want.is_none_or(|want| bits[(offset + i) % BLOCK] == want))
}

fn differential(bits: &[u8; BLOCK]) -> [u8; BLOCK] {
    let mut previous = 0;
    bits.map(|bit| {
        let data = bit ^ previous;
        previous = bit;
        data
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hd_radio::{acquire::Acquire, fixture::kut};

    /// The search as it was written first: a loop on every reference at every offset.
    fn exhaustive(sync: &mut Sync) -> Option<(i32, usize)> {
        let reach = CFO_REACH as i32;
        for cfo in -reach..reach {
            let mut votes = [0usize; BLOCK];
            for (edge, id) in main_references() {
                let carrier = (edge as i32 + cfo) as usize;
                sync.track_reference(carrier, cfo);
                if let Some(offset) = sync.find_reference(carrier, id) {
                    votes[offset] += 1;
                }
                sync.untrack_reference(carrier);
            }
            let (offset, &count) = votes
                .iter()
                .enumerate()
                .max_by_key(|&(offset, &count)| (count, std::cmp::Reverse(offset)))?;
            if count >= MIN_CFO_VOTES {
                sync.cfo_wait = CFO_WAIT;
                return Some((cfo, (BLOCK - offset) % BLOCK));
            }
        }
        None
    }

    /// Blocks until the references lock, or `None` within the recording.
    fn blocks_to_lock(
        iq: &[Complex<f32>],
        detect: fn(&mut Sync) -> Option<(i32, usize)>,
    ) -> Option<usize> {
        let (mut acquire, mut sync) = (Acquire::new(), Sync::new());
        let (mut rest, mut blocks) = (iq, 0);
        while !rest.is_empty() {
            rest = &rest[acquire.push(rest)..];
            if !acquire.full() {
                break;
            }
            let step = acquire.process(None, &mut sync.bins);
            sync.retime(step);
            sync.state = State::Coarse;
            let outcome = sync.process_with(detect);
            if let Some((bins, symbols)) = outcome.shift {
                acquire.shift_carriers(bins);
                acquire.delay(symbols);
            }
            blocks += 1;
            if sync.state == State::Locked {
                return Some(blocks);
            }
        }
        None
    }

    #[test]
    fn ranked_offsets_lock_as_soon_as_trying_every_one() {
        const NEVER: usize = 30;
        let clean = kut();
        let power = clean.iter().map(Complex::norm_sqr).sum::<f32>() / clean.len() as f32;
        let (mut ranked, mut all) = (0, 0);
        for (seed, snr_db) in [40.0f32, 18.0, 16.0, 15.0].into_iter().enumerate() {
            for (shift_hz, start) in [(0.0, 0), (5_123.0, 31_007), (-9_400.0, 70_001)] {
                let mut iq = clean[start..].to_vec();
                let rate = crate::hd_radio::layout::INPUT_RATE_HZ;
                sdrmm_modem::synth::shift(&mut iq, shift_hz, rate);
                let sigma = (power / 10f32.powf(snr_db / 10.0) * 1.5).sqrt();
                sdrmm_modem::synth::add_noise(&mut iq, seed as u32 + 3, sigma);
                let new = blocks_to_lock(&iq, Sync::detect_cfo).unwrap_or(NEVER);
                assert!(new < NEVER, "{snr_db} dB, {shift_hz} Hz off: no lock");
                ranked += new;
                all += blocks_to_lock(&iq, exhaustive).unwrap_or(NEVER);
            }
        }
        assert!(ranked <= all, "{ranked} blocks to lock, {all} the long way");
    }

    #[test]
    fn a_reference_block_is_found_at_its_rotation() {
        let pattern = needle(2);
        let block: [u8; BLOCK] = std::array::from_fn(|i| pattern[i].unwrap_or(1));
        let rotated: [u8; BLOCK] = std::array::from_fn(|i| block[(i + BLOCK - 5) % BLOCK]);
        assert!(matches(&pattern, &block, 0));
        assert!(matches(&pattern, &rotated, 5));
        assert!(!matches(&needle(1), &block, 0));
    }

    #[test]
    fn a_block_that_never_came_coasts_and_erases_its_bits() {
        let mut sync = Sync::new();
        sync.state = State::Locked;
        sync.loop_phase.fill(2.0);
        sync.soft.fill(1);
        assert_eq!(sync.process().block, Some(0));
        assert_eq!(sync.loop_phase[LOWER_EDGE], 2.0);
        assert!(sync.soft.iter().all(|&bit| bit == 0));
        assert!(sync.mer_db.is_finite());
    }

    #[test]
    fn the_control_word_is_differentially_decoded() {
        assert_eq!(
            differential(&[
                1, 1, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0
            ])[..4],
            [1, 0, 1, 1]
        );
    }

    #[test]
    fn data_subcarriers_rise_in_frequency_across_both_sidebands() {
        let main: Vec<(usize, bool)> = data_carriers(0, MAIN_PARTITIONS).collect();
        assert_eq!(main.len(), 2 * MAIN_PARTITIONS * DATA_CARRIERS);
        assert!(main.windows(2).all(|pair| pair[0].0 < pair[1].0));
        assert_eq!(main[0], (LOWER_EDGE + 1, false));
        assert_eq!(main[main.len() - 1], (UPPER_EDGE - 1, true));
        let extended: Vec<usize> = data_carriers(MAIN_PARTITIONS, 2).map(|(c, _)| c).collect();
        assert_eq!(extended[0], LOWER_EDGE + MAIN_PARTITIONS * PARTITION + 1);
        assert_eq!(extended[36], UPPER_EDGE - 12 * PARTITION + 1);
    }
}
