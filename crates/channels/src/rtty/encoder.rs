//! The RTTY encoder: ITA2 text keyed as two-tone FSK, the tones turning over a raised cosine.

use std::f64::consts::TAU;

use num_complex::Complex;
use sdrmm_modem::ita2::{self, FIGURES_US, LTRS};
use sdrmm_modem::keying::{Burst, MAX_TEXT_S, Shaper, TxQueue};
use sdrmm_wire::{Control, SettingField};
use serde::{Deserialize, Serialize};

use super::{DESCRIPTOR, RttyParams, RttyStopBits, baud_field, occupied_band, shift_field};
use sdrmm_decoder::encoder::{
    EncoderBase, EncoderError, Modulator, NativeEncoder, NativeModulator, TxPayload, compose_text,
    settings_within, text_field,
};

const TYPE_ID: &str = "rtty";

const MARK: f32 = 1.0;
const SPACE: f32 = -1.0;
/// Mark held before the first character, for the receiver to find the tones.
const LEAD_IN_BITS: usize = 8;
const LEAD_OUT_BITS: usize = 2;
/// Letters shifts sent ahead of the text: they print nothing and leave every receiver in
/// letters.
const DIDDLES: usize = 2;
/// The share of a bit one shift between the tones takes.
const TURN_BITS: f64 = 0.25;

/// What an RTTY encoder sends: speed, shift and stop length.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RttyEncoderSettings {
    pub baud: f64,
    pub shift_hz: f64,
    pub stop_bits: RttyStopBits,
}

impl Default for RttyEncoderSettings {
    fn default() -> Self {
        let heard = RttyParams::default();
        Self {
            baud: heard.baud,
            shift_hz: heard.shift_hz,
            stop_bits: heard.stop_bits,
        }
    }
}

impl RttyEncoderSettings {
    fn heard(&self) -> RttyParams {
        RttyParams {
            baud: self.baud,
            shift_hz: self.shift_hz,
            stop_bits: self.stop_bits,
            ..RttyParams::default()
        }
    }
}

pub struct RttyModulator {
    queue: TxQueue<(f32, f64)>,
    shaper: Shaper<f32>,
    burst: Burst,
    cell_samples: f64,
    stop_bits: f64,
    /// Turns of phase a sample at full deviation.
    phase_step: f64,
    phase: f64,
    level: f32,
}

fn rtty_width_hz(settings: &RttyEncoderSettings) -> f64 {
    let (low, high) = occupied_band(&settings.heard());
    high - low
}

impl NativeModulator for RttyModulator {
    type Settings = RttyEncoderSettings;

    fn rate_hz() -> f64 {
        DESCRIPTOR.input_rate_hz
    }

    fn new(settings: &RttyEncoderSettings) -> Result<Self, EncoderError> {
        settings_within(TYPE_ID, settings, rtty_encoder_form)?;
        let rate = DESCRIPTOR.input_rate_hz;
        let bit = rate / settings.baud;
        Ok(Self {
            queue: TxQueue::lasting(TYPE_ID, 2.0 * settings.baud, MAX_TEXT_S),
            shaper: Shaper::new(MARK, (TURN_BITS * bit).round() as usize),
            burst: Burst::new(rate),
            cell_samples: bit / 2.0,
            stop_bits: settings.stop_bits.periods(),
            phase_step: TAU * settings.shift_hz / 2.0 / rate,
            phase: 0.0,
            level: MARK,
        })
    }
}

fn unprintable(text: &str) -> Option<char> {
    ita2::unprintable(text, &FIGURES_US)
}

impl Modulator for RttyModulator {
    fn submit(&mut self, payload: TxPayload) -> Result<(), EncoderError> {
        let text = payload.text(TYPE_ID, unprintable)?;
        let mut codes = vec![LTRS; DIDDLES];
        codes.extend(ita2::encode(&text, &FIGURES_US, true));
        let lead_in = if self.queue.is_empty() {
            2 * LEAD_IN_BITS
        } else {
            0
        };
        let mut cells = vec![true; lead_in];
        cells.extend(ita2::cells(&codes, self.stop_bits));
        cells.extend(std::iter::repeat_n(true, 2 * LEAD_OUT_BITS));
        self.queue.accept(cells.len())?;
        let cell = self.cell_samples;
        self.queue.extend(
            cells
                .into_iter()
                .map(|mark| (if mark { MARK } else { SPACE }, cell)),
        );
        Ok(())
    }

    fn generate(&mut self, out: &mut [Complex<f32>]) -> usize {
        let mut written = 0;
        for slot in out {
            let queue = &mut self.queue;
            let level = self.shaper.next(|| queue.pop());
            let Some(envelope) = self.burst.next(level.is_some()) else {
                break;
            };
            self.level = level.unwrap_or(self.level);
            self.phase = (self.phase + self.phase_step * f64::from(self.level)).rem_euclid(TAU);
            *slot = Complex::from_polar(envelope, self.phase as f32);
            written += 1;
        }
        written
    }
}

fn compose(message: &serde_json::Value) -> Result<TxPayload, EncoderError> {
    compose_text(TYPE_ID, message, unprintable)
}

fn message_form() -> Vec<SettingField> {
    vec![text_field("CQ CQ DE N0CALL K")]
}

pub(crate) fn rtty_encoder() -> NativeEncoder<RttyEncoderSettings> {
    NativeEncoder::new::<RttyModulator>(
        EncoderBase {
            type_id: TYPE_ID,
            name: "RTTY",
            summary: "Radioteletype text",
        },
        rtty_width_hz,
    )
    .form(rtty_encoder_form)
    .messages(message_form, compose)
}

fn rtty_encoder_form() -> Vec<SettingField> {
    vec![
        baud_field(),
        shift_field(),
        SettingField::new("stop_bits", "Stop", Control::choice::<RttyStopBits>())
            .title("Stop length in bits"),
    ]
}

#[cfg(test)]
mod tests;
