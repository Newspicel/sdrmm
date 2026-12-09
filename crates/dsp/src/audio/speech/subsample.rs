use super::{
    matmul::{HalfMatrix, matmul},
    mel::Features,
    tensor::{MutSlice, add_rows},
};
use crate::math::{fastmath::madd, vector::Vector, workers};

/// The nonlinearity after each subsampling convolution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Activation {
    Relu,
    Silu,
}

/// A 3x3 stride-2 convolution's weights transposed to `[kernel_pos][channel]` for contiguous SIMD,
/// plus its bias.
pub(super) struct Conv3 {
    pub weight: Vec<f32>,
    pub bias: Vec<f32>,
}

impl Conv3 {
    pub fn from_channel_major(raw: &[f32], bias: Vec<f32>) -> Self {
        let channels = bias.len();
        let weight = if raw.len() == 9 * channels {
            let mut transposed = vec![0.0; raw.len()];
            for c in 0..channels {
                for i in 0..9 {
                    transposed[i * channels + c] = raw[c * 9 + i];
                }
            }
            transposed
        } else {
            raw.to_vec()
        };
        Self { weight, bias }
    }

    fn fits(&self) -> bool {
        self.weight.len() == 9 * self.bias.len()
    }
}

pub(super) struct Stage {
    pub depthwise: Conv3,
    pub pointwise: HalfMatrix,
    pub pointwise_bias: Vec<f32>,
}

/// The convolutional front of the encoder: eight times fewer frames, each a model-width vector.
pub(super) struct Subsampling {
    pub channels: usize,
    pub first: Conv3,
    pub stages: Vec<Stage>,
    pub linear: HalfMatrix,
    pub linear_bias: Vec<f32>,
    pub activation: Activation,
}

/// Activations laid out `[time][freq][channel]`.
struct Plane {
    data: Vec<f32>,
    time: usize,
    freq: usize,
    channels: usize,
}

const fn halved(len: usize) -> usize {
    len.div_ceil(2)
}

impl Subsampling {
    /// The subsampled frames and how many of them the clip fills.
    pub fn run(
        &self,
        bytes: &[u8],
        vector: Vector,
        features: &Features,
        bands: usize,
        threads: usize,
    ) -> (Vec<f32>, usize) {
        let mut valid = halved(features.valid);
        let mut plane = self.first_conv(vector, features, bands, threads);
        plane.mask(valid);
        plane.activate(self.activation, vector, threads);
        for stage in &self.stages {
            valid = halved(valid);
            plane = plane.depthwise(&stage.depthwise, threads);
            plane.mask(valid);
            plane = plane.pointwise(bytes, &stage.pointwise, &stage.pointwise_bias, threads);
            plane.mask(valid);
            plane.activate(self.activation, vector, threads);
        }
        let flat = plane.channel_major(threads);
        let width = self.linear.cols;
        let mut out = vec![0.0; plane.time * width];
        matmul(bytes, &self.linear, &flat, plane.time, &mut out, threads);
        add_rows(&mut out, &self.linear_bias);
        out.truncate(valid * width);
        (out, valid)
    }

    /// Every size `run` indexes by for `bands` mel bands, so a malformed model fails at load.
    pub fn fits(&self, bands: usize) -> bool {
        let mut channels = self.channels;
        let freq = (0..=self.stages.len()).fold(bands, |freq, _| halved(freq));
        let stages_fit = self.stages.iter().all(|stage| {
            let fits = stage.depthwise.fits()
                && stage.depthwise.bias.len() == channels
                && stage.pointwise.depth == channels
                && stage.pointwise_bias.len() == stage.pointwise.cols;
            channels = stage.pointwise.cols;
            fits
        });
        self.first.fits()
            && stages_fit
            && self.linear.depth == channels * freq
            && self.linear_bias.len() == self.linear.cols
    }

    fn first_conv(
        &self,
        vector: Vector,
        features: &Features,
        bands: usize,
        threads: usize,
    ) -> Plane {
        let (time, freq, channels) = (halved(features.count), halved(bands), self.channels);
        let mut data = vec![0.0; time * freq * channels];
        let row_stride = freq * channels;
        let out_slice = MutSlice::new(&mut data);
        let chunk_t = time.div_ceil(threads.clamp(1, time.max(1)));
        let chunks = time.div_ceil(chunk_t.max(1));
        workers::run(chunks, threads, &|chunk| {
            let t0 = chunk * chunk_t;
            let t1 = (t0 + chunk_t).min(time);
            for t in t0..t1 {
                for f in 0..freq {
                    let out = unsafe { out_slice.range(t * row_stride + f * channels, channels) };
                    out.copy_from_slice(&self.first.bias);
                    for i in 0..9 {
                        let st = (2 * t + i / 3).wrapping_sub(1);
                        let sf = (2 * f + i % 3).wrapping_sub(1);
                        if st >= features.count || sf >= bands {
                            continue;
                        }
                        let x = features.frames[st * bands + sf];
                        if x != 0.0 {
                            vector.axpy(
                                out,
                                x,
                                &self.first.weight[i * channels..(i + 1) * channels],
                            );
                        }
                    }
                }
            }
        });
        Plane {
            data,
            time,
            freq,
            channels,
        }
    }
}

impl Plane {
    fn mask(&mut self, valid: usize) {
        let row = self.freq * self.channels;
        if valid < self.time {
            self.data[valid * row..].fill(0.0);
        }
    }

    fn activate(&mut self, activation: Activation, vector: Vector, threads: usize) {
        let len = self.data.len();
        let out_slice = MutSlice::new(&mut self.data);
        let parts = if len < 32_768 { 1 } else { threads.max(1) };
        let chunk = len.div_ceil(parts);
        let count = len.div_ceil(chunk.max(1));
        workers::run(count, parts, &|part| {
            let lo = part * chunk;
            let hi = (lo + chunk).min(len);
            let slice = unsafe { out_slice.range(lo, hi - lo) };
            match activation {
                Activation::Relu => {
                    for value in slice {
                        *value = value.max(0.0);
                    }
                }
                Activation::Silu => vector.silu(slice),
            }
        });
    }

    fn depthwise(&self, conv: &Conv3, threads: usize) -> Self {
        let (time, freq, channels) = (halved(self.time), halved(self.freq), self.channels);
        let mut data = vec![0.0; time * freq * channels];
        let row_stride = freq * channels;
        let out_slice = MutSlice::new(&mut data);
        let chunk_t = time.div_ceil(threads.clamp(1, time.max(1)));
        let chunks = time.div_ceil(chunk_t.max(1));
        workers::run(chunks, threads, &|chunk| {
            let t0 = chunk * chunk_t;
            let t1 = (t0 + chunk_t).min(time);
            for t in t0..t1 {
                for f in 0..freq {
                    let out = unsafe { out_slice.range(t * row_stride + f * channels, channels) };
                    out.copy_from_slice(&conv.bias);
                    for i in 0..9 {
                        let (st, sf) = (
                            (2 * t + i / 3).wrapping_sub(1),
                            (2 * f + i % 3).wrapping_sub(1),
                        );
                        if st >= self.time || sf >= self.freq {
                            continue;
                        }
                        let input = &self.data[(st * self.freq + sf) * channels..][..channels];
                        let weight = &conv.weight[i * channels..(i + 1) * channels];
                        for ((value, &x), &w) in out.iter_mut().zip(input).zip(weight) {
                            *value = madd(w, x, *value);
                        }
                    }
                }
            }
        });
        Self {
            data,
            time,
            freq,
            channels,
        }
    }

    fn pointwise(&self, bytes: &[u8], matrix: &HalfMatrix, bias: &[f32], threads: usize) -> Self {
        let rows = self.time * self.freq;
        let mut data = vec![0.0; rows * matrix.cols];
        matmul(bytes, matrix, &self.data, rows, &mut data, threads);
        add_rows(&mut data, bias);
        Self {
            data,
            time: self.time,
            freq: self.freq,
            channels: matrix.cols,
        }
    }

    /// Each time step as `[channel][freq]`, the order the projection was trained on.
    fn channel_major(&self, threads: usize) -> Vec<f32> {
        let mut flat = vec![0.0; self.data.len()];
        let row = self.freq * self.channels;
        let out_slice = MutSlice::new(&mut flat);
        let chunk_t = self.time.div_ceil(threads.clamp(1, self.time.max(1)));
        let chunks = self.time.div_ceil(chunk_t.max(1));
        workers::run(chunks, threads, &|chunk| {
            let t0 = chunk * chunk_t;
            let t1 = (t0 + chunk_t).min(self.time);
            for t in t0..t1 {
                let dst = unsafe { out_slice.range(t * row, row) };
                let src = &self.data[t * row..(t + 1) * row];
                for f in 0..self.freq {
                    for c in 0..self.channels {
                        dst[c * self.freq + f] = src[f * self.channels + c];
                    }
                }
            }
        });
        flat
    }
}
