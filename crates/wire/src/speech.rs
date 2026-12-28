use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    ModelArtifact, ModelState,
    channel::{Control, ParamOption, SettingField},
    present::{Field, Unit, fields, number},
};

pub const SPEECH_MODELS_PREFIX: &str = "speech/v1";
pub const SPEECH_MODELS_URL: &str = "https://downloads.sdrmm.com/speech/v1";

#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    ToSchema,
)]
pub enum SpeechModel {
    /// NVIDIA Parakeet TDT 0.6B v3: 25 European languages, CC-BY-4.0.
    #[default]
    #[serde(rename = "parakeet-tdt-0.6b-v3")]
    ParakeetTdtV3,
    /// Parakeet v3 fine-tuned on air traffic control English, MIT on top of CC-BY-4.0.
    #[serde(rename = "parakeet-tdt-0.6b-v3-atc")]
    ParakeetTdtV3Atc,
    /// Cohere Transcribe 2 Nano, 450M parameters: 14 languages, Apache-2.0.
    #[serde(rename = "cohere-transcribe-2.0-nano")]
    CohereTranscribe2Nano,
    /// Cohere Transcribe 2, 2B parameters: 14 languages, Apache-2.0.
    #[serde(rename = "cohere-transcribe-2.0")]
    CohereTranscribe2,
}

impl SpeechModel {
    pub const ALL: [Self; 4] = [
        Self::ParakeetTdtV3,
        Self::ParakeetTdtV3Atc,
        Self::CohereTranscribe2Nano,
        Self::CohereTranscribe2,
    ];

    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::ParakeetTdtV3 => "parakeet-tdt-0.6b-v3",
            Self::ParakeetTdtV3Atc => "parakeet-tdt-0.6b-v3-atc",
            Self::CohereTranscribe2Nano => "cohere-transcribe-2.0-nano",
            Self::CohereTranscribe2 => "cohere-transcribe-2.0",
        }
    }

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::ParakeetTdtV3 => "Parakeet v3",
            Self::ParakeetTdtV3Atc => "Parakeet v3 ATC",
            Self::CohereTranscribe2Nano => "Cohere 2 Nano",
            Self::CohereTranscribe2 => "Cohere 2",
        }
    }

    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Self::ParakeetTdtV3 => "25 European languages",
            Self::ParakeetTdtV3Atc => "Air traffic control English",
            Self::CohereTranscribe2Nano => "14 languages",
            Self::CohereTranscribe2 => "14 languages, slower, more accurate",
        }
    }

    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|model| model.name() == name)
    }

    #[must_use]
    pub fn file_name(self) -> String {
        format!("{}.sdrmmnn", self.name())
    }

    #[must_use]
    pub fn url(self) -> String {
        format!("{SPEECH_MODELS_URL}/{}", self.file_name())
    }

    #[must_use]
    pub fn artifact(self) -> ModelArtifact {
        let (bytes, sha256) = match self {
            Self::ParakeetTdtV3 => (
                1_279_593_366,
                "5c419ee72b9ec4e24210c400a3ee7c4c94c68592fa006e7336a64443ce2da8d4",
            ),
            Self::ParakeetTdtV3Atc => (
                1_279_593_429,
                "00a1a21a242fa78b4c2ba252d87699e607925aa829397d446662d3143ea6c47a",
            ),
            Self::CohereTranscribe2Nano => (
                886_322_645,
                "f530042700a9e31fcd105387cf726a12483bcae19ed44792bde8b80f3359e1cb",
            ),
            Self::CohereTranscribe2 => (
                4_255_801_212,
                "62bd3311178d9037b0c1ee8c76cf30624c9e855d49dcac0a0ca8d02187695ec7",
            ),
        };
        ModelArtifact { bytes, sha256 }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SpeechModelStatus {
    pub model: SpeechModel,
    pub bytes: u64,
    #[serde(flatten)]
    pub state: ModelState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SpeechModelsResponse {
    pub models: Vec<SpeechModelStatus>,
}

/// A language a speech model is told to expect, where it takes one.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    ToSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum SpeechLanguage {
    /// The model tells the language from the speech itself.
    #[default]
    Auto,
    Arabic,
    Dutch,
    English,
    French,
    German,
    Greek,
    Italian,
    Japanese,
    Korean,
    Mandarin,
    Polish,
    Portuguese,
    Spanish,
    Vietnamese,
}

impl SpeechLanguage {
    pub const ALL: [Self; 15] = [
        Self::Auto,
        Self::Arabic,
        Self::Dutch,
        Self::English,
        Self::French,
        Self::German,
        Self::Greek,
        Self::Italian,
        Self::Japanese,
        Self::Korean,
        Self::Mandarin,
        Self::Polish,
        Self::Portuguese,
        Self::Spanish,
        Self::Vietnamese,
    ];

    /// The code a model knows this language by, or none where the model is to tell.
    #[must_use]
    pub fn code(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::Arabic => Some("ar"),
            Self::Dutch => Some("nl"),
            Self::English => Some("en"),
            Self::French => Some("fr"),
            Self::German => Some("de"),
            Self::Greek => Some("el"),
            Self::Italian => Some("it"),
            Self::Japanese => Some("ja"),
            Self::Korean => Some("ko"),
            Self::Mandarin => Some("zh"),
            Self::Polish => Some("pl"),
            Self::Portuguese => Some("pt"),
            Self::Spanish => Some("es"),
            Self::Vietnamese => Some("vi"),
        }
    }

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Arabic => "Arabic",
            Self::Dutch => "Dutch",
            Self::English => "English",
            Self::French => "French",
            Self::German => "German",
            Self::Greek => "Greek",
            Self::Italian => "Italian",
            Self::Japanese => "Japanese",
            Self::Korean => "Korean",
            Self::Mandarin => "Mandarin",
            Self::Polish => "Polish",
            Self::Portuguese => "Portuguese",
            Self::Spanish => "Spanish",
            Self::Vietnamese => "Vietnamese",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(default)]
pub struct TranscriberParams {
    pub model: SpeechModel,
    pub language: SpeechLanguage,
}

impl TranscriberParams {
    #[must_use]
    pub fn form() -> Vec<SettingField> {
        vec![
            SettingField::new(
                "model",
                "Model",
                Control::Choice {
                    options: SpeechModel::ALL
                        .into_iter()
                        .map(|model| ParamOption::new(model, model.label()).title(model.title()))
                        .collect(),
                },
            )
            .title("The speech model that writes the text"),
            SettingField::new(
                "language",
                "Language",
                Control::Choice {
                    options: SpeechLanguage::ALL
                        .into_iter()
                        .map(|language| ParamOption::new(language, language.label()))
                        .collect(),
                },
            )
            .title("The language the model is told to expect, where it takes one"),
        ]
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct TranscriberNode {
    #[serde(default)]
    pub settings: TranscriberParams,
}

/// A transcriber's work so far, with the readouts its face shows.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct TranscriberStatus {
    pub node: String,
    pub model: SpeechModel,
    #[serde(default)]
    pub language: SpeechLanguage,
    pub queued: u64,
    pub done: u64,
    pub dropped: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub took_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub readouts: Vec<Field>,
}

impl TranscriberStatus {
    #[must_use]
    pub fn with_readouts(mut self) -> Self {
        self.readouts = fields(&[
            (
                "queued",
                "Queued",
                number(Some(self.queued as f64), Unit::None, 0),
            ),
            (
                "done",
                "Done",
                number(Some(self.done as f64), Unit::None, 0),
            ),
            (
                "dropped",
                "Dropped",
                number(Some(self.dropped as f64), Unit::None, 0),
            ),
            (
                "took",
                "Took",
                number(
                    Some(self.took_ms.unwrap_or(0) as f64 / 1_000.0),
                    Unit::Seconds,
                    1,
                ),
            ),
        ]);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_model_downloads_from_the_speech_prefix() {
        for model in SpeechModel::ALL {
            assert!(model.url().starts_with(SPEECH_MODELS_URL));
            assert!(SPEECH_MODELS_URL.ends_with(SPEECH_MODELS_PREFIX));
            assert_eq!(SpeechModel::from_name(model.name()), Some(model));
        }
    }

    #[test]
    fn the_face_keeps_every_readout_before_the_first_call() {
        let status = TranscriberStatus::default().with_readouts();
        let keys: Vec<&str> = status.readouts.iter().map(|f| f.key.as_str()).collect();
        assert_eq!(keys, ["queued", "done", "dropped", "took"]);
    }

    #[test]
    fn the_language_dropdown_offers_auto_and_every_language() {
        let form = TranscriberParams::form();
        let Control::Choice { options } = &form[1].control else {
            panic!("language is a dropdown");
        };
        assert_eq!(options.len(), SpeechLanguage::ALL.len());
        assert_eq!(SpeechLanguage::default().code(), None);
        assert_eq!(SpeechLanguage::German.code(), Some("de"));
    }

    #[test]
    fn the_model_dropdown_offers_every_model() {
        let form = TranscriberParams::form();
        let Control::Choice { options } = &form[0].control else {
            panic!("model is a dropdown");
        };
        assert_eq!(options.len(), SpeechModel::ALL.len());
    }
}
