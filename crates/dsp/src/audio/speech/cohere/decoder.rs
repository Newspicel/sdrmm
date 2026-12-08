use super::layers::{Linear, SwiGlu};
use crate::audio::speech::{
    matmul::HalfMatrix,
    tensor::{Angles, RmsNorm, add_scaled, softmax},
};
use crate::math::vector::Vector;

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

/// One layer's keys and values, rows of one width.
#[derive(Default)]
struct Keyed {
    keys: Vec<f32>,
    values: Vec<f32>,
}

/// What one decoding pass shares between its steps.
struct Run<'a> {
    bytes: &'a [u8],
    vector: Vector,
    threads: usize,
    audio: Vec<Keyed>,
    past: Vec<Keyed>,
}

impl Decoder {
    /// The tokens that follow `prompt` for `time` encoded frames, up to the end of text or
    /// the last position the decoder knows.
    pub fn decode(
        &self,
        bytes: &[u8],
        vector: Vector,
        encoded: &[f32],
        time: usize,
        prompt: &[usize],
        threads: usize,
    ) -> Vec<usize> {
        let mut run = Run {
            bytes,
            vector,
            threads,
            audio: self
                .layers
                .iter()
                .map(|layer| layer.cross.remember(bytes, encoded, time, threads))
                .collect(),
            past: self.layers.iter().map(|_| Keyed::default()).collect(),
        };
        let mut hidden = Vec::new();
        for (position, &token) in prompt.iter().enumerate() {
            hidden = self.step(&mut run, token, position);
        }
        let mut tokens = Vec::new();
        for position in prompt.len()..self.angles.positions() {
            let next = self.most_likely(bytes, vector, &hidden, threads);
            if next == self.eos {
                break;
            }
            tokens.push(next);
            if position + 1 < self.angles.positions() {
                hidden = self.step(&mut run, next, position);
            }
        }
        tokens
    }

    /// The normalised hidden state after feeding `token` at `position`.
    fn step(&self, run: &mut Run<'_>, token: usize, position: usize) -> Vec<f32> {
        let width = self.norm.weight.len();
        let mut x = vec![0.0; width];
        self.embedding.row(run.bytes, token, &mut x);
        let mut normed = vec![0.0; width];
        for (index, layer) in self.layers.iter().enumerate() {
            layer.self_norm.apply(&x, &mut normed);
            let attended = self.attend_past(run, layer, index, &normed, position);
            add_scaled(&mut x, 1.0, &attended);
            layer.cross_norm.apply(&x, &mut normed);
            let heard = self.attend_audio(run, layer, index, &normed);
            add_scaled(&mut x, 1.0, &heard);
            layer.ffn_norm.apply(&x, &mut normed);
            let fed = layer
                .ffn
                .run(run.bytes, run.vector, &normed, 1, run.threads);
            add_scaled(&mut x, 1.0, &fed);
        }
        self.norm.apply(&x, &mut normed);
        normed
    }

    fn attend_past(
        &self,
        run: &mut Run<'_>,
        layer: &Layer,
        index: usize,
        input: &[f32],
        position: usize,
    ) -> Vec<f32> {
        let dim = self.head_dim;
        let (query_width, kv_width) = (self.heads * dim, self.kv_heads * dim);
        let attention = &layer.attention;
        let mut qkv = attention.qkv.apply(run.bytes, input, 1, run.threads);
        let (query, rest) = qkv.split_at_mut(query_width);
        let (key, value) = rest.split_at_mut(kv_width);
        attention.q_norm.apply_in_place(query);
        attention.k_norm.apply_in_place(key);
        self.angles.rotate(query, position);
        self.angles.rotate(key, position);
        let past = &mut run.past[index];
        past.keys.extend_from_slice(key);
        past.values.extend_from_slice(value);
        let group = self.heads / self.kv_heads;
        let context = self.context(run.vector, query, past, kv_width, |head| head / group);
        attention.output.apply(run.bytes, &context, 1, run.threads)
    }

    fn attend_audio(&self, run: &Run<'_>, layer: &Layer, index: usize, input: &[f32]) -> Vec<f32> {
        let cross = &layer.cross;
        let mut query = cross.query.apply(run.bytes, input, 1, run.threads);
        cross.q_norm.apply_in_place(&mut query);
        let audio = &run.audio[index];
        let width = self.heads * self.head_dim;
        let context = self.context(run.vector, &query, audio, width, |head| head);
        cross.output.apply(run.bytes, &context, 1, run.threads)
    }

    /// Each query head's mix of the values, weighted by how well it matches each key; `source`
    /// names the key and value head a query head reads.
    fn context(
        &self,
        vector: Vector,
        query: &[f32],
        keyed: &Keyed,
        stride: usize,
        source: impl Fn(usize) -> usize,
    ) -> Vec<f32> {
        let dim = self.head_dim;
        let rows = keyed.keys.len() / stride;
        let scale = (dim as f32).sqrt().recip();
        let mut context = vec![0.0; query.len()];
        let mut scores = vec![0.0; rows];
        for (head, (q, out)) in query
            .chunks_exact(dim)
            .zip(context.chunks_exact_mut(dim))
            .enumerate()
        {
            let offset = source(head) * dim;
            for (row, score) in scores.iter_mut().enumerate() {
                *score = vector.dot(q, &keyed.keys[row * stride + offset..][..dim]) * scale;
            }
            softmax(&mut scores);
            for (row, &weight) in scores.iter().enumerate() {
                vector.axpy(out, weight, &keyed.values[row * stride + offset..][..dim]);
            }
        }
        context
    }

    /// The token whose embedding best matches `hidden`, the first on a tie.
    fn most_likely(&self, bytes: &[u8], vector: Vector, hidden: &[f32], threads: usize) -> usize {
        let rows = self.embedding.depth;
        let per_worker = rows.div_ceil(threads.clamp(1, rows.max(1)));
        let best = |span: std::ops::Range<usize>| {
            let mut row = vec![0.0; self.embedding.cols];
            span.map(|token| {
                self.embedding.row(bytes, token, &mut row);
                (token, vector.dot(hidden, &row))
            })
            .fold((0, f32::NEG_INFINITY), |best, (token, score)| {
                if score > best.1 { (token, score) } else { best }
            })
        };
        std::thread::scope(|scope| {
            let workers: Vec<_> = (0..rows)
                .step_by(per_worker.max(1))
                .map(|first| scope.spawn(move || best(first..(first + per_worker).min(rows))))
                .collect();
            workers
                .into_iter()
                .map(|worker| match worker.join() {
                    Ok(found) => found,
                    Err(panic) => std::panic::resume_unwind(panic),
                })
                .fold((0, f32::NEG_INFINITY), |best, (token, score)| {
                    if score > best.1 { (token, score) } else { best }
                })
                .0
        })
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

impl CrossAttention {
    /// The keys, normalised per head, and values of the encoded audio.
    fn remember(&self, bytes: &[u8], encoded: &[f32], time: usize, threads: usize) -> Keyed {
        let width = self.output.matrix.depth;
        let both = self.key_value.apply(bytes, encoded, time, threads);
        let mut keyed = Keyed {
            keys: Vec::with_capacity(time * width),
            values: Vec::with_capacity(time * width),
        };
        for row in both.chunks_exact(2 * width) {
            keyed.keys.extend_from_slice(&row[..width]);
            keyed.values.extend_from_slice(&row[width..]);
        }
        self.k_norm.apply_in_place(&mut keyed.keys);
        keyed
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
