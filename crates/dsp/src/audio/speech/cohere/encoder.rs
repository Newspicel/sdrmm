use super::layers::{Linear, SwiGlu};
use crate::audio::speech::{
    attention::{by_head_into, extract_head},
    conformer::{ConvModule, EncoderScratch, Pass},
    matmul::matmul_f32,
    mel::Features,
    subsample::Subsampling,
    tensor::{Angles, RmsNorm, Rope, add_scaled, softmax},
};
use crate::math::vector::{GemmShape, Vector};

/// Bidirectional self-attention with per-head query and key norms and rotary positions.
pub(in crate::audio::speech) struct SelfAttention {
    pub qkv: Linear,
    pub output: Linear,
    pub q_norm: RmsNorm,
    pub k_norm: RmsNorm,
    pub heads: usize,
}

/// A macaron conformer block with RMS norms before each part and no norm after.
pub(in crate::audio::speech) struct Block {
    pub feed_forward1: SwiGlu,
    pub attention: SelfAttention,
    pub conv: ConvModule,
    pub feed_forward2: SwiGlu,
    pub norm_feed_forward1: RmsNorm,
    pub norm_attention: RmsNorm,
    pub norm_conv: RmsNorm,
    pub norm_feed_forward2: RmsNorm,
}

pub(in crate::audio::speech) struct Encoder {
    pub subsampling: Subsampling,
    pub blocks: Vec<Block>,
    pub norm: RmsNorm,
    pub rope: Rope,
}

impl Encoder {
    /// The normalised encoder frames and how many there are.
    pub fn run(
        &self,
        bytes: &[u8],
        vector: Vector,
        features: &Features,
        bands: usize,
        threads: usize,
    ) -> (Vec<f32>, usize) {
        let (mut hidden, time) = self
            .subsampling
            .run(bytes, vector, features, bands, threads);
        let angles = self.rope.angles(time);
        let pass = Pass {
            bytes,
            vector,
            positions: &[],
            time,
            threads,
        };
        let mut scratch = EncoderScratch::default();
        let mut pairs = Vec::new();
        for block in &self.blocks {
            block.run(&pass, &angles, &mut hidden, &mut scratch, &mut pairs);
        }
        let mut out = vec![0.0; hidden.len()];
        self.norm.apply(vector, &hidden, &mut out, threads);
        (out, time)
    }

    pub fn width(&self) -> usize {
        self.norm.weight.len()
    }

    pub fn fits(&self, bands: usize) -> bool {
        let width = self.width();
        self.subsampling.fits(bands)
            && self.subsampling.linear.cols == width
            && self.blocks.iter().all(|block| block.fits(width))
    }
}

impl Block {
    fn run(
        &self,
        pass: &Pass<'_>,
        angles: &Angles,
        hidden: &mut [f32],
        scratch: &mut EncoderScratch,
        pairs: &mut Vec<f32>,
    ) {
        let (bytes, vector, time, threads) = (pass.bytes, pass.vector, pass.time, pass.threads);
        scratch.normed.resize(hidden.len(), 0.0);

        self.norm_feed_forward1
            .apply(vector, hidden, &mut scratch.normed, threads);
        self.feed_forward1.run_into(
            bytes,
            vector,
            (&scratch.normed, time),
            threads,
            (pairs, &mut scratch.ffn_inner, &mut scratch.ffn_out),
        );
        add_scaled(hidden, 0.5, &scratch.ffn_out);

        self.norm_attention
            .apply(vector, hidden, &mut scratch.normed, threads);
        let attended = self.attention.run(pass, angles, &scratch.normed, pairs);
        add_scaled(hidden, 1.0, &attended);

        self.norm_conv
            .apply(vector, hidden, &mut scratch.normed, threads);
        self.conv.run_into(
            pass,
            &scratch.normed,
            &mut scratch.conv_pair,
            &mut scratch.conv_gated,
            &mut scratch.conv_mixed,
            &mut scratch.conv_out,
        );
        add_scaled(hidden, 1.0, &scratch.conv_out);

        self.norm_feed_forward2
            .apply(vector, hidden, &mut scratch.normed, threads);
        self.feed_forward2.run_into(
            bytes,
            vector,
            (&scratch.normed, time),
            threads,
            (pairs, &mut scratch.ffn_inner, &mut scratch.ffn_out),
        );
        add_scaled(hidden, 0.5, &scratch.ffn_out);
    }

    fn fits(&self, width: usize) -> bool {
        let norms_fit = [
            &self.norm_feed_forward1,
            &self.norm_attention,
            &self.norm_conv,
            &self.norm_feed_forward2,
        ]
        .iter()
        .all(|norm| norm.weight.len() == width);
        norms_fit
            && self.feed_forward1.fits(width)
            && self.feed_forward2.fits(width)
            && self.attention.fits(width)
            && self.conv.fits(width)
    }
}

impl SelfAttention {
    fn run(&self, pass: &Pass<'_>, angles: &Angles, input: &[f32], qkv: &mut Vec<f32>) -> Vec<f32> {
        let (time, threads) = (pass.time, pass.threads);
        let width = self.output.matrix.depth;
        self.qkv.apply_into(pass.bytes, input, time, threads, qkv);
        let context = by_head_into(self.heads, time, width, threads, |head, head_out| {
            self.head(pass.vector, angles, qkv, time, head, head_out);
        });
        self.output.apply(pass.bytes, &context, time, threads)
    }

    fn head(
        &self,
        vector: Vector,
        angles: &Angles,
        qkv: &[f32],
        time: usize,
        head: usize,
        head_out: &mut [f32],
    ) {
        let width = self.output.matrix.depth;
        let dim = width / self.heads;
        let stride = 3 * width;
        let mut query = extract_head(qkv, time, stride, head * dim, dim);
        self.q_norm.apply_in_place(vector, &mut query);
        for (t, row) in query.chunks_exact_mut(dim).enumerate() {
            angles.rotate(row, t);
        }
        let mut key_t = vec![0.0; dim * time];
        let mut key_row = vec![0.0; dim];
        for t in 0..time {
            key_row.copy_from_slice(&qkv[t * stride + width + head * dim..][..dim]);
            self.k_norm.apply_in_place(vector, &mut key_row);
            angles.rotate(&mut key_row, t);
            for (d, &v) in key_row.iter().enumerate() {
                key_t[d * time + t] = v;
            }
        }
        let value = extract_head(qkv, time, stride, 2 * width + head * dim, dim);
        let mut scores = vec![0.0; time * time];
        matmul_f32(
            vector,
            GemmShape {
                rows: time,
                depth: dim,
                cols: time,
            },
            &query,
            &key_t,
            &mut scores,
        );
        let scale = (dim as f32).sqrt().recip();
        for row in scores.chunks_exact_mut(time) {
            for score in row.iter_mut() {
                *score *= scale;
            }
            softmax(vector, row);
        }
        matmul_f32(
            vector,
            GemmShape {
                rows: time,
                depth: time,
                cols: dim,
            },
            &scores,
            &value,
            head_out,
        );
    }

    fn fits(&self, width: usize) -> bool {
        let heads_fit = self.heads >= 1 && width.is_multiple_of(self.heads);
        let dim = width / self.heads.max(1);
        heads_fit
            && dim.is_multiple_of(2)
            && self.qkv.fits(width, 3 * width)
            && self.output.fits(width, width)
            && self.q_norm.weight.len() == dim
            && self.k_norm.weight.len() == dim
    }
}
