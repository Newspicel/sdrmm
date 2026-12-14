//! The P3 and P4 logical channels of the extended partitions: interleaver IV, a convolutional
//! interleaver spanning 32 blocks, then the mother code punctured to rate 1/2 (NRSC-5 1011s).

use sdrmm_dsp::{ConvCode, Soft, ViterbiK7};

use super::{MOTHER, PERIOD, Tail, WRAP, push_punctured};
use crate::hd_radio::layout::{BLOCK, Carries, LANES, Lane};

/// Blocks the interleaver spans.
const SPAN: usize = 32;
/// Columns per partition: 18 data subcarriers of two bits each.
const COLUMNS: usize = 36;
/// One partition's soft bits in one block.
const PARTITION_BLOCK: usize = BLOCK * COLUMNS;
/// Partitions of both sidebands the widest lane interleaves across.
const MAX_LANE_PARTITIONS: usize = 4;
pub const KEPT_1_2: [bool; PERIOD] = [true, false, true, true, false, true];
/// Soft bits the widest P3 or P4 lane carries per block.
const LANE_BITS: usize = Lane::wide(0).bits();

/// The order interleaver IV reads a lane's held soft bits in, translated from nrsc5's
/// `interleaver_iv` (GPL-3, theori-io/nrsc5 src/decode.c). Each read takes one cell of the
/// last 32 blocks, then the newest soft bit is stored at `at`.
#[derive(Clone, Copy, Debug)]
pub struct Reads {
    lane: Lane,
    at: usize,
    taken: [usize; MAX_LANE_PARTITIONS],
    wrapped: bool,
}

impl Reads {
    pub const fn new(lane: Lane) -> Self {
        Self {
            lane,
            at: 0,
            taken: [0; MAX_LANE_PARTITIONS],
            wrapped: false,
        }
    }

    /// Soft bits the interleaver holds: 32 blocks of the lane.
    pub const fn span(&self) -> usize {
        SPAN * self.lane.bits()
    }

    /// The cell the next read takes, and where the soft bit that arrives with it is stored.
    pub fn next(&mut self) -> (usize, usize) {
        if self.at == self.span() {
            self.at = 0;
            self.taken = [0; MAX_LANE_PARTITIONS];
            self.wrapped = true;
        }
        let partitions = 2 * self.lane.partitions;
        let run = MAX_LANE_PARTITIONS * 2 / partitions;
        let partition = ((self.at + 2 * (run / 4)) / run) % partitions;
        let taken = self.taken[partition];
        self.taken[partition] += 1;
        let block = (taken % PARTITION_BLOCK + taken / PARTITION_BLOCK + partition * 7) % SPAN;
        let row = (11 * taken % PARTITION_BLOCK) / COLUMNS;
        let column = 11 * taken % COLUMNS;
        let cell = (block * BLOCK + row) * partitions * COLUMNS + partition * COLUMNS + column;
        let store = self.at;
        self.at += 1;
        (cell, store)
    }
}

/// One lane's interleaver IV: it reads a frame out of the last 32 blocks while it stores the
/// newest pair in their place.
struct Interleaver {
    lane: Option<Lane>,
    pair: Vec<Soft>,
    held: Vec<Soft>,
    reads: Option<Reads>,
    started: bool,
}

impl Interleaver {
    fn new() -> Self {
        Self {
            lane: None,
            pair: vec![0; 2 * LANE_BITS],
            held: vec![0; SPAN * LANE_BITS],
            reads: None,
            started: false,
        }
    }

    fn reset(&mut self, lane: Option<Lane>) {
        self.lane = lane;
        self.reads = lane.map(Reads::new);
        self.started = false;
    }

    /// Keeps block `block`'s soft bits; returns whether they completed a pair.
    fn store(&mut self, block: usize, soft: &[Soft]) -> bool {
        let Some(lane) = self.lane else {
            return false;
        };
        let bits = lane.bits();
        if block.is_multiple_of(2) {
            self.started = true;
        }
        if !self.started || soft.len() != bits {
            return false;
        }
        let half = block % 2;
        self.pair[half * bits..(half + 1) * bits].copy_from_slice(soft);
        half == 1
    }

    /// Reads the pair's frame into `mother`, depunctured, and stores the pair; false until
    /// the interleaver has held a whole span.
    fn read(&mut self, mother: &mut Vec<Soft>) -> bool {
        let (Some(lane), Some(reads)) = (self.lane, self.reads.as_mut()) else {
            return false;
        };
        mother.clear();
        for &value in &self.pair[..2 * lane.bits()] {
            let (cell, store) = reads.next();
            push_punctured(mother, self.held[cell], KEPT_1_2);
            self.held[store] = value;
        }
        reads.wrapped
    }
}

/// Deinterleaves and decodes the P3 and P4 frames of the extended partitions.
pub struct Extended {
    interleavers: [Interleaver; LANES],
    mother: Vec<Soft>,
    viterbi: ViterbiK7,
    decoded: Vec<bool>,
    /// The last frame each lane decoded, descrambled.
    pub bits: [Vec<u8>; LANES],
    /// The share of each lane's last frame's coded bits that arrived wrong.
    pub errors: [f32; LANES],
}

impl Extended {
    pub fn new() -> Self {
        Self {
            interleavers: std::array::from_fn(|_| Interleaver::new()),
            mother: Vec::with_capacity(3 * LANE_BITS),
            viterbi: ViterbiK7::with_capacity(ConvCode::new(&MOTHER), LANE_BITS + 2 * WRAP),
            decoded: Vec::with_capacity(LANE_BITS),
            bits: std::array::from_fn(|_| Vec::with_capacity(LANE_BITS)),
            errors: [0.0; LANES],
        }
    }

    /// Starts each lane afresh with the partitions a service mode gives it, if it carries
    /// a program.
    pub fn reset(&mut self, lanes: [Option<Lane>; LANES]) {
        for (interleaver, lane) in self.interleavers.iter_mut().zip(lanes) {
            interleaver.reset(lane.filter(|lane| lane.carries == Carries::Program));
        }
    }

    /// Takes lane `lane`'s soft bits of block `block`; returns whether they completed a
    /// frame, now in `bits[lane]`.
    pub fn push(&mut self, lane: usize, block: usize, soft: &[Soft]) -> bool {
        let interleaver = &mut self.interleavers[lane];
        if !interleaver.store(block, soft) || !interleaver.read(&mut self.mother) {
            return false;
        }
        let mut tail = Tail {
            viterbi: &mut self.viterbi,
            decoded: &mut self.decoded,
        };
        let coded = 2 * self.mother.len() / 3;
        self.errors[lane] = tail.decode(&self.mother, coded, &mut self.bits[lane]);
        true
    }
}

#[cfg(test)]
mod tests;
