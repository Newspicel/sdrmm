use std::collections::VecDeque;

use num_complex::Complex32;

use super::{CellInterleaver, Slot, TimeError, TimeMemory, convolutional::Line, same_length};
use crate::atsc3::signalling::Plp;

/// The largest `N_FEC_TI_MAX` twelve bits signal.
const MOST_FEC_BLOCKS: usize = 4096;
/// Twice the largest TI memory A/322 7.1.2 allows, past which parameters are nonsense.
const MOST_CELLS: usize = 1 << 21;

/// The shape of one PLP's hybrid time interleaver (A/322 7.1.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HybridConfig {
    /// `N_cells`: cells in a FEC block, the rows of the twisted block interleaver.
    pub cells: usize,
    /// `N_FEC_TI_MAX`: the columns of the twisted block interleaver.
    pub fec_blocks_max: usize,
    /// `N_IU`: subframes one TI block is spread over, 1 without inter-subframe interleaving.
    pub units: usize,
    pub cell_interleaver: bool,
}

impl HybridConfig {
    /// The interleaver L1-Detail describes for `plp`, if it is a core PLP in HTI mode.
    #[must_use]
    pub fn from_plp(plp: &Plp) -> Option<Self> {
        let hti = plp.core?.hti?;
        let max = usize::from(hti.fec_blocks_max);
        let (units, fec_blocks_max) = if hti.inter_subframe {
            (usize::from(hti.ti_blocks), max)
        } else {
            (1, max.div_ceil(usize::from(hti.ti_blocks)))
        };
        Some(Self {
            cells: plp.fec_block_cells(),
            fec_blocks_max,
            units,
            cell_interleaver: hti.cell_interleaver,
        })
    }

    fn check(&self) -> Result<(), TimeError> {
        if !(2025..=32_400).contains(&self.cells) {
            return Err(TimeError::Config("FEC block cells out of range"));
        }
        if !(1..=MOST_FEC_BLOCKS).contains(&self.fec_blocks_max) {
            return Err(TimeError::Config("FEC blocks per TI block out of range"));
        }
        if !(1..=16).contains(&self.units) {
            return Err(TimeError::Config("interleaving units out of range"));
        }
        if self.cells * self.fec_blocks_max * self.units > MOST_CELLS {
            return Err(TimeError::Config("TI memory too large"));
        }
        Ok(())
    }

    /// `L_IU` and `N_large`: rows per branch, and how many branches take one more.
    const fn branch_rows(&self) -> (usize, usize) {
        (self.cells / self.units, self.cells % self.units)
    }

    fn block_cells(&self) -> usize {
        self.cells * self.fec_blocks_max
    }

    /// The cells a deinterleaver of this shape holds.
    #[must_use]
    pub fn memory_cells(&self) -> usize {
        self.block_cells() * self.units
    }

    /// Cells a subframe carries when the TI blocks that began `j` subframes ago held
    /// `history[j]` FEC blocks.
    pub fn subframe_cells(&self, history: &[u16]) -> Result<usize, TimeError> {
        self.check_history(history)?;
        let (rows, large) = self.branch_rows();
        Ok(history[..self.units]
            .iter()
            .enumerate()
            .map(|(branch, &blocks)| (rows + usize::from(branch < large)) * usize::from(blocks))
            .sum())
    }

    fn check_history(&self, history: &[u16]) -> Result<(), TimeError> {
        if history.len() < self.units {
            return Err(TimeError::Config("too few TI blocks in the history"));
        }
        if history[..self.units]
            .iter()
            .any(|&blocks| blocks == 0 || usize::from(blocks) > self.fec_blocks_max)
        {
            return Err(TimeError::Config("FEC blocks out of range"));
        }
        Ok(())
    }
}

/// `N_FEC_TI(n, s)` for each TI block of an interleaving frame of `fec_blocks` FEC blocks
/// split into `ti_blocks` TI blocks, smaller ones first (A/322 7.1.5.1).
pub fn ti_block_sizes(fec_blocks: usize, ti_blocks: usize) -> impl Iterator<Item = usize> {
    let ti_blocks = ti_blocks.max(1);
    let small = fec_blocks / ti_blocks;
    let first_large = ti_blocks - fec_blocks % ti_blocks;
    (0..ti_blocks).map(move |block| small + usize::from(block >= first_large))
}

/// Walks the twisted block interleaver's diagonal read order (A/322 7.1.5.4) and calls
/// `visit(t, block, cell)` for the `t`-th data cell read, which sits in FEC block `block`.
#[inline]
fn twisted_read(
    rows: usize,
    columns: usize,
    data: usize,
    mut visit: impl FnMut(usize, usize, usize),
) {
    let skipped = columns - data;
    let mut row = 0;
    let mut twist = 0;
    let mut diagonal = 0;
    let mut t = 0;
    for _ in 0..rows * columns {
        let mut column = twist + diagonal;
        if column >= columns {
            column -= columns;
        }
        if column >= skipped {
            visit(t, column - skipped, row);
            t += 1;
        }
        row += 1;
        twist += 1;
        if twist == columns {
            twist = 0;
        }
        if row == rows {
            row = 0;
            twist = 0;
            diagonal += 1;
            if diagonal == columns {
                diagonal = 0;
            }
        }
    }
}

/// One TI block back in FEC block order.
#[derive(Debug)]
pub struct Block<'a> {
    pub fec_blocks: usize,
    pub cells: &'a [Complex32],
    pub csi: &'a [f32],
    /// False while the interleaver has not yet seen every subframe this block was spread over.
    pub complete: bool,
}

/// The receiver's hybrid time deinterleaver: undoes the convolutional delay line, the twisted
/// block interleaver and the cell interleaver in one write and one gather per cell.
#[derive(Clone, Debug)]
pub struct HybridDeinterleaver {
    config: HybridConfig,
    permutation: CellInterleaver,
    store: Vec<Slot>,
    out_cells: Vec<Complex32>,
    out_csi: Vec<f32>,
    pushed: usize,
    /// Where [`Self::feed`] goes on: the row, the cells of it written, and the cells fed.
    row: usize,
    offset: usize,
    fed: usize,
    /// The convolutional lines of the memory it was built in, unused here.
    lines: Vec<Line>,
}

impl HybridDeinterleaver {
    /// Allocates every buffer up front: pushing never allocates.
    pub fn new(config: HybridConfig) -> Result<Self, TimeError> {
        Self::within(config, &mut TimeMemory::default())
    }

    /// The deinterleaver of `config` in the storage of `memory`, which grows only if it is
    /// too small. On an error `memory` keeps its storage.
    pub fn within(config: HybridConfig, memory: &mut TimeMemory) -> Result<Self, TimeError> {
        config.check()?;
        let mut memory = std::mem::take(memory);
        let block = config.block_cells();
        if config.cell_interleaver {
            memory
                .permutation
                .rebuild(config.cells, config.fec_blocks_max);
        }
        memory.slots.clear();
        memory.slots.resize(block * config.units, Slot::default());
        memory.out_cells.clear();
        memory.out_cells.resize(block, Complex32::default());
        memory.out_csi.clear();
        memory.out_csi.resize(block, 0.0);
        Ok(Self {
            config,
            permutation: memory.permutation,
            store: memory.slots,
            out_cells: memory.out_cells,
            out_csi: memory.out_csi,
            pushed: 0,
            row: 0,
            offset: 0,
            fed: 0,
            lines: memory.lines,
        })
    }

    /// The memory back, for the next deinterleaver.
    #[must_use]
    pub fn into_memory(self) -> TimeMemory {
        TimeMemory {
            slots: self.store,
            lines: self.lines,
            permutation: self.permutation,
            out_cells: self.out_cells,
            out_csi: self.out_csi,
        }
    }

    #[must_use]
    pub const fn config(&self) -> HybridConfig {
        self.config
    }

    /// Forgets every cell held: blocks still spread over coming subframes come out incomplete.
    pub fn reset(&mut self) {
        self.store.fill(Slot::default());
        self.pushed = 0;
        self.abandon();
    }

    /// Drops the cells fed since the last [`Self::close`].
    pub const fn abandon(&mut self) {
        self.row = 0;
        self.offset = 0;
        self.fed = 0;
    }

    /// Takes the next cells of the subframe being received, in order, as many at a time as
    /// arrive; [`Self::close`] ends the subframe. `history` is as [`Self::push`] takes it.
    pub fn feed(
        &mut self,
        history: &[u16],
        mut cells: &[Complex32],
        mut csi: &[f32],
    ) -> Result<(), TimeError> {
        same_length(cells.len(), csi.len())?;
        self.config.check_history(history)?;
        let units = self.config.units;
        let block = self.config.block_cells();
        let now = self.pushed % units;
        while !cells.is_empty() {
            if self.row >= self.config.cells {
                return Err(TimeError::Length {
                    expected: self.fed,
                    found: self.fed + cells.len(),
                });
            }
            let branch = self.row % units;
            let count = usize::from(history[branch]);
            let slot = (now + units - branch) % units;
            let to = slot * block + self.row * count + self.offset;
            let take = (count - self.offset).min(cells.len());
            let source = cells[..take].iter().zip(&csi[..take]);
            for (held, (&cell, &csi)) in self.store[to..to + take].iter_mut().zip(source) {
                *held = Slot { cell, csi };
            }
            cells = &cells[take..];
            csi = &csi[take..];
            self.offset += take;
            self.fed += take;
            if self.offset == count {
                self.offset = 0;
                self.row += 1;
            }
        }
        Ok(())
    }

    /// Ends the subframe [`Self::feed`] took and returns the TI block that completes.
    pub fn close(&mut self, history: &[u16]) -> Result<Block<'_>, TimeError> {
        let expected = self.config.subframe_cells(history)?;
        let found = self.fed;
        self.abandon();
        if found != expected {
            return Err(TimeError::Length { expected, found });
        }
        let units = self.config.units;
        let finished = (self.pushed + 1) % units;
        let fec_blocks = usize::from(history[units - 1]);
        self.gather(finished, fec_blocks);
        let complete = self.pushed + 1 >= units;
        self.pushed += 1;
        let length = fec_blocks * self.config.cells;
        Ok(Block {
            fec_blocks,
            cells: &self.out_cells[..length],
            csi: &self.out_csi[..length],
            complete,
        })
    }

    /// Takes the cells one subframe carries for the PLP, or one TI block without inter-subframe
    /// interleaving, and returns the TI block that completes. `history[j]` is `N_FEC_TI` of
    /// the TI block that began `j` subframes ago, as `L1D_plp_HTI_num_fec_blocks` lists it.
    pub fn push(
        &mut self,
        history: &[u16],
        cells: &[Complex32],
        csi: &[f32],
    ) -> Result<Block<'_>, TimeError> {
        same_length(cells.len(), csi.len())?;
        let expected = self.config.subframe_cells(history)?;
        if cells.len() != expected {
            return Err(TimeError::Length {
                expected,
                found: cells.len(),
            });
        }
        self.abandon();
        self.feed(history, cells, csi)?;
        self.close(history)
    }

    /// Undoes the twisted block and cell interleavers of the block in `slot`.
    fn gather(&mut self, slot: usize, fec_blocks: usize) {
        let rows = self.config.cells;
        let held = &self.store[slot * self.config.block_cells()..];
        let (out_cells, out_csi) = (&mut self.out_cells, &mut self.out_csi);
        let permutation = self.config.cell_interleaver.then_some(&self.permutation);
        twisted_read(
            rows,
            self.config.fec_blocks_max,
            fec_blocks,
            |t, block, q| {
                let source = permutation.map_or(q, |cells| cells.source(block, q));
                let at = block * rows + source;
                out_cells[at] = held[t].cell;
                out_csi[at] = held[t].csi;
            },
        );
    }
}

/// The transmitter's hybrid time interleaver, written as A/322 describes it, virtual cells and
/// FIFO registers included, for tests and synthesis.
#[derive(Clone, Debug)]
pub struct HybridInterleaver {
    config: HybridConfig,
    cells: Option<CellInterleaver>,
    branches: Vec<VecDeque<Option<Complex32>>>,
    block: Vec<Complex32>,
}

impl HybridInterleaver {
    /// Starts the delay line as A/322 7.1.5.7 does, with `initial` as its initialization
    /// cells, each followed by `N_FEC_TI_MAX - 1` virtual cells.
    pub fn new(
        config: HybridConfig,
        initial: impl IntoIterator<Item = Complex32>,
    ) -> Result<Self, TimeError> {
        config.check()?;
        let (rows, large) = config.branch_rows();
        let mut initial = initial.into_iter();
        let branches = (0..config.units)
            .map(|branch| {
                let per_block = rows + usize::from(branch < large);
                let mut fifo = VecDeque::new();
                for _ in 0..branch * per_block {
                    fifo.push_back(Some(initial.next().unwrap_or_default()));
                    fifo.extend(std::iter::repeat_n(None, config.fec_blocks_max - 1));
                }
                fifo
            })
            .collect();
        Ok(Self {
            config,
            cells: config
                .cell_interleaver
                .then(|| CellInterleaver::new(config.cells, config.fec_blocks_max)),
            branches,
            block: Vec::new(),
        })
    }

    /// Interleaves one TI block of whole FEC blocks and appends the cells the subframe sends.
    pub fn push(&mut self, input: &[Complex32], out: &mut Vec<Complex32>) -> Result<(), TimeError> {
        let rows = self.config.cells;
        let fec_blocks = input.len() / rows;
        if fec_blocks == 0
            || fec_blocks * rows != input.len()
            || fec_blocks > self.config.fec_blocks_max
        {
            return Err(TimeError::Length {
                expected: rows * fec_blocks.clamp(1, self.config.fec_blocks_max),
                found: input.len(),
            });
        }
        self.block.clear();
        self.block.resize(input.len(), Complex32::default());
        let permutation = self.cells.as_ref();
        let block = &mut self.block;
        twisted_read(
            rows,
            self.config.fec_blocks_max,
            fec_blocks,
            |t, column, q| {
                let source = permutation.map_or(q, |cells| cells.source(column, q));
                block[t] = input[column * rows + source];
            },
        );
        for (row, data) in self.block.chunks_exact(fec_blocks).enumerate() {
            let fifo = &mut self.branches[row % self.config.units];
            let virtual_cells = std::iter::repeat_n(None, self.config.fec_blocks_max - fec_blocks);
            for cell in data.iter().copied().map(Some).chain(virtual_cells) {
                fifo.push_back(cell);
                if let Some(Some(sent)) = fifo.pop_front() {
                    out.push(sent);
                }
            }
        }
        Ok(())
    }
}
