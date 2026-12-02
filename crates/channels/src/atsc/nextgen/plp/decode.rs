//! FEC blocks of cells to transport stream packets: demapping with the bit deinterleaver
//! folded in, LDPC and outer decoding, descrambling, the baseband deframer and the ALP demux.

use std::{fmt, sync::Arc};

use num_complex::Complex32;
use sdrmm_decoder::SymbolTap;
use sdrmm_modem::{
    atsc3::{
        CodeRate, FecFrame, FecType, Modulation,
        alp::{AlpError, Demux, NullPackets},
        baseband::{BasebandError, Deframer, LONGEST, scramble},
        constellation::Constellation,
        fec::PlpFec,
        interleave::BitInterleaver,
        ldpc::{Code, Order},
    },
    constellation::Constellation as Table,
    dvb::PACKET,
};

use super::{Pick, PlpReport, output::Output};
use crate::atsc::nextgen::DecodeError;

/// Cells of the largest FEC block: 64800 bits as QPSK.
const MOST_CELLS: usize = FecFrame::Long.bits() / 2;
/// Cells kept for the constellation view.
const TAP_CELLS: usize = 2_048;
/// Every this many cells one is sliced for the MER.
const MER_STRIDE: usize = 7;
/// Weight of each block's MER in the running figure.
const MER_GAIN: f32 = 0.1;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Shape {
    fec: FecType,
    rate: CodeRate,
    modulation: Modulation,
}

const MODULATIONS: [Modulation; 6] = [
    Modulation::Qpsk,
    Modulation::Qam16,
    Modulation::Qam64,
    Modulation::Qam256,
    Modulation::Qam1024,
    Modulation::Qam4096,
];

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
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Decode(error) => write!(f, "{error}"),
            Self::Baseband(error) => write!(f, "baseband: {error}"),
            Self::Alp(error) => write!(f, "ALP: {error}"),
            Self::Overflow => f.write_str("packets dropped: output full"),
        }
    }
}

pub struct Decode {
    code: Option<Current>,
    interleaver: BitInterleaver,
    /// The scope's table, built when a viewer first watches a constellation.
    table: Option<(Shape, Table)>,
    fec: PlpFec,
    carry: Vec<Complex32>,
    carry_csi: Vec<f32>,
    scratch: Vec<Complex32>,
    scratch_csi: Vec<f32>,
    skip: usize,
    synced: bool,
    llrs: Vec<f32>,
    packet: Vec<u8>,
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

impl Decode {
    /// Builds every code and constellation a PLP may use up front, so meeting a new PLP on
    /// the DSP path allocates nothing.
    pub fn new() -> Result<Self, DecodeError> {
        for rate in CodeRate::ALL {
            for frame in [FecFrame::Short, FecFrame::Long] {
                Code::shared(rate, frame).ok_or(DecodeError::Tables)?;
            }
            for modulation in MODULATIONS {
                drop(Constellation::shared(modulation, rate));
            }
        }
        let fec = FecType {
            outer: sdrmm_modem::atsc3::OuterCode::Bch,
            frame: FecFrame::Long,
        };
        Ok(Self {
            code: None,
            interleaver: BitInterleaver::reserved(),
            table: None,
            fec: PlpFec::new(fec, CodeRate::R9_15).ok_or(DecodeError::Tables)?,
            carry: Vec::with_capacity(MOST_CELLS),
            carry_csi: Vec::with_capacity(MOST_CELLS),
            scratch: vec![Complex32::ZERO; 4_096],
            scratch_csi: vec![0.0; 4_096],
            skip: 0,
            synced: false,
            llrs: vec![0.0; FecFrame::Long.bits()],
            packet: vec![0; LONGEST],
            deframer: Deframer::new(),
            demux: Demux::new(NullPackets::Restore),
            output: Output::new(),
            tap: Vec::with_capacity(TAP_CELLS),
            tap_wanted: false,
            ok: 0,
            bad: 0,
            mer: None,
            fault: None,
        })
    }

    pub fn reset(&mut self) {
        self.carry.clear();
        self.carry_csi.clear();
        self.synced = false;
        self.skip = 0;
        self.deframer.reset();
        self.demux.reset();
        self.mer = None;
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
        self.interleaver
            .rebuild(shape.fec.frame, shape.rate, shape.modulation)
            .map_err(|_| DecodeError::Unsupported("PLP constellation and code"))?;
        self.fec
            .configure(shape.fec, shape.rate)
            .ok_or(DecodeError::Tables)?;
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
        self.bad = self.bad.wrapping_add(1);
        self.deframer.lost(1);
        self.demux.reset();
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
        let outcome = self.decode_block(pick);
        self.carry.clear();
        self.carry_csi.clear();
        match outcome {
            Ok(true) => self.ok = self.ok.wrapping_add(1),
            Ok(false) => self.lost(),
            Err(error) => {
                self.fault = Some(Fault::Decode(error));
                self.lost();
            }
        }
    }

    fn decode_block(&mut self, pick: &Pick) -> Result<bool, DecodeError> {
        let code = self.code.as_ref().ok_or(DecodeError::Length)?;
        if let Some(level) = pick.ldm {
            level.to_core(&mut self.carry);
            for precision in &mut self.carry_csi {
                *precision = level.core_precision(*precision);
            }
        }
        let bits = self.interleaver.len();
        code.constellation
            .soft_frame_weighted(
                &self.carry,
                &self.carry_csi,
                &self.interleaver,
                &mut self.llrs[..bits],
            )
            .map_err(|_| DecodeError::Length)?;
        let bytes = self.fec.payload_bits() / 8;
        let report = self
            .fec
            .decode(
                &self.llrs[..bits],
                Order::Codeword,
                &mut self.packet[..bytes],
            )
            .map_err(|_| DecodeError::Length)?;
        if !report.is_valid() {
            return Ok(false);
        }
        self.measure();
        let packet = &mut self.packet[..bytes];
        scramble(packet);
        let (demux, output) = (&mut self.demux, &mut self.output);
        let mut fault = None;
        let delivered = self.deframer.push(packet, &mut |alp| {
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
        Ok(true)
    }

    /// The MER of a block that decoded, from a slice of its cells against their decisions.
    fn measure(&mut self) {
        let Some(code) = self.code.as_ref() else {
            return;
        };
        let (mut error, mut count) = (0.0f32, 0usize);
        for &cell in self.carry.iter().step_by(MER_STRIDE) {
            error += (cell - code.constellation.nearest_point(cell)).norm_sqr();
            count += 1;
        }
        if count > 0 && error > 0.0 {
            let mer = -10.0 * (error / count as f32).log10();
            self.mer = Some(self.mer.map_or(mer, |old| old + MER_GAIN * (mer - old)));
        }
        if self.tap_wanted {
            self.tap.clear();
            self.tap.extend(self.carry.iter().take(TAP_CELLS).copied());
            self.tap_wanted = false;
        }
    }

    pub fn drain(&mut self, packets: &mut Vec<[u8; PACKET]>) {
        self.output.drain_packets(packets);
    }

    pub fn drain_datagrams(&mut self, each: impl FnMut(&[u8])) {
        self.output.drain_datagrams(each);
    }

    pub fn request_tap(&mut self) {
        self.tap_wanted = true;
    }

    /// Shows the cells kept for the scope. Only a viewer calls it, so the table a new
    /// constellation needs is built here rather than on the decoding path.
    pub fn tap(&mut self, out: &mut SymbolTap, rate: f64, frequency_error_hz: f64) {
        let Some(code) = self.code.as_ref() else {
            return;
        };
        if self.tap.is_empty() {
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
            out.carriers(&self.tap, table, rate, frequency_error_hz);
        }
        self.tap.clear();
    }

    pub const fn mer_db(&self) -> Option<f32> {
        self.mer
    }

    pub fn report(&self) -> PlpReport {
        PlpReport {
            ok: self.ok,
            bad: self.bad,
            label: None,
            bit_error_rate: None,
            error: self.fault.map(|fault| fault.to_string()),
        }
    }
}
