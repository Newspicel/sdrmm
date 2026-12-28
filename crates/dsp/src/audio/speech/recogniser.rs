use super::{Cohere, Parakeet, SpeechError, Weights, cohere, model};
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
}
