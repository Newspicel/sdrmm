//! ATSC 3.0 building blocks: the bootstrap (A/321), the physical layer (A/322) and the link
//! layer (A/330). The enums here are the signalled values every block shares.

pub mod alp;
pub mod baseband;
pub mod bootstrap;
pub mod constellation;
pub mod fec;
pub mod frame;
pub mod frequency;
pub mod interleave;
pub mod l1fec;
pub mod ldm;
pub mod ldpc;
pub mod signalling;
pub mod time;

/// An LDPC code word length, `N_inner`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FecFrame {
    Short,
    Long,
}

impl FecFrame {
    #[must_use]
    pub const fn bits(self) -> usize {
        match self {
            Self::Short => 16_200,
            Self::Long => 64_800,
        }
    }
}

/// An LDPC code rate, as `L1D_plp_cod` numbers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CodeRate {
    R2_15,
    R3_15,
    R4_15,
    R5_15,
    R6_15,
    R7_15,
    R8_15,
    R9_15,
    R10_15,
    R11_15,
    R12_15,
    R13_15,
}

impl CodeRate {
    pub const ALL: [Self; 12] = [
        Self::R2_15,
        Self::R3_15,
        Self::R4_15,
        Self::R5_15,
        Self::R6_15,
        Self::R7_15,
        Self::R8_15,
        Self::R9_15,
        Self::R10_15,
        Self::R11_15,
        Self::R12_15,
        Self::R13_15,
    ];

    #[must_use]
    pub const fn from_signalled(value: u8) -> Option<Self> {
        if (value as usize) < Self::ALL.len() {
            Some(Self::ALL[value as usize])
        } else {
            None
        }
    }

    /// The numerator over 15.
    #[must_use]
    pub const fn fifteenths(self) -> usize {
        self as usize + 2
    }

    #[must_use]
    pub const fn information(self, frame: FecFrame) -> usize {
        frame.bits() / 15 * self.fifteenths()
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::R2_15 => "2/15",
            Self::R3_15 => "3/15",
            Self::R4_15 => "4/15",
            Self::R5_15 => "5/15",
            Self::R6_15 => "6/15",
            Self::R7_15 => "7/15",
            Self::R8_15 => "8/15",
            Self::R9_15 => "9/15",
            Self::R10_15 => "10/15",
            Self::R11_15 => "11/15",
            Self::R12_15 => "12/15",
            Self::R13_15 => "13/15",
        }
    }
}

/// A constellation, as `L1D_plp_mod` numbers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Modulation {
    Qpsk,
    Qam16,
    Qam64,
    Qam256,
    Qam1024,
    Qam4096,
}

impl Modulation {
    #[must_use]
    pub const fn from_signalled(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Qpsk),
            1 => Some(Self::Qam16),
            2 => Some(Self::Qam64),
            3 => Some(Self::Qam256),
            4 => Some(Self::Qam1024),
            5 => Some(Self::Qam4096),
            _ => None,
        }
    }

    #[must_use]
    pub const fn bits(self) -> usize {
        match self {
            Self::Qpsk => 2,
            Self::Qam16 => 4,
            Self::Qam64 => 6,
            Self::Qam256 => 8,
            Self::Qam1024 => 10,
            Self::Qam4096 => 12,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Qpsk => "QPSK",
            Self::Qam16 => "16-QAM",
            Self::Qam64 => "64-QAM",
            Self::Qam256 => "256-QAM",
            Self::Qam1024 => "1024-QAM",
            Self::Qam4096 => "4096-QAM",
        }
    }
}

/// An OFDM FFT size, as `L1D_fft_size` numbers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FftSize {
    K8,
    K16,
    K32,
}

impl FftSize {
    #[must_use]
    pub const fn from_signalled(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::K8),
            1 => Some(Self::K16),
            2 => Some(Self::K32),
            _ => None,
        }
    }

    #[must_use]
    pub const fn points(self) -> usize {
        match self {
            Self::K8 => 8_192,
            Self::K16 => 16_384,
            Self::K32 => 32_768,
        }
    }
}

/// A guard interval, as `L1D_guard_interval` numbers it from 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GuardInterval {
    G192,
    G384,
    G512,
    G768,
    G1024,
    G1536,
    G2048,
    G2432,
    G3072,
    G3648,
    G4096,
    G4864,
}

impl GuardInterval {
    #[must_use]
    pub const fn from_signalled(value: u8) -> Option<Self> {
        match value {
            1 => Some(Self::G192),
            2 => Some(Self::G384),
            3 => Some(Self::G512),
            4 => Some(Self::G768),
            5 => Some(Self::G1024),
            6 => Some(Self::G1536),
            7 => Some(Self::G2048),
            8 => Some(Self::G2432),
            9 => Some(Self::G3072),
            10 => Some(Self::G3648),
            11 => Some(Self::G4096),
            12 => Some(Self::G4864),
            _ => None,
        }
    }

    /// The guard length in samples at the post-bootstrap rate.
    #[must_use]
    pub const fn samples(self) -> usize {
        match self {
            Self::G192 => 192,
            Self::G384 => 384,
            Self::G512 => 512,
            Self::G768 => 768,
            Self::G1024 => 1_024,
            Self::G1536 => 1_536,
            Self::G2048 => 2_048,
            Self::G2432 => 2_432,
            Self::G3072 => 3_072,
            Self::G3648 => 3_648,
            Self::G4096 => 4_096,
            Self::G4864 => 4_864,
        }
    }
}

/// A SISO scattered pilot pattern `SP<Dx>_<Dy>`, as `L1D_scattered_pilot_pattern` numbers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PilotPattern {
    Sp3_2,
    Sp3_4,
    Sp4_2,
    Sp4_4,
    Sp6_2,
    Sp6_4,
    Sp8_2,
    Sp8_4,
    Sp12_2,
    Sp12_4,
    Sp16_2,
    Sp16_4,
    Sp24_2,
    Sp24_4,
    Sp32_2,
    Sp32_4,
}

impl PilotPattern {
    pub const ALL: [Self; 16] = [
        Self::Sp3_2,
        Self::Sp3_4,
        Self::Sp4_2,
        Self::Sp4_4,
        Self::Sp6_2,
        Self::Sp6_4,
        Self::Sp8_2,
        Self::Sp8_4,
        Self::Sp12_2,
        Self::Sp12_4,
        Self::Sp16_2,
        Self::Sp16_4,
        Self::Sp24_2,
        Self::Sp24_4,
        Self::Sp32_2,
        Self::Sp32_4,
    ];

    #[must_use]
    pub const fn from_signalled(value: u8) -> Option<Self> {
        if (value as usize) < Self::ALL.len() {
            Some(Self::ALL[value as usize])
        } else {
            None
        }
    }

    /// The pilot-bearing carrier separation, `D_X`.
    #[must_use]
    pub const fn dx(self) -> usize {
        match self {
            Self::Sp3_2 | Self::Sp3_4 => 3,
            Self::Sp4_2 | Self::Sp4_4 => 4,
            Self::Sp6_2 | Self::Sp6_4 => 6,
            Self::Sp8_2 | Self::Sp8_4 => 8,
            Self::Sp12_2 | Self::Sp12_4 => 12,
            Self::Sp16_2 | Self::Sp16_4 => 16,
            Self::Sp24_2 | Self::Sp24_4 => 24,
            Self::Sp32_2 | Self::Sp32_4 => 32,
        }
    }

    /// The symbols in one pilot sequence, `D_Y`.
    #[must_use]
    pub const fn dy(self) -> usize {
        if (self as usize).is_multiple_of(2) {
            2
        } else {
            4
        }
    }
}

/// A PLP's outer code and LDPC length, as `L1D_plp_fec_type` numbers them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OuterCode {
    Bch,
    Crc,
    None,
}

/// A PLP's FEC type: its outer code and code word length.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FecType {
    pub outer: OuterCode,
    pub frame: FecFrame,
}

impl FecType {
    #[must_use]
    pub const fn from_signalled(value: u8) -> Option<Self> {
        let outer = match value / 2 {
            0 => OuterCode::Bch,
            1 => OuterCode::Crc,
            2 => OuterCode::None,
            _ => return None,
        };
        let frame = if value.is_multiple_of(2) {
            FecFrame::Short
        } else {
            FecFrame::Long
        };
        Some(Self { outer, frame })
    }
}

/// How a PLP is time interleaved, as `L1D_plp_TI_mode` numbers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TimeInterleaving {
    Off,
    Convolutional,
    Hybrid,
}

impl TimeInterleaving {
    #[must_use]
    pub const fn from_signalled(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Off),
            1 => Some(Self::Convolutional),
            2 => Some(Self::Hybrid),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signalled_values_follow_a322_tables() {
        assert_eq!(CodeRate::from_signalled(7), Some(CodeRate::R9_15));
        assert_eq!(CodeRate::R9_15.information(FecFrame::Long), 38_880);
        assert_eq!(Modulation::from_signalled(5), Some(Modulation::Qam4096));
        assert_eq!(
            GuardInterval::from_signalled(5).map(GuardInterval::samples),
            Some(1_024)
        );
        assert_eq!(PilotPattern::from_signalled(1), Some(PilotPattern::Sp3_4));
        assert_eq!(
            (PilotPattern::Sp32_2.dx(), PilotPattern::Sp32_2.dy()),
            (32, 2)
        );
        assert_eq!(
            FecType::from_signalled(3),
            Some(FecType {
                outer: OuterCode::Crc,
                frame: FecFrame::Long
            })
        );
        assert_eq!(FecType::from_signalled(6), None);
    }
}
