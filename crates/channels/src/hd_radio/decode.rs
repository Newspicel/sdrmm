use sdrmm_dsp::{ConvCode, ERASURE, Soft, ViterbiK7};

use super::layout::{BLOCKS, MAIN_BITS, Main, P1_BITS, PAIRS, PIDS_BITS, main};

mod backup;
mod extended;
mod interleaver;

pub use backup::Backup;
#[cfg(test)]
pub use extended::Reads;
pub use extended::{Extended, KEPT_1_2};
#[cfg(test)]
pub use interleaver::backup as backup_interleaver;
pub use interleaver::{InterleaverI, PM};

/// The rate 1/3 mother code, punctured to 2/5 by dropping one bit of every six.
pub const MOTHER: [u16; 3] = [0o133, 0o171, 0o165];
const PUNCTURED: usize = 5;
pub const PERIOD: usize = 6;
pub const KEPT_2_5: [bool; PERIOD] = [true, true, true, true, true, false];
const WRAP: usize = 32;
/// The primary main interleaver's partitions.
pub const PARTITIONS: usize = 20;
/// The order the interleaver fills the twenty partitions in (NRSC-5 1011s table 10-12).
pub const ORDER: [usize; PARTITIONS] = [
    10, 2, 18, 6, 14, 8, 16, 0, 12, 4, 11, 3, 19, 7, 15, 9, 17, 1, 13, 5,
];
pub const P1_CODED: usize = P1_BITS * PUNCTURED / 2;
pub const PIDS_CODED: usize = PIDS_BITS * PUNCTURED / 2;

/// Deinterleaves and decodes what the primary main sidebands carry: P1, or P1 and P2 in MP5
/// and MP6, and the PIDS frames riding with them.
pub struct Decoder {
    frame: Vec<Soft>,
    started: bool,
    main: Main,
    mother: Vec<Soft>,
    viterbi: ViterbiK7,
    decoded: Vec<bool>,
    /// The last P1 frame, when the sidebands carry it whole.
    pub p1: Vec<u8>,
    /// The last P2 frame.
    pub p2: Vec<u8>,
    pub pids: [u8; PIDS_BITS],
    /// The share of the last frame's coded bits that arrived wrong: P1's, or P2's beside it.
    pub errors: f32,
}

impl Decoder {
    pub fn new() -> Self {
        Self {
            frame: vec![0; MAIN_BITS * BLOCKS],
            started: false,
            main: main(1),
            mother: Vec::with_capacity(P1_BITS * 3),
            viterbi: ViterbiK7::with_capacity(ConvCode::new(&MOTHER), P1_BITS + 2 * WRAP),
            decoded: Vec::with_capacity(P1_BITS),
            p1: Vec::with_capacity(P1_BITS),
            p2: Vec::with_capacity(P1_BITS),
            pids: [0; PIDS_BITS],
            errors: 0.0,
        }
    }

    /// Reads the sidebands as `main` lays them out from the next frame on.
    pub fn set_main(&mut self, main: Main) {
        self.main = main;
        self.started = false;
    }

    /// Stores block `block`'s soft bits and decodes its PIDS frame into `pids`; returns
    /// whether the block completed a frame, its P1 in `p1` or `p1_mother` and P2 in `p2`.
    pub fn push(&mut self, block: usize, soft: &[Soft]) -> bool {
        self.frame[block * MAIN_BITS..(block + 1) * MAIN_BITS].copy_from_slice(soft);
        self.decode_pids(block);
        if block == 0 {
            self.started = true;
        }
        if self.started && block + 1 == BLOCKS {
            self.decode_frame();
            return true;
        }
        false
    }

    /// The last frame's P1 frames as soft mother code bits, one after another, when they ride
    /// one a block pair to be combined with P1'.
    pub fn p1_mother(&self) -> Option<&[Soft]> {
        let main = self.main;
        (main.p1_frames == PAIRS).then(|| &self.mother[..3 * PAIRS * main.p1_bits])
    }

    fn decode_pids(&mut self, block: usize) {
        self.mother.clear();
        for i in block * PIDS_CODED..(block + 1) * PIDS_CODED {
            let k = (i / PARTITIONS) % (PIDS_CODED / PARTITIONS) + P1_CODED / (PARTITIONS * BLOCKS);
            let value = self.frame[cell(block, ORDER[i % PARTITIONS], k)];
            push_punctured(&mut self.mother, value, KEPT_2_5);
        }
        self.decoded.clear();
        self.viterbi
            .decode_tail_biting(&self.mother, WRAP, &mut self.decoded);
        let mut scrambler = Scrambler::new();
        for (bit, &decoded) in self.pids.iter_mut().zip(&self.decoded) {
            *bit = u8::from(decoded) ^ scrambler.next_bit();
        }
    }

    /// Deinterleaves the frame's P1 and P2 bits, after the transfer frame multiplexer of
    /// NRSC-5 1011s figure 10-5, and decodes those read here.
    fn decode_frame(&mut self) {
        self.mother.clear();
        for i in 0..P1_CODED {
            push_punctured(&mut self.mother, self.frame[PM.cell(i)], KEPT_2_5);
        }
        let main = self.main;
        let mut tail = Tail {
            viterbi: &mut self.viterbi,
            decoded: &mut self.decoded,
        };
        if main.p1_frames == 1 {
            let mother = &self.mother[..3 * main.p1_bits];
            self.errors = tail.decode(mother, main.p1_bits * 5 / 2, &mut self.p1);
        }
        if main.p2_bits > 0 {
            let start = 3 * PAIRS * main.p1_bits;
            let mother = &self.mother[start..start + 3 * main.p2_bits];
            self.errors = tail.decode(mother, main.p2_bits * 5 / 2, &mut self.p2);
        }
    }
}

/// A Viterbi decoder and its output, borrowed to decode one tail-biting frame.
pub struct Tail<'a> {
    pub viterbi: &'a mut ViterbiK7,
    pub decoded: &'a mut Vec<bool>,
}

impl Tail<'_> {
    /// Decodes `mother`'s soft bits into descrambled frame bits in `out`; returns the share
    /// of the `coded` bits sent that arrived wrong.
    pub fn decode(&mut self, mother: &[Soft], coded: usize, out: &mut Vec<u8>) -> f32 {
        self.decoded.clear();
        self.viterbi.decode_tail_biting(mother, WRAP, self.decoded);
        let errors = coded_errors(mother, self.decoded) as f32 / coded.max(1) as f32;
        let mut scrambler = Scrambler::new();
        out.clear();
        out.extend(
            self.decoded
                .iter()
                .map(|&decoded| u8::from(decoded) ^ scrambler.next_bit()),
        );
        errors
    }
}

/// Where interleaver index `k` of `partition` sits in a frame's soft bits.
pub const fn cell(block: usize, partition: usize, k: usize) -> usize {
    PM.place(block, partition, k)
}

/// Appends one received bit to the mother code's bits, with an erasure for each bit the
/// puncturing pattern `kept` dropped after it.
pub fn push_punctured(mother: &mut Vec<Soft>, value: Soft, kept: [bool; PERIOD]) {
    mother.push(value);
    while !kept[mother.len() % PERIOD] {
        mother.push(ERASURE);
    }
}

/// Coded bits that disagree with the decoded bits encoded again, the channel's bit errors.
fn coded_errors(mother: &[Soft], decoded: &[bool]) -> usize {
    let len = decoded.len();
    if len < 7 {
        return 0;
    }
    let mut register = decoded[len - 6..]
        .iter()
        .enumerate()
        .fold(0u16, |acc, (i, &bit)| acc | u16::from(bit) << (1 + i));
    let mut errors = 0;
    for (i, &bit) in decoded.iter().enumerate() {
        register = register >> 1 | u16::from(bit) << 6;
        for (j, poly) in MOTHER.iter().enumerate() {
            let value = mother[3 * i + j];
            let expected = (register & poly).count_ones() % 2 == 1;
            if value != ERASURE && (value > 0) != expected {
                errors += 1;
            }
        }
    }
    errors
}

/// The 11-stage descrambler each logical channel frame starts afresh (NRSC-5 1011s 8.1).
pub struct Scrambler {
    state: u16,
}

impl Scrambler {
    pub const fn new() -> Self {
        Self { state: 0x3ff }
    }

    pub fn next_bit(&mut self) -> u8 {
        let bit = ((self.state >> 9) ^ self.state) & 1;
        self.state = (self.state | bit << 11) >> 1;
        bit as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_interleaver_fills_every_soft_bit_of_a_frame_once() {
        let mut seen = vec![false; MAIN_BITS * BLOCKS];
        for i in 0..P1_CODED {
            let at = PM.cell(i);
            assert!(!seen[at], "P1 index {i} reused {at}");
            seen[at] = true;
        }
        for block in 0..BLOCKS {
            for i in block * PIDS_CODED..(block + 1) * PIDS_CODED {
                let k =
                    (i / PARTITIONS) % (PIDS_CODED / PARTITIONS) + P1_CODED / (PARTITIONS * BLOCKS);
                let at = cell(block, ORDER[i % PARTITIONS], k);
                assert!(!seen[at], "PIDS index {i} reused {at}");
                seen[at] = true;
            }
        }
        assert!(seen.iter().all(|&used| used));
    }

    #[test]
    fn the_scrambler_is_a_maximal_length_sequence() {
        let mut scrambler = Scrambler::new();
        let bits: Vec<u8> = (0..2 * 2047).map(|_| scrambler.next_bit()).collect();
        assert_eq!(&bits[..8], &[0, 1, 1, 0, 0, 1, 1, 0]);
        assert_eq!(bits[..2047], bits[2047..]);
        assert!((1..2047).all(|period| bits[..64] != bits[period..period + 64]));
    }
}
