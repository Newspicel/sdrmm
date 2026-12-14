//! A synthetic hybrid FM transmitter for tests: the receiver's chain run backwards, from
//! frames of bits through coding, interleaving and the reference subcarriers to OFDM.

use std::f32::consts::FRAC_1_SQRT_2;

use num_complex::Complex;
use sdrmm_dsp::math::fft::Transform;

use super::{
    acquire::shape,
    decode::{
        KEPT_1_2, KEPT_2_5, MOTHER, ORDER, P1_CODED, PARTITIONS, PERIOD, PIDS_CODED, PM, Reads,
        Scrambler, backup_interleaver, cell,
    },
    layout::{
        BLOCK, BLOCKS, CENTRE, Carries, DIVERSITY_FRAMES, FFT, LANES, LOWER_EDGE, Lane, MAIN_BITS,
        MAIN_PARTITIONS, PAIRS, PARTITION, PIDS_BITS, SYMBOL, UPPER_EDGE, backup, lanes, main,
        partitions,
    },
    sync::{MIDDLE_REFERENCE, data_carriers, needle},
};

pub mod layer2;

/// What a synthetic station sends, as the decoder hands each frame over: descrambled bits in
/// decoded order.
pub struct Station {
    pub psmi: u8,
    /// P1 frames: one per 16 blocks, or in MP5 and MP6 one per block pair, starting
    /// `DIVERSITY_FRAMES` L1 frames before the first block, which only P1' still sends.
    pub p1: Vec<Vec<u8>>,
    /// One P2 frame per 16 blocks in MP5 and MP6.
    pub p2: Vec<Vec<u8>>,
    /// Each extended program lane's frames, one per two blocks.
    pub lanes: [Vec<Vec<u8>>; LANES],
    /// The PIDS frame every block carries.
    pub pids: [u8; PIDS_BITS],
}

impl Station {
    /// L1 frames on air.
    pub fn frames(&self) -> usize {
        match backup(self.psmi) {
            Some(_) => (self.p1.len() / PAIRS).saturating_sub(DIVERSITY_FRAMES),
            None => self.p1.len(),
        }
    }

    pub fn blocks(&self) -> usize {
        self.frames() * BLOCKS
    }

    /// The input samples the receiver should see.
    pub fn iq(&self) -> Vec<Complex<f32>> {
        let main = self.main_bits();
        let lane_bits: Vec<Vec<u8>> = (0..LANES).map(|lane| self.lane_stream(lane)).collect();
        let mut ofdm = Ofdm::new();
        let mut iq = Vec::with_capacity(self.blocks() * BLOCK * SYMBOL);
        for block in 0..self.blocks() {
            for symbol in 0..BLOCK {
                ofdm.clear();
                self.references(&mut ofdm, block % BLOCKS, symbol);
                let main_symbol = &main[block * MAIN_BITS + symbol * MAIN_BITS / BLOCK..];
                ofdm.data(data_carriers(0, MAIN_PARTITIONS), main_symbol);
                for (lane, stream) in lanes(self.psmi).iter().zip(&lane_bits) {
                    let Some(lane) = lane else { continue };
                    let bits = lane.bits();
                    let at = block * bits + symbol * bits / BLOCK;
                    ofdm.data(data_carriers(lane.first, lane.partitions), &stream[at..]);
                }
                ofdm.symbol(&mut iq);
            }
        }
        iq
    }

    fn references(&self, ofdm: &mut Ofdm, count: usize, symbol: usize) {
        for i in 0..=partitions(self.psmi) {
            let bits = control(needle((MIDDLE_REFERENCE - i) & 3), count, self.psmi);
            let value = Complex::new(1.0, 1.0) * FRAC_1_SQRT_2 * sign(bits[symbol]);
            ofdm.bins[LOWER_EDGE + i * PARTITION] = value;
            ofdm.bins[UPPER_EDGE - i * PARTITION] = value;
        }
    }

    /// The coded bits of the primary main sidebands, block after block in the order the
    /// receiver slices them.
    pub fn main_bits(&self) -> Vec<u8> {
        let mut out = vec![0u8; self.blocks() * MAIN_BITS];
        for frame in 0..self.frames() {
            let coded = self.main_coded(frame);
            assert_eq!(coded.len(), P1_CODED);
            let base = frame * BLOCKS * MAIN_BITS;
            for (i, &bit) in coded.iter().enumerate() {
                out[base + PM.cell(i)] = bit;
            }
        }
        let pids = encode(&scramble(&self.pids), KEPT_2_5);
        for block in 0..self.blocks() {
            let count = block % BLOCKS;
            let base = (block - count) * MAIN_BITS;
            for (j, &bit) in pids.iter().enumerate() {
                let i = count * PIDS_CODED + j;
                let k =
                    (i / PARTITIONS) % (PIDS_CODED / PARTITIONS) + P1_CODED / (PARTITIONS * BLOCKS);
                out[base + cell(count, ORDER[i % PARTITIONS], k)] = bit;
            }
        }
        out
    }

    /// L1 frame `frame`'s coded primary main bits before interleaving: its P1 frame, or in
    /// MP5 and MP6 its eight P1 frames, then its P2 frame.
    fn main_coded(&self, frame: usize) -> Vec<u8> {
        if main(self.psmi).p1_frames == 1 {
            return encode(&scramble(&self.p1[frame]), KEPT_2_5);
        }
        let first = (frame + DIVERSITY_FRAMES) * PAIRS;
        self.p1[first..first + PAIRS]
            .iter()
            .chain([&self.p2[frame]])
            .flat_map(|bits| encode(&scramble(bits), KEPT_2_5))
            .collect()
    }

    /// Lane `lane`'s coded bits as sent, block after block.
    pub fn lane_stream(&self, lane: usize) -> Vec<u8> {
        match lanes(self.psmi)[lane] {
            Some(shape) if shape.carries == Carries::Backup => self.backup_stream(shape),
            Some(shape) => self.program_stream(lane, shape),
            None => Vec::new(),
        }
    }

    /// P1' at rate 1/2, each block pair's frame interleaved over that pair, the P1 frame
    /// `DIVERSITY_FRAMES` L1 frames older than the main sidebands' first.
    fn backup_stream(&self, shape: Lane) -> Vec<u8> {
        let interleaver = backup_interleaver(shape);
        let pair_bits = 2 * shape.bits();
        let mut stream = vec![0u8; self.blocks() * shape.bits()];
        for (pair, bits) in self.p1[..self.blocks() / 2].iter().enumerate() {
            let coded = encode(&scramble(bits), KEPT_1_2);
            assert_eq!(coded.len(), pair_bits);
            for (i, &bit) in coded.iter().enumerate() {
                stream[pair * pair_bits + interleaver.cell(i)] = bit;
            }
        }
        stream
    }

    /// A P3 or P4 lane: each frame's bits leave where the receiver's interleaver IV will
    /// have stored them when it reads them back.
    fn program_stream(&self, lane: usize, shape: Lane) -> Vec<u8> {
        let sent = self.blocks() * shape.bits();
        let mut stream = vec![0u8; sent];
        let mut reads = Reads::new(shape);
        let span = reads.span();
        for (frame, bits) in self.lanes[lane].iter().enumerate() {
            let coded = encode(&scramble(bits), KEPT_1_2);
            assert_eq!(coded.len(), 2 * shape.bits());
            for (i, &bit) in coded.iter().enumerate() {
                let now = frame * coded.len() + i;
                let (cell, store) = reads.next();
                let age = match (store + span - cell) % span {
                    0 => span,
                    age => age,
                };
                if let Some(at) = now.checked_sub(age).filter(|&at| at < sent) {
                    stream[at] = bit;
                }
            }
        }
        stream
    }
}

fn sign(bit: u8) -> f32 {
    if bit == 1 { 1.0 } else { -1.0 }
}

/// A reference subcarrier's 32 bits for block `count` of a frame in service mode `psmi`:
/// the fixed sync bits, then the block count and mode, differentially coded.
fn control(needle: [Option<u8>; BLOCK], count: usize, psmi: u8) -> [u8; BLOCK] {
    let mut raw = needle.map(|bit| bit.unwrap_or(0));
    for i in 16..20 {
        raw[i] = raw[i - 1] ^ (count >> (19 - i)) as u8 & 1;
    }
    for i in 25..31 {
        raw[i] = raw[i - 1] ^ (psmi >> (30 - i)) & 1;
    }
    raw
}

pub fn scramble(bits: &[u8]) -> Vec<u8> {
    let mut scrambler = Scrambler::new();
    bits.iter().map(|&bit| bit ^ scrambler.next_bit()).collect()
}

/// The tail-biting mother code, the bits `kept` marks sent.
pub fn encode(bits: &[u8], kept: [bool; PERIOD]) -> Vec<u8> {
    let len = bits.len();
    let mut register = bits[len - 6..]
        .iter()
        .enumerate()
        .fold(0u16, |acc, (i, &bit)| acc | u16::from(bit) << (1 + i));
    let mut out = Vec::with_capacity(len * 3);
    for (i, &bit) in bits.iter().enumerate() {
        register = register >> 1 | u16::from(bit) << 6;
        for (j, poly) in MOTHER.iter().enumerate() {
            if kept[(3 * i + j) % PERIOD] {
                out.push(((register & poly).count_ones() % 2) as u8);
            }
        }
    }
    out
}

/// One OFDM symbol's subcarriers, then its samples.
struct Ofdm {
    bins: Vec<Complex<f32>>,
    buffer: Vec<Complex<f32>>,
    inverse: Transform,
    shape: Vec<f32>,
}

impl Ofdm {
    fn new() -> Self {
        Self {
            bins: vec![Complex::default(); FFT],
            buffer: vec![Complex::default(); FFT],
            inverse: Transform::inverse(FFT),
            shape: shape(),
        }
    }

    fn clear(&mut self) {
        self.bins.fill(Complex::default());
    }

    /// QPSK on `carriers`, two of `bits` each.
    fn data(&mut self, carriers: impl Iterator<Item = (usize, bool)>, bits: &[u8]) {
        for (n, (carrier, _)) in carriers.enumerate() {
            let value = Complex::new(sign(bits[2 * n]), sign(bits[2 * n + 1]));
            self.bins[carrier] = value * FRAC_1_SQRT_2;
        }
    }

    /// Appends the symbol: its cyclic suffix and both edges shaped, and conjugated, as the
    /// receiver conjugates what it takes.
    fn symbol(&mut self, out: &mut Vec<Complex<f32>>) {
        for (carrier, &value) in self.bins.iter().enumerate() {
            self.buffer[(carrier + CENTRE) % FFT] = value;
        }
        self.inverse.process(&mut self.buffer);
        let scale = 1.0 / (FFT as f32).sqrt();
        out.extend((0..SYMBOL).map(|n| (self.buffer[n % FFT] * self.shape[n] * scale).conj()));
    }
}
