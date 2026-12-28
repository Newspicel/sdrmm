//! One FEC block from cells to a descrambled baseband packet, worked beside the demodulator:
//! demapping with the bit deinterleaver folded in, LDPC and outer decoding.

use std::sync::Arc;

use num_complex::Complex32;
use sdrmm_decoder::offload::Work;
use sdrmm_modem::atsc3::{
    CodeRate, FecFrame, FecType, Modulation, OuterCode,
    baseband::{LONGEST, scramble},
    constellation::Constellation,
    fec::PlpFec,
    interleave::BitInterleaver,
    ldm::InjectionLevel,
    ldpc::{Code, Order},
};

use crate::atsc::nextgen::DecodeError;

/// FEC blocks that may wait for the decoder: about what one hybrid TI block releases at once.
pub const BLOCKS: usize = 16;
/// Cells of the largest FEC block: 64800 bits as QPSK.
pub const MOST_CELLS: usize = FecFrame::Long.bits() / 2;
/// Every this many cells one is sliced for the MER.
const MER_STRIDE: usize = 7;

const MODULATIONS: [Modulation; 6] = [
    Modulation::Qpsk,
    Modulation::Qam16,
    Modulation::Qam64,
    Modulation::Qam256,
    Modulation::Qam1024,
    Modulation::Qam4096,
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Shape {
    pub fec: FecType,
    pub rate: CodeRate,
    pub modulation: Modulation,
}

impl Shape {
    pub fn check(self) -> Result<(), DecodeError> {
        BitInterleaver::known(self.fec.frame, self.rate, self.modulation)
            .map_err(|_| DecodeError::Unsupported("PLP constellation and code"))
    }
}

/// What happened to the stream before a block, told to the deframer when its turn comes.
#[derive(Clone, Copy, Default)]
pub struct Before {
    pub reset: bool,
    pub lost: u16,
}

pub struct Block {
    pub cells: Vec<Complex32>,
    pub csi: Vec<f32>,
    pub shape: Shape,
    pub ldm: Option<InjectionLevel>,
    pub before: Before,
    pub packet: Vec<u8>,
    pub mer_db: Option<f32>,
    /// Whether the packet is whole.
    pub result: Result<bool, DecodeError>,
}

impl Block {
    pub fn new() -> Self {
        Self {
            cells: Vec::with_capacity(MOST_CELLS),
            csi: Vec::with_capacity(MOST_CELLS),
            shape: FIRST,
            ldm: None,
            before: Before::default(),
            packet: Vec::with_capacity(LONGEST),
            mer_db: None,
            result: Ok(false),
        }
    }
}

const FIRST: Shape = Shape {
    fec: FecType {
        outer: OuterCode::Bch,
        frame: FecFrame::Long,
    },
    rate: CodeRate::R9_15,
    modulation: Modulation::Qpsk,
};

pub struct BlockDecoder {
    shape: Option<Shape>,
    interleaver: BitInterleaver,
    constellation: Arc<Constellation>,
    fec: PlpFec,
    llrs: Vec<f32>,
}

impl BlockDecoder {
    /// Builds every code and constellation a PLP may use up front, so meeting a new PLP on
    /// the way allocates nothing.
    pub fn new() -> Result<Self, DecodeError> {
        for rate in CodeRate::ALL {
            for frame in [FecFrame::Short, FecFrame::Long] {
                Code::shared(rate, frame).ok_or(DecodeError::Tables)?;
            }
            for modulation in MODULATIONS {
                drop(Constellation::shared(modulation, rate));
            }
        }
        Ok(Self {
            shape: None,
            interleaver: BitInterleaver::reserved(),
            constellation: Constellation::shared(FIRST.modulation, FIRST.rate),
            fec: PlpFec::new(FIRST.fec, FIRST.rate).ok_or(DecodeError::Tables)?,
            llrs: vec![0.0; FecFrame::Long.bits()],
        })
    }

    fn configure(&mut self, shape: Shape) -> Result<(), DecodeError> {
        if self.shape == Some(shape) {
            return Ok(());
        }
        self.shape = None;
        self.interleaver
            .rebuild(shape.fec.frame, shape.rate, shape.modulation)
            .map_err(|_| DecodeError::Unsupported("PLP constellation and code"))?;
        self.fec
            .configure(shape.fec, shape.rate)
            .ok_or(DecodeError::Tables)?;
        self.constellation = Constellation::shared(shape.modulation, shape.rate);
        self.shape = Some(shape);
        Ok(())
    }

    fn decode(&mut self, block: &mut Block) -> Result<bool, DecodeError> {
        self.configure(block.shape)?;
        if let Some(level) = block.ldm {
            level.to_core(&mut block.cells);
            for precision in &mut block.csi {
                *precision = level.core_precision(*precision);
            }
        }
        let bits = self.interleaver.len();
        self.constellation
            .soft_frame_weighted(
                &block.cells,
                &block.csi,
                &self.interleaver,
                &mut self.llrs[..bits],
            )
            .map_err(|_| DecodeError::Length)?;
        block.packet.resize(self.fec.payload_bits() / 8, 0);
        let report = self
            .fec
            .decode(&self.llrs[..bits], Order::Codeword, &mut block.packet)
            .map_err(|_| DecodeError::Length)?;
        if !report.is_valid() {
            return Ok(false);
        }
        block.mer_db = self.mer_db(&block.cells);
        scramble(&mut block.packet);
        Ok(true)
    }

    /// The MER of a block that decoded, from a slice of its cells against their decisions.
    fn mer_db(&self, cells: &[Complex32]) -> Option<f32> {
        let (mut error, mut count) = (0.0f32, 0usize);
        for &cell in cells.iter().step_by(MER_STRIDE) {
            error += (cell - self.constellation.nearest_point(cell)).norm_sqr();
            count += 1;
        }
        (count > 0 && error > 0.0).then(|| -10.0 * (error / count as f32).log10())
    }
}

impl Work for BlockDecoder {
    type Slot = Block;

    fn run(&mut self, block: &mut Block) {
        block.mer_db = None;
        block.result = self.decode(block);
    }
}
