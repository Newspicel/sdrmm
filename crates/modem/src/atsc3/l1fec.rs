//! Protection of the L1 signalling, A/322 6.5: scrambling, BCH, zero padding, a shortened
//! and punctured 16K LDPC code, parity permutation, repetition and bit demultiplexing, for
//! L1-Basic and the segments of L1-Detail, plus L1-Detail's additional parity. Bits go in
//! and come out in the order the constellation mapper takes them.

mod block;
mod tables;

use std::fmt;

pub use block::{AdditionalParity, L1Block, L1Mode, L1Part, Segmentation};

use super::baseband::scramble_bits;
use super::ldpc::{Code, Decoder, GROUP, KNOWN, LengthError, Order, Outcome, same_length};
use super::{CodeRate, FecFrame};
use crate::dvb::bch::Bch;
use crate::dvb::ldpc::Frame;

/// `K_sig` of L1-Basic.
pub const BASIC_BITS: usize = 200;
/// `M_outer` of Table 6.18.
pub const BCH_PARITY: usize = 168;
const BCH_ERRORS: usize = 12;
const LENGTH: usize = 16_200;

/// Why an L1 block did not decode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum L1Error {
    Length(LengthError),
    /// The BCH code could not repair what the LDPC decoder left.
    Uncorrectable(Outcome),
}

impl fmt::Display for L1Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Length(error) => error.fmt(f),
            Self::Uncorrectable(outcome) => write!(
                f,
                "L1 block beyond repair after {} LDPC sweeps",
                outcome.iterations
            ),
        }
    }
}

impl std::error::Error for L1Error {}

impl From<LengthError> for L1Error {
    fn from(error: LengthError) -> Self {
        Self::Length(error)
    }
}

/// How an L1 block decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct L1Report {
    pub ldpc: Outcome,
    /// The bits the BCH code flipped.
    pub corrected: usize,
}

/// Encodes and decodes L1 blocks of every mode without allocating once made.
pub struct L1Codec {
    three: &'static Code,
    six: &'static Code,
    decoder: Decoder,
    bch: Bch,
    word: Vec<bool>,
    llrs: Vec<f32>,
    line: Vec<f32>,
    bits: Vec<bool>,
    outer: Vec<bool>,
}

impl L1Codec {
    /// `None` only if an LDPC table were inconsistent, which the tests rule out.
    #[must_use]
    pub fn new() -> Option<Self> {
        let three = Code::shared(CodeRate::R3_15, FecFrame::Short)?;
        let six = Code::shared(CodeRate::R6_15, FecFrame::Short)?;
        let mut decoder = Decoder::new(three);
        decoder.fit(six);
        let longest = block::longest();
        Some(Self {
            three,
            six,
            decoder,
            bch: Bch::new(Frame::Short, BCH_ERRORS, LENGTH),
            word: vec![false; LENGTH],
            llrs: vec![0.0; LENGTH],
            line: vec![0.0; longest],
            bits: vec![false; longest],
            outer: Vec::with_capacity(LENGTH),
        })
    }

    /// Bounds the LDPC sweeps a block gets.
    pub const fn set_limit(&mut self, sweeps: usize) {
        self.decoder.set_limit(sweeps);
    }

    /// Writes the [`L1Block::bits`] of one block of `signalling` bits to `out`.
    ///
    /// # Errors
    /// When `signalling` is not [`L1Block::signalling`] bits or `out` not
    /// [`L1Block::bits`].
    pub fn encode(
        &mut self,
        block: &L1Block,
        signalling: &[bool],
        out: &mut [bool],
    ) -> Result<(), LengthError> {
        same_length(block.bits(), out.len())?;
        self.code_word(block, signalling)?;
        let line = &mut self.bits[..block.bits()];
        let (head, parity) = line.split_at_mut(block.outer());
        head.copy_from_slice(&self.outer);
        for (index, bit) in parity.iter_mut().enumerate() {
            *bit = self.word[transmitted_parity(block, index)];
        }
        demultiplex(block.mode().bits(), line, out);
        Ok(())
    }

    /// Writes the additional parity a block sends one frame early, 6.5.3.2.
    ///
    /// # Errors
    /// As [`Self::encode`], with `out` [`L1Block::additional_bits`] long.
    pub fn encode_additional(
        &mut self,
        block: &L1Block,
        parity: AdditionalParity,
        signalling: &[bool],
        out: &mut [bool],
    ) -> Result<(), LengthError> {
        let count = block.additional_bits(parity);
        same_length(count, out.len())?;
        self.code_word(block, signalling)?;
        let line = &mut self.bits[..count];
        for (index, bit) in line.iter_mut().enumerate() {
            *bit = self.word[permuted(block, additional_parity(block, index))];
        }
        demultiplex(block.mode().bits(), line, out);
        Ok(())
    }

    const fn code(&self, block: &L1Block) -> &'static Code {
        match block.rate() {
            CodeRate::R3_15 => self.three,
            _ => self.six,
        }
    }

    /// Scrambles, BCH encodes and LDPC encodes one block into `self.word`, in
    /// [`Order::ParityInterleaved`] order, and leaves the BCH word in `self.outer`.
    fn code_word(&mut self, block: &L1Block, signalling: &[bool]) -> Result<(), LengthError> {
        same_length(block.signalling(), signalling.len())?;
        let code = self.code(block);
        let bits = &mut self.bits[..signalling.len()];
        bits.copy_from_slice(signalling);
        scramble_bits(bits);
        self.outer.clear();
        self.bch.encode(bits, &mut self.outer);
        let information = &mut self.bits[..code.information()];
        let mut coded = self.outer.iter();
        for (index, bit) in information.iter_mut().enumerate() {
            *bit = !block.padded(index) && coded.next().is_some_and(|&bit| bit);
        }
        code.encode(information, Order::ParityInterleaved, &mut self.word)
    }

    /// Decodes one block from the log-likelihood ratios of its [`L1Block::bits`], positive
    /// for a zero, in the order the demapper gives them, and `additional` parity from the
    /// frame before, if any, into its signalling bits.
    ///
    /// # Errors
    /// [`L1Error::Length`] when a slice has the wrong size, [`L1Error::Uncorrectable`]
    /// when the block is beyond repair.
    pub fn decode(
        &mut self,
        block: &L1Block,
        llrs: &[f32],
        additional: &[f32],
        signalling: &mut [bool],
    ) -> Result<L1Report, L1Error> {
        same_length(block.bits(), llrs.len())?;
        same_length(block.signalling(), signalling.len())?;
        let modulation = block.mode().bits();
        if !additional.len().is_multiple_of(modulation)
            || additional.len() > block.additional_bits(AdditionalParity::K2)
        {
            return Err(L1Error::Length(LengthError {
                expected: block.additional_bits(AdditionalParity::K2),
                found: additional.len(),
            }));
        }
        let code = self.code(block);
        self.gather(block, llrs, additional);
        let information = code.information();
        let decided = &mut self.word[..information];
        let ldpc = self
            .decoder
            .decode(code, &self.llrs, Order::ParityInterleaved, decided)?;
        self.outer.clear();
        self.outer.extend(
            decided
                .iter()
                .enumerate()
                .filter(|(index, _)| !block.padded(*index))
                .map(|(_, &bit)| bit),
        );
        let corrected = self
            .bch
            .decode(&mut self.outer)
            .ok_or(L1Error::Uncorrectable(ldpc))?;
        let bits = &mut self.outer[..block.signalling()];
        scramble_bits(bits);
        signalling.copy_from_slice(bits);
        Ok(L1Report { ldpc, corrected })
    }

    /// Fills `self.llrs` with the code word's ratios: known zeros where it was shortened,
    /// sums where a bit came more than once, zero where it was punctured and not sent ahead.
    fn gather(&mut self, block: &L1Block, llrs: &[f32], additional: &[f32]) {
        let modulation = block.mode().bits();
        let line = &mut self.line[..llrs.len()];
        multiplex(modulation, llrs, line);
        let information = block.information();
        self.llrs.fill(0.0);
        let mut sent = line.iter();
        for (index, llr) in self.llrs[..information].iter_mut().enumerate() {
            *llr = if block.padded(index) {
                KNOWN
            } else {
                sent.next().copied().unwrap_or(0.0)
            };
        }
        for (index, &llr) in line[block.outer()..].iter().enumerate() {
            self.llrs[transmitted_parity(block, index)] += llr;
        }
        let line = &mut self.line[..additional.len()];
        multiplex(modulation, additional, line);
        for (index, &llr) in line.iter().enumerate() {
            self.llrs[permuted(block, additional_parity(block, index))] += llr;
        }
    }
}

/// Where parity bit `index` after the group-wise permutation of 6.5.2.6 sits in the
/// parity-interleaved code word.
fn permuted(block: &L1Block, index: usize) -> usize {
    usize::from(block.parity_order()[index / GROUP]) * GROUP + index % GROUP
}

/// The permuted parity bit transmitted bit `index` past the BCH word carries: first the
/// repeated ones of 6.5.2.7, then the parity up to the punctured tail of 6.5.2.8.
fn transmitted_parity(block: &L1Block, index: usize) -> usize {
    let parity = LENGTH - block.information();
    let permuted_index = if index < block.repeated() {
        index % parity
    } else {
        index - block.repeated()
    };
    permuted(block, permuted_index)
}

/// The permuted parity bit additional parity bit `index` repeats, 6.5.3.2: the punctured
/// bits in order, then the repeated codeword's parity from its start.
fn additional_parity(block: &L1Block, index: usize) -> usize {
    let parity = LENGTH - block.information();
    if index < block.punctured() {
        parity - block.punctured() + index
    } else {
        let offset = index - block.punctured();
        if offset < block.repeated() {
            offset % parity
        } else {
            offset - block.repeated()
        }
    }
}

/// The source of cell bit `bit` of cell `row` in the block interleaver's column order,
/// 6.5.2.10: columns written down, rows read across, rows past QPSK turned by their index.
const fn source(modulation: usize, rows: usize, row: usize, bit: usize) -> usize {
    let column = if modulation > 2 {
        (row + bit) % modulation
    } else {
        bit
    };
    column * rows + row
}

fn demultiplex(modulation: usize, line: &[bool], out: &mut [bool]) {
    let rows = line.len() / modulation;
    for (row, cell) in out.chunks_exact_mut(modulation).enumerate() {
        for (bit, value) in cell.iter_mut().enumerate() {
            *value = line[source(modulation, rows, row, bit)];
        }
    }
}

fn multiplex(modulation: usize, cells: &[f32], line: &mut [f32]) {
    let rows = cells.len() / modulation;
    for (row, cell) in cells.chunks_exact(modulation).enumerate() {
        for (bit, &value) in cell.iter().enumerate() {
            line[source(modulation, rows, row, bit)] = value;
        }
    }
}

#[cfg(test)]
mod tests;
