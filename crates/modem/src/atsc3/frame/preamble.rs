use crate::atsc3::{
    FftSize::{self, K8, K16, K32},
    GuardInterval::{
        self, G192, G384, G512, G768, G1024, G1536, G2048, G2432, G3072, G3648, G4096, G4864,
    },
};

/// A Preamble waveform: FFT size, guard interval and pilot spacing `D_X` (Table 8.6). The
/// order of [`PreambleConfig::ALL`] is the order of `preamble_structure` in Table H.1.1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PreambleConfig {
    pub fft: FftSize,
    pub guard: GuardInterval,
    pub dx: u8,
}

const fn row(fft: FftSize, guard: GuardInterval, dx: u8, tenths_db: u8) -> (PreambleConfig, u8) {
    (PreambleConfig { fft, guard, dx }, tenths_db)
}

/// Table 8.6 with the pilot power in tenths of a dB.
const ROWS: [(PreambleConfig, u8); 32] = [
    row(K8, G192, 16, 53),
    row(K8, G384, 8, 36),
    row(K8, G512, 6, 29),
    row(K8, G768, 4, 18),
    row(K8, G1024, 3, 9),
    row(K8, G1536, 4, 18),
    row(K8, G2048, 3, 9),
    row(K16, G192, 32, 68),
    row(K16, G384, 16, 53),
    row(K16, G512, 12, 46),
    row(K16, G768, 8, 36),
    row(K16, G1024, 6, 29),
    row(K16, G1536, 4, 21),
    row(K16, G2048, 3, 13),
    row(K16, G2432, 3, 13),
    row(K16, G3072, 4, 21),
    row(K16, G3648, 4, 21),
    row(K16, G4096, 3, 13),
    row(K32, G192, 32, 68),
    row(K32, G384, 32, 68),
    row(K32, G512, 24, 62),
    row(K32, G768, 16, 53),
    row(K32, G1024, 12, 46),
    row(K32, G1536, 8, 40),
    row(K32, G2048, 6, 32),
    row(K32, G2432, 6, 32),
    row(K32, G3072, 8, 40),
    row(K32, G3072, 3, 13),
    row(K32, G3648, 8, 40),
    row(K32, G3648, 3, 13),
    row(K32, G4096, 3, 13),
    row(K32, G4864, 3, 13),
];

impl PreambleConfig {
    pub const ALL: [Self; 32] = {
        let mut all = [ROWS[0].0; 32];
        let mut i = 0;
        while i < ROWS.len() {
            all[i] = ROWS[i].0;
            i += 1;
        }
        all
    };

    /// The row of Table 8.6, which is also `preamble_structure / 5`.
    #[must_use]
    pub fn index(self) -> Option<usize> {
        Self::ALL.iter().position(|&config| config == self)
    }

    /// The exact Preamble pilot power in dB (Table 8.6).
    #[must_use]
    pub fn power_db(self) -> Option<f64> {
        self.index().map(|i| f64::from(ROWS[i].1) / 10.0)
    }

    /// `A_Preamble`, the Preamble pilot amplitude.
    #[must_use]
    pub fn amplitude(self) -> Option<f32> {
        self.power_db().map(|db| 10f64.powf(db / 20.0) as f32)
    }
}
