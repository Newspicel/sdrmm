//! The FT8 and FT4 encoders: a 77-bit message keyed as Gaussian FSK in its UTC slot.

use std::{
    collections::VecDeque,
    marker::PhantomData,
    time::{SystemTime, UNIX_EPOCH},
};

use num_complex::Complex;
use sdrmm_decoder::encoder::{
    EncoderBase, EncoderError, Exchange, Modulator, NativeEncoder, NativeModulator, TxPayload,
    amateur_mask, settings_within,
};
use sdrmm_wire::{Control, EmissionMask, EventKind, NumberSpec, SettingField, labelled};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    exchange::FtxExchange,
    message,
    protocol::{FT4, FT8, MAX_SYMBOLS, Protocol, SAMPLE_RATE},
    synth::Keying,
};

const MAX_WAITING: usize = 4;
/// The packed message, then one octet for the slot it waits for.
const PAYLOAD_OCTETS: usize = 10;
const FRAME_OCTETS: usize = PAYLOAD_OCTETS + 1;
const MIN_AUDIO_HZ: f64 = 100.0;
const MAX_AUDIO_HZ: f64 = 3_000.0;
const DEFAULT_AUDIO_HZ: f64 = 1_500.0;

/// How one of the two modes goes on the air.
pub(crate) struct TxMode {
    pub(super) base: EncoderBase,
    /// The ADIF mode, and submode where it has one.
    pub(super) adif: (&'static str, Option<&'static str>),
    protocol: &'static Protocol,
    /// Where WSJT-X starts sending in its slot, ramp included: `delay_ms` in its
    /// `Modulator.cpp` (GPL-3). FT4's first symbol thus lands 0.348 s in, so WSJT-X reads its
    /// own FT4 at a DT of about -0.15 s before audio latency.
    start_s: f64,
    /// How late a burst may still start and be heard whole in its slot.
    late_s: f64,
    /// The band a burst keeps to: its tones and the skirts of their shaping.
    width_hz: f64,
}

pub(super) const FT8_TX: TxMode = TxMode {
    base: EncoderBase {
        type_id: "ft8",
        name: "FT8",
        summary: "FT8 messages in 15 s slots",
    },
    adif: ("FT8", None),
    protocol: &FT8,
    start_s: 0.5,
    late_s: 1.0,
    width_hz: 100.0,
};

pub(super) const FT4_TX: TxMode = TxMode {
    base: EncoderBase {
        type_id: "ft4",
        name: "FT4",
        summary: "FT4 messages in 7.5 s slots",
    },
    adif: ("MFSK", Some("FT4")),
    protocol: &FT4,
    start_s: 0.3,
    late_s: 0.5,
    width_hz: 125.0,
};

impl TxMode {
    pub(super) fn period_s(&self) -> f64 {
        self.protocol.slot_samples as f64 / f64::from(SAMPLE_RATE)
    }

    /// When the first burst `slot` admits starts that is not yet too late at `now_s`, both in
    /// seconds since the Unix epoch.
    fn next_start(&self, now_s: f64, slot: FtxSlot) -> f64 {
        let period = self.period_s();
        let first = ((now_s - self.start_s - self.late_s) / period).ceil() as i64;
        let index = if slot.admits(first) { first } else { first + 1 };
        index as f64 * period + self.start_s
    }
}

/// Which UTC periods a message may go out in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FtxSlot {
    #[default]
    Next,
    Even,
    Odd,
}

labelled! {
    FtxSlot {
        Next => "Next",
        Even => "Even": "1st period, :00 and :30 in FT8",
        Odd => "Odd": "2nd period, :15 and :45 in FT8",
    }
}

impl FtxSlot {
    const fn octet(self) -> u8 {
        match self {
            Self::Next => 0,
            Self::Even => 1,
            Self::Odd => 2,
        }
    }

    const fn from_octet(octet: u8) -> Option<Self> {
        match octet {
            0 => Some(Self::Next),
            1 => Some(Self::Even),
            2 => Some(Self::Odd),
            _ => None,
        }
    }

    /// Whether the period numbered `index` since the epoch is one of these.
    const fn admits(self, index: i64) -> bool {
        match self {
            Self::Next => true,
            Self::Even => index.rem_euclid(2) == 0,
            Self::Odd => index.rem_euclid(2) == 1,
        }
    }
}

/// Who an FT8 or FT4 encoder answers as and where its tones sit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FtxEncoderSettings {
    pub my_call: Option<String>,
    pub my_grid: Option<String>,
    /// The lowest tone above the dial frequency.
    pub audio_hz: f64,
}

impl Default for FtxEncoderSettings {
    fn default() -> Self {
        Self {
            my_call: None,
            my_grid: None,
            audio_hz: DEFAULT_AUDIO_HZ,
        }
    }
}

fn form() -> Vec<SettingField> {
    vec![
        SettingField::new("my_call", "My call", Control::optional_text("K1ABC"))
            .title("Your callsign, for replies"),
        SettingField::new("my_grid", "My grid", Control::optional_text("FN42"))
            .title("Your locator, for replies and the log"),
        SettingField::new(
            "audio_hz",
            "Audio",
            NumberSpec::hz(MIN_AUDIO_HZ, MAX_AUDIO_HZ, 1.0),
        )
        .title("Lowest tone above the dial frequency"),
    ]
}

fn message_form() -> Vec<SettingField> {
    vec![
        SettingField::new("text", "Message", Control::text("none")).title(
            "A standard message, such as CQ K1ABC FN42, or up to 13 characters of free text",
        ),
        SettingField::new("slot", "Slot", Control::choice::<FtxSlot>())
            .title("UTC periods this message waits for")
            .fallback(FtxSlot::Next),
    ]
}

/// One of the two modes, named by its type.
pub(crate) trait Slotted: Send + 'static {
    const MODE: &'static TxMode;
}

pub(crate) struct Ft8;
pub(crate) struct Ft4;

impl Slotted for Ft8 {
    const MODE: &'static TxMode = &FT8_TX;
}

impl Slotted for Ft4 {
    const MODE: &'static TxMode = &FT4_TX;
}

/// Sends each queued message whole in the next period its slot admits, silent while it
/// waits, at 12 kHz with its tones `audio_hz` above the dial.
pub(crate) struct FtxModulator<M> {
    keying: Keying<'static>,
    waiting: VecDeque<([u8; MAX_SYMBOLS], FtxSlot)>,
    start_s: Option<f64>,
    mode: PhantomData<M>,
}

impl<M: Slotted> NativeModulator for FtxModulator<M> {
    type Settings = FtxEncoderSettings;

    fn rate_hz() -> f64 {
        f64::from(SAMPLE_RATE)
    }

    fn new(settings: &FtxEncoderSettings) -> Result<Self, EncoderError> {
        settings_within(M::MODE.base.type_id, settings, form)?;
        Ok(Self {
            keying: Keying::new(M::MODE.protocol, settings.audio_hz),
            waiting: VecDeque::with_capacity(MAX_WAITING),
            start_s: None,
            mode: PhantomData,
        })
    }
}

impl<M: Slotted> FtxModulator<M> {
    /// Fills `out` as `generate` does with the clock reading `now_s` seconds since the epoch.
    pub(crate) fn generate_at(&mut self, out: &mut [Complex<f32>], now_s: f64) -> usize {
        if !self.keying.keying() && !self.begin(now_s) {
            return 0;
        }
        let mut written = 0;
        for (slot, sample) in out.iter_mut().zip(&mut self.keying) {
            *slot = sample;
            written += 1;
        }
        written
    }

    /// Starts the first waiting message once its period has come. False while none is due.
    fn begin(&mut self, now_s: f64) -> bool {
        let Some(&(tones, slot)) = self.waiting.front() else {
            return false;
        };
        let mode = M::MODE;
        let start = match self.start_s {
            Some(start) if now_s <= start + mode.late_s => start,
            _ => mode.next_start(now_s, slot),
        };
        self.start_s = Some(start);
        if now_s < start {
            return false;
        }
        self.waiting.pop_front();
        self.start_s = None;
        self.keying.restart(&tones);
        true
    }
}

impl<M: Slotted> Modulator for FtxModulator<M> {
    fn submit(&mut self, payload: TxPayload) -> Result<(), EncoderError> {
        let type_id = M::MODE.base.type_id;
        let frame = payload.frame(type_id)?;
        let (bits, slot) = read_frame(&frame).ok_or_else(|| {
            EncoderError::message(
                type_id,
                format!(
                    "a message is {PAYLOAD_OCTETS} octets with the last 3 bits clear, then a \
                     slot of 0, 1 or 2; got {} octets",
                    frame.len()
                ),
            )
        })?;
        if self.waiting.len() >= MAX_WAITING {
            return Err(EncoderError::message(
                type_id,
                format!("{MAX_WAITING} messages already wait for their slots"),
            ));
        }
        self.waiting
            .push_back((M::MODE.protocol.tones_for(bits), slot));
        Ok(())
    }

    fn generate(&mut self, out: &mut [Complex<f32>]) -> usize {
        self.generate_at(out, utc_now_s())
    }

    fn drop_unsent(&mut self) -> usize {
        let unsent = self.waiting.len() + usize::from(self.keying.keying());
        self.waiting.clear();
        self.start_s = None;
        self.keying.stop();
        unsent
    }
}

fn utc_now_s() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64())
}

/// The 77 payload bits first, as WSJT-X and `ft8_lib` hold a message in ten octets.
fn payload_octets(payload: u128) -> Vec<u8> {
    (payload << 3).to_be_bytes()[16 - PAYLOAD_OCTETS..].to_vec()
}

fn payload_bits(octets: &[u8]) -> Option<u128> {
    let octets: [u8; PAYLOAD_OCTETS] = octets.try_into().ok()?;
    let mut bytes = [0u8; 16];
    bytes[16 - PAYLOAD_OCTETS..].copy_from_slice(&octets);
    let value = u128::from_be_bytes(bytes);
    (value.trailing_zeros() >= 3).then_some(value >> 3)
}

fn frame_of(payload: u128, slot: FtxSlot) -> Vec<u8> {
    let mut frame = payload_octets(payload);
    frame.push(slot.octet());
    frame
}

fn read_frame(frame: &[u8]) -> Option<(u128, FtxSlot)> {
    let frame: &[u8; FRAME_OCTETS] = frame.try_into().ok()?;
    let (slot, payload) = frame.split_last()?;
    Some((payload_bits(payload)?, FtxSlot::from_octet(*slot)?))
}

/// One message as the operator writes it.
#[derive(Debug, Deserialize)]
pub(super) struct FtxMessage {
    pub(super) text: String,
    #[serde(default)]
    slot: FtxSlot,
}

/// A message as it is packed: single spaces, all capitals.
pub(super) fn normalised(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_uppercase()
}

fn compose(type_id: &str, message: &Value) -> Result<TxPayload, EncoderError> {
    let message: FtxMessage = serde_json::from_value(message.clone())
        .map_err(|error| EncoderError::message(type_id, error.to_string()))?;
    let text = normalised(&message.text);
    if text.is_empty() {
        return Err(EncoderError::message(type_id, "the message is empty"));
    }
    let payload = message::pack(&text).ok_or_else(|| {
        EncoderError::message(
            type_id,
            format!("`{text}` is no standard message nor 13 characters of free text"),
        )
    })?;
    Ok(TxPayload::Frame(frame_of(payload, message.slot)))
}

fn compose_for<M: Slotted>(message: &Value) -> Result<TxPayload, EncoderError> {
    compose(M::MODE.base.type_id, message)
}

fn width_of<M: Slotted>(_: &FtxEncoderSettings) -> f64 {
    M::MODE.width_hz
}

/// The amateur mask, centred on the tones above the dial rather than on the dial itself.
fn mask_of<M: Slotted>(settings: &FtxEncoderSettings) -> EmissionMask {
    let protocol = M::MODE.protocol;
    let steps = u32::try_from(protocol.tones.saturating_sub(1)).unwrap_or(0);
    let span_hz = f64::from(steps) * f64::from(protocol.tone_spacing_hz());
    amateur_mask(M::MODE.width_hz, settings.audio_hz + span_hz / 2.0)
}

/// Who answers shapes the replies, not the signal.
fn same_tones(held: &FtxEncoderSettings, next: &FtxEncoderSettings) -> bool {
    held.audio_hz == next.audio_hz
}

fn kinds_of<M: Slotted>() -> Vec<EventKind> {
    vec![EventKind::named(M::MODE.base.type_id)]
}

fn exchange_of<M: Slotted>() -> Box<dyn Exchange> {
    Box::new(FtxExchange::new(M::MODE))
}

fn encoder<M: Slotted>() -> NativeEncoder<FtxEncoderSettings> {
    NativeEncoder::new::<FtxModulator<M>>(M::MODE.base, width_of::<M>)
        .masked(mask_of::<M>)
        .form(form)
        .unchanged_where(same_tones)
        .messages(message_form, compose_for::<M>)
        .answers(kinds_of::<M>, exchange_of::<M>)
}

pub(crate) fn ft8_encoder() -> NativeEncoder<FtxEncoderSettings> {
    encoder::<Ft8>()
}

pub(crate) fn ft4_encoder() -> NativeEncoder<FtxEncoderSettings> {
    encoder::<Ft4>()
}

#[cfg(test)]
mod tests;
