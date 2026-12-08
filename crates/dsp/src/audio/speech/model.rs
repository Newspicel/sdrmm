use super::{
    SpeechError,
    attention::{Attention, relative_positions},
    conformer::{Block, ConvModule, FeedForward, Pass},
    matmul::{HalfMatrix, matmul},
    mel::LogMel,
    subsample::{Activation, Subsampling},
    tensor::add_rows,
    tensors::{Tensors, index_of},
    transducer::{Lstm, Transducer},
    vocab::Vocab,
};
use crate::math::vector::Vector;

/// The rate a model hears; callers resample clips to it.
pub const SAMPLE_RATE_HZ: u32 = 16_000;
pub(super) const KIND: &str = "parakeet-tdt";
/// The longest stretch run through the encoder at once, which keeps attention memory bounded.
const MAX_CHUNK_SAMPLES: usize = 30 * SAMPLE_RATE_HZ as usize;

/// A Parakeet TDT speech recogniser, its large matrices read in place from the model bytes.
pub struct Parakeet {
    bytes: Vec<u8>,
    vector: Vector,
    bands: usize,
    stft: (usize, usize, usize),
    preemphasis: f32,
    subsampling: Subsampling,
    blocks: Vec<Block>,
    projector: HalfMatrix,
    projector_bias: Vec<f32>,
    transducer: Transducer,
    vocab: Vocab,
}

impl Parakeet {
    pub fn load(bytes: Vec<u8>) -> Result<Self, SpeechError> {
        let index = index_of(&bytes, KIND, "Parakeet TDT")?;
        let tensors = Tensors::new(&bytes, &index)?;
        let model = Self {
            vector: Vector::detect(),
            bands: tensors.number("mel_bands")?,
            stft: (
                tensors.number("n_fft")?,
                tensors.number("win_length")?,
                tensors.number("hop_length")?,
            ),
            preemphasis: tensors.number("preemphasis")?,
            subsampling: tensors.subsampling(Activation::Relu)?,
            blocks: (0..tensors.number::<usize>("layers")?)
                .map(|layer| tensors.block(layer))
                .collect::<Result<_, _>>()?,
            projector: tensors.half("encoder_projector.weight")?,
            projector_bias: tensors.floats("encoder_projector.bias")?,
            transducer: tensors.transducer()?,
            vocab: Vocab::parse(tensors.text("vocab")?),
            bytes: Vec::new(),
        };
        if !model.shapes_fit() {
            return Err(SpeechError::Model(
                "tensor shapes do not fit together".into(),
            ));
        }
        if model.vocab.len() != model.transducer.blank {
            return Err(SpeechError::Model(
                "vocabulary does not match the joint".into(),
            ));
        }
        Ok(Self { bytes, ..model })
    }

    /// Every size `transcribe` indexes by, checked once so a malformed model fails at load.
    fn shapes_fit(&self) -> bool {
        self.subsampling.fits(self.bands)
            && self.blocks.iter().all(block_fits)
            && transducer_fits(&self.transducer, self.projector.cols)
    }

    /// The text spoken in `pcm`, mono at [`SAMPLE_RATE_HZ`], computed on up to `threads` threads.
    pub fn transcribe(&self, pcm: &[f32], threads: usize) -> Result<String, SpeechError> {
        let chunks = pcm.len().div_ceil(MAX_CHUNK_SAMPLES).max(1);
        let len = pcm.len().div_ceil(chunks).max(1);
        let mut words = Vec::new();
        for chunk in pcm.chunks(len) {
            let text = self.transcribe_chunk(chunk, threads)?;
            if !text.is_empty() {
                words.push(text);
            }
        }
        Ok(words.join(" "))
    }

    fn transcribe_chunk(&self, pcm: &[f32], threads: usize) -> Result<String, SpeechError> {
        Ok(self.vocab.decode(&self.tokens(pcm, threads)?))
    }

    pub(super) fn tokens(&self, pcm: &[f32], threads: usize) -> Result<Vec<usize>, SpeechError> {
        if pcm.len() < 2 * self.stft.2 {
            return Ok(Vec::new());
        }
        let (encoded, time) = self.encode(pcm, threads)?;
        let width = self.projector.cols;
        let mut projected = vec![0.0; time * width];
        matmul(
            &self.bytes,
            &self.projector,
            &encoded,
            time,
            &mut projected,
            threads,
        );
        add_rows(&mut projected, &self.projector_bias);
        Ok(self
            .transducer
            .decode(&self.bytes, self.vector, &projected, time))
    }

    /// The encoder's output frames and how many there are.
    pub(super) fn encode(
        &self,
        pcm: &[f32],
        threads: usize,
    ) -> Result<(Vec<f32>, usize), SpeechError> {
        let mut mel = LogMel::new(SAMPLE_RATE_HZ, self.bands, self.stft, self.preemphasis);
        let features = mel.features(pcm)?;
        let (mut hidden, time) =
            self.subsampling
                .run(&self.bytes, self.vector, &features, self.bands, threads);
        let positions = relative_positions(time, self.subsampling.linear.cols);
        let pass = Pass {
            bytes: &self.bytes,
            vector: self.vector,
            positions: &positions,
            time,
            threads,
        };
        for block in &self.blocks {
            block.run(&pass, &mut hidden);
        }
        Ok((hidden, time))
    }
}

fn block_fits(block: &Block) -> bool {
    let (attention, conv) = (&block.attention, &block.conv);
    attention.heads >= 1
        && attention.query.cols.is_multiple_of(attention.heads)
        && conv.depthwise_bias.len() == conv.project.depth
        && conv.depthwise.len() == conv.kernel * conv.depthwise_bias.len()
}

fn transducer_fits(transducer: &Transducer, encoded_width: usize) -> bool {
    let hidden = transducer.hidden;
    let outputs = transducer.blank + 1 + transducer.durations.len();
    transducer.embedding.depth > transducer.blank
        && !transducer.durations.is_empty()
        && encoded_width == hidden
        && transducer.projector.len() == hidden * hidden
        && transducer.joint.len() == hidden * outputs
        && transducer
            .layers
            .iter()
            .all(|lstm| lstm.weight.len() == 8 * hidden * hidden && lstm.bias.len() == 4 * hidden)
}

impl Tensors<'_> {
    fn block(&self, layer: usize) -> Result<Block, SpeechError> {
        let at = |name: &str| format!("layers.{layer}.{name}");
        let feed_forward = |name: &str| -> Result<FeedForward, SpeechError> {
            Ok(FeedForward {
                up: self.half(&at(&format!("{name}.up")))?,
                down: self.half(&at(&format!("{name}.down")))?,
            })
        };
        let depthwise = self.floats(&at("conv.depthwise.weight"))?;
        let depthwise_bias = self.floats(&at("conv.depthwise.bias"))?;
        Ok(Block {
            feed_forward1: feed_forward("feed_forward1")?,
            attention: Attention {
                query: self.half(&at("attention.query"))?,
                key: self.half(&at("attention.key"))?,
                value: self.half(&at("attention.value"))?,
                output: self.half(&at("attention.output"))?,
                position: self.half(&at("attention.position"))?,
                bias_u: self.floats(&at("attention.bias_u"))?,
                bias_v: self.floats(&at("attention.bias_v"))?,
                heads: self.number("heads")?,
            },
            conv: ConvModule {
                expand: self.half(&at("conv.expand"))?,
                kernel: depthwise.len() / depthwise_bias.len().max(1),
                depthwise,
                depthwise_bias,
                project: self.half(&at("conv.project"))?,
                expand_bias: None,
                project_bias: None,
            },
            feed_forward2: feed_forward("feed_forward2")?,
            norm_feed_forward1: self.norm(&at("norm_feed_forward1"))?,
            norm_attention: self.norm(&at("norm_attention"))?,
            norm_conv: self.norm(&at("norm_conv"))?,
            norm_feed_forward2: self.norm(&at("norm_feed_forward2"))?,
            norm_out: self.norm(&at("norm_out"))?,
        })
    }

    fn transducer(&self) -> Result<Transducer, SpeechError> {
        let embedding = self.half("decoder.embedding")?;
        let durations = self.numbers("durations")?;
        Ok(Transducer {
            layers: (0..self.number::<usize>("decoder_layers")?)
                .map(|layer| {
                    Ok(Lstm {
                        weight: self.floats(&format!("decoder.lstm.{layer}.weight"))?,
                        bias: self.floats(&format!("decoder.lstm.{layer}.bias"))?,
                    })
                })
                .collect::<Result<_, SpeechError>>()?,
            hidden: embedding.cols,
            embedding,
            projector: self.floats("decoder.projector.weight")?,
            projector_bias: self.floats("decoder.projector.bias")?,
            joint: self.floats("joint.weight")?,
            joint_bias: self.floats("joint.bias")?,
            blank: self.number("blank")?,
            durations,
        })
    }
}
