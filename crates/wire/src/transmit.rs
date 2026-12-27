use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::base64;
use crate::voice_chat::{
    DEFAULT_VOX_HANG_MS, DEFAULT_VOX_THRESHOLD_DB, SendMode, VoiceGateSettings,
};

pub const DEFAULT_TRANSMIT_TIMEOUT_S: u32 = 180;
pub const MAX_TRANSMIT_TIMEOUT_S: u32 = 3_600;
pub const DEFAULT_TRANSMIT_LEVEL_DB: f64 = -3.0;
pub const MIN_TRANSMIT_LEVEL_DB: f64 = -60.0;
pub const MICROPHONE_RATE_HZ: u32 = 48_000;
pub const MAX_MICROPHONE_FRAME: usize = 4_800;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default)]
pub struct TransmitSettings {
    /// Where the signal lands on the air. Unset, an encoder sits on the radio's centre and a
    /// lane where it was received.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frequency_hz: Option<f64>,
    /// Digital drive below full scale.
    pub level_db: f64,
    /// The longest one transmission may last before the transmitter disarms itself.
    pub timeout_s: u32,
}

impl Default for TransmitSettings {
    fn default() -> Self {
        Self {
            frequency_hz: None,
            level_db: DEFAULT_TRANSMIT_LEVEL_DB,
            timeout_s: DEFAULT_TRANSMIT_TIMEOUT_S,
        }
    }
}

impl TransmitSettings {
    #[must_use]
    pub fn problem(&self) -> Option<String> {
        if let Some(frequency_hz) = self.frequency_hz
            && !(frequency_hz.is_finite() && frequency_hz > 0.0)
        {
            return Some(format!("frequency {frequency_hz} Hz is not a frequency"));
        }
        if !(MIN_TRANSMIT_LEVEL_DB..=0.0).contains(&self.level_db) {
            return Some(format!(
                "level {} dB outside {MIN_TRANSMIT_LEVEL_DB} to 0 dB",
                self.level_db
            ));
        }
        if !(1..=MAX_TRANSMIT_TIMEOUT_S).contains(&self.timeout_s) {
            return Some(format!(
                "timeout {} s outside 1 to {MAX_TRANSMIT_TIMEOUT_S} s",
                self.timeout_s
            ));
        }
        None
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct TransmitNode {
    #[serde(flatten)]
    pub settings: TransmitSettings,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct EncoderNode {
    pub encoder_type: String,
    /// The encoder's own settings object, absent fields taking its defaults.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    #[schema(value_type = std::collections::BTreeMap<String, Value>)]
    pub settings: Value,
    /// What a voice encoder's audio runs through before it is modulated.
    #[serde(default, skip_serializing_if = "crate::AudioProcessing::is_off")]
    pub audio: crate::AudioProcessing,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(from = "MicrophoneSaved")]
pub struct MicrophoneNode {
    /// The microphone by name, None for the system default. A browser salts device ids per
    /// origin, so a name is what lasts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<String>,
    /// What keys the microphone: the key, the voice, or nothing.
    pub send: SendMode,
    /// Peak level, in dB below full scale, that opens the voice key.
    pub threshold_db: f64,
    /// How long the voice key stays open after the level falls.
    pub hang_ms: u32,
    #[serde(skip_serializing_if = "crate::AudioProcessing::is_off")]
    pub audio: crate::AudioProcessing,
}

impl Default for MicrophoneNode {
    fn default() -> Self {
        Self::from(MicrophoneSaved::default())
    }
}

impl MicrophoneNode {
    #[must_use]
    pub fn gate(&self) -> VoiceGateSettings {
        VoiceGateSettings {
            mode: self.send,
            threshold_db: self.threshold_db,
            hang_ms: self.hang_ms,
            ..VoiceGateSettings::default()
        }
    }

    #[must_use]
    pub fn valid(&self) -> bool {
        self.gate().valid()
            && self.input.as_ref().is_none_or(|name| {
                !name.is_empty() && name.chars().count() <= crate::MAX_AUDIO_DEVICE_LEN
            })
    }
}

/// A microphone as saved, including the `vox` flag older workspaces hold in place of `send`.
#[derive(Deserialize)]
#[serde(default)]
struct MicrophoneSaved {
    input: Option<String>,
    send: Option<SendMode>,
    vox: Option<bool>,
    threshold_db: f64,
    hang_ms: u32,
    audio: crate::AudioProcessing,
}

impl Default for MicrophoneSaved {
    fn default() -> Self {
        Self {
            input: None,
            send: None,
            vox: None,
            threshold_db: DEFAULT_VOX_THRESHOLD_DB,
            hang_ms: DEFAULT_VOX_HANG_MS,
            audio: crate::AudioProcessing::default(),
        }
    }
}

impl From<MicrophoneSaved> for MicrophoneNode {
    fn from(saved: MicrophoneSaved) -> Self {
        let send = saved.send.unwrap_or(match saved.vox {
            Some(true) => SendMode::VoiceActivity,
            _ => SendMode::PushToTalk,
        });
        Self {
            input: saved.input,
            send,
            threshold_db: saved.threshold_db,
            hang_ms: saved.hang_ms,
            audio: saved.audio,
        }
    }
}

/// The samples of one `Speak` command: base64 of mono 16-bit little-endian PCM at
/// `MICROPHONE_RATE_HZ`. `None` when it is malformed or longer than `MAX_MICROPHONE_FRAME`.
#[must_use]
pub fn microphone_pcm(encoded: &str) -> Option<Vec<f32>> {
    if encoded.len() > MAX_MICROPHONE_FRAME * 2 * 4 / 3 + 4 {
        return None;
    }
    let octets = base64::decode(encoded)?;
    let (pairs, odd) = octets.as_chunks::<2>();
    if !odd.is_empty() || pairs.len() > MAX_MICROPHONE_FRAME {
        return None;
    }
    Some(
        pairs
            .iter()
            .map(|pair| f32::from(i16::from_le_bytes(*pair)) / 32_768.0)
            .collect(),
    )
}

/// What `microphone_pcm` reads back, as a client writes it.
#[must_use]
pub fn encode_microphone_pcm(pcm: &[f32]) -> String {
    let octets: Vec<u8> = pcm
        .iter()
        .flat_map(|sample| ((sample.clamp(-1.0, 1.0) * 32_767.0).round() as i16).to_le_bytes())
        .collect();
    base64::encode(&octets)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum TransmitAction {
    Arm,
    Disarm,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct EncoderMessage {
    /// One message, shaped by the form its encoder declares.
    #[schema(value_type = std::collections::BTreeMap<String, Value>)]
    pub message: Value,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TransmitPhase {
    /// Armed and waiting for its source.
    #[default]
    Idle,
    OnAir,
}

/// The worst the latest transmission came to its mode's emission mask.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct MaskReport {
    /// How far below the mask it stayed; negative once over it.
    pub margin_db: f64,
    /// Where, from the carrier.
    pub offset_hz: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct TransmitStatus {
    pub node: String,
    pub phase: TransmitPhase,
    pub frequency_hz: f64,
    pub sample_rate: f64,
    pub settings: TransmitSettings,
    /// Samples handed to the radio since arming.
    pub samples: u64,
    pub bursts: u64,
    /// Times the source ran dry in the middle of a transmission.
    pub underruns: u64,
    /// Peak drive of the latest transmission, in dB below full scale.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_db: Option<f32>,
    /// The width that holds 99 % of the latest transmission's power.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occupied_hz: Option<f64>,
    /// The width the encoder's mode is meant to stay inside.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_hz: Option<f64>,
    /// The latest transmission against the encoder's emission mask.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask: Option<MaskReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The array the transmitter is spread over, when it sends through one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub array: Option<crate::transmit_array::TransmitArrayStatus>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice_chat::MAX_VOX_HANG_MS;

    #[test]
    fn settings_default_to_a_backed_off_level_and_refuse_what_they_cannot_hold() {
        let settings: TransmitSettings = serde_json::from_str("{}").expect("defaults");
        assert_eq!(settings, TransmitSettings::default());
        assert_eq!(settings.problem(), None);
        for bad in [
            TransmitSettings {
                level_db: 1.0,
                ..TransmitSettings::default()
            },
            TransmitSettings {
                timeout_s: 0,
                ..TransmitSettings::default()
            },
            TransmitSettings {
                frequency_hz: Some(-5.0),
                ..TransmitSettings::default()
            },
        ] {
            assert!(bad.problem().is_some(), "{bad:?}");
        }
    }

    #[test]
    fn an_encoder_without_settings_stores_none() {
        let node: EncoderNode =
            serde_json::from_value(serde_json::json!({"encoder_type": "nfm"})).expect("parsed");
        assert!(node.settings.is_null());
        assert_eq!(
            serde_json::to_value(&node).expect("json"),
            serde_json::json!({"encoder_type": "nfm"})
        );
    }

    #[test]
    fn spoken_samples_survive_the_command_and_a_malformed_one_is_dropped() {
        for len in [0usize, 1, 2, 3, 4, 960] {
            let pcm: Vec<f32> = (0..len).map(|n| (n as f32 / 7.0).sin() * 0.9).collect();
            let encoded = encode_microphone_pcm(&pcm);
            assert_eq!(encoded.len() % 4, 0, "{len} samples");
            let back = microphone_pcm(&encoded).expect("decoded");
            assert_eq!(back.len(), len);
            for (sent, got) in pcm.iter().zip(&back) {
                assert!((sent - got).abs() < 1e-4, "{sent} came back {got}");
            }
        }
        assert_eq!(encode_microphone_pcm(&[0.0, 1.0]), "AAD/fw==");
        assert_eq!(
            microphone_pcm("AAD/fw=="),
            Some(vec![0.0, 32_767.0 / 32_768.0])
        );
        for malformed in ["AAD", "AA*/fw==", "AAAA====", "AA=="] {
            assert_eq!(microphone_pcm(malformed), None, "{malformed}");
        }
        let long = encode_microphone_pcm(&vec![0.0; MAX_MICROPHONE_FRAME + 1]);
        assert_eq!(microphone_pcm(&long), None, "too long a frame");
        let most = encode_microphone_pcm(&vec![0.0; MAX_MICROPHONE_FRAME]);
        assert_eq!(
            microphone_pcm(&most).map(|pcm| pcm.len()),
            Some(MAX_MICROPHONE_FRAME)
        );
    }

    #[test]
    fn a_microphone_defaults_to_the_key_and_refuses_a_voice_key_out_of_range() {
        let node: MicrophoneNode = serde_json::from_str("{}").expect("defaults");
        assert_eq!(node, MicrophoneNode::default());
        assert_eq!(node.send, SendMode::PushToTalk);
        assert!(node.valid());
        for bad in [
            MicrophoneNode {
                threshold_db: 3.0,
                ..MicrophoneNode::default()
            },
            MicrophoneNode {
                hang_ms: MAX_VOX_HANG_MS + 1,
                ..MicrophoneNode::default()
            },
            MicrophoneNode {
                input: Some(String::new()),
                ..MicrophoneNode::default()
            },
            MicrophoneNode {
                input: Some("x".repeat(crate::MAX_AUDIO_DEVICE_LEN + 1)),
                ..MicrophoneNode::default()
            },
        ] {
            assert!(!bad.valid(), "{bad:?}");
        }
    }

    #[test]
    fn a_microphone_keeps_the_input_it_was_given() {
        let node: MicrophoneNode =
            serde_json::from_str(r#"{"input": "USB microphone"}"#).expect("json");
        assert!(node.valid());
        assert_eq!(node.input.as_deref(), Some("USB microphone"));
        let saved = serde_json::to_value(&node).expect("json");
        assert_eq!(saved["input"], "USB microphone");
    }

    #[test]
    fn actions_name_what_they_do() {
        assert_eq!(
            serde_json::to_value(TransmitAction::Arm).expect("json"),
            serde_json::json!({"do": "arm"})
        );
    }
}
