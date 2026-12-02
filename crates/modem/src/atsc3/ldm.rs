//! A/322 6.4 layered division multiplexing: the enhanced layer rides the core layer at an
//! injection level below it, and the sum is normalized to unit power,
//! `x = beta * (core + alpha * enhanced)`.
//!
//! A receiver demaps the core from `x / beta` with the enhanced layer as extra noise, then
//! subtracts the re-mapped core and demaps `(x / beta - core) / alpha` as the enhanced layer.

use std::{error::Error, fmt};

use num_complex::Complex;

/// `L1D_plp_ldm_injection_level` values in use; 31 is reserved.
const LEVELS: u8 = 31;

/// Signalled values below this step by 0.5 dB, the rest by 1 dB (A/322 table 9.22).
const FINE_LEVELS: u8 = 10;

/// The enhanced layer's injection level below the core layer, by its signalled value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct InjectionLevel(u8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LdmError {
    Length { expected: usize, got: usize },
}

impl fmt::Display for LdmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Length { expected, got } => write!(f, "expected {expected} cells, got {got}"),
        }
    }
}

impl Error for LdmError {}

impl InjectionLevel {
    #[must_use]
    pub const fn from_signalled(value: u8) -> Option<Self> {
        if value < LEVELS {
            Some(Self(value))
        } else {
            None
        }
    }

    #[must_use]
    pub const fn signalled(self) -> u8 {
        self.0
    }

    /// Every defined level, from 0 dB to 25 dB.
    pub fn all() -> impl Iterator<Item = Self> {
        (0..LEVELS).map(Self)
    }

    /// Decibels below the core layer.
    #[must_use]
    pub fn db(self) -> f32 {
        self.db_f64() as f32
    }

    fn db_f64(self) -> f64 {
        if self.0 < FINE_LEVELS {
            f64::from(self.0) / 2.0
        } else {
            f64::from(self.0) - f64::from(FINE_LEVELS / 2)
        }
    }

    fn alpha(self) -> f64 {
        10f64.powf(-self.db_f64() / 20.0)
    }

    fn beta(self) -> f64 {
        (1.0 + self.alpha() * self.alpha()).sqrt().recip()
    }

    /// The injection level controller's `alpha` (A/322 table 6.16).
    #[must_use]
    pub fn scaling(self) -> f32 {
        self.alpha() as f32
    }

    /// The power normalizer's `beta` (A/322 table 6.16).
    #[must_use]
    pub fn normalizing(self) -> f32 {
        self.beta() as f32
    }

    /// The core layer's share of the transmitted power (A/322 table 6.15).
    #[must_use]
    pub fn core_share(self) -> f32 {
        (self.beta() * self.beta()) as f32
    }

    /// The enhanced layer's share of the transmitted power (A/322 table 6.15).
    #[must_use]
    pub fn enhanced_share(self) -> f32 {
        let scaled = self.alpha() * self.beta();
        (scaled * scaled) as f32
    }

    /// The precision of [`Self::to_core`] cells for the core demapper, the unit-power
    /// enhanced layer counted as noise, from the precision `1 / sigma^2` of the received cells.
    #[must_use]
    pub fn core_precision(self, precision: f32) -> f32 {
        let (alpha, beta) = (self.alpha(), self.beta());
        let noise = f64::from(precision).recip() / (beta * beta);
        (noise + alpha * alpha).recip() as f32
    }

    /// The precision of [`Self::cancel_core`] cells for the enhanced demapper.
    #[must_use]
    pub fn enhanced_precision(self, precision: f32) -> f32 {
        let scaled = self.alpha() * self.beta();
        (f64::from(precision) * scaled * scaled) as f32
    }

    /// The transmitter's combiner: `out = beta * (core + alpha * enhanced)`.
    pub fn combine(
        self,
        core: &[Complex<f32>],
        enhanced: &[Complex<f32>],
        out: &mut [Complex<f32>],
    ) -> Result<(), LdmError> {
        check(enhanced.len(), core.len())?;
        check(out.len(), core.len())?;
        let (alpha, beta) = (self.scaling(), self.normalizing());
        for ((slot, &c), &e) in out.iter_mut().zip(core).zip(enhanced) {
            *slot = (c + e * alpha) * beta;
        }
        Ok(())
    }

    /// Scales received cells in place to the core layer's unit power.
    pub fn to_core(self, cells: &mut [Complex<f32>]) {
        let gain = self.normalizing().recip();
        for cell in cells {
            *cell *= gain;
        }
    }

    /// Removes the re-mapped core layer from received cells in place, leaving the enhanced
    /// layer at unit power.
    pub fn cancel_core(
        self,
        cells: &mut [Complex<f32>],
        core: &[Complex<f32>],
    ) -> Result<(), LdmError> {
        check(core.len(), cells.len())?;
        let (alpha, beta) = (self.alpha(), self.beta());
        let (to_core, to_enhanced) = (beta.recip() as f32, alpha.recip() as f32);
        for (cell, &c) in cells.iter_mut().zip(core) {
            *cell = (*cell * to_core - c) * to_enhanced;
        }
        Ok(())
    }
}

fn check(got: usize, expected: usize) -> Result<(), LdmError> {
    if got == expected {
        Ok(())
    } else {
        Err(LdmError::Length { expected, got })
    }
}

#[cfg(test)]
mod tests {
    use sdrmm_test_support::assert_no_alloc;

    use super::*;

    /// gr-atsc3's combiner output for every level in signalled order, 16 cells each.
    const ORACLE: &[u8] = include_bytes!("../../../../fixtures/atsc3/bicm/ldm.f32");

    /// A/322 table 6.16: injection level in dB, `alpha`, `beta`.
    #[expect(
        clippy::approx_constant,
        reason = "beta at 0 dB is the table's 1/sqrt(2)"
    )]
    const TABLE_6_16: [(f32, f64, f64); 31] = [
        (0.0, 1.000_000_0, 0.707_106_8),
        (0.5, 0.944_060_9, 0.727_152_4),
        (1.0, 0.891_250_9, 0.746_533_1),
        (1.5, 0.841_395_1, 0.765_178_9),
        (2.0, 0.794_328_2, 0.783_030_5),
        (2.5, 0.749_894_2, 0.800_040_6),
        (3.0, 0.707_945_8, 0.816_173_6),
        (3.5, 0.668_343_9, 0.831_406_1),
        (4.0, 0.630_957_3, 0.845_726_2),
        (4.5, 0.595_662_1, 0.859_132_7),
        (5.0, 0.562_341_3, 0.871_634_6),
        (6.0, 0.501_187_2, 0.894_002_2),
        (7.0, 0.446_683_6, 0.913_051_2),
        (8.0, 0.398_107_2, 0.929_081_9),
        (9.0, 0.354_813_4, 0.942_435_3),
        (10.0, 0.316_227_8, 0.953_462_6),
        (11.0, 0.281_838_3, 0.962_503_2),
        (12.0, 0.251_188_6, 0.969_870_6),
        (13.0, 0.223_872_1, 0.975_844_9),
        (14.0, 0.199_526_2, 0.980_669_9),
        (15.0, 0.177_827_9, 0.984_554_0),
        (16.0, 0.158_489_3, 0.987_672_3),
        (17.0, 0.141_253_8, 0.990_170_5),
        (18.0, 0.125_892_5, 0.992_168_5),
        (19.0, 0.112_201_8, 0.993_764_2),
        (20.0, 0.100_000_0, 0.995_037_2),
        (21.0, 0.089_125_1, 0.996_051_9),
        (22.0, 0.079_432_8, 0.996_860_1),
        (23.0, 0.070_794_6, 0.997_503_4),
        (24.0, 0.063_095_7, 0.998_015_4),
        (25.0, 0.056_234_1, 0.998_422_6),
    ];

    /// A/322 table 6.15: the core layer's share of the power in percent.
    const TABLE_6_15: [f32; 31] = [
        50.0, 52.9, 55.7, 58.5, 61.3, 64.0, 66.6, 69.1, 71.5, 73.8, 76.0, 79.9, 83.4, 86.3, 88.8,
        90.9, 92.6, 94.1, 95.2, 96.2, 96.9, 97.5, 98.0, 98.4, 98.8, 99.0, 99.2, 99.4, 99.5, 99.6,
        99.7,
    ];

    fn inputs() -> (Vec<Complex<f32>>, Vec<Complex<f32>>) {
        (0..16)
            .map(|i| {
                let t = f64::from(i);
                (
                    Complex::new((0.7 * t).cos() as f32, (1.3 * t).sin() as f32),
                    Complex::new((0.3 * t + 1.0).cos() as f32, (0.9 * t).sin() as f32),
                )
            })
            .unzip()
    }

    #[test]
    fn levels_follow_tables_6_15_6_16_and_9_22() {
        let levels: Vec<InjectionLevel> = InjectionLevel::all().collect();
        assert_eq!(levels.len(), 31);
        for ((level, &(db, alpha, beta)), &share) in levels.iter().zip(&TABLE_6_16).zip(&TABLE_6_15)
        {
            assert_eq!(level.db(), db);
            assert!((level.alpha() - alpha).abs() < 6e-8, "{db} dB alpha");
            assert!((level.beta() - beta).abs() < 6e-8, "{db} dB beta");
            assert!(
                (level.core_share() * 100.0 - share).abs() <= 0.05 + 1e-4,
                "{db} dB share"
            );
            assert!((level.core_share() + level.enhanced_share() - 1.0).abs() < 1e-6);
        }
        assert_eq!(
            InjectionLevel::from_signalled(16).map(InjectionLevel::db),
            Some(11.0)
        );
        assert_eq!(InjectionLevel::from_signalled(31), None);
    }

    #[test]
    fn combiner_matches_gr_atsc3() {
        let (core, enhanced) = inputs();
        let oracle: Vec<f32> = ORACLE
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(f32::from_le_bytes)
            .collect();
        let (blocks, _) = oracle.as_chunks::<32>();
        let mut out = vec![Complex::default(); 16];
        for (level, expected) in InjectionLevel::all().zip(blocks) {
            level.combine(&core, &enhanced, &mut out).unwrap();
            for (cell, pair) in out.iter().zip(expected.as_chunks::<2>().0) {
                assert!((cell.re - pair[0]).abs() < 1e-6 && (cell.im - pair[1]).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn cancelling_the_core_leaves_the_enhanced_layer() {
        let (core, enhanced) = inputs();
        let level = InjectionLevel::from_signalled(8).unwrap();
        let mut cells = vec![Complex::default(); 16];
        level.combine(&core, &enhanced, &mut cells).unwrap();
        let mut scaled = cells.clone();
        level.to_core(&mut scaled);
        assert_no_alloc("cancel_core", || {
            level.cancel_core(&mut cells, &core).unwrap();
        });
        for (e, c) in enhanced.iter().zip(&cells) {
            assert!((e - c).norm() < 1e-5);
        }
        for ((s, c), e) in scaled.iter().zip(&core).zip(&enhanced) {
            assert!((s - (c + e * level.scaling())).norm() < 1e-6);
        }
        assert_eq!(
            level.cancel_core(&mut cells, &core[..3]),
            Err(LdmError::Length {
                expected: 16,
                got: 3
            })
        );
    }

    #[test]
    fn precisions_follow_the_layer_powers() {
        let level = InjectionLevel::from_signalled(10).unwrap();
        let p = 100.0;
        let enhanced = level.enhanced_precision(p);
        assert!((enhanced - p * level.enhanced_share()).abs() < 1e-3);
        let core = level.core_precision(p);
        let expected = 1.0 / (1.0 / (p * level.core_share()) + level.scaling().powi(2));
        assert!((core - expected).abs() < 1e-3);
        assert!((level.core_precision(f32::INFINITY) - level.scaling().powi(-2)).abs() < 1e-3);
    }
}
