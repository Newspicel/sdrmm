//! The LDPC inner codes of A/322 6.1.3 and Annex A, twelve rates at 64800 and 16200 bits.
//! Type A codes end in a dual diagonal part of `M1` parity bits and an identity part of
//! `M2`; Type B codes in one accumulator, as DVB-S2's do. Both decode on the layered
//! quasi-cyclic decoder.

mod layout;
mod tables;

use std::fmt;
use std::sync::{Arc, OnceLock};

use sdrmm_dsp::coding::fec::ldpc::{QcLayout, QuasiCyclic};

use super::{CodeRate, FecFrame};

pub const GROUP: usize = 360;
/// The log-likelihood ratio of a bit known to be zero, as shortening leaves it: far above a
/// channel's, yet small enough that the decoder's fixed-point scale, which follows the mean
/// magnitude of a word, still resolves the channel's ratios when most bits are known.
pub const KNOWN: f32 = 32.0;
/// The sweeps a word gets before it is given up. A word that converges sooner stops there,
/// so only a failing word pays for all of them.
pub const MAX_ITERATIONS: usize = 50;

/// How a code's parity part is built, Table 6.4.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Structure {
    A,
    B,
}

impl Structure {
    #[must_use]
    pub const fn of(rate: CodeRate, frame: FecFrame) -> Self {
        match (rate, frame) {
            (CodeRate::R2_15 | CodeRate::R3_15 | CodeRate::R4_15 | CodeRate::R5_15, _)
            | (CodeRate::R7_15, FecFrame::Long) => Self::A,
            _ => Self::B,
        }
    }
}

/// The order of a code word's bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Order {
    /// `Λ`, as 6.1.3 numbers it.
    Codeword,
    /// `U`, after the parity interleaver of 6.2.1. Only Type B codes have one; this is the
    /// order the group-wise interleaver moves and the decoder works in, so a receiver that
    /// stops deinterleaving here saves a pass.
    ParityInterleaved,
}

/// Values of the wrong count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LengthError {
    pub expected: usize,
    pub found: usize,
}

impl fmt::Display for LengthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "expected {} values, found {}", self.expected, self.found)
    }
}

impl std::error::Error for LengthError {}

pub(crate) const fn same_length(expected: usize, found: usize) -> Result<(), LengthError> {
    if expected == found {
        Ok(())
    } else {
        Err(LengthError { expected, found })
    }
}

/// The parity bits a code accumulates in its staircase: `M1` of Tables 6.5 and 6.6 for a
/// Type A code, all of them for a Type B code.
const fn staircase(rate: CodeRate, frame: FecFrame) -> usize {
    match (frame, rate) {
        (FecFrame::Long, CodeRate::R2_15 | CodeRate::R3_15 | CodeRate::R4_15) => 1_800,
        (FecFrame::Long, CodeRate::R5_15) => 1_440,
        (FecFrame::Long, CodeRate::R7_15) => 1_080,
        (FecFrame::Short, CodeRate::R2_15) => 3_240,
        (FecFrame::Short, CodeRate::R3_15 | CodeRate::R4_15) => 1_080,
        (FecFrame::Short, CodeRate::R5_15) => 720,
        _ => frame.bits() - rate.information(frame),
    }
}

fn addresses(rate: CodeRate, frame: FecFrame) -> &'static [&'static [u16]] {
    use tables::{long, short};
    match frame {
        FecFrame::Long => match rate {
            CodeRate::R2_15 => &long::R2_15,
            CodeRate::R3_15 => &long::R3_15,
            CodeRate::R4_15 => &long::R4_15,
            CodeRate::R5_15 => &long::R5_15,
            CodeRate::R6_15 => &long::R6_15,
            CodeRate::R7_15 => &long::R7_15,
            CodeRate::R8_15 => &long::R8_15,
            CodeRate::R9_15 => &long::R9_15,
            CodeRate::R10_15 => &long::R10_15,
            CodeRate::R11_15 => &long::R11_15,
            CodeRate::R12_15 => &long::R12_15,
            CodeRate::R13_15 => &long::R13_15,
        },
        FecFrame::Short => match rate {
            CodeRate::R2_15 => &short::R2_15,
            CodeRate::R3_15 => &short::R3_15,
            CodeRate::R4_15 => &short::R4_15,
            CodeRate::R5_15 => &short::R5_15,
            CodeRate::R6_15 => &short::R6_15,
            CodeRate::R7_15 => &short::R7_15,
            CodeRate::R8_15 => &short::R8_15,
            CodeRate::R9_15 => &short::R9_15,
            CodeRate::R10_15 => &short::R10_15,
            CodeRate::R11_15 => &short::R11_15,
            CodeRate::R12_15 => &short::R12_15,
            CodeRate::R13_15 => &short::R13_15,
        },
    }
}

/// No signalling changes a code, so the process builds each once, when the first user asks.
static CODES: [[OnceLock<Option<Code>>; 12]; 2] = [const { [const { OnceLock::new() }; 12] }; 2];

/// One A/322 LDPC code: its dimensions, its encoder and its circulants. Decoding takes the
/// working memory of a [`Decoder`], which any number of codes share.
#[derive(Clone, Debug)]
pub struct Code {
    rate: CodeRate,
    frame: FecFrame,
    structure: Structure,
    information: usize,
    staircase: usize,
    addresses: &'static [&'static [u16]],
    circulants: Arc<QcLayout>,
}

impl Code {
    /// `None` only if the tables were inconsistent, which the tests rule out.
    #[must_use]
    pub fn new(rate: CodeRate, frame: FecFrame) -> Option<Self> {
        let information = rate.information(frame);
        let staircase = staircase(rate, frame);
        let addresses = addresses(rate, frame);
        let circulants = layout::build(frame.bits(), information, staircase, addresses)?;
        Some(Self {
            rate,
            frame,
            structure: Structure::of(rate, frame),
            information,
            staircase,
            addresses,
            circulants: Arc::new(circulants),
        })
    }

    /// The process-wide copy of a code.
    #[must_use]
    pub fn shared(rate: CodeRate, frame: FecFrame) -> Option<&'static Self> {
        let size = usize::from(frame == FecFrame::Long);
        CODES[size][rate as usize]
            .get_or_init(|| Self::new(rate, frame))
            .as_ref()
    }

    #[must_use]
    pub const fn rate(&self) -> CodeRate {
        self.rate
    }

    #[must_use]
    pub const fn frame(&self) -> FecFrame {
        self.frame
    }

    #[must_use]
    pub const fn structure(&self) -> Structure {
        self.structure
    }

    /// `N_inner`.
    #[must_use]
    pub const fn length(&self) -> usize {
        self.frame.bits()
    }

    /// `N_outer`, the bits the code protects.
    #[must_use]
    pub const fn information(&self) -> usize {
        self.information
    }

    /// `M_inner`.
    #[must_use]
    pub const fn parity(&self) -> usize {
        self.length() - self.information
    }

    const fn first_layers(&self) -> usize {
        self.staircase / GROUP
    }

    const fn second_layers(&self) -> usize {
        (self.parity() - self.staircase) / GROUP
    }

    /// The accumulator a table entry `address` sends bit `lane` of its group to, step (ii)
    /// of 6.1.3.1 and q(i, j, l) of 6.1.3.2.
    const fn accumulator(&self, address: usize, lane: usize) -> usize {
        if address < self.staircase {
            (address + lane * self.first_layers()) % self.staircase
        } else {
            let identity = self.parity() - self.staircase;
            self.staircase + (address - self.staircase + lane * self.second_layers()) % identity
        }
    }

    /// Where accumulator `parity` sits in a word of `order`.
    const fn position(&self, parity: usize, order: Order) -> usize {
        let interleaved =
            matches!(self.structure, Structure::A) || matches!(order, Order::ParityInterleaved);
        if parity < self.staircase {
            if interleaved {
                let layers = self.first_layers();
                self.information + parity % layers * GROUP + parity / layers
            } else {
                self.information + parity
            }
        } else {
            let offset = parity - self.staircase;
            let layers = self.second_layers();
            self.information + self.staircase + offset % layers * GROUP + offset / layers
        }
    }

    /// Writes the code word of `information` in `order` to `word`.
    ///
    /// # Errors
    /// When `information` is not [`Self::information`] bits or `word` not
    /// [`Self::length`].
    pub fn encode(
        &self,
        information: &[bool],
        order: Order,
        word: &mut [bool],
    ) -> Result<(), LengthError> {
        same_length(self.information, information.len())?;
        same_length(self.length(), word.len())?;
        word[..self.information].copy_from_slice(information);
        word[self.information..].fill(false);
        let groups = self.information / GROUP;
        for (group, row) in self.addresses[..groups].iter().enumerate() {
            let bits = &information[group * GROUP..(group + 1) * GROUP];
            self.accumulate(row, bits, order, word);
        }
        for parity in 1..self.staircase {
            let previous = word[self.position(parity - 1, order)];
            word[self.position(parity, order)] ^= previous;
        }
        for (offset, row) in self.addresses[groups..].iter().enumerate() {
            let start = self.information + offset * GROUP;
            let bits: [bool; GROUP] = std::array::from_fn(|lane| word[start + lane]);
            self.accumulate(row, &bits, order, word);
        }
        Ok(())
    }

    fn accumulate(&self, row: &[u16], bits: &[bool], order: Order, word: &mut [bool]) {
        for (lane, _) in bits.iter().enumerate().filter(|(_, bit)| **bit) {
            for &address in row {
                let parity = self.accumulator(usize::from(address), lane);
                word[self.position(parity, order)] ^= true;
            }
        }
    }
}

/// How one word's decoding went.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// The sweeps that changed something.
    pub iterations: usize,
    /// Whether every parity check holds on the decisions.
    pub converged: bool,
}

/// The working memory a word of any [`Code`] is decoded in, with early termination and a
/// bound on the sweeps. It grows only for a code larger than any it met, so one made by
/// [`Self::for_every_code`] decodes every code without allocating.
pub struct Decoder {
    decoder: QuasiCyclic,
    limit: usize,
}

impl Decoder {
    #[must_use]
    pub fn new(code: &Code) -> Self {
        Self {
            decoder: QuasiCyclic::sharing(Arc::clone(&code.circulants)),
            limit: MAX_ITERATIONS,
        }
    }

    /// A decoder that has met all 24 codes.
    #[must_use]
    pub fn for_every_code() -> Option<Self> {
        let mut decoder = Self::new(Code::shared(CodeRate::R2_15, FecFrame::Long)?);
        for frame in [FecFrame::Short, FecFrame::Long] {
            for rate in CodeRate::ALL {
                decoder.fit(Code::shared(rate, frame)?);
            }
        }
        Some(decoder)
    }

    /// Makes room for words of `code`.
    pub fn fit(&mut self, code: &Code) {
        self.decoder.adopt(&code.circulants);
    }

    /// Bounds the sweeps a word gets.
    pub const fn set_limit(&mut self, sweeps: usize) {
        self.limit = sweeps;
    }

    #[must_use]
    pub const fn limit(&self) -> usize {
        self.limit
    }

    /// Decodes a word of `code` given as log-likelihood ratios in `order`, positive for a
    /// zero, and writes the decisions on its information bits, converged or not. A known bit
    /// takes [`KNOWN`], a punctured one zero.
    ///
    /// # Errors
    /// When `llrs` is not [`Code::length`] long or `information` not
    /// [`Code::information`].
    pub fn decode(
        &mut self,
        code: &Code,
        llrs: &[f32],
        order: Order,
        information: &mut [bool],
    ) -> Result<Outcome, LengthError> {
        same_length(code.length(), llrs.len())?;
        same_length(code.information, information.len())?;
        self.fit(code);
        let layers = match (code.structure, order) {
            (Structure::B, Order::Codeword) => code.first_layers(),
            _ => 0,
        };
        let linear = if layers == 0 {
            llrs.len()
        } else {
            code.information
        };
        self.decoder.load_column_parity(llrs, linear, layers);
        let converged = self.decoder.run(self.limit);
        self.decoder.harden(information);
        Ok(Outcome {
            iterations: converged.unwrap_or(self.limit + 1),
            converged: converged.is_some(),
        })
    }
}

#[cfg(test)]
pub(crate) mod testkit;
#[cfg(test)]
mod tests;
