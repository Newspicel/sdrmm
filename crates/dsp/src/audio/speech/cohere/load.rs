use super::{
    decoder::{CrossAttention, Decoder, Layer, SelfAttention as PastAttention},
    encoder::{Block, Encoder, SelfAttention},
    layers::{Linear, SwiGlu},
};
use crate::audio::speech::{
    SpeechError,
    conformer::ConvModule,
    subsample::Activation,
    tensor::{RmsNorm, Rope},
    tensors::Tensors,
};

impl Tensors<'_> {
    fn rms(&self, name: &str, eps: f32) -> Result<RmsNorm, SpeechError> {
        Ok(RmsNorm {
            weight: self.floats(&format!("{name}.weight"))?,
            eps,
        })
    }

    fn linear(&self, name: &str) -> Result<Linear, SpeechError> {
        Ok(Linear {
            matrix: self.half(&format!("{name}.weight"))?,
            bias: self.optional(&format!("{name}.bias"))?,
        })
    }

    fn swiglu(&self, name: &str) -> Result<SwiGlu, SpeechError> {
        Ok(SwiGlu {
            gate_up: self.linear(&format!("{name}.gate_up"))?,
            down: self.linear(&format!("{name}.down"))?,
        })
    }

    pub(super) fn cohere_encoder(&self) -> Result<Encoder, SpeechError> {
        let eps = self.number("rms_eps")?;
        let heads: usize = self.number("heads")?;
        let norm = self.rms("encoder.norm", eps)?;
        let head_dim = norm.weight.len() / heads.max(1);
        Ok(Encoder {
            subsampling: self.subsampling(Activation::Silu)?,
            blocks: (0..self.number::<usize>("layers")?)
                .map(|layer| self.cohere_block(layer, eps, heads))
                .collect::<Result<_, _>>()?,
            norm,
            rope: Rope::new(head_dim, self.number("rope_theta")?),
        })
    }

    fn cohere_block(&self, layer: usize, eps: f32, heads: usize) -> Result<Block, SpeechError> {
        let at = |name: &str| format!("layers.{layer}.{name}");
        let raw_depthwise = self.floats(&at("conv.depthwise.weight"))?;
        let depthwise_bias = self.floats(&at("conv.depthwise.bias"))?;
        let channels = depthwise_bias.len();
        let kernel = raw_depthwise.len() / channels.max(1);
        let depthwise = ConvModule::transpose_depthwise(&raw_depthwise, channels, kernel);
        let expand = self.linear(&at("conv.expand"))?;
        let project = self.linear(&at("conv.project"))?;
        Ok(Block {
            feed_forward1: self.swiglu(&at("feed_forward1"))?,
            attention: SelfAttention {
                qkv: self.linear(&at("attention.qkv"))?,
                output: self.linear(&at("attention.output"))?,
                q_norm: self.rms(&at("attention.q_norm"), eps)?,
                k_norm: self.rms(&at("attention.k_norm"), eps)?,
                heads,
            },
            conv: ConvModule {
                expand: expand.matrix,
                expand_bias: expand.bias,
                kernel,
                depthwise,
                depthwise_bias,
                project: project.matrix,
                project_bias: project.bias,
            },
            feed_forward2: self.swiglu(&at("feed_forward2"))?,
            norm_feed_forward1: self.rms(&at("norm_feed_forward1"), eps)?,
            norm_attention: self.rms(&at("norm_attention"), eps)?,
            norm_conv: self.rms(&at("norm_conv"), eps)?,
            norm_feed_forward2: self.rms(&at("norm_feed_forward2"), eps)?,
        })
    }

    pub(super) fn cohere_decoder(&self) -> Result<Decoder, SpeechError> {
        let eps = self.number("rms_eps")?;
        let head_dim: usize = self.number("decoder_head_dim")?;
        let rope = Rope::new(head_dim, self.number("decoder_rope_theta")?);
        Ok(Decoder {
            embedding: self.half("decoder.embedding")?,
            layers: (0..self.number::<usize>("decoder_layers")?)
                .map(|layer| self.decoder_layer(layer, eps))
                .collect::<Result<_, _>>()?,
            norm: self.rms("decoder.norm", eps)?,
            angles: rope.angles(self.number("max_length")?),
            heads: self.number("decoder_heads")?,
            kv_heads: self.number("decoder_kv_heads")?,
            head_dim,
            eos: self.number("eos")?,
        })
    }

    fn decoder_layer(&self, layer: usize, eps: f32) -> Result<Layer, SpeechError> {
        let at = |name: &str| format!("decoder.layers.{layer}.{name}");
        Ok(Layer {
            self_norm: self.rms(&at("self_norm"), eps)?,
            attention: PastAttention {
                qkv: self.linear(&at("self.qkv"))?,
                output: self.linear(&at("self.output"))?,
                q_norm: self.rms(&at("self.q_norm"), eps)?,
                k_norm: self.rms(&at("self.k_norm"), eps)?,
            },
            cross_norm: self.rms(&at("cross_norm"), eps)?,
            cross: CrossAttention {
                query: self.linear(&at("cross.query"))?,
                key_value: self.linear(&at("cross.key_value"))?,
                output: self.linear(&at("cross.output"))?,
                q_norm: self.rms(&at("cross.q_norm"), eps)?,
                k_norm: self.rms(&at("cross.k_norm"), eps)?,
            },
            ffn_norm: self.rms(&at("ffn_norm"), eps)?,
            ffn: self.swiglu(&at("ffn"))?,
        })
    }

    pub(super) fn bridge(&self) -> Result<Linear, SpeechError> {
        self.linear("bridge")
    }
}
