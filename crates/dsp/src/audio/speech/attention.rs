use super::{
    matmul::{HalfMatrix, matmul, matmul_f32, matmul_shared},
    tensor::{MutSlice, softmax},
};
use crate::math::{
    vector::{GemmShape, Vector},
    workers,
};

/// Multi-head self-attention with Transformer-XL relative positions, as the `FastConformer` uses.
pub(super) struct Attention {
    pub query: HalfMatrix,
    pub key: HalfMatrix,
    pub value: HalfMatrix,
    pub output: HalfMatrix,
    pub position: HalfMatrix,
    pub bias_u: Vec<f32>,
    pub bias_v: Vec<f32>,
    pub heads: usize,
}

struct Projected<'a> {
    query: &'a [f32],
    key: &'a [f32],
    value: &'a [f32],
    position: &'a [f32],
    time: usize,
    width: usize,
}

impl Attention {
    /// Attends `time` normalised frames to each other, `positions` holding the `2 * time - 1`
    /// relative position encodings from `time - 1` down to `1 - time`.
    pub fn run(
        &self,
        bytes: &[u8],
        vector: Vector,
        input: &[f32],
        positions: &[f32],
        time: usize,
        threads: usize,
    ) -> Vec<f32> {
        let width = self.query.cols;
        let mut query = vec![0.0; time * width];
        let mut key = vec![0.0; time * width];
        let mut value = vec![0.0; time * width];
        matmul_shared(
            bytes,
            input,
            time,
            &mut [
                (&self.query, &mut query),
                (&self.key, &mut key),
                (&self.value, &mut value),
            ],
            threads,
        );
        let mut position = vec![0.0; (2 * time - 1) * width];
        matmul(
            bytes,
            &self.position,
            positions,
            2 * time - 1,
            &mut position,
            threads,
        );
        let projected = Projected {
            query: &query,
            key: &key,
            value: &value,
            position: &position,
            time,
            width,
        };
        let context = self.heads_context(vector, &projected, threads);
        let mut out = vec![0.0; time * width];
        matmul(bytes, &self.output, &context, time, &mut out, threads);
        out
    }

    fn heads_context(&self, vector: Vector, projected: &Projected<'_>, threads: usize) -> Vec<f32> {
        by_head_into(
            self.heads,
            projected.time,
            projected.width,
            threads,
            |head, dst_out| self.head(vector, projected, head, dst_out),
        )
    }

    fn head(&self, vector: Vector, p: &Projected<'_>, head: usize, head_out: &mut [f32]) {
        let (time, width) = (p.time, p.width);
        let dim = width / self.heads;
        let start = head * dim;
        let positions = 2 * time - 1;
        let mut query_u = vec![0.0; time * dim];
        let mut query_v = vec![0.0; time * dim];
        let bias_u = &self.bias_u[start..start + dim];
        let bias_v = &self.bias_v[start..start + dim];
        for t in 0..time {
            let src = &p.query[t * width + start..][..dim];
            let qu = &mut query_u[t * dim..][..dim];
            let qv = &mut query_v[t * dim..][..dim];
            for d in 0..dim {
                qu[d] = src[d] + bias_u[d];
                qv[d] = src[d] + bias_v[d];
            }
        }
        let key_t = extract_transposed(p.key, time, width, start, dim);
        let position_t = extract_transposed(p.position, positions, width, start, dim);
        let value = extract_head(p.value, time, width, start, dim);
        let mut content = vec![0.0; time * time];
        matmul_f32(
            vector,
            GemmShape {
                rows: time,
                depth: dim,
                cols: time,
            },
            &query_u,
            &key_t,
            &mut content,
        );
        let mut relative = vec![0.0; time * positions];
        matmul_f32(
            vector,
            GemmShape {
                rows: time,
                depth: dim,
                cols: positions,
            },
            &query_v,
            &position_t,
            &mut relative,
        );
        let scale = (dim as f32).sqrt().recip();
        for (i, row) in content.chunks_exact_mut(time).enumerate() {
            let shifted = &relative[i * positions + time - 1 - i..][..time];
            for (score, &rel) in row.iter_mut().zip(shifted) {
                *score = (*score + rel) * scale;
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
            &content,
            &value,
            head_out,
        );
    }
}

/// Extracts `[rows, dim]` from `[rows, stride]` at column `offset`.
pub(super) fn extract_head(
    from: &[f32],
    rows: usize,
    stride: usize,
    offset: usize,
    dim: usize,
) -> Vec<f32> {
    let mut out = vec![0.0; rows * dim];
    for (r, row) in out.chunks_exact_mut(dim).enumerate() {
        row.copy_from_slice(&from[r * stride + offset..][..dim]);
    }
    out
}

/// Extracts `[rows, dim]` from `[rows, stride]` at column `offset` directly transposed as `[dim, rows]`.
pub(super) fn extract_transposed(
    from: &[f32],
    rows: usize,
    stride: usize,
    offset: usize,
    dim: usize,
) -> Vec<f32> {
    let mut out = vec![0.0; dim * rows];
    for r in 0..rows {
        let src = &from[r * stride + offset..][..dim];
        for (d, &v) in src.iter().enumerate() {
            out[d * rows + r] = v;
        }
    }
    out
}

/// Runs `head` for every head on up to `threads` threads and writes each head's `[time, head_dim]`
/// output directly into its columns of the returned `[time, width]` context buffer.
pub(super) fn by_head_into(
    heads: usize,
    time: usize,
    width: usize,
    threads: usize,
    head: impl Fn(usize, &mut [f32]) + Sync,
) -> Vec<f32> {
    let head_dim = width / heads;
    let mut context = vec![0.0; time * width];
    let ctx = MutSlice::new(&mut context);
    workers::run(heads, threads, &|index| {
        let mut buf = vec![0.0; time * head_dim];
        head(index, &mut buf);
        for (t, row) in buf.chunks_exact(head_dim).enumerate() {
            let dst = unsafe { ctx.range(t * width + index * head_dim, head_dim) };
            dst.copy_from_slice(row);
        }
    });
    context
}

/// Sinusoidal encodings for relative positions `time - 1` down to `1 - time`, sine and cosine
/// interleaved per frequency.
pub(super) fn relative_positions(time: usize, width: usize) -> Vec<f32> {
    let rows = 2 * time - 1;
    let half = width / 2;
    let inv_freqs: Vec<f32> = (0..half)
        .map(|i| (1.0 / 10000f64.powf(2.0 * i as f64 / width as f64)) as f32)
        .collect();
    let mut out = vec![0.0; rows * width];
    for (p, row) in out.chunks_exact_mut(width).enumerate() {
        let position = ((time as f64 - 1.0) - p as f64) as f32;
        for (pair, &inv_freq) in row.as_chunks_mut::<2>().0.iter_mut().zip(&inv_freqs) {
            let (s, c) = f64::from(position * inv_freq).sin_cos();
            pair[0] = s as f32;
            pair[1] = c as f32;
        }
    }
    out
}
