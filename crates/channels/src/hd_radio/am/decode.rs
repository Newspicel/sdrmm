use sdrmm_dsp::{CodeK9, ERASURE, Soft, ViterbiK9};

use super::{
    super::{decode::Scrambler, layout::PIDS_BITS},
    cells::cell,
    layout::{
        BLOCK, BLOCKS, CELL_BITS, CELLS, COLUMNS, MA3_P3_BITS, Mode, P1_BITS, PARTITION_SOFTS,
        PIDS_SOFTS,
    },
    sync::Part,
};

/// The E1 code, and the E2 and E3 codes, which share their generators (NRSC-5 1012s 9.1).
const E1: [u16; 3] = [0o561, 0o657, 0o711];
const E2: [u16; 3] = [0o561, 0o753, 0o711];
const WRAP: usize = 64;
/// E1 keeps twelve of every fifteen mother bits, rate 5/12; E2 three of six, rate 1/2.
const E1_KEPT: [bool; 15] = [
    true, false, true, true, false, true, true, false, true, true, true, true, true, true, true,
];
const E2_KEPT: [bool; 6] = [true, false, true, true, false, false];
/// Where each bit of a group of twelve coded bits goes (NRSC-5 1012s figure 10-4).
const BACKUP_LOWER: [usize; 3] = [2, 1, 5];
const MAIN_LOWER: [usize; 3] = [11, 6, 7];
const BACKUP_UPPER: [usize; 3] = [10, 8, 9];
const MAIN_UPPER: [usize; 3] = [4, 3, 0];
const ENHANCED_LOWER: [usize; 2] = [0, 1];
const ENHANCED_UPPER: [usize; 4] = [2, 3, 5, 4];
/// Where each PIDS bit of a group of 24 goes (NRSC-5 1012s figure 10-5).
const PIDS_LOWER: [usize; 12] = [0, 1, 12, 13, 6, 5, 18, 17, 11, 7, 23, 19];
const PIDS_UPPER: [usize; 12] = [2, 4, 14, 16, 3, 8, 15, 20, 9, 10, 21, 22];
/// PIDS cells per subcarrier and block.
const PIDS_CELLS: usize = 120;
/// The bits each half of a primary sideband carries per L1 frame.
const HALF: usize = 18_000;
/// L1 frames the main half of a frame arrives ahead of its backup half.
const DIVERSITY_FRAMES: usize = 3;
const SLOTS: usize = DIVERSITY_FRAMES + 1;
const P1_MOTHER: usize = P1_BITS * 3;
const MOST_MOTHER: usize = MA3_P3_BITS * 3;
const MOST_CODED: usize = 4 * HALF;
const FRAME_SOFTS: usize = BLOCKS * PARTITION_SOFTS;

/// What a block brought the logical channels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ready {
    /// A P1 frame was decoded into `Decoder::p1`.
    pub p1: bool,
    /// A P3 frame of this service mode was decoded into `Decoder::p3`.
    pub p3: Option<Mode>,
}

/// Collects each L1 frame's soft cells, undoes the AM interleavers and the diversity delay,
/// and decodes P1 one frame a block, P3 once an L1 frame, and the PIDS frame of each block.
pub struct Decoder {
    frame: [Vec<Soft>; 4],
    main: [Vec<Soft>; 4],
    slot: usize,
    coded: Vec<Soft>,
    p1_mother: Vec<Soft>,
    p3_mother: Vec<Soft>,
    p3_mode: Option<Mode>,
    started: bool,
    wait: usize,
    e1: ViterbiK9,
    e2: ViterbiK9,
    decoded: Vec<bool>,
    reencoded: Vec<bool>,
    errors: usize,
    checked: usize,
    /// P1's coded bit errors over the last L1 frame, as FM counts them: P3 rides on weaker
    /// sidebands, and a frame its code could not correct has no errors to count.
    pub bit_error_rate: f32,
    pub p1: Vec<u8>,
    pub p3: Vec<u8>,
    pub pids: [u8; PIDS_BITS],
}

impl Decoder {
    pub fn new() -> Self {
        Self {
            frame: std::array::from_fn(|_| vec![ERASURE; FRAME_SOFTS]),
            main: std::array::from_fn(|_| vec![ERASURE; SLOTS * HALF]),
            slot: 0,
            coded: vec![ERASURE; MOST_CODED],
            p1_mother: Vec::with_capacity(BLOCKS * P1_MOTHER),
            p3_mother: Vec::with_capacity(MOST_MOTHER),
            p3_mode: None,
            started: false,
            wait: SLOTS,
            e1: ViterbiK9::with_capacity(CodeK9::new(&E1), MA3_P3_BITS + 2 * WRAP),
            e2: ViterbiK9::with_capacity(CodeK9::new(&E2), MA3_P3_BITS + 2 * WRAP),
            decoded: Vec::with_capacity(MA3_P3_BITS),
            reencoded: Vec::with_capacity(P1_MOTHER),
            errors: 0,
            checked: 0,
            bit_error_rate: 0.0,
            p1: vec![0; P1_BITS],
            p3: vec![0; MA3_P3_BITS],
            pids: [0; PIDS_BITS],
        }
    }

    /// Starts over: the next block counted zero opens the first frame, and P1 waits until the
    /// diversity delay has filled.
    pub fn reset(&mut self) {
        self.started = false;
        self.wait = SLOTS;
        self.p3_mode = None;
        self.errors = 0;
        self.checked = 0;
    }

    /// Stores block `block`'s soft cells and decodes what is due; at the frame's end it
    /// deinterleaves the frame for the next one to decode.
    pub fn push(
        &mut self,
        block: usize,
        cells: &[Vec<Soft>; 4],
        mode: Mode,
        reduced: bool,
    ) -> Ready {
        for (frame, cells) in self.frame.iter_mut().zip(cells) {
            frame[block * PARTITION_SOFTS..(block + 1) * PARTITION_SOFTS].copy_from_slice(cells);
        }
        if block == 0 {
            self.started = true;
        }
        let mut ready = Ready::default();
        if self.wait == 0 {
            self.decode_p1(block);
            ready.p1 = true;
            if block == BLOCKS - 1 {
                ready.p3 = self.decode_p3();
                self.bit_error_rate = self.errors as f32 / self.checked.max(1) as f32;
                self.errors = 0;
                self.checked = 0;
            }
        }
        if block == BLOCKS - 1 && self.started {
            self.deinterleave(mode, reduced);
            self.wait = self.wait.saturating_sub(1);
        }
        ready
    }

    /// Decodes one block's PIDS frame into `pids`; `inner_off` erases the inner subcarrier,
    /// which a hybrid station with reduced digital bandwidth leaves out.
    pub fn decode_pids(&mut self, soft: &[Soft; PIDS_SOFTS], inner_off: bool) {
        let mut mother = [ERASURE; PIDS_BITS * 3];
        for n in 0..PIDS_CELLS {
            let bit = n % 4;
            let inner = pids_row((n + n / 60 + 11) % 30);
            let outer = pids_row((n + n / 60) % 30);
            let (group, at) = (n / 12, n % 12);
            if !inner_off {
                mother[group * 24 + PIDS_LOWER[at]] = soft[inner * 8 + bit];
            }
            mother[group * 24 + PIDS_UPPER[at]] = soft[(outer * 2 + 1) * 4 + bit];
        }
        self.decoded.clear();
        self.e2.decode_tail_biting(&mother, WRAP, &mut self.decoded);
        descramble(&self.decoded, &mut self.pids);
    }

    fn decode_p1(&mut self, block: usize) {
        let mother = &self.p1_mother[block * P1_MOTHER..(block + 1) * P1_MOTHER];
        self.decoded.clear();
        self.e1.decode_tail_biting(mother, WRAP, &mut self.decoded);
        self.errors += coded_errors(self.e1.code(), mother, &self.decoded, &mut self.reencoded);
        self.checked += P1_BITS * 12 / 5;
        descramble(&self.decoded, &mut self.p1);
    }

    fn decode_p3(&mut self) -> Option<Mode> {
        let mode = self.p3_mode?;
        let viterbi = match mode {
            Mode::Ma1 => &mut self.e2,
            Mode::Ma3 => &mut self.e1,
        };
        let mother = &self.p3_mother[..mode.p3_bits() * 3];
        self.decoded.clear();
        viterbi.decode_tail_biting(mother, WRAP, &mut self.decoded);
        descramble(&self.decoded, &mut self.p3[..mode.p3_bits()]);
        Some(mode)
    }

    fn at(&self, part: Part, block: usize, k: usize, bit: usize) -> Soft {
        let (col, row) = cell(k);
        self.frame[part as usize][((block * BLOCK + row) * COLUMNS + col) * CELL_BITS + bit]
    }

    /// Undoes the frame's interleavers into the P1 and P3 mother codes (NRSC-5 1012s 10.2),
    /// the main halves taken from `DIVERSITY_FRAMES` frames back.
    fn deinterleave(&mut self, mode: Mode, reduced: bool) {
        let read = (self.slot + 1) % SLOTS;
        self.split_primary([Part::PrimaryLower, Part::PrimaryUpper], [0, 1], read);
        depuncture(&self.coded[..4 * HALF], &E1_KEPT, &mut self.p1_mother);
        self.p3_mode = None;
        if !reduced {
            match mode {
                Mode::Ma1 => self.split_enhanced(),
                Mode::Ma3 => self.split_primary([Part::Tertiary, Part::Secondary], [2, 3], read),
            }
            let kept: &[bool] = match mode {
                Mode::Ma1 => &E2_KEPT,
                Mode::Ma3 => &E1_KEPT,
            };
            let coded = mode.p3_bits() * 3 * kept.iter().filter(|&&kept| kept).count() / kept.len();
            depuncture(&self.coded[..coded], kept, &mut self.p3_mother);
            self.p3_mode = Some(mode);
        }
        self.slot = (self.slot + 1) % SLOTS;
    }

    /// Reads a lower and an upper partition's backup and main halves into groups of twelve
    /// coded bits, the main halves stored now and read back from the diversity delay.
    fn split_primary(
        &mut self,
        [lower, upper]: [Part; 2],
        [main_lower, main_upper]: [usize; 2],
        read: usize,
    ) {
        let write = self.slot;
        let enhanced = lower == Part::Tertiary;
        for n in 0..HALF {
            let (group, at) = (n / 3, n % 3);
            let main_block = (3 * n + 3) % BLOCKS;
            let main_k = (n + n / 3000 + 3) % CELLS;
            let backup_lower = if enhanced {
                self.at(lower, main_block, main_k, n % 3)
            } else {
                self.at(lower, n / 2250, (n + n / 750 + 1) % CELLS, n % 3)
            };
            let backup_upper = if enhanced {
                self.at(upper, (3 * n) % BLOCKS, (n + n / 3000 + 2) % CELLS, n % 3)
            } else {
                self.at(upper, n / 2250, (n + n / 750) % CELLS, n % 3)
            };
            self.coded[group * 12 + BACKUP_LOWER[at]] = backup_lower;
            self.coded[group * 12 + BACKUP_UPPER[at]] = backup_upper;
            self.main[main_lower][write * HALF + n] = self.at(lower, main_block, main_k, 3 + n % 3);
            self.main[main_upper][write * HALF + n] = self.at(
                upper,
                (3 * n) % BLOCKS,
                (n + n / 3000 + 2) % CELLS,
                3 + n % 3,
            );
        }
        for n in 0..HALF {
            let (group, at) = (n / 3, n % 3);
            self.coded[group * 12 + MAIN_LOWER[at]] = self.main[main_lower][read * HALF + n];
            self.coded[group * 12 + MAIN_UPPER[at]] = self.main[main_upper][read * HALF + n];
        }
    }

    /// Reads the hybrid tertiary and secondary partitions into groups of six coded bits.
    fn split_enhanced(&mut self) {
        for n in 0..HALF * 2 / 3 {
            let cell = self.at(
                Part::Tertiary,
                (3 * n + n / 3000) % BLOCKS,
                (n + n / 6000) % CELLS,
                n % 2,
            );
            self.coded[n / 2 * 6 + ENHANCED_LOWER[n % 2]] = cell;
        }
        for n in 0..HALF * 4 / 3 {
            let block = (3 * n + n / 3000 + 2 * (n / 12_000)) % BLOCKS;
            let cell = self.at(Part::Secondary, block, (n + n / 6000) % CELLS, n % 4);
            self.coded[n / 4 * 6 + ENHANCED_UPPER[n % 4]] = cell;
        }
    }
}

/// The symbol a PIDS interleaver index `k` sits in (NRSC-5 1012s 10.4).
const fn pids_row(k: usize) -> usize {
    (11 * (k + k / 15) + 3) % 32
}

/// Spreads `coded` over the mother code's positions `kept` marks, the rest erased.
fn depuncture(coded: &[Soft], kept: &[bool], out: &mut Vec<Soft>) {
    out.clear();
    let mut next = coded.iter();
    for &keep in kept.iter().cycle() {
        if keep {
            match next.next() {
                Some(&soft) => out.push(soft),
                None => break,
            }
        } else {
            out.push(ERASURE);
        }
    }
}

fn descramble(decoded: &[bool], out: &mut [u8]) {
    let mut scrambler = Scrambler::new();
    for (bit, &decoded) in out.iter_mut().zip(decoded) {
        *bit = u8::from(decoded) ^ scrambler.next_bit();
    }
}

/// Coded bits that disagree with the decoded bits encoded again, the channel's bit errors.
fn coded_errors(
    code: &CodeK9,
    mother: &[Soft],
    decoded: &[bool],
    reencoded: &mut Vec<bool>,
) -> usize {
    reencoded.clear();
    code.encode_tail_biting(decoded, reencoded);
    mother
        .iter()
        .zip(reencoded.iter())
        .filter(|&(&soft, &bit)| soft != ERASURE && (soft > 0) != bit)
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pids_cells_fill_every_data_symbol_bit_once() {
        let mut seen = [[false; 4]; BLOCK];
        for n in 0..PIDS_CELLS {
            let row = pids_row((n + n / 60 + 11) % 30);
            assert!(!seen[row][n % 4]);
            assert!(row != 8 && row != 24);
            seen[row][n % 4] = true;
        }
    }

    #[test]
    fn depuncturing_restores_the_mother_code_length() {
        let coded = vec![1 as Soft; 9000];
        let mut mother = Vec::new();
        depuncture(&coded, &E1_KEPT, &mut mother);
        assert_eq!(mother.len(), P1_MOTHER);
        assert_eq!(mother[1], ERASURE);
        let coded = vec![1 as Soft; 36_000];
        depuncture(&coded, &E2_KEPT, &mut mother);
        assert_eq!(mother.len(), 72_000);
    }
}
