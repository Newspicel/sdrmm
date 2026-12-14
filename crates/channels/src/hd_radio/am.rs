//! HD Radio AM (NRSC-5 1012s): the hybrid MA1 and all-digital MA3 OFDM, its PIDS station
//! information and P1 audio transport. The physical layer follows nrsc5 (GPL-3,
//! github.com/theori-io/nrsc5) and gr-nrsc5's AM encoder (GPL-3, github.com/argilo/gr-nrsc5).

mod acquire;
mod cells;
mod decode;
pub mod layout;
mod receiver;
mod sync;

pub use receiver::Receiver;

#[cfg(test)]
pub(crate) mod synth;
#[cfg(test)]
mod tests;
