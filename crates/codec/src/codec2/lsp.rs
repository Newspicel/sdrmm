//! Line spectral pairs: the scalar quantisers of each mode and the LPC filter they describe.

use std::f32::consts::PI;

use super::Bits;

pub(super) const ORDER: usize = 10;

const RADIANS_PER_HZ: f32 = PI / 4000.0;
const DIFFERENCE_BITS: u32 = 5;
const FINE_DIFFERENCES: usize = 8;
/// The 1 kHz below which pairs sit closest, as a count of LSPs.
const LOW_PAIRS: usize = 4;
const LOW_SEPARATION_HZ: f32 = 50.0;
const HIGH_SEPARATION_HZ: f32 = 100.0;
const SWAP_PUSH: f32 = 0.1;

/// A uniform quantiser of one LSP frequency, in Hz.
struct Levels {
    first: f32,
    step: f32,
    bits: u32,
}

const fn levels(first: f32, step: f32, bits: u32) -> Levels {
    Levels { first, step, bits }
}

const ABSOLUTE: [Levels; ORDER] = [
    levels(225.0, 25.0, 4),
    levels(325.0, 25.0, 4),
    levels(500.0, 50.0, 4),
    levels(700.0, 100.0, 4),
    levels(950.0, 100.0, 4),
    levels(1100.0, 100.0, 4),
    levels(1500.0, 100.0, 4),
    levels(2300.0, 100.0, 3),
    levels(2500.0, 100.0, 3),
    levels(2900.0, 200.0, 2),
];

/// The gap from the LSP below, in Hz: 25 Hz steps, and 50 Hz steps above 200 Hz for the
/// fourth to sixth LSP, which sit furthest apart.
fn difference_hz(lsp: usize, index: usize) -> f32 {
    if (3..=5).contains(&lsp) && index >= FINE_DIFFERENCES {
        200.0 + 50.0 * (index + 1 - FINE_DIFFERENCES) as f32
    } else {
        25.0 * (index + 1) as f32
    }
}

/// The LSPs of a 3200 bit/s frame, each coded as its gap from the one below.
pub(super) fn differential(bits: &mut Bits) -> [f32; ORDER] {
    let mut hz = 0.0;
    std::array::from_fn(|lsp| {
        hz += difference_hz(lsp, bits.take(DIFFERENCE_BITS));
        RADIANS_PER_HZ * hz
    })
}

/// The LSPs of a 1600 or 1300 bit/s frame, put in order and held apart.
pub(super) fn absolute(bits: &mut Bits) -> [f32; ORDER] {
    let mut lsps = ABSOLUTE.each_ref().map(|levels| {
        RADIANS_PER_HZ * (levels.first + levels.step * bits.take(levels.bits) as f32)
    });
    sort(&mut lsps);
    separate(&mut lsps[..LOW_PAIRS], LOW_SEPARATION_HZ * RADIANS_PER_HZ);
    separate(
        &mut lsps[LOW_PAIRS - 1..],
        HIGH_SEPARATION_HZ * RADIANS_PER_HZ,
    );
    lsps
}

/// Swaps a pair that bit errors left out of order and pushes it apart, then checks again from
/// the third LSP, as the reference does.
fn sort(lsps: &mut [f32; ORDER]) {
    let mut i = 1;
    while i < ORDER {
        if lsps[i] < lsps[i - 1] {
            let lower = lsps[i] - SWAP_PUSH;
            lsps[i] = lsps[i - 1] + SWAP_PUSH;
            lsps[i - 1] = lower;
            i = 1;
        }
        i += 1;
    }
}

fn separate(lsps: &mut [f32], least: f32) {
    for i in 1..lsps.len() {
        if lsps[i] - lsps[i - 1] < least {
            lsps[i] = lsps[i - 1] + least;
        }
    }
}

pub(super) fn between(previous: &[f32; ORDER], next: &[f32; ORDER], weight: f32) -> [f32; ORDER] {
    std::array::from_fn(|i| (1.0 - weight) * previous[i] + weight * next[i])
}

/// The LPC filter whose roots the LSPs are, by cascading the second-order sections of its
/// sum and difference polynomials.
pub(super) fn to_lpc(lsps: &[f32; ORDER]) -> [f32; ORDER + 1] {
    let cosines = lsps.map(f32::cos);
    let mut memory = [0.0_f32; 2 * ORDER + 2];
    let (sections, tail) = memory.split_at_mut(2 * ORDER);
    let mut lpc = [0.0; ORDER + 1];
    let mut sum = 1.0;
    let mut difference = 1.0;
    for coefficient in &mut lpc {
        for (pair, taps) in cosines
            .as_chunks::<2>()
            .0
            .iter()
            .zip(sections.as_chunks_mut::<4>().0)
        {
            let sum_out = sum - 2.0 * pair[0] * taps[0] + taps[1];
            let difference_out = difference - 2.0 * pair[1] * taps[2] + taps[3];
            *taps = [sum, taps[0], difference, taps[2]];
            sum = sum_out;
            difference = difference_out;
        }
        *coefficient = ((sum + tail[0]) + (difference - tail[1])) * 0.5;
        tail[0] = sum;
        tail[1] = difference;
        sum = 0.0;
        difference = 0.0;
    }
    lpc
}
