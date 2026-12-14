//! The ISM encoder: OOK or 2-FSK pulse trains for testing one's own receiver over a contained
//! link. It replays a code as the ISM decoder reports it, a pulse and gap list, or a de Bruijn
//! sequence that holds every fixed code of a length once.

use std::collections::VecDeque;
use std::f64::consts::TAU;

use num_complex::Complex;
use sdrmm_decoder::encoder::{
    EncoderBase, EncoderError, Modulator, NativeEncoder, NativeModulator, TxPayload,
    settings_within,
};
use sdrmm_modem::keying::{Burst, Mark};
use sdrmm_wire::{Control, NumberSpec, SettingField, labelled};
use serde::{Deserialize, Serialize};

use super::{IsmCoding, IsmModulation, RATE};

mod message;
mod program;

use program::{Player, PulseProgram};

const TYPE_ID: &str = "ism";
const SAMPLES_PER_US: f64 = RATE / 1e6;
/// Samples an OOK edge takes to rise or fall, so a pulse keys without splatter.
const EDGE_SAMPLES: f32 = 3.0;
/// Room a keyed pulse's sidebands take beside the carrier or tones.
const PULSE_WIDTH_HZ: f64 = 60_000.0;
const DEFAULT_DEVIATION_HZ: f64 = 25_000.0;
const MIN_DEVIATION_HZ: f64 = 2_000.0;
const MAX_DEVIATION_HZ: f64 = 90_000.0;
/// Trains queued at once beside the one on the air.
const MAX_QUEUED: usize = 8;

labelled! {
    IsmModulation { Ook => "OOK", Fsk => "FSK" }
    IsmCoding {
        Pwm => "PWM": "Short pulse for a one, long for a zero",
        Ppm => "PPM": "Short gap for a zero, long for a one",
        Pcm => "NRZ": "One unit on for a one, off for a zero",
        Manchester => "Manchester": "Half bits, a one on then off",
    }
}

/// How an ISM encoder keys its trains.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct IsmEncoderSettings {
    pub modulation: IsmModulation,
    /// FSK: the mark tone sits this far above the carrier, the space tone as far below.
    pub deviation_hz: f64,
}

impl Default for IsmEncoderSettings {
    fn default() -> Self {
        Self {
            modulation: IsmModulation::Ook,
            deviation_hz: DEFAULT_DEVIATION_HZ,
        }
    }
}

fn width_hz(settings: &IsmEncoderSettings) -> f64 {
    match settings.modulation {
        IsmModulation::Ook => PULSE_WIDTH_HZ,
        IsmModulation::Fsk => 2.0 * settings.deviation_hz + PULSE_WIDTH_HZ,
    }
}

/// Where the train is: the mark on the air, its end, and the burst's own clock.
#[derive(Default)]
struct Keying {
    on: bool,
    left: u64,
    due_us: f64,
    sent: u64,
}

pub struct IsmModulator {
    modulation: IsmModulation,
    step: f64,
    players: VecDeque<Player>,
    playing: usize,
    keying: Keying,
    keyed: bool,
    envelope: f32,
    burst: Burst,
    lead: usize,
    phase: f64,
}

impl NativeModulator for IsmModulator {
    type Settings = IsmEncoderSettings;

    fn rate_hz() -> f64 {
        RATE
    }

    fn new(settings: &IsmEncoderSettings) -> Result<Self, EncoderError> {
        settings_within(TYPE_ID, settings, ism_encoder_form)?;
        Ok(Self {
            modulation: settings.modulation,
            step: TAU * settings.deviation_hz / RATE,
            players: VecDeque::with_capacity(MAX_QUEUED + 1),
            playing: 0,
            keying: Keying::default(),
            keyed: false,
            envelope: 0.0,
            burst: Burst::new(RATE),
            lead: 0,
            phase: 0.0,
        })
    }
}

impl IsmModulator {
    fn next_mark(&mut self) -> Option<Mark> {
        while let Some(player) = self.players.get_mut(self.playing) {
            if let Some(mark) = player.next_mark() {
                return Some(mark);
            }
            self.playing += 1;
        }
        None
    }

    /// Whether the carrier or the mark tone is up for the next sample, `None` once every train
    /// is out. Marks end on the burst's own clock, so rounding never drifts.
    fn level(&mut self) -> Option<bool> {
        while self.keying.left == 0 {
            let mark = self.next_mark()?;
            self.keying.due_us += f64::from(mark.us);
            let end = (self.keying.due_us * SAMPLES_PER_US).round() as u64;
            self.keying.left = end.saturating_sub(self.keying.sent);
            self.keying.on = mark.on;
        }
        self.keying.left -= 1;
        self.keying.sent += 1;
        Some(self.keying.on)
    }

    fn begin(&mut self) -> bool {
        if self.keyed {
            return true;
        }
        if self.players.iter().skip(self.playing).all(Player::done) {
            return false;
        }
        self.keyed = true;
        self.keying = Keying::default();
        self.lead = self.burst.ramp_len();
        true
    }

    fn ook(&mut self) -> Option<Complex<f32>> {
        let level = self.level();
        if level.is_none() && self.envelope <= 0.0 {
            self.keyed = false;
            return None;
        }
        let target = if level == Some(true) { 1.0 } else { 0.0 };
        let slew = (target - self.envelope).clamp(-1.0 / EDGE_SAMPLES, 1.0 / EDGE_SAMPLES);
        self.envelope = (self.envelope + slew).clamp(0.0, 1.0);
        Some(Complex::new(self.envelope, 0.0))
    }

    /// The carrier stays up through the train: it ramps in on the space tone, keys between the
    /// tones, and ramps out on the space tone.
    fn fsk(&mut self) -> Option<Complex<f32>> {
        let (envelope, mark) = if self.lead > 0 {
            self.lead -= 1;
            (self.burst.next(true), false)
        } else {
            let level = self.level();
            (self.burst.next(level.is_some()), level == Some(true))
        };
        let Some(envelope) = envelope else {
            self.keyed = false;
            return None;
        };
        self.phase += if mark { self.step } else { -self.step };
        self.phase %= TAU;
        Some(Complex::from_polar(envelope, self.phase as f32))
    }

    fn sample(&mut self) -> Option<Complex<f32>> {
        if !self.begin() {
            return None;
        }
        match self.modulation {
            IsmModulation::Ook => self.ook(),
            IsmModulation::Fsk => self.fsk(),
        }
    }
}

impl Modulator for IsmModulator {
    fn submit(&mut self, payload: TxPayload) -> Result<(), EncoderError> {
        let frame = payload.frame(TYPE_ID)?;
        let program: PulseProgram = serde_json::from_slice(&frame)
            .map_err(|error| EncoderError::message(TYPE_ID, error.to_string()))?;
        let player = Player::new(program)
            .map_err(|error| EncoderError::message(TYPE_ID, error.to_string()))?;
        self.players.drain(..self.playing);
        self.playing = 0;
        if self.players.len() >= MAX_QUEUED {
            return Err(EncoderError::message(
                TYPE_ID,
                format!("{MAX_QUEUED} pulse trains already wait"),
            ));
        }
        self.players.push_back(player);
        Ok(())
    }

    fn generate(&mut self, out: &mut [Complex<f32>]) -> usize {
        let mut written = 0;
        for slot in out {
            let Some(sample) = self.sample() else {
                break;
            };
            *slot = sample;
            written += 1;
        }
        written
    }
}

pub(crate) fn ism_encoder() -> NativeEncoder<IsmEncoderSettings> {
    NativeEncoder::new::<IsmModulator>(
        EncoderBase {
            type_id: TYPE_ID,
            name: "ISM pulses",
            summary: "OOK and FSK pulse trains, codes and de Bruijn sequences",
        },
        width_hz,
    )
    .form(ism_encoder_form)
    .messages(message::form, message::compose)
}

fn ism_encoder_form() -> Vec<SettingField> {
    vec![
        SettingField::new("modulation", "Mod", Control::choice::<IsmModulation>())
            .title("Keyed carrier or two tones"),
        SettingField::new(
            "deviation_hz",
            "Dev",
            NumberSpec::hz(MIN_DEVIATION_HZ, MAX_DEVIATION_HZ, 1_000.0),
        )
        .title("Mark tone above, space tone below the carrier")
        .when("modulation", [IsmModulation::Fsk]),
    ]
}

#[cfg(test)]
mod tests;
