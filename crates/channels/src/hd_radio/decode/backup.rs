//! P1 in MP5 and MP6, sent twice (NRSC-5 1011s figures 9-9 and 9-10): at rate 2/5 in the
//! primary main sidebands, one transfer frame a block pair, and as P1' at rate 1/2 in PX2,
//! interleaved over its block pair and delayed by `DIVERSITY_FRAMES` L1 frames. Both are
//! punctured from one mother code, so a receiver that holds P1 that long adds the two copies'
//! soft bits before the Viterbi decoder; the standard leaves the combining to the receiver.
//! Until the held P1 reaches back that far, P1' is decoded alone.

use sdrmm_dsp::{ConvCode, Soft, ViterbiK7};

use super::{
    InterleaverI, KEPT_1_2, MOTHER, Tail, WRAP,
    interleaver::{PX2_MP5, backup},
    push_punctured,
};
use crate::hd_radio::layout::{DIVERSITY_FRAMES, LANE_BITS, Lane, PAIRS};

/// P1 frames the receiver holds: every block pair of the last `DIVERSITY_FRAMES` L1 frames.
const HELD: usize = DIVERSITY_FRAMES * PAIRS;

/// Decodes P1 from P1' and the primary main sidebands' copy of it.
pub struct Backup {
    lane: Option<Lane>,
    interleaver: InterleaverI,
    pair: Vec<Soft>,
    started: bool,
    /// The primary main sidebands' P1 frames as mother code soft bits, one slot a pair.
    main: Vec<Soft>,
    kept: [bool; HELD],
    /// The L1 frame slot whose pairs P1' now repeats.
    oldest: usize,
    mother: Vec<Soft>,
    viterbi: ViterbiK7,
    decoded: Vec<bool>,
    /// The last P1 frame, descrambled.
    pub bits: Vec<u8>,
    /// The share of its coded bits, both copies', that arrived wrong.
    pub errors: f32,
    /// Whether the last frame had both copies.
    pub combined: bool,
}

impl Backup {
    pub fn new() -> Self {
        Self {
            lane: None,
            interleaver: PX2_MP5,
            pair: vec![0; 2 * LANE_BITS],
            started: false,
            main: vec![0; HELD * 3 * LANE_BITS],
            kept: [false; HELD],
            oldest: 0,
            mother: Vec::with_capacity(3 * LANE_BITS),
            viterbi: ViterbiK7::with_capacity(ConvCode::new(&MOTHER), LANE_BITS + 2 * WRAP),
            decoded: Vec::with_capacity(LANE_BITS),
            bits: Vec::with_capacity(LANE_BITS),
            errors: 0.0,
            combined: false,
        }
    }

    /// Starts afresh on P1' in `lane`, forgetting every held frame.
    pub fn reset(&mut self, lane: Option<Lane>) {
        self.lane = lane;
        self.interleaver = lane.map_or(PX2_MP5, backup);
        self.started = false;
        self.kept = [false; HELD];
        self.oldest = 0;
    }

    /// Soft mother code bits of one P1 frame.
    fn stride(&self) -> usize {
        3 * self.lane.map_or(0, Lane::bits)
    }

    /// Ends an L1 frame: holds its P1 frames from the primary main sidebands, when it brought
    /// them, in place of those P1' has just repeated.
    pub fn end_frame(&mut self, main: Option<&[Soft]>) {
        if self.lane.is_none() {
            return;
        }
        let stride = self.stride();
        let slots = self.oldest * PAIRS..(self.oldest + 1) * PAIRS;
        let held = main.filter(|soft| soft.len() == PAIRS * stride);
        if let Some(soft) = held {
            self.main[slots.start * stride..slots.end * stride].copy_from_slice(soft);
        }
        self.kept[slots].fill(held.is_some());
        self.oldest = (self.oldest + 1) % DIVERSITY_FRAMES;
    }

    /// Takes block `block`'s P1' soft bits; returns whether they completed a pair and its P1
    /// frame is now in `bits`.
    pub fn push(&mut self, block: usize, soft: &[Soft]) -> bool {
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
        if half == 0 {
            return false;
        }
        self.decode(block / 2);
        true
    }

    /// Deinterleaves the pair's P1', adds the held copy of the same frame when there is one,
    /// and decodes it.
    fn decode(&mut self, pair: usize) {
        self.mother.clear();
        let coded = 2 * self.lane.map_or(0, Lane::bits);
        for i in 0..coded {
            push_punctured(
                &mut self.mother,
                self.pair[self.interleaver.cell(i)],
                KEPT_1_2,
            );
        }
        let slot = self.oldest * PAIRS + pair;
        self.combined = self.kept[slot];
        if self.combined {
            let stride = self.stride();
            let held = &self.main[slot * stride..(slot + 1) * stride];
            for (value, &main) in self.mother.iter_mut().zip(held) {
                *value = value.saturating_add(main);
            }
        }
        let mut tail = Tail {
            viterbi: &mut self.viterbi,
            decoded: &mut self.decoded,
        };
        let sent = if self.combined { coded * 3 / 2 } else { coded };
        self.errors = tail.decode(&self.mother, sent, &mut self.bits);
    }
}

#[cfg(test)]
mod tests;
