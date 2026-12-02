//! Time deinterleaving of the PLP's cells, and where its FEC blocks begin. One block of
//! memory, sized for the deepest interleaver A/322 allows, serves whichever mode the PLP uses.

use num_complex::Complex32;
use sdrmm_modem::atsc3::{
    TimeInterleaving,
    signalling::{Hti, Plp},
    time::{
        ConvolutionalDeinterleaver, HybridConfig, HybridDeinterleaver, MOST_MEMORY_CELLS,
        TimeError, TimeMemory, ti_block_sizes,
    },
};

use super::{Pick, decode::Decode};

enum Mode {
    Off(TimeMemory),
    Convolutional(ConvolutionalDeinterleaver),
    Hybrid(HybridDeinterleaver),
}

/// Where a subframe of a hybrid interleaved PLP stands: without inter-subframe interleaving
/// it carries several TI blocks one after another.
#[derive(Clone, Copy, Default)]
struct Progress {
    /// The TI block being received, counted from the subframe's first.
    block: usize,
    /// Its FEC blocks, and the cells of it still to come.
    fec_blocks: u16,
    left: usize,
}

pub struct Deinterleave {
    mode: Mode,
    capacity: usize,
    progress: Progress,
}

impl Deinterleave {
    pub fn new() -> Self {
        let memory = TimeMemory::with_cells(MOST_MEMORY_CELLS);
        Self {
            capacity: memory.cells(),
            mode: Mode::Off(memory),
            progress: Progress::default(),
        }
    }

    pub fn reset(&mut self) {
        match &mut self.mode {
            Mode::Off(_) => {}
            Mode::Convolutional(lines) => lines.reset(),
            Mode::Hybrid(blocks) => blocks.reset(),
        }
        self.progress = Progress::default();
    }

    /// Opens a subframe of `plp`: rebuilds the interleaver if its shape changed and tells
    /// `decode` where the first FEC block of the subframe begins.
    pub fn begin(&mut self, plp: &Plp, decode: &mut Decode) -> Result<(), TimeError> {
        self.fit(plp)?;
        match &mut self.mode {
            Mode::Off(_) => decode.align(plp.fec_block_start.map(|start| start as usize)),
            Mode::Convolutional(lines) => {
                let cti = plp.core.and_then(|core| core.cti);
                let start_row = cti.map_or(0, |cti| usize::from(cti.start_row));
                lines.align(start_row);
                decode.align(
                    plp.fec_block_start
                        .map(|start| lines.fec_block_start(start as usize, start_row)),
                );
            }
            Mode::Hybrid(blocks) => {
                blocks.abandon();
                let hti = hti(plp)?;
                self.progress = Progress::default();
                if !hti.inter_subframe {
                    self.open_block(plp, hti, 0);
                }
            }
        }
        Ok(())
    }

    fn fit(&mut self, plp: &Plp) -> Result<(), TimeError> {
        match plp.ti {
            TimeInterleaving::Off => {
                if !matches!(self.mode, Mode::Off(_)) {
                    let memory = self.take();
                    self.mode = Mode::Off(memory);
                }
            }
            TimeInterleaving::Convolutional => {
                let rows = plp
                    .core
                    .and_then(|core| core.cti)
                    .map(|cti| usize::from(cti.rows))
                    .ok_or(TimeError::Config("no CTI depth"))?;
                if !matches!(&self.mode, Mode::Convolutional(lines) if lines.rows() == rows) {
                    self.fits(ConvolutionalDeinterleaver::memory_cells(rows))?;
                    let mut memory = self.take();
                    self.mode = match ConvolutionalDeinterleaver::within(rows, &mut memory) {
                        Ok(lines) => Mode::Convolutional(lines),
                        Err(error) => {
                            self.mode = Mode::Off(memory);
                            return Err(error);
                        }
                    };
                }
            }
            TimeInterleaving::Hybrid => {
                let config =
                    HybridConfig::from_plp(plp).ok_or(TimeError::Config("no HTI parameters"))?;
                if !matches!(&self.mode, Mode::Hybrid(blocks) if blocks.config() == config) {
                    self.fits(config.memory_cells())?;
                    let mut memory = self.take();
                    self.mode = match HybridDeinterleaver::within(config, &mut memory) {
                        Ok(blocks) => Mode::Hybrid(blocks),
                        Err(error) => {
                            self.mode = Mode::Off(memory);
                            return Err(error);
                        }
                    };
                }
            }
        }
        Ok(())
    }

    fn fits(&self, cells: usize) -> Result<(), TimeError> {
        if cells <= self.capacity {
            Ok(())
        } else {
            Err(TimeError::Config("TI memory past what A/322 allows"))
        }
    }

    /// The memory out of whatever deinterleaver holds it, leaving none behind.
    fn take(&mut self) -> TimeMemory {
        match std::mem::replace(&mut self.mode, Mode::Off(TimeMemory::default())) {
            Mode::Off(memory) => memory,
            Mode::Convolutional(lines) => lines.into_memory(),
            Mode::Hybrid(blocks) => blocks.into_memory(),
        }
    }

    /// Starts TI block `block` of a subframe whose TI blocks each fill themselves.
    fn open_block(&mut self, plp: &Plp, hti: Hti, block: usize) {
        let total = usize::from(hti.sent_fec_blocks().first().copied().unwrap_or(0));
        let size = ti_block_sizes(total, usize::from(hti.ti_blocks))
            .nth(block)
            .unwrap_or(0);
        self.progress = Progress {
            block,
            fec_blocks: u16::try_from(size).unwrap_or(u16::MAX),
            left: size * plp.fec_block_cells(),
        };
    }

    /// Takes the next cells of the PLP in this subframe.
    pub fn push(
        &mut self,
        pick: &Pick,
        cells: &[Complex32],
        csi: &[f32],
        decode: &mut Decode,
    ) -> Result<(), TimeError> {
        match &mut self.mode {
            Mode::Off(_) => decode.feed(pick, cells, csi),
            Mode::Convolutional(lines) => {
                for (cells, csi) in cells.chunks(4_096).zip(csi.chunks(4_096)) {
                    let (held, held_csi) = decode.scratch(cells.len());
                    held.copy_from_slice(cells);
                    held_csi.copy_from_slice(csi);
                    lines.process(held, held_csi)?;
                    decode.feed_scratch(pick, cells.len());
                }
            }
            Mode::Hybrid(blocks) => {
                let hti = hti(&pick.plp)?;
                if hti.inter_subframe {
                    blocks.feed(hti.sent_fec_blocks(), cells, csi)?;
                } else {
                    self.push_blocks(pick, hti, cells, csi, decode)?;
                }
            }
        }
        Ok(())
    }

    /// Feeds a subframe that carries whole TI blocks, handing each to `decode` as it fills.
    fn push_blocks(
        &mut self,
        pick: &Pick,
        hti: Hti,
        mut cells: &[Complex32],
        mut csi: &[f32],
        decode: &mut Decode,
    ) -> Result<(), TimeError> {
        while !cells.is_empty() {
            let Mode::Hybrid(blocks) = &mut self.mode else {
                return Ok(());
            };
            let progress = self.progress;
            if progress.left == 0 {
                return Err(TimeError::Length {
                    expected: 0,
                    found: cells.len(),
                });
            }
            let take = progress.left.min(cells.len());
            let history = [progress.fec_blocks];
            blocks.feed(&history, &cells[..take], &csi[..take])?;
            cells = &cells[take..];
            csi = &csi[take..];
            self.progress.left -= take;
            if self.progress.left == 0 {
                let block = blocks.close(&history)?;
                decode.block(pick, block.cells, block.csi, block.complete);
                self.open_block(&pick.plp, hti, progress.block + 1);
            }
        }
        Ok(())
    }

    /// Closes the subframe: an inter-subframe interleaver hands its TI block to `decode`.
    pub fn end(&mut self, pick: &Pick, decode: &mut Decode) -> Result<(), TimeError> {
        let Mode::Hybrid(blocks) = &mut self.mode else {
            return Ok(());
        };
        let hti = hti(&pick.plp)?;
        if hti.inter_subframe {
            let block = blocks.close(hti.sent_fec_blocks())?;
            decode.block(pick, block.cells, block.csi, block.complete);
        } else if self.progress.left > 0 {
            blocks.abandon();
            return Err(TimeError::Length {
                expected: self.progress.left,
                found: 0,
            });
        }
        Ok(())
    }
}

fn hti(plp: &Plp) -> Result<Hti, TimeError> {
    plp.core
        .and_then(|core| core.hti)
        .ok_or(TimeError::Config("no HTI parameters"))
}
