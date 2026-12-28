//! FEC blocks of a PLP decoded beside the demodulator, and what became of them.

use num_complex::Complex;
use sdrmm_decoder::offload::Work;
use sdrmm_modem::dvb::bb::{Report as Delivery, Sink, Transport};

use super::{
    Coding, Constellation, DecodeError, Frame, Rate,
    bicm::{Decoded, Decoder},
    schedule::Report,
};

/// FEC blocks that may wait for the decoder. A time interleaving block queues the rest itself.
pub const BLOCKS: usize = 4;
/// Cells of the largest FEC block: a normal frame of QPSK.
const MOST_CELLS: usize = Frame::Normal.length() / 2;
const TAP_CELLS: usize = 4096;

/// One FEC block's cells and what they decoded to.
pub struct Block {
    pub cells: Vec<Complex<f32>>,
    pub gains: Vec<f32>,
    pub index: usize,
    pub noise: f32,
    pub coding: Coding,
    /// The time interleaving block it belongs to.
    pub batch: u32,
    pub origin: u64,
    pub tapping: bool,
    tap: Vec<Complex<f32>>,
    word: Vec<bool>,
    result: Result<Decoded, DecodeError>,
}

impl Block {
    pub fn new() -> Self {
        Self {
            cells: Vec::with_capacity(MOST_CELLS),
            gains: Vec::with_capacity(MOST_CELLS),
            index: 0,
            noise: 0.0,
            coding: QPSK_HALF,
            batch: 0,
            origin: 0,
            tapping: false,
            tap: Vec::with_capacity(TAP_CELLS),
            word: vec![false; 54000],
            result: Err(DecodeError::Worker),
        }
    }
}

const QPSK_HALF: Coding = Coding {
    frame: Frame::Short,
    rate: Rate::R1_2,
    constellation: Constellation::Qpsk,
    rotated: false,
    lite: false,
};

/// A decoder for every code a PLP may use, so none is built on the way.
pub struct Decoders(Vec<(Frame, Rate, Decoder)>);

impl Decoders {
    pub fn new() -> Result<Self, DecodeError> {
        let mut decoders = Vec::with_capacity(14);
        for frame in [Frame::Short, Frame::Normal] {
            for rate in [
                Rate::R1_2,
                Rate::R3_5,
                Rate::R2_3,
                Rate::R3_4,
                Rate::R4_5,
                Rate::R5_6,
                Rate::R1_3,
                Rate::R2_5,
            ] {
                let lite = matches!(rate, Rate::R1_3 | Rate::R2_5);
                if lite && frame != Frame::Short {
                    continue;
                }
                let coding = Coding {
                    frame,
                    rate,
                    lite,
                    ..QPSK_HALF
                };
                decoders.push((frame, rate, Decoder::new(coding)?));
            }
        }
        Ok(Self(decoders))
    }

    fn decode(&mut self, block: &mut Block) -> Result<Decoded, DecodeError> {
        let coding = block.coding;
        let (_, _, decoder) = self
            .0
            .iter_mut()
            .find(|(frame, rate, _)| *frame == coding.frame && *rate == coding.rate)
            .ok_or(DecodeError::Parameters)?;
        decoder.configure(coding)?;
        if block.tapping {
            block.tap.clear();
            decoder.derotated_into(&block.cells, block.index, &mut block.tap)?;
        }
        decoder.decode_weighted(
            &block.cells,
            &block.gains,
            block.index,
            block.noise,
            &mut block.word,
        )
    }
}

impl Work for Decoders {
    type Slot = Block;

    fn run(&mut self, block: &mut Block) {
        block.tap.clear();
        block.result = self.decode(block);
    }
}

/// Turns decoded blocks into packets and keeps count of them.
pub struct Tally {
    pub transport: Transport,
    pub report: Report,
    pub batch: u32,
    /// Blocks of the current batch that decoded, and that failed.
    pub ok: usize,
    pub failed: usize,
    pub tapping: bool,
    pub tap: Vec<Complex<f32>>,
    pub tapped: Option<Constellation>,
}

impl Tally {
    pub fn new() -> Self {
        Self {
            transport: Transport::default(),
            report: Report::default(),
            batch: 0,
            ok: 0,
            failed: 0,
            tapping: false,
            tap: Vec::with_capacity(TAP_CELLS),
            tapped: None,
        }
    }

    pub fn next_batch(&mut self) {
        self.batch = self.batch.wrapping_add(1);
        self.ok = 0;
        self.failed = 0;
    }

    pub fn lost(&mut self, blocks: usize) {
        self.report.errors = self.report.errors.saturating_add(blocks as u32);
    }

    pub fn take<S: Sink>(&mut self, block: Option<&mut Block>, packets: &mut S) {
        let Some(block) = block else {
            packets.broken();
            self.count(Err(DecodeError::Worker));
            return;
        };
        self.keep_tap(block);
        let current = usize::from(block.batch == self.batch);
        let result = match block.result {
            Ok(decoded) => {
                self.ok += current;
                self.report.blocks = self.report.blocks.saturating_add(1);
                self.report.corrected_bits = self
                    .report
                    .corrected_bits
                    .saturating_add(decoded.corrected_bits as u32);
                self.transport.set_origin(block.origin);
                self.transport
                    .push_bits(&block.word[..decoded.bits], packets)
                    .map_err(DecodeError::from)
            }
            Err(error) => {
                self.failed += current;
                packets.broken();
                Err(error)
            }
        };
        self.count(result);
    }

    fn count(&mut self, result: Result<Delivery, DecodeError>) {
        match result {
            Ok(report) => {
                self.report.packets = self.report.packets.saturating_add(report.packets as u32);
                self.report.errors = self.report.errors.saturating_add(report.errors() as u32);
                if report.crc_errors > 0 {
                    self.report.last_error = Some(DecodeError::Header);
                } else if report.discontinuities > 0 {
                    self.report.last_error = Some(DecodeError::Discontinuity);
                } else {
                    self.report.last_error = None;
                }
            }
            Err(error) => {
                self.transport.reset();
                self.report.errors = self.report.errors.saturating_add(1);
                self.report.last_error = Some(error);
            }
        }
    }

    fn keep_tap(&mut self, block: &mut Block) {
        if self.tapping && block.tapping && !block.tap.is_empty() {
            std::mem::swap(&mut self.tap, &mut block.tap);
            self.tapping = false;
            self.tapped = Some(block.coding.constellation);
        }
    }
}
