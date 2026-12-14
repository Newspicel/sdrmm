//! A standards-based HD Radio AM transmitter for tests: L2 PDUs and PIDS frames, scrambling,
//! the E1 to E3 codes, the MA1 and MA3 interleavers with their diversity delay, the OFDM
//! subcarrier map with its power levels and the reference subcarrier's control word, after
//! gr-nrsc5's `l1_am_encoder` (GPL-3).

use num_complex::Complex;
use sdrmm_dsp::{
    CodeK9,
    coding::fec::rs256::{GF256_PRIMITIVE, ReedSolomon},
    math::fft::Transform,
};

use super::{
    super::{
        decode::Scrambler,
        frame::Shape,
        layout::PIDS_BITS,
        sis::{CHARS5, crc_ok, reorder},
    },
    cells::{Kind, PIDS_TRAINING, cell},
    layout::{
        BLOCK, BLOCKS, CELLS, CENTRE, COLUMNS, CP, FFT, INNER, MIDDLE, Mode, OUTER, PIDS_INNER,
        PIDS_OUTER, REFERENCE, SYMBOL,
    },
    sync::word,
};

const E1: [u16; 3] = [0o561, 0o657, 0o711];
const E2: [u16; 3] = [0o561, 0o753, 0o711];
const BACKUP_LOWER: [usize; 3] = [2, 1, 5];
const MAIN_LOWER: [usize; 3] = [11, 6, 7];
const BACKUP_UPPER: [usize; 3] = [10, 8, 9];
const MAIN_UPPER: [usize; 3] = [4, 3, 0];
const ENHANCED_LOWER: [usize; 2] = [0, 1];
const ENHANCED_UPPER: [usize; 4] = [2, 3, 5, 4];
const PIDS_LOWER: [usize; 12] = [0, 1, 12, 13, 6, 5, 18, 17, 11, 7, 23, 19];
const PIDS_UPPER: [usize; 12] = [2, 4, 14, 16, 3, 8, 15, 20, 9, 10, 21, 22];
const HALF: usize = 18_000;
const DIVERSITY_FRAMES: usize = 3;
const FOLD: usize = (FFT - CP) / 2;
/// The audio transport's control word for audio, its top bits sent in a short one.
const PCI_AUDIO: u32 = 0x38_D8D3;
const HEADER_BYTES: usize = 96;
const CONTROL_BYTES: usize = 6;
const PSD_BYTES: usize = 4;
/// The codec mode of AM's core and enhanced audio.
const AM_CODEC: u8 = 13;
/// Samples of one L1 frame.
pub const FRAME_SAMPLES: usize = SYMBOL * BLOCK * BLOCKS;

/// What one L1 frame carries, each logical frame as `Frame` reads it back.
pub struct Payload {
    pub p1: [Vec<u8>; BLOCKS],
    pub p3: Vec<u8>,
    pub pids: [[u8; PIDS_BITS]; BLOCKS],
}

/// A partition's cells for one L1 frame: six bits a cell, by column and symbol.
type Cells = Vec<[u8; BLOCK * BLOCKS]>;

pub struct Transmitter {
    mode: Mode,
    backup: Vec<[Vec<u8>; 4]>,
    transform: Transform,
    symbol: Vec<Complex<f32>>,
}

impl Transmitter {
    pub fn new(mode: Mode) -> Self {
        Self {
            mode,
            backup: Vec::new(),
            transform: Transform::inverse(FFT),
            symbol: vec![Complex::default(); FFT],
        }
    }

    /// Appends one L1 frame's digital sidebands, the analog carrier at unit amplitude left out.
    pub fn frame(&mut self, payload: &Payload, out: &mut Vec<Complex<f32>>) {
        let mut p1 = Vec::with_capacity(4 * HALF);
        for bits in &payload.p1 {
            p1.extend(encode(bits, &E1, e1_use));
        }
        let p3 = match self.mode {
            Mode::Ma1 => encode(&payload.p3, &E2, e2_use),
            Mode::Ma3 => encode(&payload.p3, &E1, e1_use),
        };
        let mut partitions: [Cells; 4] =
            std::array::from_fn(|_| vec![[0u8; BLOCK * BLOCKS]; COLUMNS]);
        let primary = split_twelve(&p1);
        let enhanced = (self.mode == Mode::Ma3).then(|| split_twelve(&p3));
        self.backup.push([
            primary[0].clone(),
            primary[2].clone(),
            Vec::new(),
            Vec::new(),
        ]);
        if let Some(enhanced) = &enhanced {
            let last = self.backup.len() - 1;
            self.backup[last][2] = enhanced[0].clone();
            self.backup[last][3] = enhanced[2].clone();
        }
        let delayed = (self.backup.len() > DIVERSITY_FRAMES).then(|| self.backup.remove(0));
        let zeros = vec![0u8; HALF];
        let backup = |index: usize| delayed.as_ref().map_or(&zeros, |sent| &sent[index]);
        let [lower, upper, secondary, tertiary] = &mut partitions;
        place_primary(lower, upper, backup(0), &primary[1], backup(1), &primary[3]);
        match &enhanced {
            Some(enhanced) => place_ma3_enhanced(
                tertiary,
                secondary,
                backup(2),
                &enhanced[1],
                backup(3),
                &enhanced[3],
            ),
            None => place_ma1_enhanced(tertiary, secondary, &p3),
        }
        self.train(&mut partitions);
        let pids: Vec<[u8; BLOCK * 2]> = payload.pids.iter().map(pids_cells).collect();
        for (block, pids) in pids.iter().enumerate() {
            for symbol in 0..BLOCK {
                self.emit(&partitions, pids, block, symbol, out);
            }
        }
    }

    fn train(&self, partitions: &mut [Cells; 4]) {
        let kinds = self.kinds();
        for (partition, kind) in partitions.iter_mut().zip(kinds) {
            for block in 0..BLOCKS {
                for k in CELLS..CELLS + 2 * COLUMNS {
                    let (col, row) = cell(k);
                    partition[col][block * BLOCK + row] = kind.training() as u8;
                }
            }
        }
    }

    const fn kinds(&self) -> [Kind; 4] {
        match self.mode {
            Mode::Ma1 => [Kind::Qam64, Kind::Qam64, Kind::Qam16, Kind::Qpsk],
            Mode::Ma3 => [Kind::Qam64; 4],
        }
    }

    fn emit(
        &mut self,
        partitions: &[Cells; 4],
        pids: &[u8; BLOCK * 2],
        block: usize,
        symbol: usize,
        out: &mut Vec<Complex<f32>>,
    ) {
        let mut bins = [Complex::default(); FFT];
        let at = block * BLOCK + symbol;
        let [lower, upper, secondary, tertiary] = partitions;
        let [pl, pu, s, t] = self.kinds();
        let point = |kind: Kind, value: u8| kind.point(usize::from(value));
        for col in 0..COLUMNS {
            match self.mode {
                Mode::Ma1 => {
                    bins[CENTRE - OUTER - col] =
                        -point(pl, lower[col][at]).conj() * level(-30.0, pl);
                    bins[CENTRE + OUTER + col] = point(pu, upper[col][at]) * level(-30.0, pu);
                    let t_db = -44.0 - 0.5 * col.min(12) as f32;
                    let tertiary = point(t, tertiary[col][at]) * level(t_db, t);
                    bins[CENTRE + INNER + col] = tertiary;
                    bins[CENTRE - INNER - col] = -tertiary.conj();
                    let secondary = point(s, secondary[col][at]) * level(-43.0, s);
                    bins[CENTRE + MIDDLE + col] = secondary;
                    bins[CENTRE - MIDDLE - col] = -secondary.conj();
                }
                Mode::Ma3 => {
                    bins[CENTRE - INNER - col] =
                        -point(pl, lower[col][at]).conj() * level(-15.0, pl);
                    bins[CENTRE + INNER + col] = point(pu, upper[col][at]) * level(-15.0, pu);
                    bins[CENTRE - MIDDLE - col] =
                        -point(t, tertiary[col][at]).conj() * level(-30.0, t);
                    bins[CENTRE + MIDDLE + col] = point(s, secondary[col][at]) * level(-30.0, s);
                }
            }
        }
        let inner = point(Kind::Qam16, pids[symbol * 2]);
        let outer = point(Kind::Qam16, pids[symbol * 2 + 1]);
        match self.mode {
            Mode::Ma1 => {
                let inner = inner * level(-43.0, Kind::Qam16);
                let outer = outer * level(-43.0, Kind::Qam16);
                bins[CENTRE + PIDS_INNER] = inner;
                bins[CENTRE - PIDS_INNER] = -inner.conj();
                bins[CENTRE + PIDS_OUTER] = outer;
                bins[CENTRE - PIDS_OUTER] = -outer.conj();
            }
            Mode::Ma3 => {
                bins[CENTRE - PIDS_INNER] = -inner.conj() * level(-30.0, Kind::Qam16);
                bins[CENTRE + PIDS_INNER] = outer * level(-30.0, Kind::Qam16);
            }
        }
        let control = word(
            block,
            match self.mode {
                Mode::Ma1 => 1,
                Mode::Ma3 => 2,
            },
        );
        let reference_db = match self.mode {
            Mode::Ma1 => -26.0,
            Mode::Ma3 => -15.0,
        };
        let reference = Complex::new(0.0, if control[symbol] == 1 { 0.5 } else { -0.5 })
            * 10f32.powf((reference_db + 6.0206) / 20.0);
        bins[CENTRE + REFERENCE] = reference;
        bins[CENTRE - REFERENCE] = reference;
        for (bin, value) in bins.iter().enumerate() {
            self.symbol[(bin + FFT / 2) % FFT] = *value;
        }
        self.transform.process(&mut self.symbol);
        out.extend((0..SYMBOL).map(|offset| self.symbol[(offset + FOLD) % FFT] * shape(offset)));
    }
}

/// A subcarrier's amplitude for its power in dBc, the constellation's own power taken out.
fn level(db: f32, kind: Kind) -> f32 {
    10f32.powf(db / 20.0) / kind.power().sqrt()
}

/// The raised-sine edges the receiver's window folds back to one.
fn shape(offset: usize) -> f32 {
    use std::f32::consts::FRAC_PI_2;
    if offset < CP {
        (FRAC_PI_2 * offset as f32 / CP as f32).sin()
    } else if offset < FFT {
        1.0
    } else {
        (FRAC_PI_2 * (offset - FFT) as f32 / CP as f32).cos()
    }
}

/// Whether E1 sends mother bit `output` of input bit `input`: the second only for the last
/// two of every five inputs.
const fn e1_use(input: usize, output: usize) -> bool {
    output != 1 || input % 5 >= 3
}

/// E2 sends the first mother bit, and the third of every other input.
const fn e2_use(input: usize, output: usize) -> bool {
    output == 0 || (output == 2 && input.is_multiple_of(2))
}

const fn e3_use(_: usize, _: usize) -> bool {
    true
}

/// Scrambles a logical frame and encodes it, punctured as `keep` says.
fn encode(bits: &[u8], polys: &[u16], keep: fn(usize, usize) -> bool) -> Vec<u8> {
    let mut scrambler = Scrambler::new();
    let scrambled: Vec<bool> = bits
        .iter()
        .map(|&bit| bit ^ scrambler.next_bit() == 1)
        .collect();
    let mut mother = Vec::with_capacity(bits.len() * 3);
    CodeK9::new(polys).encode_tail_biting(&scrambled, &mut mother);
    mother
        .iter()
        .enumerate()
        .filter(|&(at, _)| keep(at / 3, at % 3))
        .map(|(_, &bit)| u8::from(bit))
        .collect()
}

/// Splits coded bits in groups of twelve into backup lower, main lower, backup upper and main
/// upper halves.
fn split_twelve(coded: &[u8]) -> [Vec<u8>; 4] {
    let mut halves: [Vec<u8>; 4] = std::array::from_fn(|_| Vec::with_capacity(HALF));
    for group in coded.as_chunks::<12>().0 {
        for (half, at) in [BACKUP_LOWER, MAIN_LOWER, BACKUP_UPPER, MAIN_UPPER]
            .iter()
            .enumerate()
        {
            halves[half].extend(at.iter().map(|&at| group[at]));
        }
    }
    halves
}

fn put(partition: &mut Cells, block: usize, k: usize, bit: usize, value: u8) {
    let (col, row) = cell(k);
    let slot = &mut partition[col][block * BLOCK + row];
    assert_eq!(*slot >> bit & 1, 0, "a cell bit written twice");
    *slot |= value << bit;
}

fn place_primary(lower: &mut Cells, upper: &mut Cells, bl: &[u8], ml: &[u8], bu: &[u8], mu: &[u8]) {
    for n in 0..HALF {
        put(lower, n / 2250, (n + n / 750 + 1) % CELLS, n % 3, bl[n]);
        put(
            lower,
            (3 * n + 3) % BLOCKS,
            (n + n / 3000 + 3) % CELLS,
            3 + n % 3,
            ml[n],
        );
        put(upper, n / 2250, (n + n / 750) % CELLS, n % 3, bu[n]);
        put(
            upper,
            (3 * n) % BLOCKS,
            (n + n / 3000 + 2) % CELLS,
            3 + n % 3,
            mu[n],
        );
    }
}

fn place_ma3_enhanced(t: &mut Cells, s: &mut Cells, bl: &[u8], ml: &[u8], bu: &[u8], mu: &[u8]) {
    for n in 0..HALF {
        put(
            t,
            (3 * n + 3) % BLOCKS,
            (n + n / 3000 + 3) % CELLS,
            n % 3,
            bl[n],
        );
        put(
            t,
            (3 * n + 3) % BLOCKS,
            (n + n / 3000 + 3) % CELLS,
            3 + n % 3,
            ml[n],
        );
        put(
            s,
            (3 * n) % BLOCKS,
            (n + n / 3000 + 2) % CELLS,
            n % 3,
            bu[n],
        );
        put(
            s,
            (3 * n) % BLOCKS,
            (n + n / 3000 + 2) % CELLS,
            3 + n % 3,
            mu[n],
        );
    }
}

fn place_ma1_enhanced(t: &mut Cells, s: &mut Cells, coded: &[u8]) {
    for (group, bits) in coded.as_chunks::<6>().0.iter().enumerate() {
        for (j, &at) in ENHANCED_LOWER.iter().enumerate() {
            let n = group * 2 + j;
            put(
                t,
                (3 * n + n / 3000) % BLOCKS,
                (n + n / 6000) % CELLS,
                n % 2,
                bits[at],
            );
        }
        for (j, &at) in ENHANCED_UPPER.iter().enumerate() {
            let n = group * 4 + j;
            let block = (3 * n + n / 3000 + 2 * (n / 12_000)) % BLOCKS;
            put(s, block, (n + n / 6000) % CELLS, n % 4, bits[at]);
        }
    }
}

/// One block's PIDS cells, inner then outer subcarrier for each symbol.
fn pids_cells(bits: &[u8; PIDS_BITS]) -> [u8; BLOCK * 2] {
    let coded = encode(bits, &E2, e3_use);
    let mut cells = [0u8; BLOCK * 2];
    for n in 0..120 {
        let (group, at) = (n / 12, n % 12);
        let row = |k: usize| (11 * (k + k / 15) + 3) % 32;
        cells[row((n + n / 60 + 11) % 30) * 2] |= coded[group * 24 + PIDS_LOWER[at]] << (n % 4);
        cells[row((n + n / 60) % 30) * 2 + 1] |= coded[group * 24 + PIDS_UPPER[at]] << (n % 4);
    }
    for row in PIDS_TRAINING {
        cells[row * 2] = Kind::Qam16.training() as u8;
        cells[row * 2 + 1] = Kind::Qam16.training() as u8;
    }
    cells
}

/// One audio transport PDU of `bytes` holding `packets` whole, numbered from `sequence`.
pub fn pdu(packets: &[Vec<u8>], sequence: u8, bytes: usize) -> Vec<u8> {
    let count = packets.len();
    let locators = (12 * count + 4) / 8;
    let psd_end = 8 + CONTROL_BYTES + locators + PSD_BYTES - 1;
    let mut out = vec![0u8; bytes];
    out[8] = AM_CODEC;
    out[11] = (sequence & 0x1f) << 3;
    out[12] = (count as u8) << 1 | (sequence & 0x20) >> 5;
    out[13] = psd_end as u8;
    let mut at = psd_end + 1;
    for (index, packet) in packets.iter().enumerate() {
        out[at..at + packet.len()].copy_from_slice(packet);
        at += packet.len();
        out[at] = crc8(packet);
        let location = at as u16;
        let base = 8 + CONTROL_BYTES + index / 2 * 3;
        if index % 2 == 0 {
            out[base] = location as u8;
            out[base + 1] |= (location >> 8) as u8 & 0xf;
        } else {
            out[base + 1] |= ((location & 0xf) as u8) << 4;
            out[base + 2] = (location >> 4) as u8;
        }
        at += 1;
    }
    assert!(at <= bytes, "packets overflow the PDU");
    protect_header(&mut out);
    out
}

/// Fills the header's eight parity bytes: the codeword is the header read backwards.
fn protect_header(pdu: &mut [u8]) {
    let data: Vec<u8> = pdu[8..HEADER_BYTES].iter().rev().copied().collect();
    let mut codeword = Vec::with_capacity(HEADER_BYTES);
    ReedSolomon::new(GF256_PRIMITIVE, 1, 8).encode(&data, &mut codeword);
    for (j, &parity) in codeword[HEADER_BYTES - 8..].iter().enumerate() {
        pdu[7 - j] = parity;
    }
}

fn crc8(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0xffu8, |crc, &byte| {
        (0..8).fold(crc ^ byte, |value, _| {
            if value & 0x80 != 0 {
                value << 1 ^ 0x31
            } else {
                value << 1
            }
        })
    })
}

/// A logical frame of `shape` carrying `pdu` under the audio control word, in the order the
/// decoder hands it over: each byte least significant bit first.
pub fn logical(pdu: &[u8], shape: Shape) -> Vec<u8> {
    let mut ordered = vec![0u8; shape.bits];
    let mut taken = 0;
    let mut data = pdu
        .iter()
        .flat_map(|byte| (0..8).rev().map(move |bit| byte >> bit & 1));
    for (i, slot) in ordered.iter_mut().enumerate() {
        *slot = if shape.is_pci(i, taken) {
            taken += 1;
            (PCI_AUDIO >> (24 - taken) & 1) as u8
        } else {
            data.next().unwrap_or(0)
        };
    }
    let mut sent = vec![0u8; shape.bits];
    for i in 0..shape.bits {
        let base = i & !7;
        let width = (shape.bits - base).min(8);
        sent[base + width - 1 - (i & 7)] = ordered[i];
    }
    sent
}

/// A PIDS frame naming the station: its call sign, country and facility ID.
pub fn station_pids(call_sign: &str, country: &str, facility: u32) -> [u8; PIDS_BITS] {
    let mut bits = vec![0u8, 1];
    push_bits(&mut bits, 1, 4);
    for c in call_sign.chars() {
        push_bits(&mut bits, char5(c), 5);
    }
    push_bits(&mut bits, 0, 2);
    push_bits(&mut bits, 0, 4);
    for c in country.chars() {
        push_bits(&mut bits, char5(c), 5);
    }
    push_bits(&mut bits, 0, 3);
    push_bits(&mut bits, facility, 19);
    let data = PIDS_BITS - 12;
    bits.resize(data, 0);
    let mut frame = [0u8; PIDS_BITS];
    frame[..data].copy_from_slice(&bits);
    for crc in 0u32..1 << 12 {
        for i in 0..12 {
            frame[data + i] = (crc >> (11 - i) & 1) as u8;
        }
        if crc_ok(&frame) {
            break;
        }
    }
    reorder(&frame)
}

fn push_bits(bits: &mut Vec<u8>, value: u32, count: usize) {
    bits.extend((0..count).rev().map(|i| (value >> i & 1) as u8));
}

fn char5(c: char) -> u32 {
    CHARS5
        .iter()
        .position(|&b| char::from(b) == c)
        .unwrap_or(26) as u32
}

/// A frame of `P1_BITS` with one PDU of `packets`.
pub fn p1(packets: &[Vec<u8>], sequence: u8) -> Vec<u8> {
    let shape = Shape::AM_P1;
    logical(&pdu(packets, sequence, shape.pdu_bytes()), shape)
}
