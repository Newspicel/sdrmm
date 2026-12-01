const MIN_K: u32 = 3;
const MAX_K: u32 = 8;
const UNREACHED: f32 = f32::NEG_INFINITY;
const K7: u32 = 7;
const K7_G1: u32 = 0o171;
const K7_G2: u32 = 0o133;

/// One survivor bit a state, so up to 128 states (K = 8) fit.
type Decision = u128;

#[derive(Clone, Debug)]
pub struct SoftViterbi {
    k: u32,
    states: usize,
    outputs: Vec<u8>,
    scratch: Scratch,
}

/// Working memory [`SoftViterbi::decode_into`] keeps between frames, so decoding reuses it.
#[derive(Clone, Debug, Default)]
struct Scratch {
    metric: Vec<f32>,
    next: Vec<f32>,
    decisions: Vec<Decision>,
}

impl SoftViterbi {
    #[must_use]
    pub fn new(k: u32, g1: u32, g2: u32) -> Self {
        assert!((MIN_K..=MAX_K).contains(&k), "constraint length {k}");
        let states = 1usize << (k - 1);
        let outputs = (0..states * 2)
            .map(|index| {
                let register = ((index as u32 & 1) << (k - 1)) | (index as u32 >> 1);
                let first = (register & g1).count_ones() & 1;
                let second = (register & g2).count_ones() & 1;
                (first | second << 1) as u8
            })
            .collect();
        Self {
            k,
            states,
            outputs,
            scratch: Scratch::default(),
        }
    }

    #[must_use]
    pub fn k7() -> Self {
        Self::new(K7, K7_G1, K7_G2)
    }

    /// Holds room for frames of up to `steps` coded pairs, so the first one
    /// [`Self::decode_into`] reads grows nothing.
    #[must_use]
    pub fn holding(mut self, steps: usize) -> Self {
        self.scratch.metric.reserve(self.states);
        self.scratch.next.reserve(self.states);
        self.scratch.decisions.reserve(steps);
        self
    }

    fn next_state(&self, state: usize, bit: usize) -> usize {
        (bit << (self.k - 2)) | (state >> 1)
    }

    /// Encodes into a fresh buffer; see [`SoftViterbi::encode_into`] to reuse one.
    #[must_use]
    pub fn encode(&self, bits: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(bits.len() * 2);
        self.encode_into(bits, &mut out);
        out
    }

    /// Replaces `out` with the coded pairs of `bits`, reusing its buffer.
    pub fn encode_into(&self, bits: &[u8], out: &mut Vec<u8>) {
        out.clear();
        out.reserve(bits.len() * 2);
        let mut state = 0usize;
        for &bit in bits {
            let bit = usize::from(bit & 1);
            let pair = self.outputs[state * 2 + bit];
            out.push(pair & 1);
            out.push(pair >> 1);
            state = self.next_state(state, bit);
        }
    }

    /// Decodes into fresh buffers; see [`SoftViterbi::decode_into`] to reuse them.
    #[must_use]
    pub fn decode(&self, soft: &[f32]) -> Vec<u8> {
        let mut bits = Vec::new();
        self.run(soft, &mut Scratch::default(), &mut bits);
        bits
    }

    /// Replaces `bits` with the decoded frame, reusing the trellis buffers of earlier frames.
    pub fn decode_into(&mut self, soft: &[f32], bits: &mut Vec<u8>) {
        let mut scratch = std::mem::take(&mut self.scratch);
        self.run(soft, &mut scratch, bits);
        self.scratch = scratch;
    }

    fn run(&self, soft: &[f32], scratch: &mut Scratch, bits: &mut Vec<u8>) {
        let Scratch {
            metric,
            next,
            decisions,
        } = scratch;
        metric.clear();
        metric.resize(self.states, UNREACHED);
        metric[0] = 0.0;
        next.clear();
        next.resize(self.states, UNREACHED);
        decisions.clear();
        for &[first, second] in soft.as_chunks::<2>().0 {
            decisions.push(self.step(metric.as_slice(), next.as_mut_slice(), first, second));
            std::mem::swap(metric, next);
        }
        self.traceback(metric, decisions, bits);
    }

    /// One add-compare-select per butterfly: states `2j` and `2j + 1` both lead to `j` on a 0
    /// and to `j + states / 2` on a 1. A tie, or two unreached states, keeps the even one.
    fn step(&self, metric: &[f32], next: &mut [f32], first: f32, second: f32) -> Decision {
        let half = self.states / 2;
        let (on_zero, on_one) = next.split_at_mut(half);
        let (mut zero_from_odd, mut one_from_odd) = (0u64, 0u64);
        for (j, ((&[even, odd], zero), one)) in metric
            .as_chunks::<2>()
            .0
            .iter()
            .zip(on_zero.iter_mut())
            .zip(on_one.iter_mut())
            .enumerate()
        {
            let pairs = &self.outputs[4 * j..4 * j + 4];
            let (metric, from_odd) = survivor(
                extend(even, pairs[0], first, second),
                extend(odd, pairs[2], first, second),
            );
            *zero = metric;
            zero_from_odd |= from_odd << j;
            let (metric, from_odd) = survivor(
                extend(even, pairs[1], first, second),
                extend(odd, pairs[3], first, second),
            );
            *one = metric;
            one_from_odd |= from_odd << j;
        }
        Decision::from(zero_from_odd) | Decision::from(one_from_odd) << half
    }

    fn traceback(&self, metric: &[f32], decisions: &[Decision], bits: &mut Vec<u8>) {
        let mask = self.states - 1;
        let mut state = metric
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map_or(0, |(index, _)| index);
        bits.clear();
        bits.resize(decisions.len(), 0);
        for (bit, &decision) in bits.iter_mut().zip(decisions).rev() {
            *bit = (state >> (self.k - 2)) as u8;
            let lost = (decision >> state) & 1;
            state = ((state << 1) | lost as usize) & mask;
        }
    }
}

fn extend(metric: f32, pair: u8, first: f32, second: f32) -> f32 {
    let e1 = if pair & 1 == 1 { first } else { -first };
    let e2 = if pair >> 1 == 1 { second } else { -second };
    metric + e1 + e2
}

fn survivor(from_even: f32, from_odd: f32) -> (f32, u64) {
    if from_odd > from_even {
        (from_odd, 1)
    } else {
        (from_even, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::{super::test_data, *};
    use crate::math::rng::Rng;

    fn random_bits(n: usize, seed: u64) -> Vec<u8> {
        test_data::random_bits(n, seed)
            .into_iter()
            .map(u8::from)
            .collect()
    }

    fn antipodal(coded: &[u8]) -> Vec<f32> {
        coded
            .iter()
            .map(|&b| if b == 1 { 1.0 } else { -1.0 })
            .collect()
    }

    #[test]
    fn a_clean_block_round_trips() {
        let code = SoftViterbi::k7();
        let mut bits = random_bits(300, 1);
        bits.extend([0; 6]);
        assert_eq!(code.decode(&antipodal(&code.encode(&bits))), bits);
    }

    #[test]
    fn sparse_hard_errors_are_corrected() {
        let code = SoftViterbi::k7();
        let mut bits = random_bits(400, 2);
        bits.extend([0; 6]);
        let mut soft = antipodal(&code.encode(&bits));
        for i in (7..soft.len()).step_by(25) {
            soft[i] = -soft[i];
        }
        assert_eq!(code.decode(&soft), bits);
    }

    #[test]
    fn moderate_noise_decodes() {
        let code = SoftViterbi::new(7, 0o133, 0o171);
        let mut bits = random_bits(400, 3);
        bits.extend([0; 6]);
        let mut rng = Rng::mixed(0x1234_5678);
        let soft: Vec<f32> = antipodal(&code.encode(&bits))
            .into_iter()
            .map(|v| v + (rng.uniform() as f32 * 2.0 - 1.0) * 0.9)
            .collect();
        assert_eq!(code.decode(&soft), bits);
    }

    #[test]
    fn the_longest_constraint_length_round_trips_through_errors() {
        let code = SoftViterbi::new(8, 0o247, 0o371);
        let mut bits = random_bits(300, 5);
        bits.extend([0; 7]);
        let mut soft = antipodal(&code.encode(&bits));
        for i in (11..soft.len()).step_by(29) {
            soft[i] = -soft[i];
        }
        assert_eq!(code.decode(&soft), bits);
    }

    #[test]
    fn decode_into_matches_decode_and_keeps_its_buffer() {
        let mut code = SoftViterbi::k7();
        let mut bits = random_bits(200, 6);
        bits.extend([0; 6]);
        let soft = antipodal(&code.encode(&bits));
        let mut out = Vec::new();
        code.decode_into(&soft, &mut out);
        assert_eq!(out, code.decode(&soft));
        let buffer = out.as_ptr();
        code.decode_into(&soft, &mut out);
        assert_eq!(out, bits);
        assert_eq!(out.as_ptr(), buffer);
    }

    #[test]
    fn encode_into_matches_encode_and_keeps_its_buffer() {
        let code = SoftViterbi::k7();
        let bits = random_bits(200, 7);
        let mut out = Vec::new();
        code.encode_into(&bits, &mut out);
        assert_eq!(out, code.encode(&bits));
        let buffer = out.as_ptr();
        code.encode_into(&bits[..100], &mut out);
        assert_eq!(out, code.encode(&bits[..100]));
        assert_eq!(out.as_ptr(), buffer);
    }

    #[test]
    fn shorter_constraint_lengths_round_trip() {
        let code = SoftViterbi::new(5, 0o23, 0o35);
        let mut bits = random_bits(120, 4);
        bits.extend([0; 4]);
        assert_eq!(code.decode(&antipodal(&code.encode(&bits))), bits);
    }
    fn push_step(
        code: &SoftViterbi,
        metric: &[f32],
        first: f32,
        second: f32,
    ) -> (Vec<f32>, Decision) {
        let mut next = vec![UNREACHED; code.states];
        let mut decision: Decision = 0;
        for (state, &m) in metric.iter().enumerate() {
            if m == UNREACHED {
                continue;
            }
            for bit in 0..2 {
                let candidate = extend(m, code.outputs[state * 2 + bit], first, second);
                let target = code.next_state(state, bit);
                if candidate > next[target] {
                    next[target] = candidate;
                    decision = decision & !(1 << target) | ((state as Decision & 1) << target);
                }
            }
        }
        (next, decision)
    }

    #[test]
    fn butterflies_match_a_state_by_state_trellis_ties_included() {
        let mut rng = Rng::mixed(0x5eed);
        for (k, g1, g2) in [
            (3, 0o5, 0o7),
            (5, 0o23, 0o35),
            (7, 0o171, 0o133),
            (8, 0o247, 0o371),
        ] {
            let code = SoftViterbi::new(k, g1, g2);
            let mut metric = vec![UNREACHED; code.states];
            metric[0] = 0.0;
            for _ in 0..400 {
                let [first, second] = [(); 2].map(|()| (rng.uniform() * 4.0 - 2.0).round() as f32);
                let (expected, expected_decision) = push_step(&code, &metric, first, second);
                let mut next = vec![0.0; code.states];
                let decision = code.step(&metric, &mut next, first, second);
                assert_eq!(decision, expected_decision, "K={k}");
                assert_eq!(next, expected, "K={k}");
                metric = next;
            }
        }
    }
}
