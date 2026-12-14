//! The CW encoder: Morse keyed on a carrier with raised-cosine edges.

use num_complex::Complex;
use sdrmm_modem::keying::{MAX_TEXT_S, Shaper, TxQueue};
use sdrmm_modem::morse::{self, PARIS_DOT_S, Spacing};
use sdrmm_wire::{NumberSpec, SettingField};
use serde::{Deserialize, Serialize};

use super::DESCRIPTOR;
use sdrmm_decoder::encoder::{
    EncoderBase, EncoderError, Modulator, NativeEncoder, NativeModulator, TxPayload, compose_text,
    settings_within, text_field,
};

const TYPE_ID: &str = "morse";

/// How long a keyed edge rises or falls: the usual 5 ms that keeps key clicks off the band.
const EDGE_S: f64 = 5e-3;
/// The most of a dot an edge may take, so fast keying still reaches full power.
const EDGE_MAX_DOTS: f64 = 0.25;
/// ITU necessary bandwidth of telegraphy is this many times the keying rate in baud.
const KEYING_FACTOR: f64 = 5.0;
/// What the 5 ms edges spread past that, and the few bins a width meter cannot resolve.
const EDGE_SPREAD_HZ: f64 = 40.0;

/// What a CW encoder sends: the character speed, and an optional slower overall speed reached
/// by Farnsworth spacing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CwEncoderSettings {
    pub wpm: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub farnsworth_wpm: Option<f32>,
}

impl Default for CwEncoderSettings {
    fn default() -> Self {
        Self {
            wpm: 20.0,
            farnsworth_wpm: None,
        }
    }
}

pub struct CwModulator {
    queue: TxQueue<(f32, f64)>,
    shaper: Shaper<f32>,
    dot_samples: f64,
    spacing: Spacing,
}

fn dot_samples(wpm: f32) -> f64 {
    PARIS_DOT_S / f64::from(wpm) * DESCRIPTOR.input_rate_hz
}

/// The width a keyed carrier needs at `wpm`: five times its keying rate, after ITU-R SM.1138,
/// and the spread of its edges.
fn cw_width_hz(settings: &CwEncoderSettings) -> f64 {
    KEYING_FACTOR * f64::from(settings.wpm) / PARIS_DOT_S + EDGE_SPREAD_HZ
}

impl NativeModulator for CwModulator {
    type Settings = CwEncoderSettings;

    fn rate_hz() -> f64 {
        DESCRIPTOR.input_rate_hz
    }

    fn new(settings: &CwEncoderSettings) -> Result<Self, EncoderError> {
        settings_within(TYPE_ID, settings, cw_encoder_form)?;
        let dot = dot_samples(settings.wpm);
        let edge = (EDGE_S * DESCRIPTOR.input_rate_hz).min(EDGE_MAX_DOTS * dot);
        Ok(Self {
            queue: TxQueue::lasting(TYPE_ID, f64::from(settings.wpm) / PARIS_DOT_S, MAX_TEXT_S),
            shaper: Shaper::new(0.0, edge.round() as usize),
            dot_samples: dot,
            spacing: settings
                .farnsworth_wpm
                .map_or(Spacing::STANDARD, |overall| {
                    Spacing::farnsworth(settings.wpm, overall)
                }),
        })
    }
}

impl Modulator for CwModulator {
    fn submit(&mut self, payload: TxPayload) -> Result<(), EncoderError> {
        let text = payload.text(TYPE_ID, morse::unsendable)?;
        let runs = morse::runs(&text, self.spacing);
        let gap = (!self.shaper.settled()).then_some(morse::Run {
            on: false,
            dots: self.spacing.word,
        });
        self.queue.accept(runs.len() + usize::from(gap.is_some()))?;
        let dot = self.dot_samples;
        self.queue.extend(
            gap.into_iter()
                .chain(runs)
                .map(|run| (if run.on { 1.0 } else { 0.0 }, run.dots * dot)),
        );
        Ok(())
    }

    fn generate(&mut self, out: &mut [Complex<f32>]) -> usize {
        let mut written = 0;
        for slot in out {
            let queue = &mut self.queue;
            let Some(level) = self.shaper.next(|| queue.pop()) else {
                break;
            };
            *slot = Complex::new(level, 0.0);
            written += 1;
        }
        written
    }
}

fn compose(message: &serde_json::Value) -> Result<TxPayload, EncoderError> {
    compose_text(TYPE_ID, message, morse::unsendable)
}

fn message_form() -> Vec<SettingField> {
    vec![text_field("CQ CQ DE N0CALL <AR>")]
}

pub(crate) fn cw_encoder() -> NativeEncoder<CwEncoderSettings> {
    NativeEncoder::new::<CwModulator>(
        EncoderBase {
            type_id: TYPE_ID,
            name: "CW",
            summary: "Morse code",
        },
        cw_width_hz,
    )
    .form(cw_encoder_form)
    .messages(message_form, compose)
}

fn cw_encoder_form() -> Vec<SettingField> {
    vec![
        SettingField::new("wpm", "Speed", NumberSpec::new(5.0, 60.0, 1.0).unit("WPM"))
            .title("Character speed"),
        SettingField::new(
            "farnsworth_wpm",
            "Farnsworth",
            NumberSpec::new(5.0, 60.0, 1.0).unit("WPM").optional("off"),
        )
        .title("Overall speed, gaps stretched to reach it; empty for none"),
    ]
}

#[cfg(test)]
mod tests;
