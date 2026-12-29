//! Soft Viterbi decoding of rate 1/n convolutional codes of constraint length 9, such as
//! the HD Radio AM codes (NRSC-5 1012s section 9.1), for long tail-biting frames.

use crate::coding::fec::conv::Soft;
#[cfg(not(target_arch = "aarch64"))]
use crate::coding::fec::conv::pack_flags;

const MEMORY: u32 = 8;
const STATES: usize = 1 << MEMORY;
const PAIRS: usize = STATES / 2;
const REGISTERS: usize = 2 * STATES;
/// The butterfly holds only for generators tapping both ends of the register.
const OUTER_TAPS: u16 = 1 << MEMORY | 1;
const MAX_OUTPUTS: usize = 4;
/// Steps between metric renormalisations, far inside what an `i32` holds.
const NORMALIZE_EVERY: usize = 1024;

/// One survivor bit per state: whether it came from the odd predecessor.
type Decisions = [u64; STATES / 64];

/// One row a generator: `-1` where that output bit is clear for the even state of a pair, so
/// `(value ^ sign) - sign` turns a received soft value into its correlation.
type Signs = [[i32; PAIRS]; MAX_OUTPUTS];

/// A K=9 code: the shift register holds the newest input bit highest, output bit `j` of a
/// step is the parity of the register masked by generator `j`.
#[derive(Clone, Debug)]
pub struct CodeK9 {
    outputs: usize,
    branch: [u8; REGISTERS],
    signs: Option<Signs>,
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
        let signs = polys
            .iter()
            .all(|poly| poly & OUTER_TAPS == OUTER_TAPS)
            .then(|| {
                std::array::from_fn(|bit| {
                    std::array::from_fn(|pair| -i32::from(branch[2 * pair] >> bit & 1 == 0))
                })
            });
        Self {
            outputs: polys.len(),
            branch,
            signs,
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
        let decisions = match &self.code.signs {
            Some(signs) => butterfly(&self.metrics, &mut self.next, signs, symbol),
            None => self.scalar_step(symbol),
        };
        std::mem::swap(&mut self.metrics, &mut self.next);
        self.decisions.push(decisions);
    }

    fn scalar_step(&mut self, symbol: &[Soft]) -> Decisions {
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
        decisions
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

/// The two branches into a state pair carry opposite correlations when every generator taps
/// both ends of the register, so one sum serves four paths. Plain loops over whole arrays,
/// which the compiler turns into vectors.
fn butterfly(
    metrics: &[i32; STATES],
    next: &mut [i32; STATES],
    signs: &Signs,
    symbol: &[Soft],
) -> Decisions {
    #[cfg(target_arch = "aarch64")]
    {
        butterfly_neon(metrics, next, signs, symbol)
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let mut branch = [0i32; PAIRS];
        for (row, &value) in signs.iter().zip(symbol) {
            let value = i32::from(value);
            for (sum, &sign) in branch.iter_mut().zip(row) {
                *sum += (value ^ sign) - sign;
            }
        }
        let mut even = [0i32; PAIRS];
        let mut odd = [0i32; PAIRS];
        for (pair, &[from_even, from_odd]) in metrics.as_chunks::<2>().0.iter().enumerate() {
            even[pair] = from_even;
            odd[pair] = from_odd;
        }
        let mut taken = [0u8; STATES];
        let (low, high) = next.split_at_mut(PAIRS);
        let (taken_low, taken_high) = taken.split_at_mut(PAIRS);
        for pair in 0..PAIRS {
            let (a, b) = (even[pair] + branch[pair], odd[pair] - branch[pair]);
            low[pair] = a.max(b);
            taken_low[pair] = u8::from(b > a);
        }
        for pair in 0..PAIRS {
            let (c, d) = (even[pair] - branch[pair], odd[pair] + branch[pair]);
            high[pair] = c.max(d);
            taken_high[pair] = u8::from(d > c);
        }
        let mut decisions = [0u64; STATES / 64];
        for (word, flags) in decisions.iter_mut().zip(taken.as_chunks::<64>().0) {
            let mut bytes = [0u8; 8];
            for (byte, &flags) in bytes.iter_mut().zip(flags.as_chunks::<8>().0) {
                *byte = pack_flags(flags);
            }
            *word = u64::from_le_bytes(bytes);
        }
        decisions
    }
}

#[cfg(target_arch = "aarch64")]
fn butterfly_neon(
    metrics: &[i32; STATES],
    next: &mut [i32; STATES],
    signs: &Signs,
    symbol: &[Soft],
) -> Decisions {
    use std::arch::aarch64::{
        vaddq_s32, vaddvq_u32, vandq_u32, vcgtq_s32, vdupq_n_s32, veorq_s32, vld1q_s32, vld1q_u32,
        vld2q_s32, vmaxq_s32, vst1q_s32, vsubq_s32,
    };
    const BIT_WEIGHTS: [u32; 4] = [1, 2, 4, 8];
    let mut decisions = [0u64; STATES / 64];
    let mp = metrics.as_ptr();
    let low_ptr = next.as_mut_ptr();
    let high_ptr = unsafe { next.as_mut_ptr().add(PAIRS) };
    let outputs = symbol.len().min(MAX_OUTPUTS);
    unsafe {
        let weights = vld1q_u32(BIT_WEIGHTS.as_ptr());
        let mut vals = [vdupq_n_s32(0); MAX_OUTPUTS];
        for (slot, &soft) in vals.iter_mut().zip(symbol.iter().take(outputs)) {
            *slot = vdupq_n_s32(i32::from(soft));
        }
        for half in 0..2 {
            let base = half * 64;
            let mut d_low = 0u64;
            let mut d_high = 0u64;
            let mut step = 0usize;
            while step < 64 {
                let pair = base + step;
                let mut br = vdupq_n_s32(0);
                for gen_i in 0..outputs {
                    let s = vld1q_s32(signs[gen_i].as_ptr().add(pair));
                    br = vaddq_s32(br, vsubq_s32(veorq_s32(vals[gen_i], s), s));
                }
                let eo = vld2q_s32(mp.add(2 * pair));
                let a = vaddq_s32(eo.0, br);
                let b = vsubq_s32(eo.1, br);
                vst1q_s32(low_ptr.add(pair), vmaxq_s32(a, b));
                let m_low = vaddvq_u32(vandq_u32(vcgtq_s32(b, a), weights));
                d_low |= u64::from(m_low) << step;

                let c = vsubq_s32(eo.0, br);
                let d = vaddq_s32(eo.1, br);
                vst1q_s32(high_ptr.add(pair), vmaxq_s32(c, d));
                let m_high = vaddvq_u32(vandq_u32(vcgtq_s32(d, c), weights));
                d_high |= u64::from(m_high) << step;

                step += 4;
            }
            decisions[half] = d_low;
            decisions[half + 2] = d_high;
        }
    }
    decisions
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
    use crate::math::rng::Rng;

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
    fn the_butterfly_takes_the_scalar_decisions() {
        let mut rng = Rng::mixed(0x0909);
        for polys in [E1, E2] {
            let code = CodeK9::new(&polys);
            assert!(code.signs.is_some());
            let mut scalar_code = code.clone();
            scalar_code.signs = None;
            let mut fast = ViterbiK9::new(code);
            let mut scalar = ViterbiK9::new(scalar_code);
            for (steps, span) in [(1_500, 5), (400, 129), (1_500, 65_536)] {
                let received: Vec<Soft> = (0..3 * steps)
                    .map(|_| ((rng.bits() % span) as i64 - span as i64 / 2) as Soft)
                    .collect();
                let (mut got, mut expected) = (Vec::new(), Vec::new());
                assert_eq!(
                    fast.decode_tail_biting(&received, 64, &mut got),
                    scalar.decode_tail_biting(&received, 64, &mut expected)
                );
                assert_eq!(got, expected);
                assert_eq!(fast.decisions, scalar.decisions);
                assert_eq!(fast.metrics, scalar.metrics);
            }
        }
    }

    #[test]
    fn a_generator_off_the_ends_of_the_register_still_decodes() {
        let code = CodeK9::new(&[0o561, 0o752, 0o711]);
        assert!(code.signs.is_none());
        let bits = random_bits(300, 6);
        let mut coded = Vec::new();
        code.encode_tail_biting(&bits, &mut coded);
        let mut out = Vec::new();
        ViterbiK9::new(code).decode_tail_biting(&softs(&coded), 64, &mut out);
        assert_eq!(out, bits);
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
