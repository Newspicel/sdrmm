use num_complex::Complex32;

use super::{Slot, TimeError, TimeMemory, same_length};

/// The largest `N_rows` A/322 signals (Table 9.24, extended interleaving).
pub(super) const MOST_ROWS: usize = 1448;

/// One delay line: where its cells start in the shared memory, how many it holds and which
/// one leaves next.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Line {
    start: u32,
    length: u32,
    next: u32,
}

/// Delay lines visited in turn by one commutator, all in one block of memory.
#[derive(Clone, Debug)]
struct Commutator {
    lines: Vec<Line>,
    memory: Vec<Slot>,
    row: usize,
}

fn check_rows(rows: usize) -> Result<(), TimeError> {
    if (1..=MOST_ROWS).contains(&rows) {
        Ok(())
    } else {
        Err(TimeError::Config("CTI rows out of range"))
    }
}

impl Commutator {
    fn new(rows: usize, length: impl Fn(usize) -> usize) -> Result<Self, TimeError> {
        check_rows(rows)?;
        Ok(Self::within(rows, length, Vec::new(), Vec::new()))
    }

    /// Lays out `rows` lines in `lines` and `memory`, keeping their storage.
    fn within(
        rows: usize,
        length: impl Fn(usize) -> usize,
        mut lines: Vec<Line>,
        mut memory: Vec<Slot>,
    ) -> Self {
        lines.clear();
        let mut start = 0;
        for row in 0..rows {
            lines.push(Line {
                start: start as u32,
                length: length(row) as u32,
                next: 0,
            });
            start += length(row);
        }
        memory.clear();
        memory.resize(start, Slot::default());
        Self {
            lines,
            memory,
            row: 0,
        }
    }

    #[inline]
    fn push(&mut self, slot: Slot) -> Slot {
        let rows = self.lines.len();
        let line = &mut self.lines[self.row];
        self.row += 1;
        if self.row == rows {
            self.row = 0;
        }
        if line.length == 0 {
            return slot;
        }
        let held = &mut self.memory[(line.start + line.next) as usize];
        line.next += 1;
        if line.next == line.length {
            line.next = 0;
        }
        std::mem::replace(held, slot)
    }

    fn reset(&mut self) {
        self.memory.fill(Slot::default());
        for line in &mut self.lines {
            line.next = 0;
        }
        self.row = 0;
    }
}

/// The convolutional time interleaver of CTI mode (A/322 7.1.4): row `k` of `N_rows` delays
/// its cells by `k` visits.
#[derive(Clone, Debug)]
pub struct ConvolutionalInterleaver {
    lines: Commutator,
}

impl ConvolutionalInterleaver {
    pub fn new(rows: usize) -> Result<Self, TimeError> {
        Ok(Self {
            lines: Commutator::new(rows, |row| row)?,
        })
    }

    /// Fills the delay elements left to right, top to bottom, as A/322 7.1.4.2 does with its
    /// PRBS cells. Elements past the cells given stay zero.
    pub fn fill(&mut self, cells: impl IntoIterator<Item = Complex32>) {
        let mut cells = cells.into_iter();
        for line in &self.lines.lines {
            for element in 0..line.length {
                let Some(cell) = cells.next() else {
                    return;
                };
                let index = line.start + line.length - 1 - element;
                self.lines.memory[index as usize] = Slot { cell, csi: 1.0 };
            }
        }
    }

    /// The row the commutator is at, as `L1D_plp_CTI_start_row` signals it.
    #[must_use]
    pub fn row(&self) -> usize {
        self.lines.row
    }

    pub fn process(&mut self, cells: &mut [Complex32]) {
        for cell in cells {
            *cell = self
                .lines
                .push(Slot {
                    cell: *cell,
                    csi: 1.0,
                })
                .cell;
        }
    }
}

/// The receiver's inverse of [`ConvolutionalInterleaver`]: row `k` delays by
/// `N_rows - 1 - k` visits, so every cell comes out `(N_rows - 1) N_rows` cells late.
#[derive(Clone, Debug)]
pub struct ConvolutionalDeinterleaver {
    lines: Commutator,
    /// What of the memory it was built in this mode leaves unused.
    rest: TimeMemory,
}

impl ConvolutionalDeinterleaver {
    pub fn new(rows: usize) -> Result<Self, TimeError> {
        Self::within(rows, &mut TimeMemory::default())
    }

    /// The deinterleaver of `rows` rows in the storage of `memory`, which grows only if it
    /// is too small. On an error `memory` keeps its storage.
    pub fn within(rows: usize, memory: &mut TimeMemory) -> Result<Self, TimeError> {
        check_rows(rows)?;
        let mut memory = std::mem::take(memory);
        let lines = Commutator::within(
            rows,
            |row| rows - 1 - row,
            std::mem::take(&mut memory.lines),
            std::mem::take(&mut memory.slots),
        );
        Ok(Self {
            lines,
            rest: memory,
        })
    }

    /// The memory back, for the next deinterleaver.
    #[must_use]
    pub fn into_memory(self) -> TimeMemory {
        let mut memory = self.rest;
        memory.lines = self.lines.lines;
        memory.slots = self.lines.memory;
        memory
    }

    /// The cells `rows` rows hold.
    #[must_use]
    pub const fn memory_cells(rows: usize) -> usize {
        rows * rows.saturating_sub(1) / 2
    }

    #[must_use]
    pub fn rows(&self) -> usize {
        self.lines.lines.len()
    }

    /// Cells between a cell going in and coming out.
    #[must_use]
    pub fn delay(&self) -> usize {
        let rows = self.rows();
        (rows - 1) * rows
    }

    #[must_use]
    pub fn row(&self) -> usize {
        self.lines.row
    }

    /// Puts the commutator where `L1D_plp_CTI_start_row` says the subframe begins, and
    /// tells whether it was there already.
    pub fn align(&mut self, start_row: usize) -> bool {
        let aligned = self.lines.row == start_row;
        if start_row < self.rows() {
            self.lines.row = start_row;
        }
        aligned
    }

    /// Empties the memory: every cell still inside comes out as an erasure.
    pub fn reset(&mut self) {
        self.lines.reset();
    }

    /// Deinterleaves `cells` and their channel state in place.
    pub fn process(&mut self, cells: &mut [Complex32], csi: &mut [f32]) -> Result<(), TimeError> {
        same_length(cells.len(), csi.len())?;
        for (cell, state) in cells.iter_mut().zip(csi.iter_mut()) {
            let out = self.lines.push(Slot {
                cell: *cell,
                csi: *state,
            });
            *cell = out.cell;
            *state = out.csi;
        }
        Ok(())
    }

    /// Where the first complete FEC block of a subframe leaves the deinterleaver, counted from
    /// the subframe's first cell going in, from `L1D_plp_CTI_fec_block_start` and
    /// `L1D_plp_CTI_start_row` (A/322 9.3.9.1).
    #[must_use]
    pub fn fec_block_start(&self, signalled: usize, start_row: usize) -> usize {
        let rows = self.rows();
        let row = (start_row + signalled) % rows;
        signalled.saturating_sub(row * rows) + self.delay()
    }
}
