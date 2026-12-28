use super::{Cohere, Parakeet, SpeechError, Style, Weights, cohere, model};
use crate::math::neural::Graph;

/// A speech model of either family, picked by what its file says it holds.
pub enum Recogniser {
    Parakeet(Box<Parakeet>),
    Cohere(Box<Cohere>),
}

impl Recogniser {
    pub fn load(bytes: impl Into<Weights>) -> Result<Self, SpeechError> {
        let bytes = bytes.into();
        let kind = Graph::index(&bytes)?.meta("model").map(str::to_owned);
        match kind.as_deref() {
            Some(model::KIND) => Parakeet::load(bytes).map(|model| Self::Parakeet(Box::new(model))),
            Some(cohere::KIND) => Cohere::load(bytes).map(|model| Self::Cohere(Box::new(model))),
            _ => Err(SpeechError::Model("not a speech model".into())),
        }
    }

    /// The text spoken in `pcm`, mono at [`super::SAMPLE_RATE_HZ`], on up to `threads` threads.
    pub fn transcribe(&self, pcm: &[f32], threads: usize) -> Result<String, SpeechError> {
        match self {
            Self::Parakeet(model) => model.transcribe(pcm, threads),
            Self::Cohere(model) => model.transcribe(pcm, threads),
        }
    }

    /// The codes [`Self::transcribe_in`] takes, empty for a model that tells the language itself.
    pub fn languages(&self) -> Vec<&str> {
        match self {
            Self::Parakeet(_) => Vec::new(),
            Self::Cohere(model) => model.languages().collect(),
        }
    }

    /// The text spoken in `pcm`, read as `language` where the model takes a language, or in
    /// whatever it hears when none is given.
    pub fn transcribe_in(
        &self,
        pcm: &[f32],
        threads: usize,
        language: Option<&str>,
    ) -> Result<String, SpeechError> {
        match (self, language) {
            (Self::Parakeet(model), None) => model.transcribe(pcm, threads),
            (Self::Parakeet(_), Some(code)) => Err(SpeechError::Model(format!(
                "this model tells the language itself, it cannot be told {code}"
            ))),
            (Self::Cohere(model), _) => model.transcribe_as(
                pcm,
                threads,
                Style {
                    language,
                    clean: false,
                },
            ),
        }
    }
}
