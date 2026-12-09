use super::layers::{Linear, SwiGlu};
use crate::audio::speech::{
    matmul::HalfMatrix,
    tensor::{Angles, MutSlice, RmsNorm, add_scaled, softmax},
};
use crate::math::{vector::Vector, workers};

/// Max repeating pattern length checked by the hallucination loop guard.
const MAX_REPEAT_PERIOD: usize = 16;
/// Consecutive repetitions of a multi-token phrase before terminating decoding.
const REPEAT_LIMIT: usize = 5;
/// Consecutive repetitions of a single identical token before terminating decoding.
const SINGLE_REPEAT_LIMIT: usize = 8;

/// Causal grouped-query self-attention over the tokens so far, with rotary positions.
pub(in crate::audio::speech) struct SelfAttention {
    pub qkv: Linear,
    pub output: Linear,
    pub q_norm: RmsNorm,
    pub k_norm: RmsNorm,
}

/// Attention from the tokens to the encoded audio.
pub(in crate::audio::speech) struct CrossAttention {
    pub query: Linear,
    pub key_value: Linear,
    pub output: Linear,
    pub q_norm: RmsNorm,
    pub k_norm: RmsNorm,
}

pub(in crate::audio::speech) struct Layer {
    pub self_norm: RmsNorm,
    pub attention: SelfAttention,
    pub cross_norm: RmsNorm,
    pub cross: CrossAttention,
    pub ffn_norm: RmsNorm,
    pub ffn: SwiGlu,
}

/// The text decoder, its output projection tied to the token embedding.
pub(in crate::audio::speech) struct Decoder {
    pub embedding: HalfMatrix,
    pub layers: Vec<Layer>,
    pub norm: RmsNorm,
    pub angles: Angles,
    pub heads: usize,
    pub kv_heads: usize,
    pub head_dim: usize,
    pub eos: usize,
}

/// Head-major KV cache: `keys[head]` and `values[head]` hold contiguous `[time, head_dim]` rows.
struct HeadCache {
    keys: Vec<Vec<f32>>,
    values: Vec<Vec<f32>>,
    len: usize,
}

impl HeadCache {
    fn with_capacity(heads: usize, dim: usize, capacity: usize) -> Self {
        Self {
            keys: (0..heads)
                .map(|_| Vec::with_capacity(capacity * dim))
                .collect(),
            values: (0..heads)
                .map(|_| Vec::with_capacity(capacity * dim))
                .collect(),
            len: 0,
        }
    }

    fn push(&mut self, key: &[f32], value: &[f32], dim: usize) {
        for (h, (k, v)) in key
            .chunks_exact(dim)
            .zip(value.chunks_exact(dim))
            .enumerate()
        {
            self.keys[h].extend_from_slice(k);
            self.values[h].extend_from_slice(v);
        }
        self.len += 1;
    }
}

/// Reusable scratch buffers for single-token decoding steps.
#[derive(Default)]
struct StepScratch {
    x: Vec<f32>,
    normed: Vec<f32>,
    qkv: Vec<f32>,
    query: Vec<f32>,
    context: Vec<f32>,
    proj: Vec<f32>,
    ffn_pairs: Vec<f32>,
    ffn_gated: Vec<f32>,
    scores: Vec<f32>,
}

/// What one decoding pass shares between its steps.
struct Run<'a> {
    bytes: &'a [u8],
    vector: Vector,
    threads: usize,
    audio: Vec<HeadCache>,
    past: Vec<HeadCache>,
    scratch: StepScratch,
}

impl Decoder {
    /// The tokens that follow `prompt` for `time` encoded frames, up to the end of text,
    /// the last position the decoder knows, or a runaway repetition loop.
    pub fn decode(
        &self,
        bytes: &[u8],
        vector: Vector,
        encoded: &[f32],
        time: usize,
        prompt: &[usize],
        threads: usize,
    ) -> Vec<usize> {
        let max_positions = self.angles.positions();
        let max_gen = (time * 2)
            .max(64)
            .min(max_positions.saturating_sub(prompt.len()));
        let reserve = (prompt.len() + max_gen).min(256);
        let mut run = Run {
            bytes,
            vector,
            threads,
            audio: self
                .layers
                .iter()
                .map(|layer| {
                    layer.cross.remember(
                        bytes,
                        vector,
                        (encoded, time),
                        (self.heads, self.head_dim),
                        threads,
                    )
                })
                .collect(),
            past: self
                .layers
                .iter()
                .map(|_| HeadCache::with_capacity(self.kv_heads, self.head_dim, reserve))
                .collect(),
            scratch: StepScratch::default(),
        };
        let mut hidden = self.prefill(&mut run, prompt);
        let mut tokens = Vec::new();
        for step_idx in 0..max_gen {
            let position = prompt.len() + step_idx;
            let next = self.most_likely(bytes, &hidden, threads);
            if next == self.eos {
                break;
            }
            tokens.push(next);
            if let Some(trim) = repeating_tail(&tokens) {
                tokens.truncate(trim);
                break;
            }
            if step_idx + 1 < max_gen {
                self.step(&mut run, next, position, &mut hidden);
            }
        }
        tokens
    }

    /// Runs the entire `prompt` through every layer in one batched pass, filling `run.past` and
    /// returning the normalised hidden state of the last prompt token.
    fn prefill(&self, run: &mut Run<'_>, prompt: &[usize]) -> Vec<f32> {
        let width = self.norm.weight.len();
        let n = prompt.len();
        if n == 0 {
            return vec![0.0; width];
        }
        if n == 1 {
            let mut out = vec![0.0; width];
            self.step(run, prompt[0], 0, &mut out);
            return out;
        }
        let dim = self.head_dim;
        let (query_width, kv_width) = (self.heads * dim, self.kv_heads * dim);
        let qkv_stride = query_width + 2 * kv_width;
        let group = self.heads / self.kv_heads;
        let scale = (dim as f32).sqrt().recip();

        let mut x = vec![0.0; n * width];
        for (p, &token) in prompt.iter().enumerate() {
            self.embedding
                .row(run.bytes, token, &mut x[p * width..(p + 1) * width]);
        }
        let mut normed = vec![0.0; n * width];
        let mut qkv = Vec::new();
        let mut queries = Vec::new();
        let mut context = vec![0.0; n * query_width];
        let mut proj = Vec::new();
        let mut pairs = Vec::new();
        let mut gated = Vec::new();
        let mut scores = Vec::new();

        for (index, layer) in self.layers.iter().enumerate() {
            layer.self_norm.apply(run.vector, &x, &mut normed, 1);
            layer
                .attention
                .qkv
                .apply_into(run.bytes, &normed, n, run.threads, &mut qkv);
            let past = &mut run.past[index];
            for (p, row) in qkv.chunks_exact_mut(qkv_stride).enumerate() {
                let (q, rest) = row.split_at_mut(query_width);
                let (k, v) = rest.split_at_mut(kv_width);
                layer.attention.q_norm.apply_in_place(run.vector, q);
                layer.attention.k_norm.apply_in_place(run.vector, k);
                self.angles.rotate(q, p);
                self.angles.rotate(k, p);
                past.push(k, v, dim);
            }
            context.fill(0.0);
            for p in 0..n {
                let q_row = &qkv[p * qkv_stride..p * qkv_stride + query_width];
                let c_row = &mut context[p * query_width..(p + 1) * query_width];
                let visible = p + 1;
                scores.resize(visible, 0.0);
                for kh in 0..self.kv_heads {
                    let keys = &past.keys[kh];
                    let values = &past.values[kh];
                    for g in 0..group {
                        let head = kh * group + g;
                        let q = &q_row[head * dim..][..dim];
                        let out = &mut c_row[head * dim..][..dim];
                        for (t, score) in scores.iter_mut().enumerate() {
                            *score = run.vector.dot(q, &keys[t * dim..][..dim]) * scale;
                        }
                        softmax(run.vector, &mut scores);
                        for (t, &w) in scores.iter().enumerate() {
                            run.vector.axpy(out, w, &values[t * dim..][..dim]);
                        }
                    }
                }
            }
            layer
                .attention
                .output
                .apply_into(run.bytes, &context, n, run.threads, &mut proj);
            add_scaled(&mut x, 1.0, &proj);

            layer.cross_norm.apply(run.vector, &x, &mut normed, 1);
            layer
                .cross
                .query
                .apply_into(run.bytes, &normed, n, run.threads, &mut queries);
            layer.cross.q_norm.apply_in_place(run.vector, &mut queries);
            let audio = &run.audio[index];
            let audio_len = audio.len;
            context.fill(0.0);
            let ctx_out = MutSlice::new(&mut context);
            let q_slice = queries.as_slice();
            workers::run(self.heads, run.threads, &|head| {
                let keys = &audio.keys[head];
                let values = &audio.values[head];
                let mut local_scores = vec![0.0; audio_len];
                for p in 0..n {
                    let q = &q_slice[p * query_width + head * dim..][..dim];
                    let out = unsafe { ctx_out.range(p * query_width + head * dim, dim) };
                    for (t, score) in local_scores.iter_mut().enumerate() {
                        *score = run.vector.dot(q, &keys[t * dim..][..dim]) * scale;
                    }
                    softmax(run.vector, &mut local_scores);
                    for (t, &w) in local_scores.iter().enumerate() {
                        run.vector.axpy(out, w, &values[t * dim..][..dim]);
                    }
                }
            });
            layer
                .cross
                .output
                .apply_into(run.bytes, &context, n, run.threads, &mut proj);
            add_scaled(&mut x, 1.0, &proj);

            layer.ffn_norm.apply(run.vector, &x, &mut normed, 1);
            layer.ffn.run_into(
                run.bytes,
                run.vector,
                (&normed, n),
                run.threads,
                (&mut pairs, &mut gated, &mut proj),
            );
            add_scaled(&mut x, 1.0, &proj);
        }

        let mut out = vec![0.0; width];
        self.norm
            .apply(run.vector, &x[(n - 1) * width..n * width], &mut out, 1);
        out
    }

    /// Writes the normalised hidden state after feeding `token` at `position` into `out`.
    fn step(&self, run: &mut Run<'_>, token: usize, position: usize, out: &mut Vec<f32>) {
        let width = self.norm.weight.len();
        let dim = self.head_dim;
        let (query_width, kv_width) = (self.heads * dim, self.kv_heads * dim);
        let group = self.heads / self.kv_heads;
        let scale = (dim as f32).sqrt().recip();

        let scratch = &mut run.scratch;
        scratch.x.resize(width, 0.0);
        scratch.normed.resize(width, 0.0);
        self.embedding.row(run.bytes, token, &mut scratch.x);

        for (index, layer) in self.layers.iter().enumerate() {
            layer
                .self_norm
                .apply(run.vector, &scratch.x, &mut scratch.normed, 1);
            layer.attention.qkv.apply_into(
                run.bytes,
                &scratch.normed,
                1,
                run.threads,
                &mut scratch.qkv,
            );
            let (query, rest) = scratch.qkv.split_at_mut(query_width);
            let (key, value) = rest.split_at_mut(kv_width);
            layer.attention.q_norm.apply_in_place(run.vector, query);
            layer.attention.k_norm.apply_in_place(run.vector, key);
            self.angles.rotate(query, position);
            self.angles.rotate(key, position);
            let past = &mut run.past[index];
            past.push(key, value, dim);

            scratch.context.resize(query_width, 0.0);
            scratch.context.fill(0.0);
            scratch.scores.resize(past.len, 0.0);
            for kh in 0..self.kv_heads {
                let keys = &past.keys[kh];
                let values = &past.values[kh];
                for g in 0..group {
                    let head = kh * group + g;
                    let q = &query[head * dim..][..dim];
                    let ctx = &mut scratch.context[head * dim..][..dim];
                    for (t, score) in scratch.scores.iter_mut().enumerate() {
                        *score = run.vector.dot(q, &keys[t * dim..][..dim]) * scale;
                    }
                    softmax(run.vector, &mut scratch.scores);
                    for (t, &w) in scratch.scores.iter().enumerate() {
                        run.vector.axpy(ctx, w, &values[t * dim..][..dim]);
                    }
                }
            }
            layer.attention.output.apply_into(
                run.bytes,
                &scratch.context,
                1,
                run.threads,
                &mut scratch.proj,
            );
            add_scaled(&mut scratch.x, 1.0, &scratch.proj);

            layer
                .cross_norm
                .apply(run.vector, &scratch.x, &mut scratch.normed, 1);
            layer.cross.query.apply_into(
                run.bytes,
                &scratch.normed,
                1,
                run.threads,
                &mut scratch.query,
            );
            layer
                .cross
                .q_norm
                .apply_in_place(run.vector, &mut scratch.query);
            let audio = &run.audio[index];
            scratch.context.fill(0.0);
            let audio_ops = self.heads * audio.len * dim;
            if audio_ops >= 65_536 && run.threads > 1 {
                let ctx_out = MutSlice::new(&mut scratch.context);
                let q_slice = scratch.query.as_slice();
                workers::run(self.heads, run.threads, &|head| {
                    let keys = &audio.keys[head];
                    let values = &audio.values[head];
                    let q = &q_slice[head * dim..][..dim];
                    let ctx = unsafe { ctx_out.range(head * dim, dim) };
                    let mut local_scores = vec![0.0; audio.len];
                    for (t, score) in local_scores.iter_mut().enumerate() {
                        *score = run.vector.dot(q, &keys[t * dim..][..dim]) * scale;
                    }
                    softmax(run.vector, &mut local_scores);
                    for (t, &w) in local_scores.iter().enumerate() {
                        run.vector.axpy(ctx, w, &values[t * dim..][..dim]);
                    }
                });
            } else {
                scratch.scores.resize(audio.len, 0.0);
                for head in 0..self.heads {
                    let keys = &audio.keys[head];
                    let values = &audio.values[head];
                    let q = &scratch.query[head * dim..][..dim];
                    let ctx = &mut scratch.context[head * dim..][..dim];
                    for (t, score) in scratch.scores.iter_mut().enumerate() {
                        *score = run.vector.dot(q, &keys[t * dim..][..dim]) * scale;
                    }
                    softmax(run.vector, &mut scratch.scores);
                    for (t, &w) in scratch.scores.iter().enumerate() {
                        run.vector.axpy(ctx, w, &values[t * dim..][..dim]);
                    }
                }
            }
            layer.cross.output.apply_into(
                run.bytes,
                &scratch.context,
                1,
                run.threads,
                &mut scratch.proj,
            );
            add_scaled(&mut scratch.x, 1.0, &scratch.proj);

            layer
                .ffn_norm
                .apply(run.vector, &scratch.x, &mut scratch.normed, 1);
            layer.ffn.run_into(
                run.bytes,
                run.vector,
                (&scratch.normed, 1),
                run.threads,
                (
                    &mut scratch.ffn_pairs,
                    &mut scratch.ffn_gated,
                    &mut scratch.proj,
                ),
            );
            add_scaled(&mut scratch.x, 1.0, &scratch.proj);
        }

        out.resize(width, 0.0);
        self.norm.apply(run.vector, &scratch.x, out, 1);
    }

    /// The token whose embedding best matches `hidden`, the first on a tie.
    fn most_likely(&self, bytes: &[u8], hidden: &[f32], threads: usize) -> usize {
        let rows = self.embedding.depth;
        let tasks = if threads <= 1 {
            1
        } else {
            (threads * 3).min(rows.max(1))
        };
        let per_task = (rows.div_ceil(tasks) + 3) & !3;
        let best = |span: std::ops::Range<usize>| {
            let mut winner = (0usize, f32::NEG_INFINITY);
            let mut token = span.start;
            while token + 4 <= span.end {
                let scores = self.embedding.dot_4_rows(bytes, token, hidden);
                for (i, score) in scores.into_iter().enumerate() {
                    if score > winner.1 {
                        winner = (token + i, score);
                    }
                }
                token += 4;
            }
            while token < span.end {
                let score = self.embedding.dot_row(bytes, token, hidden);
                if score > winner.1 {
                    winner = (token, score);
                }
                token += 1;
            }
            winner
        };
        let spans = rows.div_ceil(per_task.max(1));
        workers::map(spans, threads, |span| {
            let first = span * per_task;
            best(first..(first + per_task).min(rows))
        })
        .into_iter()
        .fold((0, f32::NEG_INFINITY), |best, (token, score)| {
            if score > best.1 { (token, score) } else { best }
        })
        .0
    }

    pub fn fits(&self, audio_width: usize, vocab: usize) -> bool {
        let width = self.norm.weight.len();
        let dim = self.head_dim;
        self.heads >= 1
            && self.kv_heads >= 1
            && self.heads.is_multiple_of(self.kv_heads)
            && dim.is_multiple_of(2)
            && self.angles.positions() > 0
            && self.embedding.cols == width
            && self.embedding.depth == vocab
            && self.eos < vocab
            && self.layers.iter().all(|layer| {
                layer.fits(
                    width,
                    audio_width,
                    self.heads * dim,
                    self.kv_heads * dim,
                    dim,
                )
            })
    }
}

/// If `tokens` ends in a degenerate repetition loop, returns the length to truncate back to
/// (keeping one copy of the repeated phrase).
pub(super) fn repeating_tail(tokens: &[usize]) -> Option<usize> {
    let n = tokens.len();
    for period in 1..=MAX_REPEAT_PERIOD {
        let needed = if period == 1 {
            SINGLE_REPEAT_LIMIT
        } else {
            period * REPEAT_LIMIT
        };
        if n < needed {
            continue;
        }
        let tail = &tokens[n - needed..];
        if tail[period..] == tail[..needed - period] {
            return Some(n - needed + period);
        }
    }
    None
}

impl CrossAttention {
    /// The keys, normalised per head, and values of the encoded audio in head-major layout.
    fn remember(
        &self,
        bytes: &[u8],
        vector: Vector,
        (encoded, time): (&[f32], usize),
        (heads, dim): (usize, usize),
        threads: usize,
    ) -> HeadCache {
        let width = self.output.matrix.depth;
        let both = self.key_value.apply(bytes, encoded, time, threads);
        let mut cache = HeadCache::with_capacity(heads, dim, time);
        for row in both.chunks_exact(2 * width) {
            let (keys, values) = row.split_at(width);
            cache.push(keys, values, dim);
        }
        for head_keys in &mut cache.keys {
            self.k_norm.apply_in_place(vector, head_keys);
        }
        cache
    }
}

impl Layer {
    fn fits(
        &self,
        width: usize,
        audio_width: usize,
        query_width: usize,
        kv_width: usize,
        dim: usize,
    ) -> bool {
        let norms_fit = [&self.self_norm, &self.cross_norm, &self.ffn_norm]
            .iter()
            .all(|norm| norm.weight.len() == width);
        let head_norms_fit = [
            &self.attention.q_norm,
            &self.attention.k_norm,
            &self.cross.q_norm,
            &self.cross.k_norm,
        ]
        .iter()
        .all(|norm| norm.weight.len() == dim);
        norms_fit
            && head_norms_fit
            && self.attention.qkv.fits(width, query_width + 2 * kv_width)
            && self.attention.output.fits(query_width, width)
            && self.cross.query.fits(width, query_width)
            && self.cross.key_value.fits(audio_width, 2 * query_width)
            && self.cross.output.fits(query_width, width)
            && self.ffn.fits(width)
    }
}
