use super::{BootstrapError, MAX_COEFFICIENT, PreambleStructure};
use crate::atsc3::frame::sample_rate_hz;

/// `system_bandwidth` of bootstrap symbol 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SystemBandwidth {
    Mhz6,
    Mhz7,
    Mhz8,
    /// Greater than 8 MHz, which this version does not use.
    Wider,
}

impl SystemBandwidth {
    pub(super) const ALL: [Self; 4] = [Self::Mhz6, Self::Mhz7, Self::Mhz8, Self::Wider];
}

/// The fields of bootstrap symbols 1 to 3 for major version 0 (A/321 Tables 6.2, 6.4, 6.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Signalling {
    /// `ea_wake_up_1` in bit 1 and `ea_wake_up_2` in bit 0.
    pub ea_wake_up: u8,
    /// `min_time_to_next`, 0 to 30; see [`min_time_to_next_ms`].
    pub min_time_to_next: u8,
    pub system_bandwidth: SystemBandwidth,
    /// `bsr_coefficient` N: the post-bootstrap rate is `(N + 16) x 0.384 MHz`.
    pub bsr_coefficient: u8,
    pub preamble_structure: u8,
}

/// The minimum time to the next frame of the same version, in ms (A/321 Table 6.3).
#[must_use]
pub const fn min_time_to_next_ms(value: u8) -> Option<u32> {
    let x = value as u32;
    match value {
        0..8 => Some(50 * x + 50),
        8..16 => Some(100 * (x - 8) + 500),
        16..24 => Some(200 * (x - 16) + 1_300),
        24..31 => Some(400 * (x - 24) + 2_900),
        _ => None,
    }
}

impl Signalling {
    /// The eight signalling bits of symbols 1 to 3, `b0` in bit 7.
    pub fn words(&self) -> Result<[u16; 3], BootstrapError> {
        self.validate()?;
        let ea = u16::from(self.ea_wake_up);
        Ok([
            (ea >> 1) << 7 | u16::from(self.min_time_to_next) << 2 | self.system_bandwidth as u16,
            (ea & 1) << 7 | u16::from(self.bsr_coefficient),
            u16::from(self.preamble_structure),
        ])
    }

    /// Reads symbols 1 to 3. Reserved values are errors: such a bootstrap is to be discarded.
    pub fn from_words(words: [u16; 3]) -> Result<Self, BootstrapError> {
        let fields = Self {
            ea_wake_up: ((words[0] >> 7 & 1) << 1 | words[1] >> 7 & 1) as u8,
            min_time_to_next: (words[0] >> 2 & 0x1F) as u8,
            system_bandwidth: SystemBandwidth::ALL[usize::from(words[0] & 3)],
            bsr_coefficient: (words[1] & 0x7F) as u8,
            preamble_structure: (words[2] & 0xFF) as u8,
        };
        fields.validate()?;
        Ok(fields)
    }

    pub fn validate(&self) -> Result<(), BootstrapError> {
        let reject = |field, value: u8| {
            Err(BootstrapError::Field {
                field,
                value: u16::from(value),
            })
        };
        if self.ea_wake_up > 3 {
            return reject("ea_wake_up", self.ea_wake_up);
        }
        if min_time_to_next_ms(self.min_time_to_next).is_none() {
            return reject("min_time_to_next", self.min_time_to_next);
        }
        if self.bsr_coefficient > MAX_COEFFICIENT {
            return reject("bsr_coefficient", self.bsr_coefficient);
        }
        if self.preamble().is_none() {
            return reject("preamble_structure", self.preamble_structure);
        }
        Ok(())
    }

    #[must_use]
    pub fn min_time_to_next_ms(&self) -> Option<u32> {
        min_time_to_next_ms(self.min_time_to_next)
    }

    #[must_use]
    pub const fn sample_rate_hz(&self) -> u32 {
        sample_rate_hz(self.bsr_coefficient)
    }

    #[must_use]
    pub fn preamble(&self) -> Option<PreambleStructure> {
        PreambleStructure::from_signalled(self.preamble_structure)
    }
}
