use std::f64::consts::TAU;

use sdrmm_dsp::{Biquad, Scrambler};

use super::{AFSK_MARK_HZ, AFSK_SPACE_HZ, G3RUH_BAUD, PacketMode};

/// Where the G3RUH level is rounded off, as a share of the baud rate: a hard square on FM
/// splatters past a 25 kHz channel, so it goes out low-passed the way a G3RUH modem shapes it.
const G3RUH_SHAPE_SHARE: f64 = 0.75;
const BUTTERWORTH_Q: f64 = std::f64::consts::FRAC_1_SQRT_2;

/// The line code of a packet bit stream: NRZI, then the G3RUH scrambler for 9600 baud.
pub struct Line {
    level: bool,
    scrambler: Option<Scrambler>,
}

impl Line {
    #[must_use]
    pub fn new(mode: PacketMode) -> Self {
        Self {
            level: false,
            scrambler: match mode {
                PacketMode::Afsk1200 => None,
                PacketMode::G3ruh9600 => Some(Scrambler::g3ruh()),
            },
        }
    }

    pub fn push(&mut self, bit: bool) -> bool {
        if !bit {
            self.level = !self.level;
        }
        match self.scrambler.as_mut() {
            Some(scrambler) => scrambler.push(self.level),
            None => self.level,
        }
    }
}

/// The FM modulating audio of a line level: a 1200 or 2200 Hz tone for AFSK, the level itself
/// low-passed for G3RUH.
pub enum Keyer {
    Afsk { tone_phase: f64 },
    G3ruh { shaper: Biquad },
}

impl Keyer {
    /// A keyer whose audio runs at `rate`.
    #[must_use]
    pub fn new(mode: PacketMode, rate: f64) -> Self {
        match mode {
            PacketMode::Afsk1200 => Self::Afsk { tone_phase: 0.0 },
            PacketMode::G3ruh9600 => Self::G3ruh {
                shaper: Biquad::lowpass(rate, G3RUH_SHAPE_SHARE * G3RUH_BAUD, BUTTERWORTH_Q),
            },
        }
    }

    pub fn next(&mut self, level: bool, rate: f64) -> f32 {
        match self {
            Self::Afsk { tone_phase } => {
                let freq = if level { AFSK_MARK_HZ } else { AFSK_SPACE_HZ };
                *tone_phase += TAU * freq / rate;
                if *tone_phase > TAU {
                    *tone_phase -= TAU;
                }
                tone_phase.sin() as f32
            }
            Self::G3ruh { shaper } => shaper.run(if level { 1.0 } else { -1.0 }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nrzi_holds_on_one_and_toggles_on_zero() {
        let mut line = Line::new(PacketMode::Afsk1200);
        let levels: Vec<bool> = [true, false, false, true].map(|bit| line.push(bit)).into();
        assert_eq!(levels, vec![false, true, false, false]);
    }

    #[test]
    fn g3ruh_keys_the_level_rounded_off_and_afsk_a_unit_tone() {
        let mut keyer = Keyer::new(PacketMode::G3ruh9600, 48e3);
        let first = keyer.next(true, 48e3);
        assert!(
            (0.0..0.9).contains(&first),
            "a step rises, not jumps: {first}"
        );
        let held = (0..50)
            .map(|_| keyer.next(true, 48e3))
            .last()
            .unwrap_or(0.0);
        assert!((held - 1.0).abs() < 0.01, "a held level settles: {held}");
        let mut keyer = Keyer::new(PacketMode::Afsk1200, 48e3);
        let peak = (0..480)
            .map(|_| keyer.next(true, 48e3).abs())
            .fold(0.0f32, f32::max);
        assert!((peak - 1.0).abs() < 1e-3);
    }
}
