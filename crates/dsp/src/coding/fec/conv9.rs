//! Soft Viterbi decoding of rate 1/n convolutional codes of constraint length 9, such as
//! the HD Radio AM codes (NRSC-5 1012s section 9.1), for long tail-biting frames.

use crate::coding::fec::conv::Soft;

const MEMORY: u32 = 8;
const STATES: usize = 1 << MEMORY;
const REGISTERS: usize = 2 * STATES;
const MAX_OUTPUTS: usize = 4;
/// Steps between metric renormalisations, far inside what an `i32` holds.
const NORMALIZE_EVERY: usize = 1024;

/// One survivor bit per state: whether it came from the odd predecessor.
type Decisions = [u64; STATES / 64];

/// A K=9 code: the shift register holds the newest input bit highest, output bit `j` of a
/// step is the parity of the register masked by generator `j`.
#[derive(Clone, Debug)]
pub struct CodeK9 {
    outputs: usize,
    branch: [u8; REGISTERS],
}

impl CodeK9 {
    /// # Panics
    /// When `polys` holds no generator or more than four.
    #[must_use]
    pub fn new(polys: &[u16]) -> Self {
        assert!(
            (1..=MAX_OUTPUTS).contains(&polys.len()),
            "a K=9 code needs between 1 and {MAX_OUTPUTS} generators"
        );
        let mut branch = [0u8; REGISTERS];
        for (register, slot) in branch.iter_mut().enumerate() {
            for (index, &poly) in polys.iter().enumerate() {
                if (register as u16 & poly).count_ones() % 2 == 1 {
                    *slot |= 1 << index;
                }
            }
        }
        Self {
            outputs: polys.len(),
            branch,
        }
    }

    #[must_use]
    pub const fn outputs(&self) -> usize {
        self.outputs
    }

    /// Encodes `bits` as one tail-biting block: the register starts as the block's own last
    /// eight bits leave it.
    pub fn encode_tail_biting(&self, bits: &[bool], out: &mut Vec<bool>) {
        let mut state = bits
            .iter()
            .rev()
            .take(MEMORY as usize)
            .rev()
            .fold(0usize, |state, &bit| {
                state >> 1 | usize::from(bit) << (MEMORY - 1)
            });
        for &bit in bits {
            let register = usize::from(bit) << MEMORY | state;
            let word = self.branch[register];
            out.extend((0..self.outputs).map(|index| word >> index & 1 == 1));
            state = register >> 1;
        }
    }

    fn metric(&self, register: usize, symbol: &[Soft]) -> i32 {
        let word = self.branch[register];
        symbol
            .iter()
            .enumerate()
            .map(|(index, &value)| {
                if word >> index & 1 == 1 {
                    i32::from(value)
                } else {
                    -i32::from(value)
                }
            })
            .sum()
    }
}

/// The decoder: a 256-state trellis whose decisions it keeps in room held from the start.
pub struct ViterbiK9 {
    code: CodeK9,
    metrics: [i32; STATES],
    next: [i32; STATES],
    decisions: Vec<Decisions>,
}

impl ViterbiK9 {
    #[must_use]
    pub fn new(code: CodeK9) -> Self {
        Self::with_capacity(code, 0)
    }

    /// Holds room for blocks of up to `steps` trellis steps, wrap included, so decoding one
    /// allocates nothing.
    #[must_use]
    pub fn with_capacity(code: CodeK9, steps: usize) -> Self {
        Self {
            code,
            metrics: [0; STATES],
            next: [0; STATES],
            decisions: Vec::with_capacity(steps),
        }
    }

    #[must_use]
    pub const fn code(&self) -> &CodeK9 {
        &self.code
    }

    /// Decodes one tail-biting block from its soft values, positive for a one, `ERASURE` where
    /// a bit was punctured. The trellis opens `wrap` steps before the block on its own end and
    /// runs `wrap` steps past it into its start, so both edges settle. Returns the winning
    /// path's metric.
    pub fn decode_tail_biting(&mut self, coded: &[Soft], wrap: usize, out: &mut Vec<bool>) -> i32 {
        let outputs = self.code.outputs;
        let steps = coded.len() / outputs;
        if steps == 0 {
            return 0;
        }
        let wrap = wrap.min(steps);
        self.decisions.clear();
        self.metrics = [0; STATES];
        for index in 0..steps + 2 * wrap {
            let at = (index + steps - wrap) % steps * outputs;
            self.step(&coded[at..at + outputs]);
            if index % NORMALIZE_EVERY == NORMALIZE_EVERY - 1 {
                self.normalize();
            }
        }
        let (state, metric) = self.best();
        let start = out.len();
        let mut state = state;
        for (index, decisions) in self.decisions.iter().enumerate().rev() {
            if (wrap..wrap + steps).contains(&index) {
                out.push(state >> (MEMORY - 1) & 1 == 1);
            }
            let odd = decisions[state / 64] >> (state % 64) & 1;
            state = (state << 1 | odd as usize) & (STATES - 1);
        }
        out[start..].reverse();
        metric
    }

    /// One add-compare-select per state: state `s` is reached from `2(s mod 128)` and the odd
    /// state after it, the input bit being `s`'s highest.
    fn step(&mut self, symbol: &[Soft]) {
        let mut decisions = [0u64; STATES / 64];
        for target in 0..STATES {
            let even = (target << 1) & (STATES - 1);
            let register = target << 1;
            let from_even = self.metrics[even] + self.code.metric(register, symbol);
            let from_odd = self.metrics[even | 1] + self.code.metric(register | 1, symbol);
            if from_odd > from_even {
                self.next[target] = from_odd;
                decisions[target / 64] |= 1 << (target % 64);
            } else {
                self.next[target] = from_even;
            }
        }
        std::mem::swap(&mut self.metrics, &mut self.next);
        self.decisions.push(decisions);
    }

    fn normalize(&mut self) {
        let top = self.metrics.iter().copied().max().unwrap_or(0);
        for metric in &mut self.metrics {
            *metric -= top;
        }
    }

    fn best(&self) -> (usize, i32) {
        let mut best = (0, i32::MIN);
        for (state, &metric) in self.metrics.iter().enumerate() {
            if metric > best.1 {
                best = (state, metric);
            }
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::{
        super::{
            conv::{CONFIDENT, ERASURE, soft},
            test_data::random_bits,
        },
        *,
    };

    /// The HD Radio AM codes E1 and E2 (NRSC-5 1012s table 9-2).
    const E1: [u16; 3] = [0o561, 0o657, 0o711];
    const E2: [u16; 3] = [0o561, 0o753, 0o711];

    fn softs(bits: &[bool]) -> Vec<Soft> {
        bits.iter().copied().map(soft).collect()
    }

    #[test]
    fn an_impulse_answers_with_each_generator() {
        let code = CodeK9::new(&E1);
        let mut bits = vec![false; 16];
        bits[3] = true;
        let mut coded = Vec::new();
        code.encode_tail_biting(&bits, &mut coded);
        for (index, poly) in E1.iter().enumerate() {
            let response: Vec<bool> = (3..12).map(|step| coded[3 * step + index]).collect();
            let expected: Vec<bool> = (0..9).map(|delay| poly >> (8 - delay) & 1 == 1).collect();
            assert_eq!(response, expected, "generator {poly:o}");
        }
    }

    #[test]
    fn a_long_tail_biting_block_repairs_scattered_errors() {
        let code = CodeK9::new(&E2);
        let bits = random_bits(3_000, 9);
        let mut coded = Vec::new();
        code.encode_tail_biting(&bits, &mut coded);
        let mut received = softs(&coded);
        for position in (5..received.len()).step_by(13) {
            received[position] = -received[position];
        }
        let mut viterbi = ViterbiK9::with_capacity(code, 3_000 + 128);
        let mut out = Vec::new();
        viterbi.decode_tail_biting(&received, 64, &mut out);
        assert_eq!(out, bits);
    }

    #[test]
    fn a_short_block_wraps_onto_itself() {
        let code = CodeK9::new(&E2);
        let bits = random_bits(80, 4);
        let mut coded = Vec::new();
        code.encode_tail_biting(&bits, &mut coded);
        let mut out = Vec::new();
        let metric = ViterbiK9::new(code).decode_tail_biting(&softs(&coded), 64, &mut out);
        assert_eq!(out, bits);
        assert!(metric > 0);
    }

    #[test]
    fn punctured_to_rate_five_twelfths_it_still_decodes() {
        let pattern = [
            true, false, true, true, false, true, true, false, true, true, true, true, true, true,
            true,
        ];
        let code = CodeK9::new(&E1);
        let bits = random_bits(3_750, 21);
        let mut coded = Vec::new();
        code.encode_tail_biting(&bits, &mut coded);
        let mut received: Vec<Soft> = coded
            .iter()
            .zip(pattern.iter().cycle())
            .map(|(&bit, &kept)| if kept { soft(bit) } else { ERASURE })
            .collect();
        for position in (7..received.len()).step_by(41) {
            if received[position] != ERASURE {
                received[position] = -received[position] / 2;
            }
        }
        let mut out = Vec::new();
        ViterbiK9::new(code).decode_tail_biting(&received, 64, &mut out);
        assert_eq!(out, bits);
    }

    #[test]
    fn decoding_reuses_the_room_it_was_given() {
        let code = CodeK9::new(&E2);
        let bits = random_bits(500, 2);
        let mut coded = Vec::new();
        code.encode_tail_biting(&bits, &mut coded);
        let mut viterbi = ViterbiK9::with_capacity(code, 500 + 128);
        let room = viterbi.decisions.capacity();
        let mut out = Vec::with_capacity(500);
        viterbi.decode_tail_biting(&softs(&coded), 64, &mut out);
        assert_eq!(out, bits);
        assert_eq!(viterbi.decisions.capacity(), room);
        assert_eq!(soft(true), CONFIDENT);
    }
}
