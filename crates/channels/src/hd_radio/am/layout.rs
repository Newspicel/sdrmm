//! The AM waveform's geometry (NRSC-5 1012s section 12) at the rate this receiver runs.

/// The AM subcarrier spacing, 1 488 375 / 8192 Hz.
pub const SPACING_HZ: f64 = 1_488_375.0 / 8192.0;
pub const FFT: usize = 256;
pub const INPUT_RATE_HZ: f64 = SPACING_HZ * FFT as f64;
pub const CP: usize = 14;
pub const SYMBOL: usize = FFT + CP;
/// Symbols per L1 block, and L1 blocks per L1 frame.
pub const BLOCK: usize = 32;
pub const BLOCKS: usize = 8;
pub const CENTRE: usize = FFT / 2;
/// Subcarriers from the analog carrier: the reference, the PIDS pair, and where each
/// partition starts.
pub const REFERENCE: usize = 1;
pub const INNER: usize = 2;
pub const PIDS_INNER: usize = 27;
pub const MIDDLE: usize = 28;
pub const PIDS_OUTER: usize = 53;
pub const OUTER: usize = 57;
pub const EDGE: usize = 81;
/// Subcarriers per partition, and the data cells each carries per block beside its two
/// training symbols.
pub const COLUMNS: usize = 25;
pub const CELLS: usize = 750;
/// The most bits one cell carries, 64-QAM's six.
pub const CELL_BITS: usize = 6;
/// Soft values one partition yields per block.
pub const PARTITION_SOFTS: usize = BLOCK * COLUMNS * CELL_BITS;
/// The PIDS subcarriers' 16-QAM cells per block, two of them training.
pub const PIDS_SOFTS: usize = 2 * BLOCK * 4;
/// Bits of one P1 frame, one per block, and of the P3 frame of each service mode, one per
/// L1 frame.
pub const P1_BITS: usize = 3750;
pub const MA1_P3_BITS: usize = 24_000;
pub const MA3_P3_BITS: usize = 30_000;

/// The service modes the reference subcarrier names (NRSC-5 1012s table 11-1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Hybrid: digital sidebands around the analog signal.
    Ma1,
    /// All digital.
    Ma3,
}

impl Mode {
    pub const fn from_indicator(indicator: u8) -> Option<Self> {
        match indicator {
            1 => Some(Self::Ma1),
            2 => Some(Self::Ma3),
            _ => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Ma1 => "MA1",
            Self::Ma3 => "MA3",
        }
    }

    pub const fn p3_bits(self) -> usize {
        match self {
            Self::Ma1 => MA1_P3_BITS,
            Self::Ma3 => MA3_P3_BITS,
        }
    }
}
