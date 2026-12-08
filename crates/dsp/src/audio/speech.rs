//! Speech to text with a Parakeet TDT transducer or Cohere Transcribe 2, the model handed in
//! as bytes.

mod attention;
mod cohere;
mod conformer;
mod matmul;
mod mel;
mod model;
mod rate;
mod recogniser;
mod subsample;
mod tensor;
mod tensors;
mod transducer;
mod vocab;

#[cfg(test)]
mod tests;

pub use cohere::{Cohere, Style};
pub use model::{Parakeet, SAMPLE_RATE_HZ};
pub use rate::to_model_rate;
pub use recogniser::Recogniser;

#[cfg(test)]
pub(crate) use matmul::widen as half_to_single;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SpeechError {
    #[error("speech model: {0}")]
    Model(String),
    #[error("speech audio: {0}")]
    Audio(String),
}

impl From<crate::math::neural::NetError> for SpeechError {
    fn from(error: crate::math::neural::NetError) -> Self {
        Self::Model(error.to_string())
    }
}
