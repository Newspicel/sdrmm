use crate::math::vector::Vector;

const LAYER_NORM_EPS: f32 = 1e-5;

/// A layer norm's gain and bias over rows of `width` values.
pub(super) struct Norm {
    pub weight: Vec<f32>,
    pub bias: Vec<f32>,
}

impl Norm {
    pub fn apply(&self, input: &[f32], out: &mut [f32]) {
        let width = self.weight.len();
        for (row, dst) in input.chunks_exact(width).zip(out.chunks_exact_mut(width)) {
            let mean = row.iter().sum::<f32>() / width as f32;
            let var = row.iter().map(|&x| (x - mean) * (x - mean)).sum::<f32>() / width as f32;
            let scale = (var + LAYER_NORM_EPS).sqrt().recip();
            for (((o, &x), &w), &b) in dst.iter_mut().zip(row).zip(&self.weight).zip(&self.bias) {
                *o = (x - mean) * scale * w + b;
            }
        }
    }
}

pub(super) fn silu(vector: Vector, values: &mut [f32], scratch: &mut Vec<f32>) {
    scratch.clear();
    scratch.extend_from_slice(values);
    vector.sigmoid(scratch);
    for (value, gate) in values.iter_mut().zip(scratch.iter()) {
        *value *= gate;
    }
}

pub(super) fn add_rows(values: &mut [f32], bias: &[f32]) {
    for row in values.chunks_exact_mut(bias.len()) {
        for (value, &b) in row.iter_mut().zip(bias) {
            *value += b;
        }
    }
}

pub(super) fn add_scaled(into: &mut [f32], scale: f32, from: &[f32]) {
    for (dst, &x) in into.iter_mut().zip(from) {
        *dst += scale * x;
    }
}

pub(super) fn softmax(row: &mut [f32]) {
    let peak = row.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let mut sum = 0.0;
    for value in row.iter_mut() {
        *value = (*value - peak).exp();
        sum += *value;
    }
    let scale = sum.recip();
    for value in row.iter_mut() {
        *value *= scale;
    }
}

pub(super) fn argmax(values: &[f32]) -> usize {
    values
        .iter()
        .enumerate()
        .fold((0, f32::NEG_INFINITY), |best, (index, &value)| {
            if value > best.1 { (index, value) } else { best }
        })
        .0
}

/// An RMS norm's gain over rows as wide as the gain.
pub(super) struct RmsNorm {
    pub weight: Vec<f32>,
    pub eps: f32,
}

impl RmsNorm {
    pub fn apply(&self, input: &[f32], out: &mut [f32]) {
        let width = self.weight.len();
        for (row, dst) in input.chunks_exact(width).zip(out.chunks_exact_mut(width)) {
            let scale = self.scale(row);
            for ((o, &x), &w) in dst.iter_mut().zip(row).zip(&self.weight) {
                *o = x * scale * w;
            }
        }
    }

    /// Normalises every row of `values` where it lies, as the per-head query and key norms do.
    pub fn apply_in_place(&self, values: &mut [f32]) {
        let width = self.weight.len();
        for row in values.chunks_exact_mut(width) {
            let scale = self.scale(row);
            for (x, &w) in row.iter_mut().zip(&self.weight) {
                *x *= scale * w;
            }
        }
    }

    fn scale(&self, row: &[f32]) -> f32 {
        let mean_square = row.iter().map(|&x| x * x).sum::<f32>() / row.len() as f32;
        (mean_square + self.eps).sqrt().recip()
    }
}

/// Rotary position frequencies for heads of `2 * half` values, the first half turned against
/// the second.
pub(super) struct Rope {
    inv_freq: Vec<f32>,
}

/// The cosines and sines of every rotary frequency at consecutive positions from zero.
pub(super) struct Angles {
    half: usize,
    cos: Vec<f32>,
    sin: Vec<f32>,
}

impl Rope {
    pub fn new(head_dim: usize, theta: f32) -> Self {
        Self {
            inv_freq: (0..head_dim / 2)
                .map(|i| theta.powf((2 * i) as f32 / head_dim as f32).recip())
                .collect(),
        }
    }

    pub fn angles(&self, positions: usize) -> Angles {
        let half = self.inv_freq.len();
        let mut cos = Vec::with_capacity(positions * half);
        let mut sin = Vec::with_capacity(positions * half);
        for position in 0..positions {
            for &freq in &self.inv_freq {
                let (s, c) = (position as f32 * freq).sin_cos();
                cos.push(c);
                sin.push(s);
            }
        }
        Angles { half, cos, sin }
    }
}

impl Angles {
    pub fn positions(&self) -> usize {
        self.cos.len().checked_div(self.half).unwrap_or(0)
    }

    /// Turns each head in `heads` to `position`.
    pub fn rotate(&self, heads: &mut [f32], position: usize) {
        let half = self.half;
        let cos = &self.cos[position * half..][..half];
        let sin = &self.sin[position * half..][..half];
        for head in heads.chunks_exact_mut(2 * half) {
            let (first, second) = head.split_at_mut(half);
            for i in 0..half {
                let (x1, x2) = (first[i], second[i]);
                first[i] = x1 * cos[i] - x2 * sin[i];
                second[i] = x2 * cos[i] + x1 * sin[i];
            }
        }
    }
}
