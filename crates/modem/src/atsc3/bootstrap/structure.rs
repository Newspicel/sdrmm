use crate::atsc3::frame::PreambleConfig;

/// `preamble_structure` of bootstrap symbol 3: the Preamble waveform and its L1-Basic FEC
/// mode (Table H.1.1). Values 160 to 255 are reserved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PreambleStructure {
    pub config: PreambleConfig,
    /// L1-Basic Mode 1 to 5.
    pub l1_basic_mode: u8,
}

impl PreambleStructure {
    #[must_use]
    pub fn from_signalled(value: u8) -> Option<Self> {
        let config = *PreambleConfig::ALL.get(usize::from(value) / 5)?;
        Some(Self {
            config,
            l1_basic_mode: value % 5 + 1,
        })
    }

    #[must_use]
    pub fn signalled(self) -> Option<u8> {
        if !(1..=5).contains(&self.l1_basic_mode) {
            return None;
        }
        let row = self.config.index()?;
        u8::try_from(row * 5 + usize::from(self.l1_basic_mode) - 1).ok()
    }
}
