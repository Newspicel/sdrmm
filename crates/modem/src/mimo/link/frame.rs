use std::f32::consts::FRAC_1_SQRT_2;

use num_complex::Complex;
use sdrmm_dsp::coding::fec::conv7::ConvCode;
use sdrmm_dsp::coding::fec::crc32_ieee;

use super::{MAX_PAYLOAD, Mapping, Mode, Order, STREAMS};

pub(super) const FFT: usize = 64;
pub(super) const CP: usize = 16;
pub(super) const SYMBOL: usize = FFT + CP;
pub(super) const EDGE: i32 = 26;
pub(super) const USED: usize = 52;
pub(super) const DATA: usize = 48;
pub(super) const PILOT_CARRIERS: [i32; 4] = [-21, -7, 7, 21];
pub(super) const PILOT_VALUES: [f32; 4] = [1.0, 1.0, 1.0, -1.0];
/// The stream that sends each pilot. The other stays silent there, so two paths that cancel
/// each other still leave every pilot standing.
pub(super) const PILOT_STREAMS: [usize; 4] = [0, 1, 0, 1];
pub(super) const SHORT_PERIOD: usize = 16;
pub(super) const SHORT: usize = 160;
/// How far the second stream's short training is turned, so the two never cancel on one
/// antenna for the whole of it.
pub(super) const SHORT_SHIFT: usize = 4;
pub(super) const LONG_SYMBOLS: usize = 4;
pub(super) const HEADER_SYMBOLS: usize = 2;
pub(super) const HEADER_BITS: usize = 24;
/// The constellation points one block carries: a symbol of two streams, or two symbols of one.
pub(super) const BLOCK: usize = DATA * STREAMS;
pub(super) const TAIL: usize = 6;
pub(super) const CRC_BYTES: usize = 4;
/// The level each stream leaves at.
pub(super) const AMPLITUDE: f32 = 0.2;
const STEP: usize = 37;
const POLYS: [u16; 2] = [0o171, 0o133];
const WHITENER_SEED: u8 = 0x5D;
const INNER: f32 = 0.316_227_77;

const LONG: [i8; 53] = [
    1, 1, -1, -1, 1, 1, -1, 1, -1, 1, 1, 1, 1, 1, 1, -1, -1, 1, 1, -1, 1, -1, 1, 1, 1, 1, 0, 1, -1,
    -1, 1, 1, -1, 1, -1, 1, -1, -1, -1, -1, -1, 1, 1, -1, -1, 1, -1, 1, -1, 1, 1, 1, 1,
];

pub(super) const SHORT_CARRIERS: [(i32, f32); 12] = [
    (-24, 1.0),
    (-20, -1.0),
    (-16, 1.0),
    (-12, -1.0),
    (-8, -1.0),
    (-4, 1.0),
    (4, -1.0),
    (8, -1.0),
    (12, 1.0),
    (16, 1.0),
    (20, 1.0),
    (24, 1.0),
];

pub(super) const fn bin(carrier: i32) -> usize {
    carrier.rem_euclid(FFT as i32) as usize
}

/// The long training's value on `carrier`.
pub(super) fn long(carrier: i32) -> f32 {
    f32::from(LONG[(carrier + EDGE) as usize])
}

pub(super) fn used_carriers() -> impl Iterator<Item = i32> {
    (-EDGE..=EDGE).filter(|&carrier| carrier != 0)
}

pub(super) fn data_carriers() -> [i32; DATA] {
    let mut out = [0; DATA];
    let data = used_carriers().filter(|carrier| !PILOT_CARRIERS.contains(carrier));
    for (slot, carrier) in out.iter_mut().zip(data) {
        *slot = carrier;
    }
    out
}

/// What `stream` multiplies training symbol `symbol` by: the two-stream cover of
/// [`crate::mimo::cover`].
pub(super) const fn cover(stream: usize, symbol: usize) -> f32 {
    if stream % 2 == 1 && symbol % 2 == 1 {
        -1.0
    } else {
        1.0
    }
}

pub(super) struct Whitener(u8);

impl Whitener {
    pub(super) const fn new() -> Self {
        Self(WHITENER_SEED)
    }

    pub(super) const fn next(&mut self) -> bool {
        let bit = (self.0 >> 6 ^ self.0 >> 3) & 1;
        self.0 = (self.0 << 1 | bit) & 0x7F;
        bit == 1
    }
}

/// The coded bits a payload of `len` bytes needs before padding.
pub(super) const fn coded_bits(len: usize) -> usize {
    (8 * (len + CRC_BYTES) + TAIL) * 2
}

pub(super) const fn block_bits(mode: Mode) -> usize {
    BLOCK * mode.order.bits()
}

pub(super) const fn blocks(mode: Mode, len: usize) -> usize {
    coded_bits(len).div_ceil(block_bits(mode))
}

pub(super) const fn data_symbols(mode: Mode, len: usize) -> usize {
    blocks(mode, len)
        * match mode.mapping {
            Mapping::Multiplex => 1,
            Mapping::Diversity => 2,
        }
}

/// Where coded bit `index` of a block of `bits` travels.
pub(super) const fn interleaved(index: usize, bits: usize) -> usize {
    index * STEP % bits
}

pub(super) fn code() -> ConvCode {
    ConvCode::new(&POLYS)
}

/// A payload as the coded, padded and interleaved bits its blocks carry.
pub(super) struct Coder {
    code: ConvCode,
    bits: Vec<bool>,
    coded: Vec<bool>,
}

impl Coder {
    pub(super) fn new() -> Self {
        Self {
            code: code(),
            bits: Vec::with_capacity(8 * (MAX_PAYLOAD + CRC_BYTES) + TAIL),
            coded: Vec::with_capacity(coded_bits(MAX_PAYLOAD) + block_bits(Mode::default()) * 2),
        }
    }

    pub(super) fn encode(&mut self, payload: &[u8], mode: Mode, out: &mut Vec<bool>) {
        self.bits.clear();
        let mut whitener = Whitener::new();
        for byte in payload
            .iter()
            .copied()
            .chain(crc32_ieee(payload).to_be_bytes())
        {
            for shift in (0..8).rev() {
                self.bits.push((byte >> shift & 1 == 1) ^ whitener.next());
            }
        }
        self.bits.extend([false; TAIL]);
        self.coded.clear();
        self.code.encode(&self.bits, &mut self.coded);
        let bits = block_bits(mode);
        self.coded.resize(blocks(mode, payload.len()) * bits, false);
        out.clear();
        out.resize(self.coded.len(), false);
        for (block, chunk) in self.coded.chunks_exact(bits).enumerate() {
            for (index, &bit) in chunk.iter().enumerate() {
                out[block * bits + interleaved(index, bits)] = bit;
            }
        }
    }
}

fn axis(negative: bool, inner: bool) -> f32 {
    let level = if inner { INNER } else { 3.0 * INNER };
    if negative { -level } else { level }
}

/// The point `bits` name, at unit mean power.
pub(super) fn point(order: Order, bits: &[bool]) -> Complex<f32> {
    match order {
        Order::Qpsk => {
            Complex::new(axis(bits[0], true), axis(bits[1], true)) * (FRAC_1_SQRT_2 / INNER)
        }
        Order::Qam16 => Complex::new(axis(bits[0], bits[1]), axis(bits[2], bits[3])),
    }
}

/// How strongly `symbol` says each of its bits is a one, scaled by `weight`.
pub(super) fn soften(order: Order, symbol: Complex<f32>, weight: f32, out: &mut Vec<f32>) {
    for part in [symbol.re, symbol.im] {
        out.push(-part * weight);
        if order == Order::Qam16 {
            out.push((2.0 * INNER - part.abs()) * weight);
        }
    }
}

/// The point nearest `symbol`.
pub(super) fn nearest(order: Order, symbol: Complex<f32>) -> Complex<f32> {
    let level = |part: f32| match order {
        Order::Qpsk => FRAC_1_SQRT_2.copysign(part),
        Order::Qam16 if part.abs() > 2.0 * INNER => (3.0 * INNER).copysign(part),
        Order::Qam16 => INNER.copysign(part),
    };
    Complex::new(level(symbol.re), level(symbol.im))
}

fn crc8(bytes: [u8; 2]) -> u8 {
    let mut crc = 0xFF_u8;
    for byte in bytes {
        crc ^= byte;
        for _ in 0..8 {
            crc = if crc & 0x80 == 0 {
                crc << 1
            } else {
                crc << 1 ^ 0x07
            };
        }
    }
    crc
}

/// The header: what the burst carries and how, behind a check of its own.
pub(super) fn header(mode: Mode, len: usize) -> [bool; HEADER_BITS] {
    let word = u16::from(mode.mapping == Mapping::Diversity) << 15
        | u16::from(mode.order == Order::Qam16) << 14
        | (len.saturating_sub(1) as u16 & 0x0FFF);
    let [high, low] = word.to_be_bytes();
    let bytes = [high, low, crc8([high, low])];
    let mut out = [false; HEADER_BITS];
    for (index, bit) in out.iter_mut().enumerate() {
        *bit = bytes[index / 8] >> (7 - index % 8) & 1 == 1;
    }
    out
}

pub(super) fn read_header(bits: &[bool; HEADER_BITS]) -> Option<(Mode, usize)> {
    let mut bytes = [0_u8; 3];
    for (index, &bit) in bits.iter().enumerate() {
        bytes[index / 8] |= u8::from(bit) << (7 - index % 8);
    }
    let word = u16::from_be_bytes([bytes[0], bytes[1]]);
    let len = usize::from(word & 0x0FFF) + 1;
    if crc8([bytes[0], bytes[1]]) != bytes[2] || word & 0x3000 != 0 || len > MAX_PAYLOAD {
        return None;
    }
    let mode = Mode {
        mapping: if word & 0x8000 == 0 {
            Mapping::Multiplex
        } else {
            Mapping::Diversity
        },
        order: if word & 0x4000 == 0 {
            Order::Qpsk
        } else {
            Order::Qam16
        },
    };
    Some((mode, len))
}
