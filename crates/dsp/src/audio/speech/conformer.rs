use super::{
    attention::Attention,
    matmul::{HalfMatrix, matmul},
    tensor::{MutSlice, Norm, add_rows, add_scaled},
};
use crate::math::{fastmath::madd, vector::Vector, workers};

pub(super) struct FeedForward {
    pub up: HalfMatrix,
    pub down: HalfMatrix,
}

/// The convolution module: pointwise to a gated pair, depthwise in time, pointwise back.
/// `depthwise` is stored `[kernel][channel]` so the inner channel loop is contiguous for SIMD.
pub(super) struct ConvModule {
    pub expand: HalfMatrix,
    pub expand_bias: Option<Vec<f32>>,
    pub depthwise: Vec<f32>,
    pub depthwise_bias: Vec<f32>,
    pub kernel: usize,
    pub project: HalfMatrix,
    pub project_bias: Option<Vec<f32>>,
}

pub(super) struct Block {
    pub feed_forward1: FeedForward,
    pub attention: Attention,
    pub conv: ConvModule,
    pub feed_forward2: FeedForward,
    pub norm_feed_forward1: Norm,
    pub norm_attention: Norm,
    pub norm_conv: Norm,
    pub norm_feed_forward2: Norm,
    pub norm_out: Norm,
}

/// What every layer of one pass shares.
pub(super) struct Pass<'a> {
    pub bytes: &'a [u8],
    pub vector: Vector,
    pub positions: &'a [f32],
    pub time: usize,
    pub threads: usize,
}

pub(super) fn silu_parallel(vector: Vector, values: &mut [f32], threads: usize) {
    let len = values.len();
    if len < 32_768 || threads <= 1 {
        vector.silu(values);
        return;
    }
    let out = MutSlice::new(values);
    let chunk = len.div_ceil(threads);
    let count = len.div_ceil(chunk.max(1));
    workers::run(count, threads, &|part| {
        let lo = part * chunk;
        let hi = (lo + chunk).min(len);
        let slice = unsafe { out.range(lo, hi - lo) };
        vector.silu(slice);
    });
}

/// Reusable encoder scratch buffers shared across all conformer blocks.
#[derive(Default)]
pub(super) struct EncoderScratch {
    pub normed: Vec<f32>,
    pub ffn_inner: Vec<f32>,
    pub ffn_out: Vec<f32>,
    pub conv_pair: Vec<f32>,
    pub conv_gated: Vec<f32>,
    pub conv_mixed: Vec<f32>,
    pub conv_out: Vec<f32>,
}

impl Block {
    pub fn run(&self, pass: &Pass<'_>, hidden: &mut [f32], scratch: &mut EncoderScratch) {
        scratch.normed.resize(hidden.len(), 0.0);
        self.norm_feed_forward1
            .apply(pass.vector, hidden, &mut scratch.normed, pass.threads);
        self.feed_forward1.run_into(
            pass,
            &scratch.normed,
            &mut scratch.ffn_inner,
            &mut scratch.ffn_out,
        );
        add_scaled(hidden, 0.5, &scratch.ffn_out);

        self.norm_attention
            .apply(pass.vector, hidden, &mut scratch.normed, pass.threads);
        let attended = self.attention.run(
            pass.bytes,
            pass.vector,
            &scratch.normed,
            pass.positions,
            pass.time,
            pass.threads,
        );
        add_scaled(hidden, 1.0, &attended);

        self.norm_conv
            .apply(pass.vector, hidden, &mut scratch.normed, pass.threads);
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
            .apply(pass.vector, hidden, &mut scratch.normed, pass.threads);
        self.feed_forward2.run_into(
            pass,
            &scratch.normed,
            &mut scratch.ffn_inner,
            &mut scratch.ffn_out,
        );
        add_scaled(hidden, 0.5, &scratch.ffn_out);

        scratch.normed.copy_from_slice(hidden);
        self.norm_out
            .apply(pass.vector, &scratch.normed, hidden, pass.threads);
    }
}

impl FeedForward {
    fn run_into(&self, pass: &Pass<'_>, input: &[f32], inner: &mut Vec<f32>, out: &mut Vec<f32>) {
        inner.resize(pass.time * self.up.cols, 0.0);
        matmul(pass.bytes, &self.up, input, pass.time, inner, pass.threads);
        silu_parallel(pass.vector, inner, pass.threads);
        out.resize(pass.time * self.down.cols, 0.0);
        matmul(pass.bytes, &self.down, inner, pass.time, out, pass.threads);
    }
}

impl ConvModule {
    /// Converts `[channel][kernel]` depthwise weights to `[kernel][channel]` for contiguous SIMD.
    pub fn transpose_depthwise(raw: &[f32], channels: usize, kernel: usize) -> Vec<f32> {
        if raw.len() != channels * kernel || channels == 0 || kernel == 0 {
            return raw.to_vec();
        }
        let mut out = vec![0.0; raw.len()];
        for c in 0..channels {
            for k in 0..kernel {
                out[k * channels + c] = raw[c * kernel + k];
            }
        }
        out
    }

    pub fn run_into(
        &self,
        pass: &Pass<'_>,
        input: &[f32],
        pair: &mut Vec<f32>,
        gated: &mut Vec<f32>,
        mixed: &mut Vec<f32>,
        out: &mut Vec<f32>,
    ) {
        let width = self.project.depth;
        pair.resize(pass.time * 2 * width, 0.0);
        matmul(
            pass.bytes,
            &self.expand,
            input,
            pass.time,
            pair,
            pass.threads,
        );
        if let Some(bias) = &self.expand_bias {
            add_rows(pair, bias);
        }
        gated.resize(pass.time * width, 0.0);
        let pair_slice = pair.as_slice();
        let gated_out = MutSlice::new(gated);
        let rows_per = pass.time.div_ceil(pass.threads.clamp(1, pass.time.max(1)));
        let chunks = if pass.time * width < 32_768 || pass.threads <= 1 {
            1
        } else {
            pass.time.div_ceil(rows_per.max(1))
        };
        let step = pass.time.div_ceil(chunks);
        workers::run(chunks, pass.threads, &|chunk| {
            let t0 = chunk * step;
            let t1 = (t0 + step).min(pass.time);
            for t in t0..t1 {
                let both = &pair_slice[t * 2 * width..(t + 1) * 2 * width];
                let dst = unsafe { gated_out.range(t * width, width) };
                pass.vector.glu(&both[..width], &both[width..], dst);
            }
        });
        self.depthwise_time_into(gated, pass.time, width, pass.threads, mixed);
        silu_parallel(pass.vector, mixed, pass.threads);
        out.resize(pass.time * width, 0.0);
        matmul(
            pass.bytes,
            &self.project,
            mixed,
            pass.time,
            out,
            pass.threads,
        );
        if let Some(bias) = &self.project_bias {
            add_rows(out, bias);
        }
    }

    /// Every size `run` indexes by for frames `width` wide.
    pub fn fits(&self, width: usize) -> bool {
        let channels = self.project.depth;
        let bias_fits =
            |bias: &Option<Vec<f32>>, len: usize| bias.as_ref().is_none_or(|b| b.len() == len);
        self.expand.depth == width
            && self.expand.cols == 2 * channels
            && self.project.cols == width
            && self.depthwise_bias.len() == channels
            && self.depthwise.len() == self.kernel * channels
            && bias_fits(&self.expand_bias, 2 * channels)
            && bias_fits(&self.project_bias, width)
    }

    fn depthwise_time_into(
        &self,
        input: &[f32],
        time: usize,
        width: usize,
        threads: usize,
        out: &mut Vec<f32>,
    ) {
        let half = self.kernel / 2;
        out.resize(time * width, 0.0);
        let out_slice = MutSlice::new(out);
        let chunks = if time * width * self.kernel < 65_536 || threads <= 1 {
            1
        } else {
            threads.min(time.max(1))
        };
        let step = time.div_ceil(chunks);
        workers::run(chunks, threads, &|chunk| {
            let t0 = chunk * step;
            let t1 = (t0 + step).min(time);
            for t in t0..t1 {
                let row = unsafe { out_slice.range(t * width, width) };
                row.copy_from_slice(&self.depthwise_bias);
                for k in 0..self.kernel {
                    let Some(source) = (t + k).checked_sub(half).filter(|&s| s < time) else {
                        continue;
                    };
                    let line = &input[source * width..(source + 1) * width];
                    let weight = &self.depthwise[k * width..(k + 1) * width];
                    for ((value, &x), &w) in row.iter_mut().zip(line).zip(weight) {
                        *value = madd(w, x, *value);
                    }
                }
            }
        });
    }
}
