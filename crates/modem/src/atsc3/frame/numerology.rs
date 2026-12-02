use crate::atsc3::{
    FftSize, GuardInterval, PilotPattern,
    PilotPattern::{
        Sp3_2, Sp3_4, Sp4_2, Sp4_4, Sp6_2, Sp6_4, Sp8_2, Sp8_4, Sp12_2, Sp12_4, Sp16_2, Sp16_4,
        Sp24_2, Sp24_4, Sp32_2, Sp32_4,
    },
};

/// The largest `C_red_coeff` (A/322 7.2.3).
pub const MAX_REDUCTION: u8 = 4;

/// `NoC_max`, the carriers of an unreduced symbol (Table 7.1).
#[must_use]
pub const fn max_carriers(fft: FftSize) -> usize {
    match fft {
        FftSize::K8 => 6_913,
        FftSize::K16 => 13_825,
        FftSize::K32 => 27_649,
    }
}

/// `C_unit`, the carriers one step of `C_red_coeff` removes (A/322 7.2.3).
#[must_use]
pub const fn carrier_unit(fft: FftSize) -> usize {
    match fft {
        FftSize::K8 => 96,
        FftSize::K16 => 192,
        FftSize::K32 => 384,
    }
}

/// The post-bootstrap sample rate `(N + 16) x 0.384 MHz` for `bsr_coefficient` N (A/321 6.1.1).
#[must_use]
pub const fn sample_rate_hz(bsr_coefficient: u8) -> u32 {
    (bsr_coefficient as u32 + 16) * 384_000
}

/// Samples in one OFDM symbol with its guard interval, in post-bootstrap samples.
#[must_use]
pub const fn symbol_samples(fft: FftSize, guard: GuardInterval) -> usize {
    fft.points() + guard.samples()
}

/// Whether Table 8.9 allows the guard interval for the FFT size.
#[must_use]
pub const fn guard_allowed(fft: FftSize, guard: GuardInterval) -> bool {
    match fft {
        FftSize::K8 => guard.samples() <= 2_048,
        FftSize::K16 => guard.samples() <= 4_096,
        FftSize::K32 => true,
    }
}

/// Whether Table 8.3 allows the SISO pilot pattern for the FFT size and guard interval.
#[must_use]
pub const fn pattern_allowed(fft: FftSize, guard: GuardInterval, pattern: PilotPattern) -> bool {
    let column = match fft {
        FftSize::K8 => 0,
        FftSize::K16 => 1,
        FftSize::K32 => 2,
    };
    ALLOWED[guard as usize][column] & (1 << pattern as u16) != 0
}

/// Whether Table 8.3 allows the pattern for the FFT size with any guard interval.
#[must_use]
pub const fn pattern_usable(fft: FftSize, pattern: PilotPattern) -> bool {
    let mut guard = 0;
    while guard < GUARDS.len() {
        if pattern_allowed(fft, GUARDS[guard], pattern) {
            return true;
        }
        guard += 1;
    }
    false
}

const GUARDS: [GuardInterval; 12] = [
    GuardInterval::G192,
    GuardInterval::G384,
    GuardInterval::G512,
    GuardInterval::G768,
    GuardInterval::G1024,
    GuardInterval::G1536,
    GuardInterval::G2048,
    GuardInterval::G2432,
    GuardInterval::G3072,
    GuardInterval::G3648,
    GuardInterval::G4096,
    GuardInterval::G4864,
];

const fn mask(patterns: &[PilotPattern]) -> u16 {
    let mut bits = 0;
    let mut i = 0;
    while i < patterns.len() {
        bits |= 1 << patterns[i] as u16;
        i += 1;
    }
    bits
}

/// Table 8.3 by guard interval, then 8K, 16K and 32K, as bit masks over the pattern index.
const ALLOWED: [[u16; 3]; 12] = [
    [
        mask(&[Sp32_2, Sp32_4, Sp16_2, Sp16_4]),
        mask(&[Sp32_2, Sp32_4]),
        mask(&[Sp32_2]),
    ],
    [
        mask(&[Sp16_2, Sp16_4, Sp8_2, Sp8_4]),
        mask(&[Sp32_2, Sp32_4, Sp16_2, Sp16_4]),
        mask(&[Sp32_2]),
    ],
    [
        mask(&[Sp12_2, Sp12_4, Sp6_2, Sp6_4]),
        mask(&[Sp24_2, Sp24_4, Sp12_2, Sp12_4]),
        mask(&[Sp24_2]),
    ],
    [
        mask(&[Sp8_2, Sp8_4, Sp4_2, Sp4_4]),
        mask(&[Sp16_2, Sp16_4, Sp8_2, Sp8_4]),
        mask(&[Sp32_2, Sp16_2]),
    ],
    [
        mask(&[Sp6_2, Sp6_4, Sp3_2, Sp3_4]),
        mask(&[Sp12_2, Sp12_4, Sp6_2, Sp6_4]),
        mask(&[Sp24_2, Sp12_2]),
    ],
    [
        mask(&[Sp4_2, Sp4_4]),
        mask(&[Sp8_2, Sp8_4, Sp4_2, Sp4_4]),
        mask(&[Sp16_2, Sp8_2]),
    ],
    [
        mask(&[Sp3_2, Sp3_4]),
        mask(&[Sp6_2, Sp6_4, Sp3_2, Sp3_4]),
        mask(&[Sp12_2, Sp6_2]),
    ],
    [
        0,
        mask(&[Sp6_2, Sp6_4, Sp3_2, Sp3_4]),
        mask(&[Sp12_2, Sp6_2]),
    ],
    [0, mask(&[Sp4_2, Sp4_4]), mask(&[Sp8_2, Sp3_2])],
    [0, mask(&[Sp4_2, Sp4_4]), mask(&[Sp8_2, Sp3_2])],
    [0, mask(&[Sp3_2, Sp3_4]), mask(&[Sp6_2, Sp3_2])],
    [0, 0, mask(&[Sp6_2, Sp3_2])],
];

/// The carriers of one symbol: `NoC = NoC_max - C_red_coeff x C_unit`, centred on DC.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Carriers {
    fft: FftSize,
    reduction: u8,
}

impl Carriers {
    #[must_use]
    pub const fn new(fft: FftSize, reduction: u8) -> Option<Self> {
        if reduction > MAX_REDUCTION {
            None
        } else {
            Some(Self { fft, reduction })
        }
    }

    /// The fewest carriers, which the first Preamble symbol always uses (A/322 7.2.5.1).
    #[must_use]
    pub const fn minimum(fft: FftSize) -> Self {
        Self {
            fft,
            reduction: MAX_REDUCTION,
        }
    }

    #[must_use]
    pub const fn fft(self) -> FftSize {
        self.fft
    }

    /// `C_red_coeff`.
    #[must_use]
    pub const fn reduction(self) -> u8 {
        self.reduction
    }

    /// `NoC`.
    #[must_use]
    pub const fn count(self) -> usize {
        max_carriers(self.fft) - self.reduction as usize * carrier_unit(self.fft)
    }

    /// The absolute index of relative carrier 0.
    #[must_use]
    pub const fn first_absolute(self) -> usize {
        self.reduction as usize * carrier_unit(self.fft) / 2
    }

    /// The relative index of an absolute carrier, if this symbol carries it.
    #[must_use]
    pub const fn relative(self, absolute: usize) -> Option<usize> {
        let first = self.first_absolute();
        if absolute >= first && absolute - first < self.count() {
            Some(absolute - first)
        } else {
            None
        }
    }

    /// The FFT bin of relative carrier `k`, with DC in bin 0: `k' = k - (NoC - 1) / 2` (A/322 8.3).
    #[must_use]
    pub const fn bin(self, k: usize) -> usize {
        let points = self.fft.points();
        (k + points - (self.count() - 1) / 2) & (points - 1)
    }
}
