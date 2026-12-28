//! Cohere Transcribe 2: a conformer encoder and a Transformer decoder that writes the text.

pub(super) mod chunks;
mod decoder;
mod encoder;
mod layers;
mod load;

#[cfg(test)]
mod tests;

use self::{
    chunks::{chunks, join},
    decoder::Decoder,
    encoder::Encoder,
    layers::Linear,
};
use super::{
    SpeechError, Weights,
    mel::LogMel,
    model::SAMPLE_RATE_HZ,
    tensors::{Tensors, index_of},
    vocab::Vocab,
};
use crate::math::vector::Vector;

pub(super) const KIND: &str = "cohere-asr";

/// What the model is asked to write.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Style<'a> {
    /// A language code the model knows; none lets the model tell.
    pub language: Option<&'a str>,
    /// Without fillers and repeats, rather than word for word.
    pub clean: bool,
}

/// A Cohere Transcribe 2 recogniser, its large matrices read in place from the model bytes.
pub struct Cohere {
    bytes: Weights,
    vector: Vector,
    bands: usize,
    hop: usize,
    mel: LogMel,
    encoder: Encoder,
    bridge: Linear,
    decoder: Decoder,
    prompt: Vec<usize>,
    verbatim: usize,
    clean: usize,
    any_language: usize,
    languages: Vec<(String, usize)>,
    vocab: Vocab,
}

impl Cohere {
    pub fn load(bytes: impl Into<Weights>) -> Result<Self, SpeechError> {
        let bytes = bytes.into();
        let index = index_of(&bytes, KIND, "Cohere Transcribe")?;
        let tensors = Tensors::new(&bytes, &index)?;
        let bands = tensors.number("mel_bands")?;
        let stft = (
            tensors.number("n_fft")?,
            tensors.number("win_length")?,
            tensors.number("hop_length")?,
        );
        let preemphasis = tensors.number("preemphasis")?;
        if stft.0 == 0 || stft.1 == 0 || stft.1 > stft.0 || stft.2 == 0 {
            return Err(SpeechError::Model("invalid STFT parameters".into()));
        }
        let model = Self {
            vector: Vector::detect(),
            bands,
            hop: stft.2,
            mel: LogMel::new(SAMPLE_RATE_HZ, bands, stft, preemphasis),
            encoder: tensors.cohere_encoder()?,
            bridge: tensors.bridge()?,
            decoder: tensors.cohere_decoder()?,
            prompt: tensors.numbers("prompt")?,
            verbatim: tensors.number("verbatim")?,
            clean: tensors.number("clean")?,
            any_language: tensors.number("any_language")?,
            languages: languages(tensors.text("languages")?)?,
            vocab: Vocab::parse(tensors.text("vocab")?),
            bytes: Vec::new().into(),
        };
        if !model.shapes_fit() {
            return Err(SpeechError::Model(
                "tensor shapes do not fit together".into(),
            ));
        }
        Ok(Self { bytes, ..model })
    }

    /// Every size and token `transcribe` indexes by, checked once so a malformed model fails
    /// at load.
    fn shapes_fit(&self) -> bool {
        let vocab = self.vocab.len();
        let tokens_fit = self
            .prompt
            .iter()
            .chain([&self.verbatim, &self.clean, &self.any_language])
            .chain(self.languages.iter().map(|(_, token)| token))
            .all(|&token| token < vocab);
        let width = self.bridge.matrix.cols;
        tokens_fit
            && self.hop > 0
            && self.encoder.fits(self.bands)
            && self.bridge.fits(self.encoder.width(), width)
            && self.decoder.fits(width, vocab)
    }

    /// The language codes `Style::language` takes.
    pub fn languages(&self) -> impl Iterator<Item = &str> {
        self.languages.iter().map(|(code, _)| code.as_str())
    }

    /// The text spoken in `pcm`, mono at [`SAMPLE_RATE_HZ`], in any language the model knows,
    /// word for word, computed on up to `threads` threads.
    pub fn transcribe(&self, pcm: &[f32], threads: usize) -> Result<String, SpeechError> {
        self.transcribe_as(pcm, threads, Style::default())
    }

    pub fn transcribe_as(
        &self,
        pcm: &[f32],
        threads: usize,
        style: Style<'_>,
    ) -> Result<String, SpeechError> {
        let prompt = self.prompt_for(style)?;
        let texts = chunks(pcm)
            .into_iter()
            .map(|chunk| Ok(self.vocab.decode(&self.tokens(chunk, &prompt, threads)?)))
            .collect::<Result<Vec<_>, SpeechError>>()?;
        Ok(join(&texts))
    }

    pub(super) fn prompt_for(&self, style: Style<'_>) -> Result<Vec<usize>, SpeechError> {
        let language = match style.language {
            None => self.any_language,
            Some(code) => self
                .languages
                .iter()
                .find(|(known, _)| known == code)
                .map(|&(_, token)| token)
                .ok_or_else(|| SpeechError::Model(format!("no language {code}")))?,
        };
        let mode = if style.clean {
            self.clean
        } else {
            self.verbatim
        };
        Ok(self
            .prompt
            .iter()
            .copied()
            .chain([mode, language])
            .collect())
    }

    pub(super) fn tokens(
        &self,
        pcm: &[f32],
        prompt: &[usize],
        threads: usize,
    ) -> Result<Vec<usize>, SpeechError> {
        if pcm.len() < 2 * self.hop {
            return Ok(Vec::new());
        }
        let (encoded, time) = self.encode(pcm, threads)?;
        let bridged = self.bridge.apply(&self.bytes, &encoded, time, threads);
        Ok(self
            .decoder
            .decode(&self.bytes, self.vector, &bridged, time, prompt, threads))
    }

    /// The encoder's normalised output frames and how many there are.
    pub(super) fn encode(
        &self,
        pcm: &[f32],
        threads: usize,
    ) -> Result<(Vec<f32>, usize), SpeechError> {
        let features = self.mel.features(pcm)?;
        Ok(self
            .encoder
            .run(&self.bytes, self.vector, &features, self.bands, threads))
    }
}

/// `code:token` pairs, comma separated.
fn languages(text: &str) -> Result<Vec<(String, usize)>, SpeechError> {
    text.split(',')
        .map(|pair| {
            let (code, token) = pair
                .split_once(':')
                .ok_or_else(|| SpeechError::Model("languages are not code:token pairs".into()))?;
            let token = token
                .trim()
                .parse()
                .map_err(|_| SpeechError::Model("a language token is not a number".into()))?;
            Ok((code.trim().to_owned(), token))
        })
        .collect()
}
