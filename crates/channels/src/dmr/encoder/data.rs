//! DMR text messages, call alerts and radio checks.

use sdrmm_decoder::encoder::{
    EncoderBase, EncoderError, Modulator, NativeEncoder, NativeModulator, TxPayload,
    settings_within,
};
use sdrmm_modem::keying::{MAX_TEXT_S, TxQueue};
use sdrmm_wire::{Control, SettingField, labelled};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    DEFAULT_TALKGROUP, DmrCallType, Sample, Station, addressed,
    keyer::{Bursts, Keyer},
    mask, refused,
    secret::{Indicators, Secrecy, Secret},
    text::{MAX_TEXT, Route, TextDelivery, TextFormat, TextMessage, text_bursts},
    to_field,
};
use crate::dmr::{
    BANDWIDTH_HZ, CSBK_CALL_ALERT, CSBK_PREAMBLE, CSBK_RADIO_CHECK, INPUT_RATE_HZ, air::csbk_burst,
    privacy::MOTOROLA,
};

const TYPE_ID: &str = "dmr_data";
const BURSTS_PER_S: f64 = 1.0 / 0.06;
/// Announcements ahead of a message, long enough for a scanning or sleeping radio to stop on it.
const PREAMBLES: usize = 8;
const REQUEST: u8 = 0x80;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DmrMessageKind {
    #[default]
    Text,
    CallAlert,
    RadioCheck,
}

labelled! {
    DmrMessageKind {
        Text => "Text",
        CallAlert => "Call alert": "Asks a radio's user to call back",
        RadioCheck => "Radio check": "Asks a radio whether it is on",
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DmrDataSettings {
    #[serde(flatten)]
    pub station: Station,
    #[serde(flatten)]
    pub secrecy: Secrecy,
}

impl DmrDataSettings {
    fn form() -> Vec<SettingField> {
        let mut form = Station::form();
        form.extend(Secrecy::text_form());
        form
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct DmrMessage {
    kind: DmrMessageKind,
    call: DmrCallType,
    to: u32,
    format: TextFormat,
    delivery: TextDelivery,
    text: String,
}

impl Default for DmrMessage {
    fn default() -> Self {
        Self {
            kind: DmrMessageKind::default(),
            call: DmrCallType::default(),
            to: DEFAULT_TALKGROUP,
            format: TextFormat::default(),
            delivery: TextDelivery::default(),
            text: String::new(),
        }
    }
}

impl DmrMessage {
    /// Whether the message goes to a group, and its address; signalling is for one radio.
    fn addressed(&self) -> Result<(bool, u32), String> {
        match self.kind {
            DmrMessageKind::Text => addressed(self.call, self.to),
            _ => addressed(DmrCallType::Private, self.to),
        }
    }

    fn check(&self) -> Result<(), String> {
        self.addressed()?;
        if self.kind != DmrMessageKind::Text {
            return Ok(());
        }
        let units = self.text.encode_utf16().count();
        if self.text.trim().is_empty() {
            Err("nothing to send".to_owned())
        } else if units > MAX_TEXT {
            Err(format!("a text holds {MAX_TEXT} characters, got {units}"))
        } else {
            Ok(())
        }
    }

    fn bursts(
        &self,
        station: &Station,
        secret: &Secret,
        id: u16,
        mi: u32,
    ) -> Result<Vec<Vec<bool>>, String> {
        let (group, to) = self.addressed()?;
        let route = Route {
            color_code: station.color_code,
            group,
            to,
            from: station.my_id,
        };
        let signalling = |opcode, request| {
            vec![csbk_burst(
                route.color_code,
                [opcode, MOTOROLA, request, 0],
                [route.to, route.from],
            )]
        };
        let message = match self.kind {
            DmrMessageKind::Text => text_bursts(
                route,
                &TextMessage {
                    format: self.format,
                    confirmed: self.delivery == TextDelivery::Confirmed && !group,
                    text: &self.text,
                    id,
                },
                secret,
                mi,
            ),
            DmrMessageKind::CallAlert => signalling(CSBK_CALL_ALERT, 0),
            DmrMessageKind::RadioCheck => signalling(CSBK_RADIO_CHECK, REQUEST),
        };
        let data = u8::from(self.kind == DmrMessageKind::Text) << 7;
        let what = data | u8::from(route.group) << 6;
        let mut bursts: Vec<Vec<bool>> = (1..=PREAMBLES)
            .map(|sent| {
                let follow = PREAMBLES - sent + message.len();
                csbk_burst(
                    route.color_code,
                    [CSBK_PREAMBLE, 0, what, follow as u8],
                    [route.to, route.from],
                )
            })
            .collect();
        bursts.extend(message);
        Ok(bursts)
    }
}

impl Bursts for TxQueue<Vec<bool>> {
    fn next_burst(&mut self) -> Option<Vec<bool>> {
        self.pop()
    }
}

pub struct DmrDataModulator {
    station: Station,
    secret: Result<Secret, String>,
    indicators: Indicators,
    keyer: Keyer,
    queue: TxQueue<Vec<bool>>,
    sent: u16,
}

impl NativeModulator for DmrDataModulator {
    type Settings = DmrDataSettings;

    fn rate_hz() -> f64 {
        INPUT_RATE_HZ
    }

    fn new(settings: &DmrDataSettings) -> Result<Self, EncoderError> {
        settings_within(TYPE_ID, settings, DmrDataSettings::form)?;
        Ok(Self {
            station: settings.station.clone(),
            secret: settings.secrecy.text_secret(),
            indicators: Indicators::default(),
            keyer: Keyer::new(settings.station.framing(), settings.station.color_code),
            queue: TxQueue::lasting(TYPE_ID, BURSTS_PER_S, MAX_TEXT_S),
            sent: 0,
        })
    }
}

fn unsent(reason: impl Into<String>) -> EncoderError {
    EncoderError::message(TYPE_ID, reason)
}

impl Modulator for DmrDataModulator {
    fn submit(&mut self, payload: TxPayload) -> Result<(), EncoderError> {
        let message: DmrMessage = serde_json::from_slice(&payload.frame(TYPE_ID)?)
            .map_err(|error| unsent(error.to_string()))?;
        refused(TYPE_ID, self.station.refusal().as_ref())?;
        message.check().map_err(unsent)?;
        let secret = self.secret.as_ref().map_err(unsent)?;
        let bursts = message
            .bursts(&self.station, secret, self.sent, self.indicators.draw())
            .map_err(unsent)?;
        self.queue.accept(bursts.len())?;
        self.queue.extend(bursts);
        self.sent = self.sent.wrapping_add(1);
        Ok(())
    }

    fn generate(&mut self, out: &mut [Sample]) -> usize {
        self.keyer.generate(out, &mut self.queue)
    }
}

fn compose(message: &Value) -> Result<TxPayload, EncoderError> {
    let message = DmrMessage::deserialize(message).map_err(|error| unsent(error.to_string()))?;
    message.check().map_err(unsent)?;
    serde_json::to_vec(&message)
        .map(TxPayload::Frame)
        .map_err(|error| unsent(error.to_string()))
}

pub(crate) fn dmr_data_encoder() -> NativeEncoder<DmrDataSettings> {
    NativeEncoder::new::<DmrDataModulator>(
        EncoderBase {
            type_id: TYPE_ID,
            name: "DMR data",
            summary: "DMR text, call alert and radio check",
        },
        |_| BANDWIDTH_HZ,
    )
    .masked(|_| mask())
    .form(DmrDataSettings::form)
    .messages(message_form, compose)
}

fn message_form() -> Vec<SettingField> {
    let text = [DmrMessageKind::Text];
    vec![
        SettingField::new("kind", "Send", Control::choice::<DmrMessageKind>())
            .fallback(DmrMessageKind::default()),
        SettingField::new("call", "Call", Control::choice::<DmrCallType>())
            .fallback(DmrCallType::default())
            .when("kind", text),
        to_field().fallback(DEFAULT_TALKGROUP),
        SettingField::new("format", "Format", Control::choice::<TextFormat>())
            .title("Text service the other radio is set to")
            .fallback(TextFormat::default())
            .when("kind", text),
        SettingField::new("delivery", "Delivery", Control::choice::<TextDelivery>())
            .title("Private texts only")
            .fallback(TextDelivery::default())
            .when("kind", text),
        SettingField::new("text", "Text", Control::bounded_text("", MAX_TEXT, false))
            .fallback("")
            .when("kind", text),
    ]
}
