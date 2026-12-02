//! The 8-VSB trellis code (A/53 Part 2 5.2.4, Figure 5.6) on twelve interleaved coders: `X2`
//! precoded into `Z2`, `X1` sent as `Z1` and driving a 4-state feedback coder whose second
//! delay is `Z0`. Each coder is decoded by a soft Viterbi search that keeps one data segment of
//! survivors and traces back once a segment.

use super::{
    DATA_SYMBOLS, LEVELS,
    layout::{CODERS, coder},
};

const STATES: usize = 4;
/// Symbols each coder sends in one data segment.
pub const STEPS: usize = DATA_SYMBOLS / CODERS;

/// The twelve coders' memories: bit 0 the precoder's last `Z2`, bit 1 the delay `S1` and bit 2
/// the delay `S2` that sends `Z0`.
#[derive(Clone, Copy, Debug, Default)]
pub struct TrellisEncoder {
    states: [u8; CODERS],
}

impl TrellisEncoder {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Codes the bit pair `X2 X1` on coder `coder` and returns the mapper's `Z2 Z1 Z0`.
    pub fn encode(&mut self, coder: usize, pair: u8) -> u8 {
        let state = self.states[coder];
        let (last, s1, s2) = (state & 1, (state >> 1) & 1, (state >> 2) & 1);
        let (x2, x1) = ((pair >> 1) & 1, pair & 1);
        let z2 = x2 ^ last;
        self.states[coder] = z2 | s2 << 1 | (s1 ^ x1) << 2;
        z2 << 2 | x1 << 1 | s2
    }
}

/// Twelve Viterbi searches, one per coder, over states `2 S1 + S2`. A step keeps one byte per
/// coder: bit `s` says whether state `s` was reached from `S1 = 1`, bit `4 + v` the `Z2` the
/// subset `v = 2 Z1 + Z0` decided.
#[derive(Clone, Debug)]
pub struct TrellisDecoder {
    metrics: [[f32; STATES]; CODERS],
    history: [[[u8; CODERS]; STEPS]; 2],
    slot: usize,
    held: usize,
    lead: [usize; 2],
    symbol: usize,
    coder: usize,
    last_z2: [u8; CODERS],
    path: [u8; STEPS],
}

impl Default for TrellisDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl TrellisDecoder {
    #[must_use]
    pub fn new() -> Self {
        Self {
            metrics: [[0.0; STATES]; CODERS],
            history: [[[0; CODERS]; STEPS]; 2],
            slot: 0,
            held: 0,
            lead: [0; 2],
            symbol: 0,
            coder: 0,
            last_z2: [0; CODERS],
            path: [0; STEPS],
        }
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Starts data segment `segment` (0 to 311 in its field).
    pub fn begin(&mut self, segment: usize) {
        if self.held > 0 {
            self.slot ^= 1;
        }
        self.lead[self.slot] = coder(segment, 0);
        self.coder = self.lead[self.slot];
        self.symbol = 0;
    }

    /// Adds the next data symbol, scaled to the nominal levels without pilot, and returns the
    /// level of the best survivor's newest symbol: the decision a feedback equalizer can use now.
    pub fn push(&mut self, value: f32) -> f32 {
        let step = self.symbol / CODERS;
        let (byte, best) = add_compare_select(&mut self.metrics[self.coder], value);
        if step < STEPS {
            self.history[self.slot][step][self.coder] = byte;
            self.symbol += 1;
        }
        self.coder = if self.coder + 1 == CODERS {
            0
        } else {
            self.coder + 1
        };
        LEVELS[usize::from(branch(best, byte).1)]
    }

    /// Ends the segment begun last. Once two segments are held, traces every coder back through
    /// both and writes the bit pairs `X2 X1` of the older one, in symbol order, to `pairs`.
    pub fn finish(&mut self, pairs: &mut [u8; DATA_SYMBOLS]) -> bool {
        self.held = (self.held + 1).min(2);
        if self.held < 2 {
            return false;
        }
        let older = self.slot ^ 1;
        let lead = self.lead[older];
        for coder in 0..CODERS {
            self.trace(coder);
            for (step, &z) in self.path.iter().enumerate() {
                let z2 = z >> 2;
                let x2 = z2 ^ self.last_z2[coder];
                self.last_z2[coder] = z2;
                let symbol = step * CODERS + (coder + CODERS - lead) % CODERS;
                pairs[symbol] = x2 << 1 | (z >> 1) & 1;
            }
        }
        true
    }

    /// Follows coder `coder` from its best state through the newer segment, then writes the
    /// older segment's symbols `Z2 Z1 Z0` to [`Self::path`].
    fn trace(&mut self, coder: usize) {
        let metrics = &self.metrics[coder];
        let mut state = (0..STATES).fold(
            0,
            |best, s| if metrics[s] < metrics[best] { s } else { best },
        );
        for step in (0..STEPS).rev() {
            state = branch(state, self.history[self.slot][step][coder]).0;
        }
        let older = &self.history[self.slot ^ 1];
        for step in (0..STEPS).rev() {
            let (from, z) = branch(state, older[step][coder]);
            self.path[step] = z;
            state = from;
        }
    }
}

/// The state a survivor came from and the symbol `Z2 Z1 Z0` it sent to reach `state`.
#[inline]
fn branch(state: usize, byte: u8) -> (usize, u8) {
    let from_high = (byte >> state) & 1;
    let (high, low) = ((state >> 1) as u8, (state & 1) as u8);
    let subset = 2 * (low ^ from_high) + high;
    let z2 = (byte >> (4 + subset)) & 1;
    (usize::from(2 * from_high + high), z2 << 2 | subset)
}

/// One trellis step for `value`: each subset scores the squared distance to the nearer of its
/// two levels, each state keeps the cheaper of its two predecessors, and the metrics shift so
/// the best is 0. Returns the step's byte and the best state.
#[inline]
fn add_compare_select(metrics: &mut [f32; STATES], value: f32) -> (u8, usize) {
    let mut cost = [0.0f32; 4];
    let mut byte = 0u8;
    for (subset, slot) in cost.iter_mut().enumerate() {
        let offset = value - (2.0 * subset as f32 - 3.0);
        let miss = offset.abs() - 4.0;
        *slot = miss * miss;
        byte |= u8::from(offset > 0.0) << (4 + subset);
    }
    let old = *metrics;
    let mut best = (f32::INFINITY, 0);
    for (state, slot) in metrics.iter_mut().enumerate() {
        let (high, low) = (state >> 1, state & 1);
        let stay = old[high] + cost[2 * low + high];
        let cross = old[2 + high] + cost[2 * (1 - low) + high];
        let metric = if cross < stay {
            byte |= 1 << state;
            cross
        } else {
            stay
        };
        *slot = metric;
        if metric < best.0 {
            best = (metric, state);
        }
    }
    for metric in metrics.iter_mut() {
        *metric -= best.0;
    }
    (byte, best.1)
}

#[cfg(test)]
mod tests;
