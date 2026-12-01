//! Codec 2 speech decoding at 3200, 1600 and 1300 bit/s, ported from David Rowe's Codec 2
//! (LGPL-2.1) and equal to it sample for sample. Nothing here allocates.

mod fft;
mod lsp;
mod synth;

#[cfg(test)]
mod tests;

use std::f32::consts::{PI, TAU};

use lsp::ORDER;
use synth::Synth;

pub const SUBFRAME_SAMPLES: usize = 80;

const LONGEST_PITCH_SAMPLES: f32 = 160.0;
const SHORTEST_PITCH_SAMPLES: f32 = 20.0;
const WO_MIN: f32 = TAU / LONGEST_PITCH_SAMPLES;
const WO_MAX: f32 = TAU / SHORTEST_PITCH_SAMPLES;
const WO_BITS: u32 = 7;
const ENERGY_BITS: u32 = 5;
const ENERGY_MIN_DB: f32 = -10.0;
const ENERGY_MAX_DB: f32 = 40.0;
const MAX_HARMONICS: usize = 80;

/// A frame's fields, most significant bit first, each Gray coded.
struct Bits(u64);

impl Bits {
    fn take(&mut self, width: u32) -> usize {
        let gray = self.0 >> (u64::BITS - width);
        self.0 <<= width;
        let mut binary = gray ^ gray >> 4;
        binary ^= binary >> 2;
        binary ^= binary >> 1;
        binary as usize
    }

    fn flag(&mut self) -> bool {
        self.take(1) == 1
    }

    fn pitch(&mut self, voiced: bool) -> Pitch {
        let step = (WO_MAX - WO_MIN) / (1 << WO_BITS) as f32;
        Pitch {
            wo: WO_MIN + step * self.take(WO_BITS) as f32,
            voiced,
        }
    }

    fn energy(&mut self) -> f32 {
        let step = (ENERGY_MAX_DB - ENERGY_MIN_DB) / (1 << ENERGY_BITS) as f32;
        let db = ENERGY_MIN_DB + step * self.take(ENERGY_BITS) as f32;
        10.0_f32.powf(db / 10.0)
    }
}

/// The fundamental of one 10 ms subframe, in radians per sample.
#[derive(Clone, Copy)]
struct Pitch {
    wo: f32,
    voiced: bool,
}

impl Pitch {
    fn harmonics(self) -> usize {
        ((PI / self.wo) as usize).min(MAX_HARMONICS)
    }

    /// The pitch between two subframes: a voiced one follows its voiced neighbours, and one
    /// with no voiced neighbour is taken as unvoiced.
    fn between(voiced: bool, previous: Self, next: Self, weight: f32) -> Self {
        let wo = match (voiced, previous.voiced, next.voiced) {
            (true, true, true) => (1.0 - weight) * previous.wo + weight * next.wo,
            (true, false, true) => next.wo,
            (true, true, false) => previous.wo,
            _ => WO_MIN,
        };
        Self {
            wo,
            voiced: voiced && (previous.voiced || next.voiced),
        }
    }
}

#[derive(Clone, Copy)]
struct Subframe {
    pitch: Pitch,
    energy: f32,
    lsps: [f32; ORDER],
}

impl Subframe {
    fn start() -> Self {
        Self {
            pitch: Pitch {
                wo: WO_MIN,
                voiced: false,
            },
            energy: 1.0,
            lsps: std::array::from_fn(|i| i as f32 * PI / (ORDER as f32 + 1.0)),
        }
    }
}

fn midway_energy(previous: f32, next: f32) -> f32 {
    (previous * next).sqrt()
}

fn weighted_energy(previous: f32, next: f32, weight: f32) -> f32 {
    10.0_f32.powf((1.0 - weight) * previous.log10() + weight * next.log10())
}

fn quarter(subframe: usize) -> f32 {
    0.25 + subframe as f32 * 0.25
}

pub struct Decoder {
    synth: Synth,
    previous: Subframe,
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder {
    pub fn new() -> Self {
        Self {
            synth: Synth::new(),
            previous: Subframe::start(),
        }
    }

    /// 20 ms of speech from 64 bits: pitch, energy and differential LSPs once, voicing twice.
    pub fn decode_3200(&mut self, frame: &[u8; 8], speech: &mut [i16; 2 * SUBFRAME_SAMPLES]) {
        let mut bits = Bits(u64::from_be_bytes(*frame));
        let voiced = [bits.flag(), bits.flag()];
        let pitch = bits.pitch(voiced[1]);
        let energy = bits.energy();
        let last = Subframe {
            pitch,
            energy,
            lsps: lsp::differential(&mut bits),
        };
        let first = Subframe {
            pitch: Pitch::between(voiced[0], self.previous.pitch, pitch, 0.5),
            energy: midway_energy(self.previous.energy, energy),
            lsps: lsp::between(&self.previous.lsps, &last.lsps, 0.5),
        };
        self.play(&[first, last], speech);
    }

    /// 40 ms of speech from 64 bits: pitch and energy twice, LSPs once, voicing four times.
    pub fn decode_1600(&mut self, frame: &[u8; 8], speech: &mut [i16; 4 * SUBFRAME_SAMPLES]) {
        let mut bits = Bits(u64::from_be_bytes(*frame));
        let mut subframes = [self.previous; 4];
        let mut before = self.previous;
        for pair in subframes.as_chunks_mut::<2>().0 {
            let voiced = [bits.flag(), bits.flag()];
            pair[1].pitch = bits.pitch(voiced[1]);
            pair[1].energy = bits.energy();
            pair[0].pitch = Pitch::between(voiced[0], before.pitch, pair[1].pitch, 0.5);
            pair[0].energy = midway_energy(before.energy, pair[1].energy);
            before = pair[1];
        }
        let lsps = lsp::absolute(&mut bits);
        for (index, subframe) in subframes[..3].iter_mut().enumerate() {
            subframe.lsps = lsp::between(&self.previous.lsps, &lsps, quarter(index));
        }
        subframes[3].lsps = lsps;
        self.play(&subframes, speech);
    }

    /// 40 ms of speech from the first 52 bits: pitch, energy and LSPs once, voicing four times.
    pub fn decode_1300(&mut self, frame: &[u8; 7], speech: &mut [i16; 4 * SUBFRAME_SAMPLES]) {
        let mut word = [0; 8];
        word[..7].copy_from_slice(frame);
        let mut bits = Bits(u64::from_be_bytes(word));
        let voiced: [bool; 4] = std::array::from_fn(|_| bits.flag());
        let last = Subframe {
            pitch: bits.pitch(voiced[3]),
            energy: bits.energy(),
            lsps: lsp::absolute(&mut bits),
        };
        let mut subframes = [last; 4];
        for (index, subframe) in subframes[..3].iter_mut().enumerate() {
            let weight = quarter(index);
            *subframe = Subframe {
                pitch: Pitch::between(voiced[index], self.previous.pitch, last.pitch, weight),
                energy: weighted_energy(self.previous.energy, last.energy, weight),
                lsps: lsp::between(&self.previous.lsps, &last.lsps, weight),
            };
        }
        self.play(&subframes, speech);
    }

    fn play(&mut self, subframes: &[Subframe], speech: &mut [i16]) {
        let blocks = speech.as_chunks_mut::<SUBFRAME_SAMPLES>().0;
        for (subframe, block) in subframes.iter().zip(blocks) {
            self.synth.subframe(subframe, block);
        }
        if let Some(&last) = subframes.last() {
            self.previous = last;
        }
    }
}
