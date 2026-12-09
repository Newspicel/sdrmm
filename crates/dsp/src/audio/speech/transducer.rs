use super::{
    matmul::HalfMatrix,
    tensor::{MutSlice, argmax},
};
use crate::math::{
    fastmath::madd,
    vector::{GemmShape, Vector},
    workers,
};

/// Tokens one frame may emit before decoding moves on regardless, so a stuck joint cannot loop.
const MAX_SYMBOLS_PER_FRAME: usize = 10;

/// One LSTM layer: `[input; hidden] x weight`, gates in input, forget, cell, output order.
pub(super) struct Lstm {
    pub weight: Vec<f32>,
    pub bias: Vec<f32>,
}

/// The prediction network and joint of a token-and-duration transducer, decoded greedily.
pub(super) struct Transducer {
    pub embedding: HalfMatrix,
    pub layers: Vec<Lstm>,
    pub hidden: usize,
    pub projector: Vec<f32>,
    pub projector_bias: Vec<f32>,
    pub joint: Vec<f32>,
    pub joint_bias: Vec<f32>,
    pub blank: usize,
    pub durations: Vec<usize>,
}

struct State {
    hidden: Vec<Vec<f32>>,
    cell: Vec<Vec<f32>>,
    out: Vec<f32>,
    x: Vec<f32>,
    joined: Vec<f32>,
    gates: Vec<f32>,
}

impl Transducer {
    fn outputs(&self) -> usize {
        self.blank + 1 + self.durations.len()
    }

    /// The tokens for `time` projected encoder frames of `hidden` values each.
    pub fn decode(
        &self,
        bytes: &[u8],
        vector: Vector,
        encoded: &[f32],
        time: usize,
        threads: usize,
    ) -> Vec<usize> {
        let hidden = self.hidden;
        let outputs = self.outputs();
        let mut state = State {
            hidden: vec![vec![0.0; hidden]; self.layers.len()],
            cell: vec![vec![0.0; hidden]; self.layers.len()],
            out: vec![0.0; hidden],
            x: vec![0.0; hidden],
            joined: vec![0.0; 2 * hidden],
            gates: vec![0.0; 4 * hidden],
        };
        let threads = threads.max(1);
        self.step(bytes, vector, self.blank, &mut state, threads);
        let mut tokens = Vec::new();
        let (mut frame, mut at_frame) = (0, 0);
        let mut joint_in = vec![0.0; hidden];
        let mut logits = vec![0.0; outputs];
        while frame < time {
            for ((value, &e), &d) in joint_in
                .iter_mut()
                .zip(&encoded[frame * hidden..(frame + 1) * hidden])
                .zip(&state.out)
            {
                *value = (e + d).max(0.0);
            }
            f32_row_matmul(
                vector,
                &joint_in,
                &self.joint,
                &self.joint_bias,
                &mut logits,
                threads,
            );
            let token = argmax(&logits[..=self.blank]);
            let mut skip = self.durations[argmax(&logits[self.blank + 1..])];
            if token == self.blank {
                skip = skip.max(1);
            } else {
                tokens.push(token);
                self.step(bytes, vector, token, &mut state, threads);
                at_frame += 1;
                if skip == 0 && at_frame >= MAX_SYMBOLS_PER_FRAME {
                    skip = 1;
                }
            }
            if skip > 0 {
                at_frame = 0;
            }
            frame += skip;
        }
        tokens
    }

    fn step(&self, bytes: &[u8], vector: Vector, token: usize, state: &mut State, threads: usize) {
        let hidden = self.hidden;
        self.embedding.row(bytes, token, &mut state.x);
        for (layer, lstm) in self.layers.iter().enumerate() {
            state.joined[..hidden].copy_from_slice(&state.x);
            state.joined[hidden..].copy_from_slice(&state.hidden[layer]);
            f32_row_matmul(
                vector,
                &state.joined,
                &lstm.weight,
                &lstm.bias,
                &mut state.gates,
                threads,
            );
            let (sigmoids, rest) = state.gates.split_at_mut(2 * hidden);
            let (cell_in, output) = rest.split_at_mut(hidden);
            vector.sigmoid(sigmoids);
            vector.tanh(cell_in);
            vector.sigmoid(output);
            let (input, forget) = sigmoids.split_at(hidden);
            let cell = &mut state.cell[layer];
            for i in 0..hidden {
                cell[i] = forget[i] * cell[i] + input[i] * cell_in[i];
            }
            state.x.copy_from_slice(cell);
            vector.tanh(&mut state.x);
            for (value, &o) in state.x.iter_mut().zip(output.iter()) {
                *value *= o;
            }
            state.hidden[layer].copy_from_slice(&state.x);
        }
        f32_row_matmul(
            vector,
            &state.x,
            &self.projector,
            &self.projector_bias,
            &mut state.out,
            threads,
        );
    }
}

/// Parallel row-major `out = input * weight + bias` for a single input row, streaming sequentially
/// over L1-sized column blocks with dynamic work-stealing across `threads`.
fn f32_row_matmul(
    vector: Vector,
    input: &[f32],
    weight: &[f32],
    bias: &[f32],
    out: &mut [f32],
    threads: usize,
) {
    let depth = input.len();
    let cols = out.len();
    if threads <= 1 || depth.saturating_mul(cols) < 131_072 {
        vector.gemm(
            GemmShape {
                rows: 1,
                depth,
                cols,
            },
            input,
            weight,
            out,
        );
        for (value, &b) in out.iter_mut().zip(bias) {
            *value += b;
        }
        return;
    }
    let chunk = (cols.div_ceil(threads * 3) + 63) & !63;
    let parts = cols.div_ceil(chunk.max(1));
    let out_slice = MutSlice::new(out);
    workers::run(parts, threads, &|part| {
        let c0 = part * chunk;
        let len = (cols - c0).min(chunk);
        let dst = unsafe { out_slice.range(c0, len) };
        dst.copy_from_slice(&bias[c0..c0 + len]);
        let mut k = 0;
        while k + 4 <= depth {
            let [a0, a1, a2, a3] = [input[k], input[k + 1], input[k + 2], input[k + 3]];
            let r0 = &weight[k * cols + c0..][..len];
            let r1 = &weight[(k + 1) * cols + c0..][..len];
            let r2 = &weight[(k + 2) * cols + c0..][..len];
            let r3 = &weight[(k + 3) * cols + c0..][..len];
            for i in 0..len {
                let s0 = madd(a0, r0[i], dst[i]);
                let s1 = a1 * r1[i];
                let s0 = madd(a2, r2[i], s0);
                let s1 = madd(a3, r3[i], s1);
                dst[i] = s0 + s1;
            }
            k += 4;
        }
        for (k, &a) in input.iter().enumerate().skip(k) {
            vector.axpy(dst, a, &weight[k * cols + c0..][..len]);
        }
    });
}
