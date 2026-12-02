//! ATSC 3.0 OFDM framing (A/322 7.2 and 8.1 to 8.5): carriers, pilots, reserved tones and
//! data cells of every symbol, built once per configuration so a receiver allocates nothing
//! per symbol.
//!
//! Carrier indices are relative (`0..NoC`). Symbol `l` restarts at 0 in every subframe and
//! counts the Preamble on its own, as the scattered pilots and reserved tones do.

mod numerology;
mod pilots;
mod preamble;
mod reference;
mod subframe;
mod symbol;
mod tables;
#[cfg(test)]
mod tests;

use std::fmt;

pub use numerology::{
    Carriers, MAX_REDUCTION, carrier_unit, guard_allowed, max_carriers, pattern_allowed,
    pattern_usable, sample_rate_hz, symbol_samples,
};
pub use pilots::{continual_amplitude, scattered_amplitude, scattered_power};
pub use preamble::PreambleConfig;
pub use reference::ReferenceSequence;
pub use subframe::{LayoutBuilder, PreambleLayout, PreambleSpec, SubframeLayout, SubframeSpec};
pub use symbol::{Pilot, SymbolKind, SymbolLayout};

use super::{FftSize, PilotPattern};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutError {
    Reduction(u8),
    Boost(u8),
    Pattern { fft: FftSize, pattern: PilotPattern },
    Preamble(PreambleConfig),
    Symbols(usize),
    NullCells { signalled: usize, cells: usize },
    ReservedTone { carrier: usize },
    Length { expected: usize, got: usize },
}

impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Reduction(c) => write!(f, "carrier reduction {c} is above {MAX_REDUCTION}"),
            Self::Boost(b) => write!(f, "scattered pilot boost {b} is reserved"),
            Self::Pattern { fft, pattern } => {
                write!(f, "{pattern:?} is not allowed with {fft:?}")
            }
            Self::Preamble(config) => write!(f, "{config:?} is no Preamble of Table 8.6"),
            Self::Symbols(n) => write!(f, "{n} symbols cannot hold the signalled boundaries"),
            Self::NullCells { signalled, cells } => {
                write!(
                    f,
                    "{signalled} null cells exceed the {cells} boundary cells"
                )
            }
            Self::ReservedTone { carrier } => {
                write!(
                    f,
                    "reserved tone {carrier} falls on a pilot or outside the carriers"
                )
            }
            Self::Length { expected, got } => write!(f, "expected {expected} values, got {got}"),
        }
    }
}

impl std::error::Error for LayoutError {}
