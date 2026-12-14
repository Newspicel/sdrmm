//! A burst link over two transmit antennas: OFDM with a training that tells the two streams
//! apart, carrying either two streams at once or one stream twice over.

mod demodulator;
mod frame;
mod modulator;

pub use demodulator::{Demodulator, Received, Tally};
pub use modulator::Modulator;

/// The rate both ends run at.
pub const RATE_HZ: f64 = 125_000.0;
/// The width the burst keeps inside.
pub const WIDTH_HZ: f64 = RATE_HZ * 53.0 / 64.0;
/// The streams a burst leaves on, one for each transmit antenna.
pub const STREAMS: usize = 2;
pub const MAX_PAYLOAD: usize = 1024;
/// The most receive antennas a demodulator takes.
pub const MAX_ANTENNAS: usize = super::MAX_DIM;

/// What the two antennas are used for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mapping {
    /// Two streams at once: twice the rate, and it needs two receive antennas that tell them
    /// apart.
    #[default]
    Multiplex,
    /// One stream sent twice over, Alamouti coded: it survives a path fading out.
    Diversity,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Order {
    #[default]
    Qpsk,
    Qam16,
}

impl Order {
    #[must_use]
    pub const fn bits(self) -> usize {
        match self {
            Self::Qpsk => 2,
            Self::Qam16 => 4,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mode {
    pub mapping: Mapping,
    pub order: Order,
}

impl Mode {
    /// The payload rate while a burst is on the air, in bit/s.
    #[must_use]
    pub fn bit_rate(self) -> f64 {
        let per_symbol = frame::BLOCK * self.order.bits() / 2;
        let symbols = match self.mapping {
            Mapping::Multiplex => 1,
            Mapping::Diversity => 2,
        };
        per_symbol as f64 * RATE_HZ / (symbols * frame::SYMBOL) as f64
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkError {
    Length(usize),
    Antennas(usize),
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Length(len) => write!(f, "a burst carries 1 to {MAX_PAYLOAD} bytes, not {len}"),
            Self::Antennas(count) => {
                write!(
                    f,
                    "a receiver takes 1 to {MAX_ANTENNAS} antennas, not {count}"
                )
            }
        }
    }
}

impl std::error::Error for LinkError {}

#[cfg(test)]
mod tests;
