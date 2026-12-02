//! An 8-VSB transmitter and channel for the receiver's tests: packets through the A/53
//! encoder, pilot added, shaped at the channel centre, then echoes, offsets and noise.

use num_complex::Complex;
use sdrmm_dsp::{filter::fir::rrc_pulse, math::rng::Rng};
use sdrmm_modem::atsc::{Encoder, PACKET, PILOT};

const ROLL_OFF: f64 = 0.1152;
/// Symbols the transmit pulse reaches either side.
const REACH: usize = 48;
const PHASES: usize = 1024;

/// What the channel does to the signal.
#[derive(Clone, Debug)]
pub struct Channel {
    pub carrier_hz: f64,
    /// Sample clock error: the receiver's samples are this many parts per million longer.
    pub ppm: f64,
    /// Each echo's delay in symbols and complex gain.
    pub echoes: Vec<(f64, Complex<f64>)>,
    /// Signal to noise in the channel bandwidth, `None` for none.
    pub snr_db: Option<f64>,
    pub gain: f64,
    pub phase: f64,
}

impl Default for Channel {
    fn default() -> Self {
        Self {
            carrier_hz: 0.0,
            ppm: 0.0,
            echoes: Vec::new(),
            snr_db: None,
            gain: 1.0,
            phase: 0.0,
        }
    }
}

pub fn packets(count: usize, seed: u64) -> Vec<[u8; PACKET]> {
    let mut rng = Rng::mixed(seed);
    (0..count)
        .map(|index| {
            let mut packet = [0u8; PACKET];
            for byte in &mut packet[1..] {
                *byte = rng.bits() as u8;
            }
            packet[0] = 0x47;
            packet[1] &= 0x1F;
            packet[3] = 0x10 | (index % 16) as u8;
            packet
        })
        .collect()
}

/// The symbols of `packets`, pilot added, each turned a quarter cycle back from the last as
/// the channel centre sees it.
fn symbols(packets: &[[u8; PACKET]]) -> Vec<Complex<f64>> {
    let mut encoder = Encoder::new();
    let mut levels = Vec::new();
    for packet in packets {
        encoder.push(packet, &mut levels);
    }
    let turns = [
        Complex::new(1.0, 0.0),
        Complex::new(0.0, -1.0),
        Complex::new(-1.0, 0.0),
        Complex::new(0.0, 1.0),
    ];
    levels
        .iter()
        .enumerate()
        .map(|(k, &level)| turns[k % 4] * f64::from(level + PILOT))
        .collect()
}

fn pulse_table() -> Vec<f64> {
    (0..=2 * REACH * PHASES)
        .map(|index| {
            let tau = index as f64 / PHASES as f64 - REACH as f64;
            let window = 0.5 + 0.5 * (std::f64::consts::PI * tau / REACH as f64).cos();
            rrc_pulse(tau / 2.0, ROLL_OFF) * window
        })
        .collect()
}

/// The shaped signal at time `t` symbols.
fn at(symbols: &[Complex<f64>], table: &[f64], t: f64) -> Complex<f64> {
    let first = (t.floor() as isize - REACH as isize + 1).max(0) as usize;
    let last = ((t.floor() as usize) + REACH).min(symbols.len().saturating_sub(1));
    let mut sum = Complex::new(0.0, 0.0);
    for (k, &symbol) in symbols.iter().enumerate().take(last + 1).skip(first) {
        let tau = t - k as f64 + REACH as f64;
        let index = (tau * PHASES as f64).round() as usize;
        if let Some(&tap) = table.get(index) {
            sum += symbol * tap;
        }
    }
    sum
}

/// The received samples of `packets` sent through `channel`, at one sample a symbol.
pub fn receive(packets: &[[u8; PACKET]], channel: &Channel) -> Vec<Complex<f32>> {
    let symbols = symbols(packets);
    let table = pulse_table();
    let step = 1.0 + channel.ppm * 1e-6;
    let count = ((symbols.len() as f64) / step) as usize;
    let turn = std::f64::consts::TAU * channel.carrier_hz / sdrmm_modem::atsc::SYMBOL_RATE;
    let mut out: Vec<Complex<f64>> = (0..count)
        .map(|n| {
            let t = n as f64 * step;
            let mut value = at(&symbols, &table, t);
            for &(delay, gain) in &channel.echoes {
                value += gain * at(&symbols, &table, t - delay);
            }
            value * Complex::from_polar(channel.gain, channel.phase + turn * n as f64)
        })
        .collect();
    if let Some(snr) = channel.snr_db {
        let power = out.iter().map(Complex::norm_sqr).sum::<f64>() / out.len() as f64;
        let sigma = (power / 10f64.powf(snr / 10.0)).sqrt();
        let mut rng = Rng::mixed(99);
        for value in &mut out {
            *value += rng.complex_normal() * sigma;
        }
    }
    out.iter()
        .map(|v| Complex::new(v.re as f32, v.im as f32))
        .collect()
}
