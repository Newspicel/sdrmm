use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use utoipa::ToSchema;

use crate::{EventKind, SettingField};

/// What an encoder turns into a signal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum EncoderInput {
    /// An audio wire, keyed by a microphone.
    #[default]
    Audio,
    /// Messages the operator fills into the `message` form and sends.
    Message,
}

/// One corner of an emission mask: the most the emission may reach `offset_hz` either side of
/// the mask's centre, in dB against its strongest stretch of the reference bandwidth (dBsd).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct MaskPoint {
    pub offset_hz: f64,
    pub limit_db: f64,
}

/// How far a mode's emission may spread, after ITU-R SM.1541: a limit in dBsd that runs
/// straight between corners, holds past the last one, and steps where two share an offset.
/// Advisory only; it makes no claim of regulatory compliance.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct EmissionMask {
    /// Where the mask's centre sits from the carrier, off it for a single sideband.
    #[serde(default)]
    pub center_hz: f64,
    /// The width each level, and the in-band reference, is measured over.
    pub reference_hz: f64,
    /// Nearest offset first.
    pub points: Vec<MaskPoint>,
}

/// One mode the server can transmit, built in or loaded as a plugin.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct EncoderDescriptor {
    pub type_id: String,
    pub name: String,
    #[serde(default)]
    pub summary: String,
    /// The baseband rate the encoder produces.
    pub rate_hz: f64,
    /// The width the signal stays inside at the default settings.
    pub bandwidth_hz: f64,
    /// The emission mask at the default settings. Absent, a generic one around the width.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask: Option<EmissionMask>,
    /// The streams it makes at once, each for a transmit lane of its own.
    #[serde(default = "one_stream")]
    pub streams: u32,
    #[serde(default)]
    pub input: EncoderInput,
    /// The form of one message, in order. Only a message encoder has one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub message: Vec<SettingField>,
    /// The event kinds it answers with a filled message. Only a message encoder has any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answers: Vec<EventKind>,
    /// The form an encoder node renders for its settings, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settings: Vec<SettingField>,
    /// What a fresh encoder starts on.
    #[serde(default = "empty_object")]
    #[schema(value_type = std::collections::BTreeMap<String, Value>)]
    pub defaults: Value,
}

impl Default for EncoderDescriptor {
    fn default() -> Self {
        Self {
            type_id: String::new(),
            name: String::new(),
            summary: String::new(),
            rate_hz: 0.0,
            bandwidth_hz: 0.0,
            mask: None,
            streams: one_stream(),
            input: EncoderInput::default(),
            message: Vec::new(),
            answers: Vec::new(),
            settings: Vec::new(),
            defaults: empty_object(),
        }
    }
}

const fn one_stream() -> u32 {
    1
}

fn empty_object() -> Value {
    Value::Object(Map::new())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct EncoderTypesResponse {
    pub types: Vec<EncoderDescriptor>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_descriptor_takes_audio_and_starts_on_no_settings() {
        let back: EncoderDescriptor = serde_json::from_value(serde_json::json!({
            "type_id": "probe",
            "name": "Probe",
            "rate_hz": 48_000.0,
            "bandwidth_hz": 2_000.0,
        }))
        .expect("descriptor");
        assert_eq!(back.input, EncoderInput::Audio);
        assert!(back.message.is_empty());
        assert!(back.answers.is_empty());
        assert_eq!(back.defaults, serde_json::json!({}));
        assert_eq!(back.mask, None);
    }

    #[test]
    fn a_mask_round_trips_and_centres_on_the_carrier_by_default() {
        let back: EmissionMask = serde_json::from_value(serde_json::json!({
            "reference_hz": 100.0,
            "points": [{"offset_hz": 0.0, "limit_db": 0.0}, {"offset_hz": 5_000.0, "limit_db": -30.0}],
        }))
        .expect("mask");
        assert_eq!(back.center_hz, 0.0);
        assert_eq!(back.points[1].limit_db, -30.0);
        let again: EmissionMask =
            serde_json::from_value(serde_json::to_value(&back).expect("json")).expect("mask");
        assert_eq!(again, back);
    }
}
