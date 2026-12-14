//! Rate 1/n K=5 coding on an endless stream: an encoder that keeps its register between calls
//! and a Viterbi decoder that releases each bit a fixed depth behind the newest symbol, as
//! QPSK31 runs its code (G3PLX; fldigi `src/psk/psk.cxx` and `src/filters/viterbi.cxx`, GPL).

use super::{MAX_OUTPUTS, REGISTER_MASK, STATES, Soft, predecessor};

/// Decisions a released bit waits behind, about six constraint lengths.
pub const STREAM_DEPTH: usize = 32;

/// A K=5 encoder whose register carries over from one call to the next.
#[derive(Clone, Debug)]
pub struct ConvEncoder5 {
    polys: [u8; MAX_OUTPUTS],
    outputs: usize,
    register: u8,
}

impl ConvEncoder5 {
    /// # Panics
    /// When `polys` holds no generator or more than four.
    #[must_use]
    pub fn new(polys: &[u8]) -> Self {
        let (polys, outputs) = masked(polys);
        Self {
            polys,
            outputs,
            register: 0,
        }
    }

    /// Shifts `bit` in; bit `j` of the word returned is generator `j`'s parity.
    pub fn push(&mut self, bit: bool) -> u8 {
        self.register = (self.register << 1 | u8::from(bit)) & REGISTER_MASK;
        word(&self.polys[..self.outputs], self.register)
    }

    pub fn reset(&mut self) {
        self.register = 0;
    }
}

/// A soft K=5 Viterbi decoder for a stream without frames: every symbol in releases the bit
/// [`STREAM_DEPTH`] symbols back on the best path. It holds no room beyond its own arrays.
#[derive(Clone, Debug)]
pub struct StreamViterbi5 {
    polys: [u8; MAX_OUTPUTS],
    outputs: usize,
    metrics: [i32; STATES],
    decisions: [u16; STREAM_DEPTH],
    newest: usize,
    filled: usize,
}

impl StreamViterbi5 {
    /// # Panics
    /// When `polys` holds no generator or more than four.
    #[must_use]
    pub fn new(polys: &[u8]) -> Self {
        let (polys, outputs) = masked(polys);
        Self {
            polys,
            outputs,
            metrics: [0; STATES],
            decisions: [0; STREAM_DEPTH],
            newest: STREAM_DEPTH - 1,
            filled: 0,
        }
    }

    #[must_use]
    pub const fn outputs(&self) -> usize {
        self.outputs
    }

    /// Takes one symbol of soft values, positive for a one, and releases the bit
    /// [`STREAM_DEPTH`] symbols back once that many have come.
    pub fn push(&mut self, symbol: &[Soft]) -> Option<bool> {
        let mut next = [i32::MIN; STATES];
        let mut decisions = 0u16;
        for (state, slot) in next.iter_mut().enumerate() {
            for prev_high in [false, true] {
                let (prev, register) = predecessor(state, prev_high);
                let metric = self.metrics[prev].saturating_add(self.branch(register, symbol));
                if metric > *slot {
                    *slot = metric;
                    decisions = decisions & !(1 << state) | u16::from(prev_high) << state;
                }
            }
        }
        let top = next.iter().copied().max().unwrap_or(0);
        for (metric, value) in self.metrics.iter_mut().zip(next) {
            *metric = value - top;
        }
        self.newest = (self.newest + 1) % STREAM_DEPTH;
        self.decisions[self.newest] = decisions;
        self.filled = (self.filled + 1).min(STREAM_DEPTH);
        (self.filled == STREAM_DEPTH).then(|| self.oldest_bit())
    }

    /// Forgets the stream: the next symbol opens a fresh trellis.
    pub fn reset(&mut self) {
        self.metrics = [0; STATES];
        self.filled = 0;
    }

    fn oldest_bit(&self) -> bool {
        let mut state = self.best_state();
        for back in 0..STREAM_DEPTH - 1 {
            let at = (self.newest + STREAM_DEPTH - back) % STREAM_DEPTH;
            let prev_high = self.decisions[at] >> state & 1 == 1;
            state = predecessor(state, prev_high).0;
        }
        state & 1 == 1
    }

    fn best_state(&self) -> usize {
        (0..STATES)
            .max_by_key(|&state| self.metrics[state])
            .unwrap_or_default()
    }

    fn branch(&self, register: u8, symbol: &[Soft]) -> i32 {
        let word = word(&self.polys[..self.outputs], register);
        symbol
            .iter()
            .take(self.outputs)
            .enumerate()
            .map(|(index, &value)| {
                let value = i32::from(value);
                if word >> index & 1 == 1 {
                    value
                } else {
                    -value
                }
            })
            .sum()
    }
}

fn masked(polys: &[u8]) -> ([u8; MAX_OUTPUTS], usize) {
    assert!(
        (1..=MAX_OUTPUTS).contains(&polys.len()),
        "one to four generators"
    );
    let mut masked = [0u8; MAX_OUTPUTS];
    for (slot, &g) in masked.iter_mut().zip(polys) {
        *slot = g & REGISTER_MASK;
    }
    (masked, polys.len())
}

fn word(polys: &[u8], register: u8) -> u8 {
    polys.iter().enumerate().fold(0, |word, (index, &g)| {
        word | u8::from((register & g).count_ones() % 2 == 1) << index
    })
}

#[cfg(test)]
mod tests {
    use super::super::{CONFIDENT, encode_polys, soft};
    use super::*;
    use crate::coding::fec::test_data::random_bits;
    use crate::math::rng::Rng;

    const QPSK31: [u8; 2] = [0x17, 0x19];

    fn decoded(coded: &[Soft]) -> Vec<bool> {
        let mut viterbi = StreamViterbi5::new(&QPSK31);
        coded
            .as_chunks::<2>()
            .0
            .iter()
            .filter_map(|symbol| viterbi.push(symbol))
            .collect()
    }

    fn tailed(len: usize, seed: u64) -> Vec<bool> {
        let mut bits = random_bits(len, seed);
        bits.extend([false; STREAM_DEPTH]);
        bits
    }

    #[test]
    fn the_stream_encoder_matches_the_block_encoder_across_calls() {
        let bits = random_bits(200, 3);
        let mut block = Vec::new();
        encode_polys(&QPSK31, &bits, &mut block);
        let mut encoder = ConvEncoder5::new(&QPSK31);
        let streamed: Vec<bool> = bits
            .iter()
            .flat_map(|&bit| {
                let word = encoder.push(bit);
                [word & 1 == 1, word & 2 == 2]
            })
            .collect();
        assert_eq!(streamed, block);
    }

    #[test]
    fn a_clean_stream_comes_out_one_depth_late() {
        let bits = tailed(300, 7);
        let mut coded = Vec::new();
        encode_polys(&QPSK31, &bits, &mut coded);
        let softs: Vec<Soft> = coded.into_iter().map(soft).collect();
        let out = decoded(&softs);
        assert_eq!(out.len(), bits.len() - STREAM_DEPTH + 1);
        assert_eq!(out[..300], bits[..300]);
    }

    #[test]
    fn noise_and_scattered_errors_are_repaired() {
        let bits = tailed(2_000, 11);
        let mut coded = Vec::new();
        encode_polys(&QPSK31, &bits, &mut coded);
        let mut rng = Rng::mixed(5);
        let limit = f64::from(CONFIDENT);
        let mut softs: Vec<Soft> = coded
            .iter()
            .map(|&bit| {
                let clean = if bit { limit } else { -limit };
                (clean + 0.4 * limit * rng.normal()).clamp(-limit, limit) as Soft
            })
            .collect();
        for at in (9..softs.len()).step_by(37) {
            softs[at] = -softs[at];
        }
        let out = decoded(&softs);
        let errors = out[..2_000]
            .iter()
            .zip(&bits)
            .filter(|(a, b)| a != b)
            .count();
        assert_eq!(errors, 0);
    }

    #[test]
    fn a_reset_reads_a_new_stream_from_any_register() {
        let mut viterbi = StreamViterbi5::new(&QPSK31);
        let mut encoder = ConvEncoder5::new(&QPSK31);
        for bit in random_bits(100, 1) {
            let word = encoder.push(bit);
            viterbi.push(&[soft(word & 1 == 1), soft(word & 2 == 2)]);
        }
        viterbi.reset();
        let bits = tailed(120, 2);
        let mut out = Vec::new();
        for &bit in &bits {
            let word = encoder.push(bit);
            out.extend(viterbi.push(&[soft(word & 1 == 1), soft(word & 2 == 2)]));
        }
        assert_eq!(out[8..120], bits[8..120]);
    }
}
