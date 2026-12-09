use crate::audio::speech::{
    matmul::{HalfMatrix, matmul},
    tensor::{MutSlice, add_rows},
};
use crate::math::{vector::Vector, workers};

/// A dense layer: a half matrix and an optional bias.
pub(in crate::audio::speech) struct Linear {
    pub matrix: HalfMatrix,
    pub bias: Option<Vec<f32>>,
}

impl Linear {
    pub fn apply(&self, bytes: &[u8], input: &[f32], rows: usize, threads: usize) -> Vec<f32> {
        let mut out = vec![0.0; rows * self.matrix.cols];
        self.apply_into(bytes, input, rows, threads, &mut out);
        out
    }

    pub fn apply_into(
        &self,
        bytes: &[u8],
        input: &[f32],
        rows: usize,
        threads: usize,
        out: &mut Vec<f32>,
    ) {
        out.resize(rows * self.matrix.cols, 0.0);
        matmul(bytes, &self.matrix, input, rows, out, threads);
        if let Some(bias) = &self.bias {
            add_rows(out, bias);
        }
    }

    /// True when it takes `depth` values to `cols`.
    pub fn fits(&self, depth: usize, cols: usize) -> bool {
        self.matrix.depth == depth
            && self.matrix.cols == cols
            && self.bias.as_ref().is_none_or(|bias| bias.len() == cols)
    }
}

/// A gated feed-forward: `down(silu(gate) * up)`, gate and up side by side in one matrix.
pub(in crate::audio::speech) struct SwiGlu {
    pub gate_up: Linear,
    pub down: Linear,
}

impl SwiGlu {
    pub fn run_into(
        &self,
        bytes: &[u8],
        vector: Vector,
        (input, rows): (&[f32], usize),
        threads: usize,
        (pairs, gated, out): (&mut Vec<f32>, &mut Vec<f32>, &mut Vec<f32>),
    ) {
        let inner = self.down.matrix.depth;
        self.gate_up.apply_into(bytes, input, rows, threads, pairs);
        gated.resize(rows * inner, 0.0);
        if rows * inner < 32_768 || threads <= 1 || rows == 1 {
            for (dst, pair) in gated
                .chunks_exact_mut(inner)
                .zip(pairs.chunks_exact(2 * inner))
            {
                let (gate, up) = pair.split_at(inner);
                vector.swiglu(gate, up, dst);
            }
        } else {
            let pair_slice = pairs.as_slice();
            let gated_out = MutSlice::new(gated);
            let chunks = threads.min(rows);
            let step = rows.div_ceil(chunks);
            workers::run(chunks, threads, &|chunk| {
                let r0 = chunk * step;
                let r1 = (r0 + step).min(rows);
                for r in r0..r1 {
                    let pair = &pair_slice[r * 2 * inner..(r + 1) * 2 * inner];
                    let (gate, up) = pair.split_at(inner);
                    let dst = unsafe { gated_out.range(r * inner, inner) };
                    vector.swiglu(gate, up, dst);
                }
            });
        }
        self.down.apply_into(bytes, gated, rows, threads, out);
    }

    pub fn fits(&self, width: usize) -> bool {
        let inner = self.down.matrix.depth;
        self.gate_up.fits(width, 2 * inner) && self.down.fits(inner, width)
    }
}
