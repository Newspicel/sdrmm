use super::{numerology::Carriers, tables};
use crate::atsc3::{FftSize, PilotPattern};

/// The exact scattered pilot power, linear, for a pattern and `L1D_scattered_pilot_boost`
/// (Table 9.14). Values 5 to 7 are reserved.
#[must_use]
pub fn scattered_power(pattern: PilotPattern, boost: u8) -> Option<f64> {
    let tenths = tables::SCATTERED_BOOST[pattern as usize].get(usize::from(boost))?;
    Some(10f64.powf(f64::from(*tenths) / 100.0))
}

/// `A_SP`, the amplitude of scattered, edge, boundary and additional continual pilots.
#[must_use]
pub fn scattered_amplitude(pattern: PilotPattern, boost: u8) -> Option<f32> {
    scattered_power(pattern, boost).map(|power| power.sqrt() as f32)
}

/// `A_CP`, the amplitude of the common continual pilots (Table 8.5).
#[must_use]
pub fn continual_amplitude() -> f32 {
    10f64.powf(f64::from(tables::CONTINUAL_BOOST) / 2_000.0) as f32
}

/// Absolute carrier `i` of CP32, `i < 192`.
fn cp32(i: usize) -> usize {
    let lower = &tables::CP32_LOWER;
    if i < lower.len() {
        usize::from(lower[i])
    } else {
        usize::from(tables::CP32_MIRROR - lower[2 * lower.len() - 1 - i])
    }
}

/// The common continual pilots as relative carriers, ascending: CP32 for 32K, and
/// `CP16(k) = ceil(CP32(2k) / 2)`, `CP8(k) = ceil(CP32(4k) / 4)` (A/322 8.1.4.1).
pub(super) fn common_continual(carriers: Carriers) -> impl Iterator<Item = usize> {
    let step = match carriers.fft() {
        FftSize::K8 => 4,
        FftSize::K16 => 2,
        FftSize::K32 => 1,
    };
    (0..192 / step)
        .map(move |i| cp32(i * step).div_ceil(step))
        .filter_map(move |absolute| carriers.relative(absolute))
}

/// The scattered-pilot-bearing continual pilots as relative carriers (Tables D.1.4, D.1.5).
pub(super) fn extra_continual(
    carriers: Carriers,
    pattern: PilotPattern,
) -> impl Iterator<Item = usize> {
    let odd = carriers.reduction() % 2 == 1;
    let listed: &[(u16, bool)] = match carriers.fft() {
        FftSize::K8 => tables::EXTRA_8K[pattern as usize],
        FftSize::K16 => tables::EXTRA_16K[pattern as usize],
        FftSize::K32 => tables::EXTRA_32K[pattern as usize],
    };
    let reduced: &[u16] = if carriers.fft() == FftSize::K8 && pattern == PilotPattern::Sp32_4 {
        tables::EXTRA_8K_SP32_4[usize::from(carriers.reduction())]
    } else {
        &[]
    };
    let count = carriers.count();
    listed
        .iter()
        .filter(move |&&(_, always)| always || !odd)
        .map(|&(carrier, _)| usize::from(carrier))
        .chain(reduced.iter().map(|&carrier| usize::from(carrier)))
        .filter(move |&carrier| carrier < count)
}

/// The reserved tones, absolute carriers: Table G.1.3 when `dense`, else Table G.1.2.
pub(super) const fn reserved_tones(fft: FftSize, dense: bool) -> &'static [u16] {
    match (fft, dense) {
        (FftSize::K8, false) => &tables::TONES_8K,
        (FftSize::K16, false) => &tables::TONES_16K,
        (FftSize::K32, false) => &tables::TONES_32K,
        (FftSize::K8, true) => &tables::DENSE_TONES_8K,
        (FftSize::K16, true) => &tables::DENSE_TONES_16K,
        (FftSize::K32, true) => &tables::DENSE_TONES_32K,
    }
}

/// Whether a symbol with pilot spacing `dx` takes the dense set of Table G.1.3 (Table G.1.1).
pub(super) const fn dense_tones(dx: usize) -> bool {
    matches!(dx, 3 | 4 | 8)
}
