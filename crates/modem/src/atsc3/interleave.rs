//! The A/322 6.2 bit interleaver: parity interleaving for Type B codes, group-wise interleaving
//! by the annex B order and a Type A or Type B block interleaver. One table maps every
//! interleaved bit back to its code word bit, so interleaving and deinterleaving are a single
//! gather or scatter.

mod tables;
#[cfg(test)]
mod tests;

use std::{
    error::Error,
    fmt,
    sync::{Arc, OnceLock},
};

use super::{CodeRate, FecFrame, Modulation};

/// Bits in a bit group, the LDPC circulant size.
const GROUP: usize = 360;

/// One cache slot per long code (6 modulations) and short code (4 modulations) at 12 rates.
const SLOTS: usize = (6 + 4) * 12;

static SHARED: [OnceLock<Arc<BitInterleaver>>; SLOTS] = [const { OnceLock::new() }; SLOTS];

/// The block interleaver A/322 tables 6.8 and 6.9 pick for a code and constellation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockType {
    /// Columns of bit groups read row-wise (6.2.3.1).
    A,
    /// Sets of bit groups transposed (6.2.3.2).
    B,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InterleaveError {
    /// 1024QAM and 4096QAM carry only 64800-bit code words.
    Unsupported {
        frame: FecFrame,
        modulation: Modulation,
    },
    Length {
        expected: usize,
        got: usize,
    },
}

impl fmt::Display for InterleaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported { frame, modulation } => write!(
                f,
                "{} has no {}-bit code word",
                modulation.label(),
                frame.bits()
            ),
            Self::Length { expected, got } => write!(f, "expected {expected} bits, got {got}"),
        }
    }
}

impl Error for InterleaveError {}

/// The full bit interleaver of one code word length, code rate and constellation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BitInterleaver {
    frame: FecFrame,
    rate: CodeRate,
    modulation: Modulation,
    /// The code word bit each interleaved bit carries; 64800 fits in a u16.
    sources: Vec<u16>,
}

impl BitInterleaver {
    pub fn new(
        frame: FecFrame,
        rate: CodeRate,
        modulation: Modulation,
    ) -> Result<Self, InterleaveError> {
        slot(frame, rate, modulation)?;
        Ok(Self::build(frame, rate, modulation))
    }

    /// The interleaver built once per process and shared, for receivers that switch modes.
    pub fn shared(
        frame: FecFrame,
        rate: CodeRate,
        modulation: Modulation,
    ) -> Result<Arc<Self>, InterleaveError> {
        let at = slot(frame, rate, modulation)?;
        let cell = SHARED
            .get(at)
            .ok_or(InterleaveError::Unsupported { frame, modulation })?;
        Ok(Arc::clone(cell.get_or_init(|| {
            Arc::new(Self::build(frame, rate, modulation))
        })))
    }

    fn build(frame: FecFrame, rate: CodeRate, modulation: Modulation) -> Self {
        let mut interleaver = Self {
            frame,
            rate,
            modulation,
            sources: Vec::with_capacity(frame.bits()),
        };
        interleaver.fill(frame, rate, modulation);
        interleaver
    }

    /// An interleaver with room for the longest code word, for [`Self::rebuild`].
    #[must_use]
    pub fn reserved() -> Self {
        let mut interleaver = Self::build(FecFrame::Short, CodeRate::R2_15, Modulation::Qpsk);
        interleaver
            .sources
            .reserve(FecFrame::Long.bits() - FecFrame::Short.bits());
        interleaver
    }

    /// Makes this the interleaver of another code and constellation in the storage it has,
    /// so a receiver that meets a new PLP allocates nothing.
    pub fn rebuild(
        &mut self,
        frame: FecFrame,
        rate: CodeRate,
        modulation: Modulation,
    ) -> Result<(), InterleaveError> {
        slot(frame, rate, modulation)?;
        self.fill(frame, rate, modulation);
        Ok(())
    }

    /// Whether [`Self::rebuild`] knows this code and constellation together.
    pub fn known(
        frame: FecFrame,
        rate: CodeRate,
        modulation: Modulation,
    ) -> Result<(), InterleaveError> {
        slot(frame, rate, modulation).map(drop)
    }

    fn fill(&mut self, frame: FecFrame, rate: CodeRate, modulation: Modulation) {
        let layout = Layout::new(frame, rate, modulation);
        self.sources.clear();
        self.sources
            .extend((0..frame.bits()).map(|j| layout.source(j) as u16));
        self.frame = frame;
        self.rate = rate;
        self.modulation = modulation;
    }

    #[must_use]
    pub fn frame(&self) -> FecFrame {
        self.frame
    }

    #[must_use]
    pub fn rate(&self) -> CodeRate {
        self.rate
    }

    #[must_use]
    pub fn modulation(&self) -> Modulation {
        self.modulation
    }

    /// Bits in a code word.
    #[must_use]
    pub fn len(&self) -> usize {
        self.sources.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }

    /// Cells one code word fills (A/322 table 6.14).
    #[must_use]
    pub fn cells(&self) -> usize {
        self.sources.len() / self.modulation.bits()
    }

    /// The code word bit behind every interleaved bit, in cell order: cell `s` label bit `k`
    /// (`y_k,s`, `y_0` the label's MSB) is entry `s * bits + k`.
    #[must_use]
    pub fn sources(&self) -> &[u16] {
        &self.sources
    }

    /// The code word bits one cell carries, `y_0` first.
    #[must_use]
    pub fn cell_sources(&self, cell: usize) -> &[u16] {
        let bits = self.modulation.bits();
        self.sources
            .get(cell * bits..(cell + 1) * bits)
            .unwrap_or_default()
    }

    /// Code word order to transmitted order: `out[j] = codeword[source(j)]`.
    pub fn interleave<T: Copy>(
        &self,
        codeword: &[T],
        out: &mut [T],
    ) -> Result<(), InterleaveError> {
        self.check(codeword.len())?;
        self.check(out.len())?;
        for (slot, &from) in out.iter_mut().zip(self.sources.iter()) {
            *slot = codeword[usize::from(from)];
        }
        Ok(())
    }

    /// Transmitted order back to code word order, as soft bits or hard bits alike.
    pub fn deinterleave<T: Copy>(
        &self,
        interleaved: &[T],
        codeword: &mut [T],
    ) -> Result<(), InterleaveError> {
        self.check(interleaved.len())?;
        self.check(codeword.len())?;
        for (&value, &to) in interleaved.iter().zip(self.sources.iter()) {
            codeword[usize::from(to)] = value;
        }
        Ok(())
    }

    fn check(&self, got: usize) -> Result<(), InterleaveError> {
        if got == self.len() {
            Ok(())
        } else {
            Err(InterleaveError::Length {
                expected: self.len(),
                got,
            })
        }
    }
}

/// The block interleaver type for a code and constellation (A/322 tables 6.8 and 6.9).
pub fn block_type(
    frame: FecFrame,
    rate: CodeRate,
    modulation: Modulation,
) -> Result<BlockType, InterleaveError> {
    let table = match frame {
        FecFrame::Long => &tables::LONG_TYPES[..],
        FecFrame::Short => &tables::SHORT_TYPES[..],
    };
    table
        .get(modulation as usize)
        .map(|row| row[rate as usize])
        .ok_or(InterleaveError::Unsupported { frame, modulation })
}

/// Whether the code is a Type B LDPC code, whose parity bits the parity interleaver reorders.
/// Type A codes are the ones A/322 tables 6.5 and 6.6 list.
#[must_use]
pub fn parity_interleaved(frame: FecFrame, rate: CodeRate) -> bool {
    let type_a = match frame {
        FecFrame::Long => matches!(
            rate,
            CodeRate::R2_15 | CodeRate::R3_15 | CodeRate::R4_15 | CodeRate::R5_15 | CodeRate::R7_15
        ),
        FecFrame::Short => matches!(
            rate,
            CodeRate::R2_15 | CodeRate::R3_15 | CodeRate::R4_15 | CodeRate::R5_15
        ),
    };
    !type_a
}

fn slot(frame: FecFrame, rate: CodeRate, modulation: Modulation) -> Result<usize, InterleaveError> {
    let unsupported = InterleaveError::Unsupported { frame, modulation };
    let row = match frame {
        FecFrame::Long => modulation as usize,
        FecFrame::Short if modulation.bits() <= 8 => 6 + modulation as usize,
        FecFrame::Short => return Err(unsupported),
    };
    Ok(row * 12 + rate as usize)
}

/// The three interleaving stages of one code, each mapping an output index to its input.
struct Layout {
    order: &'static [u8],
    block: BlockType,
    bits: usize,
    rows1: usize,
    rows2: usize,
    part1: usize,
    information: usize,
    parity_groups: Option<usize>,
}

impl Layout {
    fn new(frame: FecFrame, rate: CodeRate, modulation: Modulation) -> Self {
        let length = frame.bits();
        let groups = length / GROUP;
        let bits = modulation.bits();
        let order = match frame {
            FecFrame::Long => &tables::LONG[modulation as usize][rate as usize][..],
            FecFrame::Short => &tables::SHORT[modulation as usize][rate as usize][..],
        };
        let information = rate.information(frame);
        let rows1 = groups / bits * GROUP;
        Self {
            order,
            block: block_type(frame, rate, modulation).unwrap_or(BlockType::A),
            bits,
            rows1,
            rows2: length / bits - rows1,
            part1: groups / bits * bits * GROUP,
            information,
            parity_groups: parity_interleaved(frame, rate)
                .then_some((length - information) / GROUP),
        }
    }

    fn source(&self, j: usize) -> usize {
        self.parity_source(self.group_source(self.block_source(j)))
    }

    /// The group-wise output bit `v_i` the block interleaver sends out as `q_j`.
    fn block_source(&self, j: usize) -> usize {
        match self.block {
            BlockType::A => {
                let (row, column) = (j / self.bits, j % self.bits);
                if row < self.rows1 {
                    column * self.rows1 + row
                } else {
                    self.bits * self.rows1 + column * self.rows2 + row - self.rows1
                }
            }
            BlockType::B if j < self.part1 => {
                let set = self.bits * GROUP;
                let (base, offset) = (j - j % set, j % set);
                base + (offset % self.bits) * GROUP + offset / self.bits
            }
            BlockType::B => j,
        }
    }

    /// The parity interleaved bit `u` that lands at `v_i`: `Y_j = X_pi(j)`.
    fn group_source(&self, i: usize) -> usize {
        usize::from(self.order[i / GROUP]) * GROUP + i % GROUP
    }

    /// The code word bit `lambda` that lands at `u`.
    fn parity_source(&self, u: usize) -> usize {
        match self.parity_groups {
            Some(q) if u >= self.information => {
                let p = u - self.information;
                self.information + q * (p % GROUP) + p / GROUP
            }
            _ => u,
        }
    }
}
