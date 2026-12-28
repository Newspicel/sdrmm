//! The burst DJI drones send their `DroneID` in: eight LTE-like OFDM symbols, or nine on older
//! drones, whose extra first symbol carries nothing.

mod acquire;
mod coding;
mod receiver;
pub mod transmit;

use num_complex::Complex;

pub use self::{coding::PAYLOAD_BYTES, receiver::Receiver};
use crate::wifi::Points;

pub const RATE_HZ: f64 = 15_360_000.0;
pub const OCCUPIED_HZ: f64 = CARRIER_HZ * (CARRIERS + 1) as f64;
/// Centres `DroneID` has been heard on.
pub const CENTRES_HZ: [f64; 9] = [
    2_399.5e6, 2_414.5e6, 2_429.5e6, 2_444.5e6, 2_459.5e6, 5_756.5e6, 5_776.5e6, 5_796.5e6,
    5_816.5e6,
];

const CARRIER_HZ: f64 = RATE_HZ / FFT as f64;
const FFT: usize = 1_024;
const CARRIERS: usize = 600;
const HALF: usize = CARRIERS / 2;
const PREFIX: usize = 72;
const LONG_PREFIX: usize = 80;
const SYMBOL: usize = PREFIX + FFT;
/// Samples from the first data symbol's short prefix to that of each symbol.
const SYMBOL_STARTS: [usize; 8] = [0, 1_096, 2_192, 3_288, 4_384, 5_480, 6_576, 7_680];
const FIRST_REFERENCE: usize = 2;
const SECOND_REFERENCE: usize = 4;
const DATA_SYMBOLS: [usize; 6] = [0, 1, 3, 5, 6, 7];
const BURST: usize = SYMBOL_STARTS[7] + PREFIX + FFT;
const FIRST_ROOT: usize = 600;
const SECOND_ROOT: usize = 147;
const ROOT_LENGTH: usize = CARRIERS + 1;

#[derive(Clone, Copy, Debug)]
pub struct Frame<'a> {
    pub payload: &'a [u8; PAYLOAD_BYTES],
    pub level_dbfs: f32,
    /// How far the burst sat from the centre.
    pub offset_hz: f64,
    pub sample: u64,
}

pub trait Sink {
    fn frame(&mut self, frame: Frame<'_>);

    /// The decision points of the frame just handed to [`Sink::frame`].
    fn points(&mut self, _points: Points<'_>) {}
}

/// The carrier number of the `index`th occupied carrier; the centre one is empty.
const fn carrier(index: usize) -> i32 {
    let below = index as i32 - HALF as i32;
    if below < 0 { below } else { below + 1 }
}

const fn bin(carrier: i32) -> usize {
    carrier.rem_euclid(FFT as i32) as usize
}

/// The Zadoff-Chu reference of `root` on the occupied carriers.
fn reference(root: usize) -> Vec<Complex<f32>> {
    (0..ROOT_LENGTH)
        .filter(|&n| n != HALF)
        .map(|n| {
            let turns = root * (n * (n + 1) / 2) % ROOT_LENGTH;
            let phase = -std::f64::consts::TAU * turns as f64 / ROOT_LENGTH as f64;
            sdrmm_dsp::math::complex::narrow(Complex::from_polar(1.0, phase))
        })
        .collect()
}

#[cfg(test)]
mod tests;
