//! The ATSC 3.0 bootstrap (A/321, constrained by A/322 9.1): Zadoff-Chu symbols scrambled by
//! a PN sequence, whose cyclic shifts carry the signalling bits.
//!
//! The reference rate is 6.144 MS/s, which is `bsr_coefficient` 0: every rate
//! `(N + 16) x 0.384 MHz` keeps the 3 kHz subcarrier spacing with an `(N + 16) x 128`-point
//! transform, so the bootstrap can be synthesized and read at the post-bootstrap rate directly.

mod detect;
mod fields;
mod gray;
mod sequence;
mod structure;
mod synth;
#[cfg(test)]
mod tests;

use std::fmt;

pub use detect::{Decoded, ShiftDetector, ShiftEstimate};
pub use fields::{Signalling, SystemBandwidth, min_time_to_next_ms};
pub use gray::{advance, relative_shift, shift_bits};
pub use sequence::{Spectrum, Version};
pub use structure::PreambleStructure;
pub use synth::Synthesizer;

/// `N_FFT` at the reference rate.
pub const FFT: usize = 2_048;
/// `N_ZC`, the Zadoff-Chu length.
pub const ZC_LENGTH: usize = 1_499;
/// `N_H = (N_ZC - 1) / 2`, the active subcarriers on each side of DC.
pub const HALF: usize = (ZC_LENGTH - 1) / 2;
/// Samples of one symbol at the reference rate: 500 us.
pub const SYMBOL: usize = 3_072;
/// `N_S` for minor version 0.
pub const SYMBOLS: usize = 4;
/// `N_b`, the signalling bits of each of bootstrap symbols 1 to 3.
pub const SIGNAL_BITS: u8 = 8;
/// The largest `bsr_coefficient` that is not reserved.
pub const MAX_COEFFICIENT: u8 = 80;

/// Samples of one bootstrap symbol at `bsr_coefficient` N: `192 (N + 16)`.
#[must_use]
pub const fn symbol_len(bsr_coefficient: u8) -> usize {
    192 * (bsr_coefficient as usize + 16)
}

/// Transform points at `bsr_coefficient` N: `128 (N + 16)`, 3 kHz apart.
#[must_use]
pub const fn points(bsr_coefficient: u8) -> usize {
    128 * (bsr_coefficient as usize + 16)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootstrapError {
    Version(Version),
    Coefficient(u8),
    Field { field: &'static str, value: u16 },
    Symbols(usize),
    Order { expected: usize, got: usize },
    Length { expected: usize, got: usize },
}

impl fmt::Display for BootstrapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Version(v) => write!(
                f,
                "bootstrap version {}.{} is not defined",
                v.major, v.minor
            ),
            Self::Coefficient(n) => write!(f, "bsr_coefficient {n} is reserved"),
            Self::Field { field, value } => write!(f, "{field} {value} is reserved"),
            Self::Symbols(n) => write!(f, "{n} bootstrap symbols are too few"),
            Self::Order { expected, got } => {
                write!(f, "bootstrap symbol {got} arrived where {expected} was due")
            }
            Self::Length { expected, got } => write!(f, "expected {expected} samples, got {got}"),
        }
    }
}

impl std::error::Error for BootstrapError {}
