use crate::math::{fastmath::madd, vector::Vector, workers};

/// Disjoint mutable float slice handle for parallel workers writing non-overlapping ranges.
#[derive(Clone, Copy)]
pub(super) struct MutSlice(*mut f32);

unsafe impl Send for MutSlice {}
unsafe impl Sync for MutSlice {}

impl MutSlice {
    pub fn new(slice: &mut [f32]) -> Self {
        Self(slice.as_mut_ptr())
    }

    /// # Safety
    /// Caller must ensure `offset..offset + len` is within bounds and disjoint across threads.
    #[expect(
        clippy::mut_from_ref,
        reason = "disjoint sub-slices across worker threads"
    )]
    pub unsafe fn range(&self, offset: usize, len: usize) -> &mut [f32] {
        unsafe { std::slice::from_raw_parts_mut(self.0.add(offset), len) }
    }
}

const LAYER_NORM_EPS: f32 = 1e-5;

/// A layer norm's gain and bias over rows of `width` values.
pub(super) struct Norm {
    pub weight: Vec<f32>,
    pub bias: Vec<f32>,
}

impl Norm {
    pub fn apply(&self, vector: Vector, input: &[f32], out: &mut [f32], threads: usize) {
        let width = self.weight.len();
        let rows = input.len() / width;
        if rows == 0 {
            return;
        }
        let inv_w = (width as f32).recip();
        let apply_range = |r0: usize, r1: usize, dst_all: MutSlice| {
            for r in r0..r1 {
                let row = &input[r * width..(r + 1) * width];
                let dst = unsafe { dst_all.range(r * width, width) };
                let (sum, sum_sq) = sum_and_sq(row);
                let mean = sum * inv_w;
                let var = (sum_sq * inv_w - mean * mean).max(0.0);
                let scale = (var + LAYER_NORM_EPS).sqrt().recip();
                let bias_shift = -mean * scale;
                for (((o, &x), &w), &b) in dst.iter_mut().zip(row).zip(&self.weight).zip(&self.bias)
                {
                    *o = madd(madd(x, scale, bias_shift), w, b);
                }
            }
        };
        let out_slice = MutSlice::new(out);
        if input.len() < 32_768 || threads <= 1 || rows < 4 {
            apply_range(0, rows, out_slice);
            let _ = vector;
            return;
        }
        let chunks = threads.min(rows);
        let step = rows.div_ceil(chunks);
        workers::run(chunks, threads, &|chunk| {
            let r0 = chunk * step;
            let r1 = (r0 + step).min(rows);
            apply_range(r0, r1, out_slice);
        });
    }
}

/// 16-lane unrolled sum and sum-of-squares so LLVM auto-vectorises with SIMD FMA.
#[inline(always)]
fn sum_and_sq(row: &[f32]) -> (f32, f32) {
    const LANES: usize = 16;
    let (blocks, rest) = row.as_chunks::<LANES>();
    let mut s = [0.0f32; LANES];
    let mut sq = [0.0f32; LANES];
    for block in blocks {
        for i in 0..LANES {
            let x = block[i];
            s[i] += x;
            sq[i] = madd(x, x, sq[i]);
        }
    }
    let mut sum: f32 = s.iter().sum();
    let mut sum_sq: f32 = sq.iter().sum();
    for &x in rest {
        sum += x;
        sum_sq = madd(x, x, sum_sq);
    }
    (sum, sum_sq)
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

pub(super) fn softmax(vector: Vector, row: &mut [f32]) {
    vector.softmax(row);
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
    pub fn apply(&self, vector: Vector, input: &[f32], out: &mut [f32], threads: usize) {
        let width = self.weight.len();
        let rows = input.len() / width;
        if rows == 0 {
            return;
        }
        let apply_range = |r0: usize, r1: usize, dst_all: MutSlice| {
            for r in r0..r1 {
                let row = &input[r * width..(r + 1) * width];
                let dst = unsafe { dst_all.range(r * width, width) };
                let scale = self.scale(vector, row);
                for ((o, &x), &w) in dst.iter_mut().zip(row).zip(&self.weight) {
                    *o = x * scale * w;
                }
            }
        };
        let out_slice = MutSlice::new(out);
        if input.len() < 32_768 || threads <= 1 || rows < 4 {
            apply_range(0, rows, out_slice);
            return;
        }
        let chunks = threads.min(rows);
        let step = rows.div_ceil(chunks);
        workers::run(chunks, threads, &|chunk| {
            let r0 = chunk * step;
            let r1 = (r0 + step).min(rows);
            apply_range(r0, r1, out_slice);
        });
    }

    /// Normalises every row of `values` where it lies, as the per-head query and key norms do.
    pub fn apply_in_place(&self, vector: Vector, values: &mut [f32]) {
        let width = self.weight.len();
        for row in values.chunks_exact_mut(width) {
            let scale = self.scale(vector, row);
            for (x, &w) in row.iter_mut().zip(&self.weight) {
                *x *= scale * w;
            }
        }
    }

    #[inline(always)]
    fn scale(&self, vector: Vector, row: &[f32]) -> f32 {
        let mean_square = vector.dot(row, row) / row.len() as f32;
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
