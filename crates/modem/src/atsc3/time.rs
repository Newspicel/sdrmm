//! Time interleaving (A/322 7.1): the convolutional interleaver of CTI mode and the cell
//! interleaver, twisted block interleaver and convolutional delay line of HTI mode. The
//! deinterleavers carry a channel state lane beside the cells; cells that left before any
//! received cell reached them come out with zero state, so a decoder treats them as erasures.

use std::fmt;

use num_complex::Complex32;

mod cell;
mod convolutional;
mod hybrid;

pub use cell::{CellInterleaver, shifts};
pub use convolutional::{ConvolutionalDeinterleaver, ConvolutionalInterleaver};
pub use hybrid::{Block, HybridConfig, HybridDeinterleaver, HybridInterleaver, ti_block_sizes};

/// The most FEC blocks one TI block holds and the longest FEC block, which size the cell
/// interleaver's permutations.
const MOST_TI_FEC_BLOCKS: usize = 4_096;
const MOST_FEC_CELLS: usize = 32_400;
/// The most cells a time deinterleaver holds under A/322 7.1.2, extended interleaving included.
pub const MOST_MEMORY_CELLS: usize = 1 << 20;

/// The storage of a time deinterleaver. A receiver makes one with room for the deepest
/// interleaver it takes and hands it from deinterleaver to deinterleaver as its PLP changes
/// mode, so a change allocates nothing.
#[derive(Clone, Debug, Default)]
pub struct TimeMemory {
    slots: Vec<Slot>,
    lines: Vec<convolutional::Line>,
    permutation: CellInterleaver,
    out_cells: Vec<Complex32>,
    out_csi: Vec<f32>,
}

impl TimeMemory {
    /// Room for `cells` cells held and the TI block they make; [`MOST_MEMORY_CELLS`] holds
    /// any interleaver A/322 allows.
    #[must_use]
    pub fn with_cells(cells: usize) -> Self {
        let mut permutation = CellInterleaver::default();
        permutation.reserve(MOST_FEC_CELLS, MOST_TI_FEC_BLOCKS);
        Self {
            slots: Vec::with_capacity(cells),
            lines: Vec::with_capacity(convolutional::MOST_ROWS),
            permutation,
            out_cells: Vec::with_capacity(cells),
            out_csi: Vec::with_capacity(cells),
        }
    }

    /// The cells it holds without growing.
    #[must_use]
    pub fn cells(&self) -> usize {
        self.slots.capacity()
    }
}

/// A cell and its channel state, side by side so one access serves both.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Slot {
    cell: Complex32,
    csi: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeError {
    /// The cells handed over do not match what the parameters call for.
    Length { expected: usize, found: usize },
    /// The parameters describe no interleaver A/322 allows.
    Config(&'static str),
}

impl fmt::Display for TimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Length { expected, found } => {
                write!(
                    f,
                    "time interleaver expected {expected} cells, found {found}"
                )
            }
            Self::Config(reason) => write!(f, "time interleaver parameters invalid: {reason}"),
        }
    }
}

impl std::error::Error for TimeError {}

fn same_length(cells: usize, csi: usize) -> Result<(), TimeError> {
    if cells == csi {
        Ok(())
    } else {
        Err(TimeError::Length {
            expected: cells,
            found: csi,
        })
    }
}

#[cfg(test)]
mod tests;
