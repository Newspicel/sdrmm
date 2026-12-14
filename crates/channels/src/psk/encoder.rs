//! The PSK encoder: Varicode text on differential BPSK, or through QPSK31's code on
//! differential QPSK, each turn shaped by a cosine from one phase to the next, as G3PLX's
//! PSK31 sends it.

use num_complex::Complex;
use sdrmm_dsp::coding::fec::conv::{ConvEncoder5, STREAM_DEPTH};
use sdrmm_modem::keying::{MAX_TEXT_S, Shaper, TxQueue};
use sdrmm_modem::varicode;
use sdrmm_wire::SettingField;
use serde::{Deserialize, Serialize};

use super::{
    INPUT_RATE_HZ, PskBaud, PskModulation, PskParams, baud_field, modulation_field, occupied_band,
    qpsk,
};
use sdrmm_decoder::encoder::{
    EncoderBase, EncoderError, Modulator, NativeEncoder, NativeModulator, TxPayload, compose_text,
    text_field,
};

const TYPE_ID: &str = "psk";

/// Reversals that open a PSK31 over, for the receiver to lock its carrier and symbol clock.
/// Faster rates send as many more as fldigi does, so every over leads with the same second.
const PREAMBLE_SYMBOLS: usize = 32;
/// Unmodulated carrier that closes a BPSK over.
const POSTAMBLE_SYMBOLS: usize = 32;
/// Zeros that close a QPSK over: they flush the code and carry its last bits out of the
/// receiver's Viterbi decoder, which releases each one a fixed depth late.
const QPSK_POSTAMBLE_SYMBOLS: usize = 2 * STREAM_DEPTH;
/// The Varicode gap that parts a message queued behind another from that one's postamble.
const GAP_SYMBOLS: usize = 2;

/// What a PSK encoder sends: its symbol rate and modulation.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PskEncoderSettings {
    pub baud: PskBaud,
    pub modulation: PskModulation,
}

pub struct PskModulator {
    queue: TxQueue<(Complex<f32>, f64)>,
    shaper: Shaper<Complex<f32>>,
    symbol_samples: f64,
    preamble: usize,
    modulation: PskModulation,
    code: ConvEncoder5,
    phase: Complex<f32>,
    bits: Vec<bool>,
}

fn psk_width_hz(settings: &PskEncoderSettings) -> f64 {
    let (low, high) = occupied_band(PskParams {
        baud: settings.baud,
        ..PskParams::default()
    });
    high - low
}

impl NativeModulator for PskModulator {
    type Settings = PskEncoderSettings;

    fn rate_hz() -> f64 {
        INPUT_RATE_HZ
    }

    fn new(settings: &PskEncoderSettings) -> Result<Self, EncoderError> {
        let baud = settings.baud.rate();
        let symbol_samples = INPUT_RATE_HZ / baud;
        Ok(Self {
            queue: TxQueue::lasting(TYPE_ID, baud, MAX_TEXT_S),
            shaper: Shaper::new(Complex::new(0.0, 0.0), symbol_samples.round() as usize),
            symbol_samples,
            preamble: preamble_symbols(settings.baud),
            modulation: settings.modulation,
            code: ConvEncoder5::new(&qpsk::POLYS),
            phase: Complex::new(1.0, 0.0),
            bits: Vec::new(),
        })
    }
}

impl Modulator for PskModulator {
    fn submit(&mut self, payload: TxPayload) -> Result<(), EncoderError> {
        let text = payload.text(TYPE_ID, varicode::unsendable)?;
        self.bits.clear();
        let lead = if self.queue.is_empty() {
            self.preamble
        } else {
            GAP_SYMBOLS
        };
        self.bits.extend(std::iter::repeat_n(false, lead));
        varicode::push_text(&mut self.bits, &text);
        let tail = match self.modulation {
            PskModulation::Bpsk => (true, POSTAMBLE_SYMBOLS),
            PskModulation::Qpsk => (false, QPSK_POSTAMBLE_SYMBOLS),
        };
        self.bits.extend(std::iter::repeat_n(tail.0, tail.1));
        self.queue.accept(self.bits.len())?;
        for index in 0..self.bits.len() {
            let turn = self.turn(self.bits[index]);
            self.phase *= turn;
            self.queue.push((self.phase, self.symbol_samples));
        }
        Ok(())
    }

    fn generate(&mut self, out: &mut [Complex<f32>]) -> usize {
        let mut written = 0;
        for slot in out {
            let queue = &mut self.queue;
            let Some(level) = self.shaper.next(|| queue.pop()) else {
                break;
            };
            *slot = level;
            written += 1;
        }
        written
    }
}

fn preamble_symbols(baud: PskBaud) -> usize {
    (PREAMBLE_SYMBOLS as f64 * baud.rate() / PskBaud::Psk31.rate()).round() as usize
}

impl PskModulator {
    /// The carrier's turn for one Varicode bit: a reversal for a BPSK zero, the coded dibit's
    /// turn for QPSK.
    fn turn(&mut self, bit: bool) -> Complex<f32> {
        match self.modulation {
            PskModulation::Bpsk if bit => Complex::new(1.0, 0.0),
            PskModulation::Bpsk => Complex::new(-1.0, 0.0),
            PskModulation::Qpsk => qpsk::turn(self.code.push(bit)),
        }
    }
}

fn compose(message: &serde_json::Value) -> Result<TxPayload, EncoderError> {
    compose_text(TYPE_ID, message, varicode::unsendable)
}

fn message_form() -> Vec<SettingField> {
    vec![text_field("CQ CQ de N0CALL pse k")]
}

pub(crate) fn psk_encoder() -> NativeEncoder<PskEncoderSettings> {
    NativeEncoder::new::<PskModulator>(
        EncoderBase {
            type_id: TYPE_ID,
            name: "PSK",
            summary: "PSK31 to PSK250 keyboard chat",
        },
        psk_width_hz,
    )
    .form(psk_encoder_form)
    .messages(message_form, compose)
}

fn psk_encoder_form() -> Vec<SettingField> {
    vec![baud_field(), modulation_field()]
}

#[cfg(test)]
mod tests;
