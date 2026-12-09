//! Half-matrix products with AVX2, FMA and F16C, picked at run time: the hardware widens the
//! halves and fuses the multiply-adds that the portable path does one step at a time.

use std::{
    arch::x86_64::{
        __m256, _mm_loadu_si128, _mm256_add_ps, _mm256_cvtph_ps, _mm256_fmadd_ps, _mm256_loadu_ps,
        _mm256_set1_ps, _mm256_setzero_ps, _mm256_storeu_ps,
    },
    ops::Range,
};

use super::{HalfMatrix, OutGrid, PANEL_COLS, PANEL_DEPTH, TILE_ROWS, widen, with_panel};

/// Rows in one register tile: six rows of sixteen columns fill twelve of the sixteen registers.
pub(super) const TILE: usize = 6;
const WIDTH: usize = 16;

pub(super) fn available() -> bool {
    is_x86_feature_detected!("avx2")
        && is_x86_feature_detected!("fma")
        && is_x86_feature_detected!("f16c")
}

/// Each whole tile of [`TILE`] input rows laid out a column at a time, so a step reads its
/// six multipliers side by side.
#[target_feature(enable = "avx2,fma,f16c")]
pub(super) fn pack_rows(input: &[f32], rows: usize, depth: usize) -> Vec<f32> {
    let tiles = rows / TILE;
    let mut packed = vec![0.0; tiles * depth * TILE];
    for (tile, out) in packed.chunks_exact_mut(depth * TILE).enumerate() {
        for i in 0..TILE {
            let line = &input[(tile * TILE + i) * depth..][..depth];
            for (column, &value) in out.as_chunks_mut::<TILE>().0.iter_mut().zip(line) {
                column[i] = value;
            }
        }
    }
    packed
}

/// `input x matrix` for the `span` of columns, written directly into `out`.
///
/// # Safety
/// The caller must ensure no other thread reads or writes columns in `span` of `out`.
#[target_feature(enable = "avx2,fma,f16c")]
pub(super) unsafe fn columns(
    bytes: &[u8],
    matrix: &HalfMatrix,
    input: &[f32],
    packed: &[f32],
    rows: usize,
    span: Range<usize>,
    out: OutGrid,
) {
    if rows < TILE_ROWS {
        for row in 0..rows {
            let dst = unsafe { out.row_span_mut(row, &span) };
            row_product(
                bytes,
                matrix,
                &input[row * matrix.depth..][..matrix.depth],
                &span,
                dst,
            );
        }
        return;
    }
    for row in 0..rows {
        unsafe { out.row_span_mut(row, &span) }.fill(0.0);
    }
    with_panel(|panel| {
        for c0 in span.clone().step_by(PANEL_COLS) {
            let pc = (span.end - c0).min(PANEL_COLS);
            for k0 in (0..matrix.depth).step_by(PANEL_DEPTH) {
                let pk = (matrix.depth - k0).min(PANEL_DEPTH);
                pack(bytes, matrix, (k0, pk), (c0, pc), panel);
                let block = Block {
                    panel,
                    packed,
                    input,
                    depth: matrix.depth,
                    k0,
                    pk,
                    col: c0,
                    pc,
                };
                let tiles = rows / TILE;
                for tile in 0..tiles {
                    unsafe { block.tile(tile, out) };
                }
                for row in tiles * TILE..rows {
                    unsafe { block.row(row, out) };
                }
            }
        }
    });
}

/// `pk` rows of `pc` halves from column `c0` widened into `panel`, each row padded to
/// [`PANEL_COLS`] with zeros.
#[target_feature(enable = "avx2,fma,f16c")]
fn pack(
    bytes: &[u8],
    matrix: &HalfMatrix,
    (k0, pk): (usize, usize),
    (c0, pc): (usize, usize),
    panel: &mut [f32],
) {
    for k in 0..pk {
        let start = matrix.at + 2 * ((k0 + k) * matrix.cols + c0);
        let halves = &bytes[start..start + 2 * pc];
        let line = &mut panel[k * PANEL_COLS..(k + 1) * PANEL_COLS];
        let (eights, rest) = halves.as_chunks::<16>();
        for (out, eight) in line.as_chunks_mut::<8>().0.iter_mut().zip(eights) {
            *out = widen8(eight);
        }
        let done = eights.len() * 8;
        for (value, pair) in line[done..].iter_mut().zip(rest.as_chunks::<2>().0) {
            *value = widen(u16::from_le_bytes(*pair));
        }
        line[pc..].fill(0.0);
    }
}

#[target_feature(enable = "avx2,fma,f16c")]
fn widen8(halves: &[u8; 16]) -> [f32; 8] {
    let mut out = [0.0; 8];
    unsafe {
        let wide = _mm256_cvtph_ps(_mm_loadu_si128(halves.as_ptr().cast()));
        _mm256_storeu_ps(out.as_mut_ptr(), wide);
    }
    out
}

struct Block<'a> {
    panel: &'a [f32],
    packed: &'a [f32],
    input: &'a [f32],
    depth: usize,
    k0: usize,
    pk: usize,
    col: usize,
    pc: usize,
}

impl Block<'_> {
    #[target_feature(enable = "avx2,fma,f16c")]
    unsafe fn tile(&self, tile: usize, out: OutGrid) {
        let start = (tile * self.depth + self.k0) * TILE;
        let steps = self.packed[start..start + self.pk * TILE]
            .as_chunks::<TILE>()
            .0;
        let lines = self.panel.as_chunks::<PANEL_COLS>().0;
        for c in (0..self.pc).step_by(WIDTH) {
            let used = (self.pc - c).min(WIDTH);
            let col_start = self.col + c;
            let mut acc: [[__m256; 2]; TILE] = std::array::from_fn(|i| {
                let mut held = [0.0; WIDTH];
                let row =
                    unsafe { out.row_span_mut(tile * TILE + i, &(col_start..col_start + used)) };
                held[..used].copy_from_slice(row);
                load16(&held)
            });
            for (a, line) in steps.iter().zip(lines) {
                let Some(b) = line[c..].first_chunk::<WIDTH>() else {
                    return;
                };
                let [b0, b1] = load16(b);
                for (sums, &value) in acc.iter_mut().zip(a) {
                    let a = _mm256_set1_ps(value);
                    sums[0] = _mm256_fmadd_ps(a, b0, sums[0]);
                    sums[1] = _mm256_fmadd_ps(a, b1, sums[1]);
                }
            }
            for (i, sums) in acc.iter().enumerate() {
                let held = store16(*sums);
                let row =
                    unsafe { out.row_span_mut(tile * TILE + i, &(col_start..col_start + used)) };
                row.copy_from_slice(&held[..used]);
            }
        }
    }

    #[target_feature(enable = "avx2,fma,f16c")]
    unsafe fn row(&self, row: usize, out: OutGrid) {
        let at = row * self.depth + self.k0;
        let line = &self.input[at..at + self.pk];
        let lines = self.panel.as_chunks::<PANEL_COLS>().0;
        for c in (0..self.pc).step_by(WIDTH) {
            let used = (self.pc - c).min(WIDTH);
            let col_start = self.col + c;
            let mut held = [0.0; WIDTH];
            let dst = unsafe { out.row_span_mut(row, &(col_start..col_start + used)) };
            held[..used].copy_from_slice(dst);
            let mut sums = load16(&held);
            for (&value, panel_line) in line.iter().zip(lines) {
                let Some(b) = panel_line[c..].first_chunk::<WIDTH>() else {
                    return;
                };
                let [b0, b1] = load16(b);
                let a = _mm256_set1_ps(value);
                sums[0] = _mm256_fmadd_ps(a, b0, sums[0]);
                sums[1] = _mm256_fmadd_ps(a, b1, sums[1]);
            }
            let held = store16(sums);
            dst.copy_from_slice(&held[..used]);
        }
    }
}

#[target_feature(enable = "avx2,fma,f16c")]
fn load16(values: &[f32; WIDTH]) -> [__m256; 2] {
    unsafe {
        [
            _mm256_loadu_ps(values.as_ptr()),
            _mm256_loadu_ps(values.as_ptr().add(8)),
        ]
    }
}

#[target_feature(enable = "avx2,fma,f16c")]
fn store16(sums: [__m256; 2]) -> [f32; WIDTH] {
    let mut out = [0.0; WIDTH];
    unsafe {
        _mm256_storeu_ps(out.as_mut_ptr(), sums[0]);
        _mm256_storeu_ps(out.as_mut_ptr().add(8), sums[1]);
    }
    out
}

/// One input row times the matrix's `span` of columns, streaming sequentially in L1-sized
/// column blocks, four matrix rows per pass with two independent accumulators to hide FMA latency.
#[target_feature(enable = "avx2,fma,f16c")]
fn row_product(
    bytes: &[u8],
    matrix: &HalfMatrix,
    input: &[f32],
    span: &Range<usize>,
    out: &mut [f32],
) {
    const ROW_BLOCK: usize = 512;
    out.fill(0.0);
    for off in (0..out.len()).step_by(ROW_BLOCK) {
        let len = (out.len() - off).min(ROW_BLOCK);
        let col0 = span.start + off;
        let sub = &mut out[off..off + len];
        let halves = |k: usize| {
            let start = matrix.at + 2 * (k * matrix.cols + col0);
            &bytes[start..start + 2 * len]
        };
        let eights = sub.len() / 8;
        let quads = input.len() / 4 * 4;
        for k in (0..quads).step_by(4) {
            let lines = [halves(k), halves(k + 1), halves(k + 2), halves(k + 3)];
            let scales = [input[k], input[k + 1], input[k + 2], input[k + 3]];
            add_four_rows(sub, &lines, &scales, eights);
        }
        for (k, &scale) in input.iter().enumerate().skip(quads) {
            add_one_row(sub, halves(k), scale, eights);
        }
    }
}

#[target_feature(enable = "avx2,fma,f16c")]
fn add_four_rows(out: &mut [f32], lines: &[&[u8]; 4], scales: &[f32; 4], eights: usize) {
    let a0 = _mm256_set1_ps(scales[0]);
    let a1 = _mm256_set1_ps(scales[1]);
    let a2 = _mm256_set1_ps(scales[2]);
    let a3 = _mm256_set1_ps(scales[3]);
    let r0 = lines[0].as_chunks::<16>().0;
    let r1 = lines[1].as_chunks::<16>().0;
    let r2 = lines[2].as_chunks::<16>().0;
    let r3 = lines[3].as_chunks::<16>().0;
    for (step, chunk) in out
        .as_chunks_mut::<8>()
        .0
        .iter_mut()
        .enumerate()
        .take(eights)
    {
        unsafe {
            let mut s0 = _mm256_loadu_ps(chunk.as_ptr());
            let w0 = _mm256_cvtph_ps(_mm_loadu_si128(r0[step].as_ptr().cast()));
            let w1 = _mm256_cvtph_ps(_mm_loadu_si128(r1[step].as_ptr().cast()));
            let w2 = _mm256_cvtph_ps(_mm_loadu_si128(r2[step].as_ptr().cast()));
            let w3 = _mm256_cvtph_ps(_mm_loadu_si128(r3[step].as_ptr().cast()));
            s0 = _mm256_fmadd_ps(a0, w0, s0);
            let s1 = _mm256_fmadd_ps(a1, w1, _mm256_setzero_ps());
            s0 = _mm256_fmadd_ps(a2, w2, s0);
            let s1 = _mm256_fmadd_ps(a3, w3, s1);
            _mm256_storeu_ps(chunk.as_mut_ptr(), _mm256_add_ps(s0, s1));
        }
    }
    for (c, value) in out.iter_mut().enumerate().skip(eights * 8) {
        for (line, &scale) in lines.iter().zip(scales) {
            *value = scale.mul_add(
                widen(u16::from_le_bytes([line[2 * c], line[2 * c + 1]])),
                *value,
            );
        }
    }
}

#[target_feature(enable = "avx2,fma,f16c")]
fn add_one_row(out: &mut [f32], line: &[u8], scale: f32, eights: usize) {
    let a = _mm256_set1_ps(scale);
    let r = line.as_chunks::<16>().0;
    for (step, chunk) in out
        .as_chunks_mut::<8>()
        .0
        .iter_mut()
        .enumerate()
        .take(eights)
    {
        unsafe {
            let sum = _mm256_loadu_ps(chunk.as_ptr());
            let wide = _mm256_cvtph_ps(_mm_loadu_si128(r[step].as_ptr().cast()));
            _mm256_storeu_ps(chunk.as_mut_ptr(), _mm256_fmadd_ps(a, wide, sum));
        }
    }
    for (c, value) in out.iter_mut().enumerate().skip(eights * 8) {
        *value = scale.mul_add(
            widen(u16::from_le_bytes([line[2 * c], line[2 * c + 1]])),
            *value,
        );
    }
}

/// `sum of a[c] * w[c]` over the columns both cover.
#[target_feature(enable = "avx2,fma,f16c")]
pub(super) fn dot_halves(a: &[f32], w: &[[u8; 2]]) -> f32 {
    let (eights, rest) = a.as_chunks::<8>();
    let (pairs, _) = w.as_chunks::<8>();
    let mut sums = [_mm256_setzero_ps(); 2];
    for (index, (values, halves)) in eights.iter().zip(pairs).enumerate() {
        unsafe {
            let wide = _mm256_cvtph_ps(_mm_loadu_si128(halves.as_ptr().cast()));
            let slot = &mut sums[index % 2];
            *slot = _mm256_fmadd_ps(_mm256_loadu_ps(values.as_ptr()), wide, *slot);
        }
    }
    let lanes = store8(_mm256_add_ps(sums[0], sums[1]));
    let done = eights.len().min(pairs.len()) * 8;
    let tail = rest
        .iter()
        .zip(&w[done.min(w.len())..])
        .fold(0.0f32, |sum, (&value, pair)| {
            value.mul_add(widen(u16::from_le_bytes(*pair)), sum)
        });
    lanes.iter().sum::<f32>() + tail
}

/// Four simultaneous dot products reusing each load of `a` across four rows of `w`.
#[target_feature(enable = "avx2,fma,f16c")]
pub(super) fn dot_4_halves(a: &[f32], w: [&[[u8; 2]]; 4]) -> [f32; 4] {
    let len = w.iter().fold(a.len(), |least, row| least.min(row.len()));
    let (eights, rest) = a[..len].as_chunks::<8>();
    let p: [&[[[u8; 2]; 8]]; 4] = std::array::from_fn(|i| w[i][..len].as_chunks::<8>().0);
    let mut sums = [_mm256_setzero_ps(); 4];
    for (step, values) in eights.iter().enumerate() {
        unsafe {
            let av = _mm256_loadu_ps(values.as_ptr());
            for i in 0..4 {
                let wide = _mm256_cvtph_ps(_mm_loadu_si128(p[i][step].as_ptr().cast()));
                sums[i] = _mm256_fmadd_ps(av, wide, sums[i]);
            }
        }
    }
    let done = eights.len() * 8;
    std::array::from_fn(|i| {
        let lanes = store8(sums[i]);
        let tail = rest
            .iter()
            .zip(&w[i][done..len])
            .fold(0.0f32, |sum, (&value, pair)| {
                value.mul_add(widen(u16::from_le_bytes(*pair)), sum)
            });
        lanes.iter().sum::<f32>() + tail
    })
}

#[target_feature(enable = "avx2,fma,f16c")]
fn store8(values: __m256) -> [f32; 8] {
    let mut out = [0.0; 8];
    unsafe { _mm256_storeu_ps(out.as_mut_ptr(), values) };
    out
}
