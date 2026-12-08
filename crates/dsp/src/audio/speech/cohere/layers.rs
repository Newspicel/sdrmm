use crate::audio::speech::{
    matmul::{HalfMatrix, matmul},
    tensor::{add_rows, silu},
};
use crate::math::vector::Vector;

/// A dense layer: a half matrix and an optional bias.
pub(in crate::audio::speech) struct Linear {
    pub matrix: HalfMatrix,
    pub bias: Option<Vec<f32>>,
}

impl Linear {
    pub fn apply(&self, bytes: &[u8], input: &[f32], rows: usize, threads: usize) -> Vec<f32> {
        let mut out = vec![0.0; rows * self.matrix.cols];
        matmul(bytes, &self.matrix, input, rows, &mut out, threads);
        if let Some(bias) = &self.bias {
            add_rows(&mut out, bias);
        }
        out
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
    pub fn run(
        &self,
        bytes: &[u8],
        vector: Vector,
        input: &[f32],
        rows: usize,
        threads: usize,
    ) -> Vec<f32> {
        let inner = self.down.matrix.depth;
        let pairs = self.gate_up.apply(bytes, input, rows, threads);
        let mut gated = vec![0.0; rows * inner];
        let mut scratch = Vec::with_capacity(inner);
        for (out, pair) in gated
            .chunks_exact_mut(inner)
            .zip(pairs.chunks_exact(2 * inner))
        {
            let (gate, up) = pair.split_at(inner);
            out.copy_from_slice(gate);
            silu(vector, out, &mut scratch);
            for (value, &u) in out.iter_mut().zip(up) {
                *value *= u;
            }
        }
        self.down.apply(bytes, &gated, rows, threads)
    }

    pub fn fits(&self, width: usize) -> bool {
        let inner = self.down.matrix.depth;
        self.gate_up.fits(width, 2 * inner) && self.down.fits(inner, width)
    }
}
