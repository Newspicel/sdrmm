use super::layers::{Linear, SwiGlu};
use crate::audio::speech::{
    attention::{by_head, transpose},
    conformer::{ConvModule, Pass},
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
        for block in &self.blocks {
            block.run(&pass, &angles, &mut hidden);
        }
        let mut out = vec![0.0; hidden.len()];
        self.norm.apply(&hidden, &mut out);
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
    fn run(&self, pass: &Pass<'_>, angles: &Angles, hidden: &mut [f32]) {
        let (bytes, vector, time, threads) = (pass.bytes, pass.vector, pass.time, pass.threads);
        let mut normed = vec![0.0; hidden.len()];
        self.norm_feed_forward1.apply(hidden, &mut normed);
        let fed = self
            .feed_forward1
            .run(bytes, vector, &normed, time, threads);
        add_scaled(hidden, 0.5, &fed);
        self.norm_attention.apply(hidden, &mut normed);
        add_scaled(hidden, 1.0, &self.attention.run(pass, angles, &normed));
        self.norm_conv.apply(hidden, &mut normed);
        add_scaled(hidden, 1.0, &self.conv.run(pass, &normed));
        self.norm_feed_forward2.apply(hidden, &mut normed);
        let fed = self
            .feed_forward2
            .run(bytes, vector, &normed, time, threads);
        add_scaled(hidden, 0.5, &fed);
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
    fn run(&self, pass: &Pass<'_>, angles: &Angles, input: &[f32]) -> Vec<f32> {
        let (time, threads) = (pass.time, pass.threads);
        let width = self.output.matrix.depth;
        let mut qkv = self.qkv.apply(pass.bytes, input, time, threads);
        for (t, row) in qkv.chunks_exact_mut(3 * width).enumerate() {
            let (query, rest) = row.split_at_mut(width);
            let key = &mut rest[..width];
            self.q_norm.apply_in_place(query);
            self.k_norm.apply_in_place(key);
            angles.rotate(query, t);
            angles.rotate(key, t);
        }
        let context = by_head(self.heads, width, threads, |head| {
            self.head(pass.vector, &qkv, time, head)
        });
        self.output.apply(pass.bytes, &context, time, threads)
    }

    fn head(&self, vector: Vector, qkv: &[f32], time: usize, head: usize) -> Vec<f32> {
        let width = self.output.matrix.depth;
        let dim = width / self.heads;
        let column = |part: usize| {
            let mut out = vec![0.0; time * dim];
            for (t, row) in out.chunks_exact_mut(dim).enumerate() {
                row.copy_from_slice(&qkv[t * 3 * width + part * width + head * dim..][..dim]);
            }
            out
        };
        let query = column(0);
        let key_t = transpose(&column(1), time, dim);
        let value = column(2);
        let mut scores = vec![0.0; time * time];
        vector.gemm(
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
            softmax(row);
        }
        let mut out = vec![0.0; time * dim];
        vector.gemm(
            GemmShape {
                rows: time,
                depth: time,
                cols: dim,
            },
            &scores,
            &value,
            &mut out,
        );
        out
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
