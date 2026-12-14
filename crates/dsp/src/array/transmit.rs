//! The sending side of an array: one signal driven onto every element so it adds up towards an
//! aim, and the calibration that finds what each element's chain does to it.

mod band_power;
mod beam;
mod rev;

pub use band_power::BandPower;
pub use beam::{MAX_TRANSMIT_NULLS, element_drive, layer_weights, transmit_weights};
pub use rev::{RevError, RevStep, rev_chains, rev_drive, rev_far_field, rev_step, rev_steps};
