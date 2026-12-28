//! FEC blocks of cells to transport stream packets: gathered here, decoded beside the DSP
//! thread, then through the baseband deframer and the ALP demux in their order.

use std::{fmt, sync::Arc};

use num_complex::Complex32;
use sdrmm_decoder::{SymbolTap, offload::Offload};
use sdrmm_modem::{
    atsc3::{
        alp::{AlpError, Demux, NullPackets},
        baseband::{BasebandError, Deframer},
        constellation::Constellation,
    },
    constellation::Constellation as Table,
    dvb::PACKET,
};

use super::{
    Pick, PlpReport,
    fec::{BLOCKS, Before, Block, BlockDecoder, MOST_CELLS, Shape},
    output::Output,
};
use crate::atsc::nextgen::DecodeError;

/// Cells kept for the constellation view.
const TAP_CELLS: usize = 2_048;
/// Weight of each block's MER in the running figure.
const MER_GAIN: f32 = 0.1;

/// The PLP's code as configured: its shape, the cells of a FEC block and its constellation.
struct Current {
    shape: Shape,
    cells: usize,
    constellation: Arc<Constellation>,
}

/// What last went wrong past the FEC, kept as a value so the DSP path formats nothing.
#[derive(Clone, Copy, Debug)]
enum Fault {
    Decode(DecodeError),
    Baseband(BasebandError),
    Alp(AlpError),
    /// Packets that found the output full.
    Overflow,
    /// A block the decoder's thread crashed on.
    Crashed,
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Decode(error) => write!(f, "{error}"),
            Self::Baseband(error) => write!(f, "baseband: {error}"),
            Self::Alp(error) => write!(f, "ALP: {error}"),
            Self::Overflow => f.write_str("packets dropped: output full"),
            Self::Crashed => f.write_str("decoder crashed"),
        }
    }
}

pub struct Decode {
    code: Option<Current>,
    /// The scope's table, built when a viewer first watches a constellation.
    table: Option<(Shape, Table)>,
    line: Offload<BlockDecoder>,
    carry: Vec<Complex32>,
    carry_csi: Vec<f32>,
    scratch: Vec<Complex32>,
    scratch_csi: Vec<f32>,
    skip: usize,
    synced: bool,
    before: Before,
    delivery: Delivery,
}

/// What decoded blocks become, one after the other.
struct Delivery {
    deframer: Deframer,
    demux: Demux,
    output: Output,
    tap: Vec<Complex32>,
    tap_wanted: bool,
    ok: u32,
    bad: u32,
    mer: Option<f32>,
    fault: Option<Fault>,
}

impl Delivery {
    fn new() -> Self {
        Self {
            deframer: Deframer::new(),
            demux: Demux::new(NullPackets::Restore),
            output: Output::new(),
            tap: Vec::with_capacity(TAP_CELLS),
            tap_wanted: false,
            ok: 0,
            bad: 0,
            mer: None,
            fault: None,
        }
    }

    fn take(&mut self, block: Option<&mut Block>) {
        let Some(block) = block else {
            self.fault = Some(Fault::Crashed);
            self.bad = self.bad.wrapping_add(1);
            self.gap(1);
            return;
        };
        if block.before.reset {
            self.deframer.reset();
            self.demux.reset();
        }
        if block.before.lost > 0 {
            self.gap(block.before.lost);
        }
        match block.result {
            Ok(true) => {
                self.ok = self.ok.wrapping_add(1);
                self.deliver(block);
            }
            Ok(false) => {
                self.bad = self.bad.wrapping_add(1);
                self.gap(1);
            }
            Err(error) => {
                self.fault = Some(Fault::Decode(error));
                self.bad = self.bad.wrapping_add(1);
                self.gap(1);
            }
        }
    }

    fn gap(&mut self, blocks: u16) {
        self.deframer.lost(blocks);
        self.demux.reset();
    }

    fn deliver(&mut self, block: &Block) {
        if let Some(mer) = block.mer_db {
            self.mer = Some(self.mer.map_or(mer, |old| old + MER_GAIN * (mer - old)));
        }
        if self.tap_wanted {
            self.tap.clear();
            self.tap.extend(block.cells.iter().take(TAP_CELLS).copied());
            self.tap_wanted = false;
        }
        let (demux, output) = (&mut self.demux, &mut self.output);
        let mut fault = None;
        let delivered = self.deframer.push(&block.packet, &mut |alp| {
            if let Err(error) = demux.push(alp, output) {
                fault = Some(Fault::Alp(error));
            }
        });
        if let Err(error) = delivered {
            fault = Some(Fault::Baseband(error));
        }
        if self.output.overflowed() {
            fault = Some(Fault::Overflow);
        }
        if fault.is_some() {
            self.fault = fault;
        }
    }
}

impl Decode {
    /// `beside` decodes on a thread of its own.
    pub fn new(beside: bool) -> Result<Self, DecodeError> {
        Ok(Self {
            code: None,
            table: None,
            line: Offload::new(
                "atsc3-fec",
                beside,
                BlockDecoder::new()?,
                BLOCKS,
                Block::new,
            ),
            carry: Vec::with_capacity(MOST_CELLS),
            carry_csi: Vec::with_capacity(MOST_CELLS),
            scratch: vec![Complex32::ZERO; 4_096],
            scratch_csi: vec![0.0; 4_096],
            skip: 0,
            synced: false,
            before: Before::default(),
            delivery: Delivery::new(),
        })
    }

    /// Breaks the stream off here. Blocks already gathered still decode.
    pub fn reset(&mut self) {
        self.carry.clear();
        self.carry_csi.clear();
        self.synced = false;
        self.skip = 0;
        self.before = Before {
            reset: true,
            lost: 0,
        };
        self.delivery.mer = None;
    }

    /// Breaks the stream off and forgets the blocks still being decoded, returning how many.
    pub fn restart(&mut self) -> u32 {
        self.reset();
        self.line.discard() as u32
    }

    /// Counts blocks that will not come.
    pub fn count_lost(&mut self, blocks: u32) {
        self.delivery.bad = self.delivery.bad.wrapping_add(blocks);
    }

    /// Waits for the blocks still being decoded, as the input ends.
    pub fn finish(&mut self) {
        self.line.finish(|block| self.delivery.take(block));
    }

    /// Sets up the code of the PLP's FEC blocks; a change starts the stream afresh.
    pub fn configure(&mut self, pick: &Pick) -> Result<(), DecodeError> {
        let plp = &pick.plp;
        let shape = Shape {
            fec: plp.fec,
            rate: plp.rate,
            modulation: plp.modulation,
        };
        if self.code.as_ref().is_some_and(|code| code.shape == shape) {
            return Ok(());
        }
        self.code = None;
        shape.check()?;
        self.code = Some(Current {
            shape,
            cells: plp.fec_block_cells(),
            constellation: Constellation::shared(shape.modulation, shape.rate),
        });
        self.reset();
        Ok(())
    }

    /// Where the subframe's first FEC block begins, in cells out of the time deinterleaver
    /// from the subframe's first. A stream joins there; one already running checks it.
    pub fn align(&mut self, first_block: Option<usize>) {
        let (Some(first), Some(code)) = (first_block, self.code.as_ref()) else {
            return;
        };
        let phase = first % code.cells;
        if self.synced && (self.carry.len() + phase).is_multiple_of(code.cells) {
            return;
        }
        if self.synced || !self.carry.is_empty() {
            self.lost();
        }
        self.carry.clear();
        self.carry_csi.clear();
        self.skip = first;
        self.synced = true;
    }

    fn lost(&mut self) {
        self.count_lost(1);
        self.before.lost = self.before.lost.saturating_add(1);
    }

    pub fn scratch(&mut self, count: usize) -> (&mut [Complex32], &mut [f32]) {
        (&mut self.scratch[..count], &mut self.scratch_csi[..count])
    }

    pub fn feed_scratch(&mut self, pick: &Pick, count: usize) {
        let cells = std::mem::take(&mut self.scratch);
        let csi = std::mem::take(&mut self.scratch_csi);
        self.feed(pick, &cells[..count], &csi[..count]);
        self.scratch = cells;
        self.scratch_csi = csi;
    }

    /// Takes the PLP's next cells in FEC block order and decodes every block they complete.
    pub fn feed(&mut self, pick: &Pick, mut cells: &[Complex32], mut csi: &[f32]) {
        let Some(per_block) = self.code.as_ref().map(|code| code.cells) else {
            return;
        };
        if !self.synced {
            return;
        }
        let skipped = self.skip.min(cells.len());
        self.skip -= skipped;
        cells = &cells[skipped..];
        csi = &csi[skipped..];
        while !cells.is_empty() {
            let take = (per_block - self.carry.len()).min(cells.len());
            self.carry.extend_from_slice(&cells[..take]);
            self.carry_csi.extend_from_slice(&csi[..take]);
            cells = &cells[take..];
            csi = &csi[take..];
            if self.carry.len() == per_block {
                self.decode_carry(pick);
            }
        }
    }

    /// Decodes a TI block of whole FEC blocks; one not yet complete only counts as lost.
    pub fn block(&mut self, pick: &Pick, cells: &[Complex32], csi: &[f32], complete: bool) {
        let Some(per_block) = self.code.as_ref().map(|code| code.cells) else {
            return;
        };
        if !complete {
            return;
        }
        self.synced = true;
        self.carry.clear();
        self.carry_csi.clear();
        for (cells, csi) in cells
            .chunks_exact(per_block)
            .zip(csi.chunks_exact(per_block))
        {
            self.carry.extend_from_slice(cells);
            self.carry_csi.extend_from_slice(csi);
            self.decode_carry(pick);
        }
    }

    fn decode_carry(&mut self, pick: &Pick) {
        let Some(shape) = self.code.as_ref().map(|code| code.shape) else {
            return;
        };
        let before = std::mem::take(&mut self.before);
        self.line.submit(
            |block| {
                std::mem::swap(&mut block.cells, &mut self.carry);
                std::mem::swap(&mut block.csi, &mut self.carry_csi);
                block.shape = shape;
                block.ldm = pick.ldm;
                block.before = before;
            },
            |block| self.delivery.take(block),
        );
        self.carry.clear();
        self.carry_csi.clear();
    }

    pub fn drain(&mut self, packets: &mut Vec<[u8; PACKET]>) {
        self.line.collect(|block| self.delivery.take(block));
        self.delivery.output.drain_packets(packets);
    }

    pub fn drain_datagrams(&mut self, each: impl FnMut(&[u8])) {
        self.delivery.output.drain_datagrams(each);
    }

    pub fn request_tap(&mut self) {
        self.delivery.tap_wanted = true;
    }

    /// Shows the cells kept for the scope. Only a viewer calls it, so the table a new
    /// constellation needs is built here rather than on the decoding path.
    pub fn tap(&mut self, out: &mut SymbolTap, rate: f64, frequency_error_hz: f64) {
        let Some(code) = self.code.as_ref() else {
            return;
        };
        if self.delivery.tap.is_empty() {
            return;
        }
        if self
            .table
            .as_ref()
            .is_none_or(|(shape, _)| *shape != code.shape)
        {
            let points = code.constellation.points();
            self.table = Table::from_points(points.to_vec(), (0..points.len() as u32).collect())
                .ok()
                .map(|table| (code.shape, table));
        }
        if let Some((_, table)) = &self.table {
            out.carriers(&self.delivery.tap, table, rate, frequency_error_hz);
        }
        self.delivery.tap.clear();
    }

    pub const fn mer_db(&self) -> Option<f32> {
        self.delivery.mer
    }

    pub fn report(&self) -> PlpReport {
        PlpReport {
            ok: self.delivery.ok,
            bad: self.delivery.bad,
            label: None,
            bit_error_rate: None,
            error: self.delivery.fault.map(|fault| fault.to_string()),
        }
    }
}
