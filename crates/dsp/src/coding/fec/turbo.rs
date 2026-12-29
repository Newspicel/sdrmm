const STATES: usize = 8;
const TAIL: usize = 3;
const STREAMS: usize = 3;
const COLUMNS: usize = 32;
const COLUMN_ORDER: [usize; COLUMNS] = [
    0, 16, 8, 24, 4, 20, 12, 28, 2, 18, 10, 26, 6, 22, 14, 30, 1, 17, 9, 25, 5, 21, 13, 29, 3, 19,
    11, 27, 7, 23, 15, 31,
];
/// Corrects the optimism of the max-log approximation between half iterations.
const EXTRINSIC_SCALE: f32 = 0.75;
const UNREACHED: f32 = -1e20;

type Metrics = [f32; STATES];

/// The next state and the parity bit an input makes from a state, the newest delay lowest.
const fn step(state: usize, input: usize) -> (usize, usize) {
    let (r0, r1, r2) = (state & 1, state >> 1 & 1, state >> 2 & 1);
    let fed = input ^ r2 ^ r1;
    let parity = r2 ^ r0 ^ fed;
    ((state << 1 & 0b110) | fed, parity)
}

/// The input that feeds a zero into the register, which ends the trellis in state zero.
const fn tail_input(state: usize) -> usize {
    (state >> 1 & 1) ^ (state >> 2 & 1)
}

/// The turbo code of LTE (TS 36.212, 5.1.3) for one block size.
///
/// Coded bits run in triples: systematic, first parity, second parity, with four triples of
/// trellis tail at the end.
#[derive(Clone, Debug)]
pub struct TurboCode {
    interleaver: Vec<usize>,
}

impl TurboCode {
    /// A code over `block` bits whose interleaver reads bit `f1 * i + f2 * i * i`.
    #[must_use]
    pub fn new(block: usize, f1: usize, f2: usize) -> Self {
        Self {
            interleaver: (0..block)
                .map(|i| (f1 * i + f2 * i % block * i) % block)
                .collect(),
        }
    }

    #[must_use]
    pub fn block(&self) -> usize {
        self.interleaver.len()
    }

    /// Bits in each of the three coded streams.
    #[must_use]
    pub fn stream(&self) -> usize {
        self.block() + TAIL + 1
    }

    #[must_use]
    pub fn coded(&self) -> usize {
        STREAMS * self.stream()
    }

    #[must_use]
    pub fn encode(&self, data: &[bool]) -> Vec<bool> {
        let block = self.block();
        let mut coded = vec![false; self.coded()];
        let mut plain = 0;
        let mut mixed = 0;
        for (i, &from) in self.interleaver.iter().enumerate() {
            let (next_plain, first) = step(plain, usize::from(data[i]));
            let (next_mixed, second) = step(mixed, usize::from(data[from]));
            coded[STREAMS * i] = data[i];
            coded[STREAMS * i + 1] = first == 1;
            coded[STREAMS * i + 2] = second == 1;
            plain = next_plain;
            mixed = next_mixed;
        }
        for (encoder, mut state) in [plain, mixed].into_iter().enumerate() {
            for i in 0..TAIL {
                let input = tail_input(state);
                let (next, parity) = step(state, input);
                let at = tail_at(block, encoder, i);
                coded[at] = input == 1;
                coded[at + 1] = parity == 1;
                state = next;
            }
        }
        coded
    }
}

/// Where the `i`th tail input of an encoder sits in the coded triples, its parity right after.
const fn tail_at(block: usize, encoder: usize, i: usize) -> usize {
    STREAMS * block + 2 * (TAIL * encoder + i)
}

/// A max-log-MAP decoder for one [`TurboCode`]. Positive soft values mean one.
pub struct TurboDecoder {
    code: TurboCode,
    systematic: Vec<f32>,
    prior: Vec<f32>,
    extrinsic: Vec<f32>,
    forward: Vec<Metrics>,
    parity: [Vec<f32>; 2],
    tails: [[(f32, f32); TAIL]; 2],
    bits: Vec<bool>,
}

impl TurboDecoder {
    #[must_use]
    pub fn new(code: TurboCode) -> Self {
        let block = code.block();
        Self {
            code,
            systematic: vec![0.0; block],
            prior: vec![0.0; block],
            extrinsic: vec![0.0; block],
            forward: vec![[0.0; STATES]; block + 1],
            parity: [vec![0.0; block], vec![0.0; block]],
            tails: [[(0.0, 0.0); TAIL]; 2],
            bits: vec![false; block],
        }
    }

    /// Decodes until `accept` takes the block or `iterations` run out.
    pub fn decode(
        &mut self,
        coded: &[f32],
        iterations: usize,
        mut accept: impl FnMut(&[bool]) -> bool,
    ) -> bool {
        self.load(coded);
        (0..iterations).any(|_| {
            self.iterate();
            accept(&self.bits)
        })
    }

    fn load(&mut self, coded: &[f32]) {
        let block = self.code.block();
        for (i, triple) in coded
            .as_chunks::<STREAMS>()
            .0
            .iter()
            .take(block)
            .enumerate()
        {
            self.systematic[i] = triple[0];
            self.parity[0][i] = triple[1];
            self.parity[1][i] = triple[2];
        }
        for (encoder, tail) in self.tails.iter_mut().enumerate() {
            for (i, pair) in tail.iter_mut().enumerate() {
                let at = tail_at(block, encoder, i);
                *pair = (coded[at], coded[at + 1]);
            }
        }
        self.prior.fill(0.0);
    }

    fn iterate(&mut self) {
        let Self {
            code,
            systematic,
            prior,
            extrinsic,
            forward,
            parity,
            tails,
            bits,
        } = self;
        let order = &code.interleaver;
        half(
            |i| systematic[i] + prior[i],
            &parity[0],
            &tails[0],
            forward,
            extrinsic,
        );
        for (slot, (&soft, &found)) in prior.iter_mut().zip(systematic.iter().zip(&*extrinsic)) {
            *slot = soft + EXTRINSIC_SCALE * found;
        }
        half(
            |i| prior[order[i]],
            &parity[1],
            &tails[1],
            forward,
            extrinsic,
        );
        for (&from, &found) in order.iter().zip(&*extrinsic) {
            bits[from] = prior[from] + found > 0.0;
            prior[from] = EXTRINSIC_SCALE * found;
        }
    }
}

/// One constituent decoder: what the parity alone says about each input bit.
fn half(
    input: impl Fn(usize) -> f32,
    parity: &[f32],
    tail: &[(f32, f32); TAIL],
    forward: &mut [Metrics],
    extrinsic: &mut [f32],
) {
    let mut m = [UNREACHED; STATES];
    m[0] = 0.0;
    for (i, &p) in parity.iter().enumerate() {
        forward[i] = m;
        let hu = 0.5 * input(i);
        let hp = 0.5 * p;
        let s = hu + hp;
        let d = hu - hp;
        let next = [
            (m[0] - s).max(m[4] + s),
            (m[4] - s).max(m[0] + s),
            (m[1] - d).max(m[5] + d),
            (m[5] - d).max(m[1] + d),
            (m[6] - d).max(m[2] + d),
            (m[2] - d).max(m[6] + d),
            (m[7] - s).max(m[3] + s),
            (m[3] - s).max(m[7] + s),
        ];
        m = level(next);
    }
    let mut b = tail_metrics(tail);
    for (i, &p) in parity.iter().enumerate().rev() {
        let hu = 0.5 * input(i);
        let hp = 0.5 * p;
        let f = forward[i];
        let o0 = [
            b[0] - hp,
            b[2] + hp,
            b[5] + hp,
            b[7] - hp,
            b[1] - hp,
            b[3] + hp,
            b[4] + hp,
            b[6] - hp,
        ];
        let o1 = [
            b[1] + hp,
            b[3] - hp,
            b[4] - hp,
            b[6] + hp,
            b[0] + hp,
            b[2] - hp,
            b[5] - hp,
            b[7] + hp,
        ];
        let (best0, best1, prev) = backward_step(&f, &o0, &o1, hu);
        extrinsic[i] = best1 - best0;
        b = level(prev);
    }
}

#[inline(always)]
fn backward_step(f: &Metrics, o0: &Metrics, o1: &Metrics, hu: f32) -> (f32, f32, Metrics) {
    #[cfg(target_arch = "aarch64")]
    {
        use std::arch::aarch64::{
            vaddq_f32, vdupq_n_f32, vld1q_f32, vmaxq_f32, vmaxvq_f32, vst1q_f32, vsubq_f32,
        };
        let mut prev = [0.0f32; STATES];
        unsafe {
            let vhu = vdupq_n_f32(hu);
            let f0 = vld1q_f32(f.as_ptr());
            let f1 = vld1q_f32(f.as_ptr().add(4));
            let a0 = vld1q_f32(o0.as_ptr());
            let a1 = vld1q_f32(o0.as_ptr().add(4));
            let b0 = vld1q_f32(o1.as_ptr());
            let b1 = vld1q_f32(o1.as_ptr().add(4));
            let best0 = vmaxvq_f32(vmaxq_f32(vaddq_f32(f0, a0), vaddq_f32(f1, a1)));
            let best1 = vmaxvq_f32(vmaxq_f32(vaddq_f32(f0, b0), vaddq_f32(f1, b1)));
            vst1q_f32(
                prev.as_mut_ptr(),
                vmaxq_f32(vsubq_f32(a0, vhu), vaddq_f32(b0, vhu)),
            );
            vst1q_f32(
                prev.as_mut_ptr().add(4),
                vmaxq_f32(vsubq_f32(a1, vhu), vaddq_f32(b1, vhu)),
            );
            (best0, best1, prev)
        }
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let mut best0 = UNREACHED;
        let mut best1 = UNREACHED;
        let mut prev = [0.0f32; STATES];
        for s in 0..STATES {
            best0 = best0.max(f[s] + o0[s]);
            best1 = best1.max(f[s] + o1[s]);
            prev[s] = (o0[s] - hu).max(o1[s] + hu);
        }
        (best0, best1, prev)
    }
}

fn branch(bit: usize, soft: f32) -> f32 {
    if bit == 1 { 0.5 * soft } else { -0.5 * soft }
}

#[inline(always)]
fn level(metrics: Metrics) -> Metrics {
    #[cfg(target_arch = "aarch64")]
    {
        use std::arch::aarch64::{
            vdupq_n_f32, vld1q_f32, vmaxq_f32, vmaxvq_f32, vst1q_f32, vsubq_f32,
        };
        let mut out = [0.0f32; STATES];
        unsafe {
            let v0 = vld1q_f32(metrics.as_ptr());
            let v1 = vld1q_f32(metrics.as_ptr().add(4));
            let top = vdupq_n_f32(vmaxvq_f32(vmaxq_f32(v0, v1)));
            vst1q_f32(out.as_mut_ptr(), vsubq_f32(v0, top));
            vst1q_f32(out.as_mut_ptr().add(4), vsubq_f32(v1, top));
        }
        out
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let top = metrics.iter().copied().fold(f32::MIN, f32::max);
        metrics.map(|metric| metric - top)
    }
}

fn tail_metrics(tail: &[(f32, f32); TAIL]) -> Metrics {
    std::array::from_fn(|start| {
        let mut state = start;
        let mut total = 0.0;
        for &(u, p) in tail {
            let input = tail_input(state);
            let (next, parity) = step(state, input);
            total += branch(input, u) + branch(parity, p);
            state = next;
        }
        total
    })
}

/// LTE rate matching (TS 36.212, 5.1.4.1) at redundancy version zero with the whole circular
/// buffer: which coded bit each sent bit is.
#[derive(Clone, Debug)]
pub struct TurboRateMatch {
    sent: Vec<usize>,
}

impl TurboRateMatch {
    #[must_use]
    pub fn new(code: &TurboCode, sent: usize) -> Self {
        let stream = code.stream();
        let rows = stream.div_ceil(COLUMNS);
        let padded = rows * COLUMNS;
        let dummies = padded - stream;
        let real = |at: usize, which: usize| at.checked_sub(dummies).map(|i| STREAMS * i + which);
        let read = |k: usize| COLUMN_ORDER[k / rows] + COLUMNS * (k % rows);
        let mut ring: Vec<Option<usize>> = (0..padded).map(|k| real(read(k), 0)).collect();
        for k in 0..padded {
            ring.push(real(read(k), 1));
            ring.push(real((read(k) + 1) % padded, 2));
        }
        Self {
            sent: ring
                .iter()
                .cycle()
                .skip(2 * rows)
                .flatten()
                .copied()
                .take(sent)
                .collect(),
        }
    }

    #[must_use]
    pub fn select(&self, coded: &[bool]) -> Vec<bool> {
        self.sent.iter().map(|&at| coded[at]).collect()
    }

    /// Adds every sent soft bit onto the coded bit it repeats.
    pub fn combine(&self, sent: &[f32], coded: &mut [f32]) {
        coded.fill(0.0);
        for (&at, &soft) in self.sent.iter().zip(sent) {
            coded[at] += soft;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::rng::Rng;

    const BLOCK: usize = 1_408;

    fn code() -> TurboCode {
        TurboCode::new(BLOCK, 43, 88)
    }

    #[test]
    fn the_interleaver_visits_every_bit_once() {
        let mut seen = code().interleaver;
        seen.sort_unstable();
        assert!(seen.into_iter().eq(0..BLOCK));
    }

    #[test]
    fn rate_matching_starts_at_the_third_column_and_repeats() {
        let code = code();
        let matching = TurboRateMatch::new(&code, 7_200);
        let mut coded = vec![0.0; code.coded()];
        matching.combine(&vec![1.0; 7_200], &mut coded);
        assert!(coded.iter().all(|&count| count == 1.0 || count == 2.0));
        assert_eq!(coded.iter().sum::<f32>(), 7_200.0);
        assert_eq!(matching.sent[0], STREAMS * (8 + COLUMNS - 28));
    }

    #[test]
    fn noisy_blocks_decode() {
        let code = code();
        let mut rng = Rng::mixed(5);
        let data: Vec<bool> = (0..BLOCK).map(|_| rng.bits() & 1 == 1).collect();
        let soft: Vec<f32> = code
            .encode(&data)
            .iter()
            .map(|&bit| if bit { 1.0 } else { -1.0 } + 1.1 * rng.normal() as f32)
            .collect();
        let mut decoder = TurboDecoder::new(code);
        assert!(decoder.decode(&soft, 8, |bits| bits == data));
    }

    #[test]
    fn noise_alone_is_never_accepted() {
        let mut decoder = TurboDecoder::new(code());
        let coded = vec![0.0; decoder.code.coded()];
        assert!(!decoder.decode(&coded, 2, |bits| bits.iter().any(|&bit| bit)));
    }
}
