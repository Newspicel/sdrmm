//! Baseband packets (A/322 5.2): the scrambler, the header that points at the first ALP packet
//! and the deframer that cuts one PLP's packets back into ALP packets.

use std::fmt;

use super::{CodeRate, FecFrame, FecType, OuterCode};

mod deframe;
mod header;
mod pack;

pub use deframe::{Deframer, Report};
pub use header::{Extension, Header, Optional};
pub use pack::Packer;

/// The pointer of a header whose packet starts no ALP packet.
pub const NO_START: u16 = 8191;
/// The longest baseband packet in bytes: a 64K code at 13/15 without an outer code.
pub const LONGEST: usize = 7020;
/// `EXT_TYPE` of the counter extension.
pub const COUNTER: u8 = 0;
/// `EXT_TYPE` of an extension field that is all padding.
pub const PADDING: u8 = 7;

/// The register as Figure 5.6 loads it: bit `k - 1` holds `X^k`.
const SEED: u16 = 0xF180;
/// Where `X^16` feeds back: the inputs of `X^2`, `X^4`, `X^7`, `X^8`, `X^12`, `X^13`, `X^14`.
const FEEDBACK: u16 = 0x38CA;

/// The scrambling sequence over the longest packet, one byte per register step.
pub static SEQUENCE: [u8; LONGEST] = {
    let mut bytes = [0u8; LONGEST];
    let mut state = SEED;
    let mut index = 0;
    while index < LONGEST {
        bytes[index] = output(state);
        state = step(state);
        index += 1;
    }
    bytes
};

/// The register once it has made [`SEQUENCE`].
const PAST_SEQUENCE: u16 = {
    let mut state = SEED;
    let mut index = 0;
    while index < LONGEST {
        state = step(state);
        index += 1;
    }
    state
};

const fn step(state: u16) -> u16 {
    let shifted = state << 1;
    if state >> 15 == 1 {
        (shifted ^ FEEDBACK) | 1
    } else {
        shifted
    }
}

/// `D7` to `D0`: `X^14`, `X^13`, `X^12`, `X^11`, `X^7`, `X^4`, `X^3`, `X^1`.
const fn output(state: u16) -> u8 {
    ((state >> 6 & 0xF0) | (state >> 3 & 0x08) | (state >> 1 & 0x06) | (state & 0x01)) as u8
}

/// The baseband scrambling sequence from its start, byte after byte, past [`LONGEST`] too.
/// L1 signalling (A/322 6.5.2.2) and the initial interleaver states (7.1.4.2, 7.1.5.7) reuse it.
#[derive(Clone, Debug)]
pub struct Sequence {
    state: u16,
}

impl Default for Sequence {
    fn default() -> Self {
        Self { state: SEED }
    }
}

impl Iterator for Sequence {
    type Item = u8;

    fn next(&mut self) -> Option<u8> {
        let byte = output(self.state);
        self.state = step(self.state);
        Some(byte)
    }
}

/// Scrambles or descrambles a whole baseband packet in place: the sequence restarts with every
/// packet and is its own inverse.
pub fn scramble(packet: &mut [u8]) {
    let (tabled, rest) = packet.split_at_mut(packet.len().min(LONGEST));
    for (byte, flip) in tabled.iter_mut().zip(&SEQUENCE) {
        *byte ^= flip;
    }
    let mut sequence = Sequence {
        state: PAST_SEQUENCE,
    };
    for (byte, flip) in rest.iter_mut().zip(&mut sequence) {
        *byte ^= flip;
    }
}

/// [`scramble`] on bits, the first bit the most significant of the first byte, as L1
/// protection (A/322 6.5.2.2) scrambles.
pub fn scramble_bits(bits: &mut [bool]) {
    for (chunk, mask) in bits.chunks_mut(8).zip(Sequence::default()) {
        for (index, bit) in chunk.iter_mut().enumerate() {
            *bit ^= mask >> (7 - index) & 1 == 1;
        }
    }
}

/// `K_payload` in bytes, the size of every baseband packet of a PLP (Tables 6.1 and 6.2).
#[must_use]
pub const fn packet_bytes(fec: FecType, rate: CodeRate) -> usize {
    let parity = match fec.outer {
        OuterCode::Bch => match fec.frame {
            FecFrame::Short => 168,
            FecFrame::Long => 192,
        },
        OuterCode::Crc => 32,
        OuterCode::None => 0,
    };
    (rate.information(fec.frame) - parity) / 8
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BasebandError {
    /// The packet ends inside its own header.
    Short,
    /// The pointer lies past the payload.
    Pointer,
    /// The optional or extension field contradicts itself.
    Extension,
    /// The header does not fit the packet it was asked to fill.
    Room,
}

impl fmt::Display for BasebandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Short => "baseband packet ends inside its header",
            Self::Pointer => "baseband pointer lies past the payload",
            Self::Extension => "baseband extension field is malformed",
            Self::Room => "baseband header does not fit the packet",
        })
    }
}

impl std::error::Error for BasebandError {}

#[cfg(test)]
mod tests;
