use super::tables::{PARITY_ORDER, SHORTENING};
use super::{BCH_PARITY, LENGTH};
use crate::atsc3::ldpc::GROUP;
use crate::atsc3::{CodeRate, Modulation};

/// `B` of Table 6.24 for L1-Basic, whose `A` is zero.
const BASIC_CONSTANT: [usize; 7] = [9_360, 11_460, 12_360, 12_292, 12_350, 12_432, 12_776];
/// `A` of Table 6.24 for L1-Detail as a fraction.
const DETAIL_RATIO: [(usize, usize); 7] = [
    (7, 2),
    (2, 1),
    (11, 16),
    (29, 32),
    (3, 4),
    (11, 16),
    (49, 256),
];
/// `B` of Table 6.24 for L1-Detail.
const DETAIL_CONSTANT: [usize; 7] = [0, 6_036, 4_653, 3_200, 4_284, 4_900, 8_246];
/// `K_seg` of Table 6.25.
const SEGMENT: [usize; 7] = [2_352, 3_072, 6_312, 6_312, 6_312, 6_312, 6_312];
/// `N_repeat` of L1-Basic mode 1, Table 6.23.
const BASIC_REPEAT: usize = 3_672;

/// The two L1 parts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum L1Part {
    Basic,
    Detail,
}

/// An L1 FEC mode, Table 6.17, numbered from zero in `L1B_L1_Detail_fec_type` and the
/// bootstrap.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum L1Mode {
    M1,
    M2,
    M3,
    M4,
    M5,
    M6,
    M7,
}

impl L1Mode {
    pub const ALL: [Self; 7] = [
        Self::M1,
        Self::M2,
        Self::M3,
        Self::M4,
        Self::M5,
        Self::M6,
        Self::M7,
    ];

    #[must_use]
    pub const fn from_signalled(value: u8) -> Option<Self> {
        if (value as usize) < Self::ALL.len() {
            Some(Self::ALL[value as usize])
        } else {
            None
        }
    }

    /// The mode's number, 1 to 7.
    #[must_use]
    pub const fn number(self) -> usize {
        self as usize + 1
    }

    #[must_use]
    pub const fn modulation(self) -> Modulation {
        match self {
            Self::M1 | Self::M2 | Self::M3 => Modulation::Qpsk,
            Self::M4 => Modulation::Qam16,
            Self::M5 => Modulation::Qam64,
            Self::M6 | Self::M7 => Modulation::Qam256,
        }
    }

    /// The code rate whose non-uniform constellation the mode maps onto, Table 6.17;
    /// `None` for QPSK.
    #[must_use]
    pub const fn constellation_rate(self) -> Option<CodeRate> {
        match self {
            Self::M1 | Self::M2 | Self::M3 => None,
            Self::M4 => Some(CodeRate::R8_15),
            Self::M5 | Self::M6 => Some(CodeRate::R9_15),
            Self::M7 => Some(CodeRate::R13_15),
        }
    }

    /// `η_MOD`.
    #[must_use]
    pub const fn bits(self) -> usize {
        self.modulation().bits()
    }
}

/// `L1B_L1_Detail_additional_parity_mode`, the `K` of 6.5.3.2.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AdditionalParity {
    K0,
    K1,
    K2,
}

impl AdditionalParity {
    #[must_use]
    pub const fn from_signalled(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::K0),
            1 => Some(Self::K1),
            2 => Some(Self::K2),
            _ => None,
        }
    }
}

/// The dimensions of one coded L1 block, 6.5.2.3 to 6.5.2.9.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct L1Block {
    part: L1Part,
    mode: L1Mode,
    signalling: usize,
    repeated: usize,
    punctured: usize,
    fec: usize,
}

impl L1Block {
    /// The block of the 200 L1-Basic bits.
    #[must_use]
    pub const fn basic(mode: L1Mode) -> Self {
        Self::new(L1Part::Basic, mode, super::BASIC_BITS)
    }

    /// A block of `signalling` L1-Detail bits, at most `K_seg`.
    #[must_use]
    pub const fn detail(mode: L1Mode, signalling: usize) -> Option<Self> {
        if signalling == 0 || signalling > SEGMENT[mode as usize] {
            None
        } else {
            Some(Self::new(L1Part::Detail, mode, signalling))
        }
    }

    const fn new(part: L1Part, mode: L1Mode, signalling: usize) -> Self {
        let outer = signalling + BCH_PARITY;
        let information = information(part, mode);
        let parity = LENGTH - information;
        let (numerator, denominator, constant) = match part {
            L1Part::Basic => (0, 1, BASIC_CONSTANT[mode as usize]),
            L1Part::Detail => {
                let (numerator, denominator) = DETAIL_RATIO[mode as usize];
                (numerator, denominator, DETAIL_CONSTANT[mode as usize])
            }
        };
        let punctured = numerator * (information - outer) / denominator + constant;
        let fec_temp = (outer + parity).saturating_sub(punctured);
        let fec = fec_temp.div_ceil(mode.bits()) * mode.bits();
        let repeated = match (part, mode) {
            (L1Part::Basic, L1Mode::M1) => BASIC_REPEAT,
            (L1Part::Detail, L1Mode::M1) => (2 * (61 * outer / 16)).saturating_sub(508),
            _ => 0,
        };
        Self {
            part,
            mode,
            signalling,
            repeated,
            punctured: punctured.saturating_sub(fec - fec_temp),
            fec,
        }
    }

    #[must_use]
    pub const fn part(&self) -> L1Part {
        self.part
    }

    #[must_use]
    pub const fn mode(&self) -> L1Mode {
        self.mode
    }

    /// `K_sig`.
    #[must_use]
    pub const fn signalling(&self) -> usize {
        self.signalling
    }

    /// `N_outer`.
    #[must_use]
    pub const fn outer(&self) -> usize {
        self.signalling + BCH_PARITY
    }

    /// `K_ldpc`.
    #[must_use]
    pub const fn information(&self) -> usize {
        information(self.part, self.mode)
    }

    /// The LDPC code rate, 3/15 or 6/15 at 16200 bits.
    #[must_use]
    pub const fn rate(&self) -> CodeRate {
        if self.information() == information(L1Part::Basic, L1Mode::M1) {
            CodeRate::R3_15
        } else {
            CodeRate::R6_15
        }
    }

    /// `N_repeat`.
    #[must_use]
    pub const fn repeated(&self) -> usize {
        self.repeated
    }

    /// `N_punc`.
    #[must_use]
    pub const fn punctured(&self) -> usize {
        self.punctured
    }

    /// `N_FEC`.
    #[must_use]
    pub const fn fec(&self) -> usize {
        self.fec
    }

    /// The bits sent, `N_FEC + N_repeat`.
    #[must_use]
    pub const fn bits(&self) -> usize {
        self.fec + self.repeated
    }

    /// `N_L1_cells` of the block.
    #[must_use]
    pub const fn cells(&self) -> usize {
        self.bits() / self.mode.bits()
    }

    /// `N_AP`, the additional parity bits of 6.5.3.2; none for L1-Basic.
    #[must_use]
    pub const fn additional_bits(&self, parity: AdditionalParity) -> usize {
        if matches!(self.part, L1Part::Basic) {
            return 0;
        }
        let ldpc_parity = LENGTH - self.information();
        let half = parity as usize * self.bits() / 2;
        let most = ldpc_parity + self.punctured + self.repeated;
        let temp = if half < most { half } else { most };
        temp / self.mode.bits() * self.mode.bits()
    }

    #[must_use]
    pub const fn additional_cells(&self, parity: AdditionalParity) -> usize {
        self.additional_bits(parity) / self.mode.bits()
    }

    /// Whether LDPC information bit `index` is zero padding, 6.5.2.4.
    pub(super) fn padded(&self, index: usize) -> bool {
        let padding = self.information() - self.outer();
        let full = padding / GROUP;
        let group = index / GROUP;
        let rank = self
            .shortening()
            .iter()
            .position(|&order| usize::from(order) == group);
        match rank {
            Some(rank) if rank < full => true,
            Some(rank) if rank == full => index % GROUP < padding % GROUP,
            _ => false,
        }
    }

    fn table(&self) -> usize {
        match self.part {
            L1Part::Basic => 0,
            L1Part::Detail => self.mode.number(),
        }
    }

    /// `π_S` of Table 6.20.
    fn shortening(&self) -> &'static [u8] {
        SHORTENING[self.table()]
    }

    /// `π_P` of Tables 6.21 and 6.22, from the first parity group on.
    pub(super) fn parity_order(&self) -> &'static [u8] {
        PARITY_ORDER[self.table()]
    }
}

const fn information(part: L1Part, mode: L1Mode) -> usize {
    match (part, mode) {
        (L1Part::Basic, _) | (L1Part::Detail, L1Mode::M1 | L1Mode::M2) => 3_240,
        (L1Part::Detail, _) => 6_480,
    }
}

/// The scratch length any block needs: its sent bits, or its additional parity.
pub(super) fn longest() -> usize {
    L1Mode::ALL
        .iter()
        .flat_map(|&mode| {
            [
                L1Block::basic(mode),
                L1Block::new(L1Part::Detail, mode, SEGMENT[mode as usize]),
            ]
        })
        .map(|block| {
            block
                .bits()
                .max(block.additional_bits(AdditionalParity::K2))
        })
        .max()
        .unwrap_or(LENGTH)
}

/// How L1-Detail splits into blocks, 6.5.3.1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Segmentation {
    mode: L1Mode,
    /// `N_L1D_FECFRAME`.
    pub blocks: usize,
    /// `K_sig` of each block.
    pub signalling: usize,
    /// `K_L1D_PAD`, the zeros after the signalled bytes.
    pub padding: usize,
}

impl Segmentation {
    /// The segmentation of `L1B_L1_Detail_size_bytes` bytes in `mode`.
    #[must_use]
    pub const fn new(mode: L1Mode, size_bytes: usize) -> Option<Self> {
        if size_bytes == 0 {
            return None;
        }
        let bits = size_bytes * 8;
        let blocks = bits.div_ceil(SEGMENT[mode as usize]);
        let signalling = bits.div_ceil(blocks * 8) * 8;
        Some(Self {
            mode,
            blocks,
            signalling,
            padding: signalling * blocks - bits,
        })
    }

    #[must_use]
    pub const fn mode(&self) -> L1Mode {
        self.mode
    }

    /// The dimensions every block shares.
    #[must_use]
    pub const fn block(&self) -> L1Block {
        L1Block::new(L1Part::Detail, self.mode, self.signalling)
    }

    /// The cells of all blocks.
    #[must_use]
    pub const fn cells(&self) -> usize {
        self.blocks * self.block().cells()
    }

    /// The cells of all blocks' additional parity.
    #[must_use]
    pub const fn additional_cells(&self, parity: AdditionalParity) -> usize {
        self.blocks * self.block().additional_cells(parity)
    }
}
