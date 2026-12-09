#[cfg(target_arch = "aarch64")]
mod neon;
#[cfg(target_arch = "x86_64")]
mod x86;

use std::{cell::RefCell, ops::Range};

use crate::math::{
    fastmath::madd,
    sme::{BLOCK, Sme},
    vector::{GemmShape, Vector},
    workers,
};

const PANEL_COLS: usize = 64;
const PANEL_DEPTH: usize = 256;
const TILE_ROWS: usize = 4;
const LANES: usize = 16;
/// The fewest rows worth padding out to an SME block.
const SME_ROWS: usize = 6;
/// Minimum multiply-adds before waking helper threads pays off.
const MIN_THREAD_OPS: usize = 65_536;
/// 2^112, the gap between the half and single precision exponent biases.
const REBIAS: f32 = f32::from_bits(0x7780_0000);

thread_local! {
    static PANEL_SCRATCH: RefCell<Vec<f32>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn with_panel<R>(f: impl FnOnce(&mut [f32]) -> R) -> R {
    PANEL_SCRATCH.with(|cell| {
        let mut panel = cell.borrow_mut();
        let needed = PANEL_DEPTH * PANEL_COLS;
        if panel.len() < needed {
            panel.resize(needed, 0.0);
        }
        f(&mut panel[..needed])
    })
}

/// Disjoint row-major output view so threads write their own column spans directly without
/// intermediate buffers or mutexes.
#[derive(Clone, Copy)]
pub(super) struct OutGrid {
    ptr: *mut f32,
    rows: usize,
    cols: usize,
}

unsafe impl Send for OutGrid {}
unsafe impl Sync for OutGrid {}

impl OutGrid {
    fn new(out: &mut [f32], rows: usize, cols: usize) -> Self {
        debug_assert!(out.len() >= rows * cols);
        Self {
            ptr: out.as_mut_ptr(),
            rows,
            cols,
        }
    }

    /// # Safety
    /// The caller must guarantee disjoint `(row, span)` ranges across concurrent threads.
    #[expect(
        clippy::mut_from_ref,
        reason = "disjoint column spans across worker threads"
    )]
    pub(super) unsafe fn row_span_mut(&self, row: usize, span: &Range<usize>) -> &mut [f32] {
        debug_assert!(row < self.rows && span.end <= self.cols);
        unsafe {
            std::slice::from_raw_parts_mut(self.ptr.add(row * self.cols + span.start), span.len())
        }
    }

    /// # Safety
    /// The caller must guarantee disjoint `(row_start..row_start + rows, col_start..col_start + cols)`
    /// rectangles across concurrent threads.
    #[expect(
        clippy::mut_from_ref,
        reason = "disjoint output rectangles across worker threads"
    )]
    unsafe fn rect_slice_mut(
        &self,
        row_start: usize,
        col_start: usize,
        rows: usize,
        cols: usize,
    ) -> &mut [f32] {
        debug_assert!(row_start + rows <= self.rows && col_start + cols <= self.cols);
        let len = (rows - 1) * self.cols + cols;
        unsafe {
            std::slice::from_raw_parts_mut(self.ptr.add(row_start * self.cols + col_start), len)
        }
    }
}

/// A finite half float as single precision, without branches so packing vectorises; converted
/// models hold no infinities or NaNs.
#[inline(always)]
pub(crate) fn widen(bits: u16) -> f32 {
    let magnitude = f32::from_bits(u32::from(bits & 0x7fff) << 13) * REBIAS;
    f32::from_bits(magnitude.to_bits() | (u32::from(bits & 0x8000) << 16))
}

/// A row-major `depth x cols` matrix of half floats inside the model bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct HalfMatrix {
    pub at: usize,
    pub depth: usize,
    pub cols: usize,
}

impl HalfMatrix {
    /// Row `index` dotted with `vector`, widened as it is read.
    pub fn dot_row(&self, bytes: &[u8], index: usize, vector: &[f32]) -> f32 {
        let start = self.at + 2 * index * self.cols;
        let halves = bytes[start..start + 2 * self.cols].as_chunks::<2>().0;
        #[cfg(target_arch = "x86_64")]
        if x86::available() {
            return unsafe { x86::dot_halves(vector, halves) };
        }
        #[cfg(target_arch = "aarch64")]
        let (sum, done) = neon::dot_halves(vector, halves);
        #[cfg(not(target_arch = "aarch64"))]
        let (sum, done) = (0.0, 0);
        vector
            .iter()
            .zip(halves)
            .skip(done)
            .fold(sum, |sum, (&value, pair)| {
                madd(value, widen(u16::from_le_bytes(*pair)), sum)
            })
    }

    /// Four consecutive rows from `first` dotted with `vector`, reusing each load of `vector`.
    pub fn dot_4_rows(&self, bytes: &[u8], first: usize, vector: &[f32]) -> [f32; 4] {
        let row_slice = |r: usize| {
            let start = self.at + 2 * r * self.cols;
            bytes[start..start + 2 * self.cols].as_chunks::<2>().0
        };
        let rows = [
            row_slice(first),
            row_slice(first + 1),
            row_slice(first + 2),
            row_slice(first + 3),
        ];
        #[cfg(target_arch = "x86_64")]
        if x86::available() {
            return unsafe { x86::dot_4_halves(vector, rows) };
        }
        #[cfg(target_arch = "aarch64")]
        let (mut sums, done) = neon::dot_4_halves(vector, rows);
        #[cfg(not(target_arch = "aarch64"))]
        let (mut sums, done) = ([0.0; 4], 0);
        for (i, halves) in rows.iter().enumerate() {
            sums[i] = vector
                .iter()
                .zip(halves.iter())
                .skip(done)
                .fold(sums[i], |sum, (&value, pair)| {
                    madd(value, widen(u16::from_le_bytes(*pair)), sum)
                });
        }
        sums
    }

    pub fn row(&self, bytes: &[u8], index: usize, out: &mut [f32]) {
        let start = self.at + 2 * index * self.cols;
        let halves = bytes[start..start + 2 * self.cols].as_chunks::<2>().0;
        #[cfg(target_arch = "aarch64")]
        let done = neon::pack_line(halves, out);
        #[cfg(not(target_arch = "aarch64"))]
        let done = 0;
        for (value, pair) in out[done..].iter_mut().zip(&halves[done..]) {
            *value = widen(u16::from_le_bytes(*pair));
        }
    }
}

/// `out = input x matrix` for `rows` input rows, the columns shared out over `threads`.
pub(super) fn matmul(
    bytes: &[u8],
    matrix: &HalfMatrix,
    input: &[f32],
    rows: usize,
    out: &mut [f32],
    threads: usize,
) {
    if rows == 0 || matrix.cols == 0 {
        return;
    }
    let ops = rows
        .saturating_mul(matrix.depth)
        .saturating_mul(matrix.cols);
    let threads = if ops < MIN_THREAD_OPS {
        1
    } else {
        threads.max(1)
    };
    if rows >= SME_ROWS
        && let Some(sme) = Sme::detect()
    {
        let packed = pack_sme_rows(input, rows, matrix.depth, threads);
        sme_product_packed(sme, bytes, matrix, &packed, rows, out, threads);
        return;
    }
    #[cfg(target_arch = "x86_64")]
    if x86::available() {
        let packed = if rows >= TILE_ROWS {
            unsafe { x86::pack_rows(input, rows, matrix.depth) }
        } else {
            Vec::new()
        };
        let grid = OutGrid::new(out, rows, matrix.cols);
        spread_spans(matrix.cols, threads, |span| unsafe {
            x86::columns(bytes, matrix, input, &packed, rows, span, grid);
        });
        return;
    }
    let grid = OutGrid::new(out, rows, matrix.cols);
    spread_spans(matrix.cols, threads, |span| unsafe {
        columns(bytes, matrix, input, rows, span, grid);
    });
}

/// Packs `input` once and multiplies it against several matrices sharing the same input rows.
pub(super) fn matmul_shared(
    bytes: &[u8],
    input: &[f32],
    rows: usize,
    targets: &mut [(&HalfMatrix, &mut [f32])],
    threads: usize,
) {
    if rows == 0 || targets.is_empty() {
        return;
    }
    let depth = targets[0].0.depth;
    if rows >= SME_ROWS
        && let Some(sme) = Sme::detect()
    {
        let packed = pack_sme_rows(input, rows, depth, threads);
        for (matrix, out) in targets.iter_mut() {
            let ops = rows
                .saturating_mul(matrix.depth)
                .saturating_mul(matrix.cols);
            let t = if ops < MIN_THREAD_OPS {
                1
            } else {
                threads.max(1)
            };
            sme_product_packed(sme, bytes, matrix, &packed, rows, out, t);
        }
        return;
    }
    #[cfg(target_arch = "x86_64")]
    if x86::available() && rows >= TILE_ROWS {
        let packed = unsafe { x86::pack_rows(input, rows, depth) };
        for (matrix, out) in targets.iter_mut() {
            let ops = rows
                .saturating_mul(matrix.depth)
                .saturating_mul(matrix.cols);
            let t = if ops < MIN_THREAD_OPS {
                1
            } else {
                threads.max(1)
            };
            let grid = OutGrid::new(out, rows, matrix.cols);
            spread_spans(matrix.cols, t, |span| unsafe {
                x86::columns(bytes, matrix, input, &packed, rows, span, grid);
            });
        }
        return;
    }
    for (matrix, out) in targets.iter_mut() {
        matmul(bytes, matrix, input, rows, out, threads);
    }
}

/// `out = lhs * rhs` for `f32` matrices, using SME when present and `rows >= SME_ROWS`.
pub(super) fn matmul_f32(
    vector: Vector,
    shape: GemmShape,
    lhs: &[f32],
    rhs: &[f32],
    out: &mut [f32],
) {
    if shape.rows >= SME_ROWS
        && shape.cols >= SME_ROWS
        && let Some(sme) = Sme::detect()
    {
        let GemmShape { rows, depth, cols } = shape;
        let blocks = rows.div_ceil(BLOCK);
        let mut packed = vec![0.0; depth * BLOCK];
        for block in 0..blocks {
            let row_start = block * BLOCK;
            let row_count = (rows - row_start).min(BLOCK);
            fill_sme_rows(lhs, rows, depth, block, &mut packed);
            sme.strip_f32(
                &packed,
                (rhs, cols),
                depth,
                (&mut out[row_start * cols..], cols, row_count, cols),
            );
        }
        return;
    }
    vector.gemm(shape, lhs, rhs, out);
}

/// Runs `work` on disjoint spans of whole panels of `cols` columns across `threads`, using
/// multiple chunks per thread so fast cores steal work if one core is slow or preempted.
fn spread_spans(cols: usize, threads: usize, work: impl Fn(Range<usize>) + Sync) {
    let panels = cols.div_ceil(PANEL_COLS);
    let factor = if cols > 2_048 { 2 } else { 1 };
    let target_tasks = if threads <= 1 {
        1
    } else {
        (threads * factor).min(panels.max(1))
    };
    let chunk = panels.div_ceil(target_tasks.max(1)) * PANEL_COLS;
    let count = cols.div_ceil(chunk.max(1));
    workers::run(count, threads, &|index| {
        let lo = index * chunk;
        let hi = (lo + chunk).min(cols);
        work(lo..hi);
    });
}

fn pack_sme_rows(input: &[f32], rows: usize, depth: usize, threads: usize) -> Vec<Vec<f32>> {
    let blocks = rows.div_ceil(BLOCK);
    workers::map(blocks, threads, |block| {
        let mut packed = vec![0.0; depth * BLOCK];
        fill_sme_rows(input, rows, depth, block, &mut packed);
        packed
    })
}

fn fill_sme_rows(input: &[f32], rows: usize, depth: usize, block: usize, packed: &mut [f32]) {
    packed.fill(0.0);
    let first = block * BLOCK;
    let count = (rows - first).min(BLOCK);
    for i in 0..count {
        let line = &input[(first + i) * depth..(first + i + 1) * depth];
        for (k, &value) in line.iter().enumerate() {
            packed[k * BLOCK + i] = value;
        }
    }
}

/// `out = input x matrix` on the SME unit: each task owns a disjoint `(row_block, col_span)`
/// rectangle and computes all panels in its span in one streaming-mode session without locks.
fn sme_product_packed(
    sme: Sme,
    bytes: &[u8],
    matrix: &HalfMatrix,
    packed: &[Vec<f32>],
    rows: usize,
    out: &mut [f32],
    threads: usize,
) {
    let (depth, cols) = (matrix.depth, matrix.cols);
    let blocks = packed.len();
    let panels = cols.div_ceil(BLOCK);
    let groups = (2 * threads).div_ceil(blocks).clamp(1, panels);
    let per_group = panels.div_ceil(groups);
    let actual_groups = panels.div_ceil(per_group);
    let weights = &bytes[matrix.at..matrix.at + 2 * depth * cols];
    let grid = OutGrid::new(out, rows, cols);
    workers::run(blocks * actual_groups, threads, &|task| {
        let (group, block) = (task / blocks, task % blocks);
        let c0 = group * per_group * BLOCK;
        let span_cols = (cols - c0).min(per_group * BLOCK);
        let row_start = block * BLOCK;
        let row_count = (rows - row_start).min(BLOCK);
        let dst = unsafe { grid.rect_slice_mut(row_start, c0, row_count, span_cols) };
        sme.strip_halves(
            &packed[block],
            (&weights[2 * c0..], 2 * cols),
            depth,
            (dst, cols, row_count, span_cols),
        );
    });
}

/// # Safety
/// The caller must guarantee no other thread accesses columns in `span` of `out`.
unsafe fn columns(
    bytes: &[u8],
    matrix: &HalfMatrix,
    input: &[f32],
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
                    input,
                    depth: matrix.depth,
                    k0,
                    pk,
                    col: c0,
                    pc,
                };
                let mut r0 = 0;
                while r0 + TILE_ROWS <= rows {
                    unsafe { block.tile::<TILE_ROWS>(panel, r0, out) };
                    r0 += TILE_ROWS;
                }
                for row in r0..rows {
                    unsafe { block.tile::<1>(panel, row, out) };
                }
            }
        }
    });
}

/// One input row times the matrix's `span` of columns, streaming sequentially through rows in
/// L1-sized column blocks eight matrix rows per pass so `out` stays in L1 cache and DRAM is read
/// sequentially without TLB thrashing.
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
            bytes[start..start + 2 * len].as_chunks::<2>().0
        };
        let mut k = 0;
        #[cfg(target_arch = "aarch64")]
        while k + 8 <= input.len() {
            let a = [
                input[k],
                input[k + 1],
                input[k + 2],
                input[k + 3],
                input[k + 4],
                input[k + 5],
                input[k + 6],
                input[k + 7],
            ];
            let w = [
                halves(k),
                halves(k + 1),
                halves(k + 2),
                halves(k + 3),
                halves(k + 4),
                halves(k + 5),
                halves(k + 6),
                halves(k + 7),
            ];
            let done = neon::eight_rows(sub, w, a);
            for (c, value) in sub.iter_mut().enumerate().skip(done) {
                let mut sum = *value;
                for i in 0..8 {
                    sum = madd(a[i], widen(u16::from_le_bytes(w[i][c])), sum);
                }
                *value = sum;
            }
            k += 8;
        }
        while k + 4 <= input.len() {
            let a = [input[k], input[k + 1], input[k + 2], input[k + 3]];
            let w = [halves(k), halves(k + 1), halves(k + 2), halves(k + 3)];
            #[cfg(target_arch = "aarch64")]
            let done = neon::four_rows(sub, w, a);
            #[cfg(not(target_arch = "aarch64"))]
            let done = 0;
            for (c, value) in sub.iter_mut().enumerate().skip(done) {
                let mut sum = *value;
                for i in 0..4 {
                    sum = madd(a[i], widen(u16::from_le_bytes(w[i][c])), sum);
                }
                *value = sum;
            }
            k += 4;
        }
        for (k, &a) in input.iter().enumerate().skip(k) {
            for (value, pair) in sub.iter_mut().zip(halves(k)) {
                *value = madd(a, widen(u16::from_le_bytes(*pair)), *value);
            }
        }
    }
}

fn pack(
    bytes: &[u8],
    matrix: &HalfMatrix,
    (k0, pk): (usize, usize),
    (c0, pc): (usize, usize),
    panel: &mut [f32],
) {
    for k in 0..pk {
        let start = matrix.at + 2 * ((k0 + k) * matrix.cols + c0);
        let halves = bytes[start..start + 2 * pc].as_chunks::<2>().0;
        let line = &mut panel[k * PANEL_COLS..(k + 1) * PANEL_COLS];
        #[cfg(target_arch = "aarch64")]
        let done = neon::pack_line(halves, line);
        #[cfg(not(target_arch = "aarch64"))]
        let done = 0;
        for (value, pair) in line[done..pc].iter_mut().zip(&halves[done..]) {
            *value = widen(u16::from_le_bytes(*pair));
        }
        line[pc..].fill(0.0);
    }
}

struct Block<'a> {
    input: &'a [f32],
    depth: usize,
    k0: usize,
    pk: usize,
    col: usize,
    pc: usize,
}

impl Block<'_> {
    #[inline(always)]
    unsafe fn tile<const R: usize>(&self, panel: &[f32], r0: usize, out: OutGrid) {
        let lines: [&[f32]; R] = std::array::from_fn(|i| {
            let at = (r0 + i) * self.depth + self.k0;
            &self.input[at..at + self.pk]
        });
        let panel_rows = panel.as_chunks::<PANEL_COLS>().0;
        for l0 in (0..self.pc).step_by(LANES) {
            let used = (self.pc - l0).min(LANES);
            let col_start = self.col + l0;
            let mut acc = [[0.0f32; LANES]; R];
            for (i, sums) in acc.iter_mut().enumerate() {
                let row = unsafe { out.row_span_mut(r0 + i, &(col_start..col_start + used)) };
                sums[..used].copy_from_slice(row);
            }
            for (k, prow) in panel_rows[..self.pk].iter().enumerate() {
                let Some(b) = prow[l0..].first_chunk::<LANES>() else {
                    return;
                };
                for i in 0..R {
                    let a = lines[i][k];
                    for lane in 0..LANES {
                        acc[i][lane] = madd(a, b[lane], acc[i][lane]);
                    }
                }
            }
            for (i, sums) in acc.iter().enumerate() {
                let row = unsafe { out.row_span_mut(r0 + i, &(col_start..col_start + used)) };
                row.copy_from_slice(&sums[..used]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn half(value: f32) -> u16 {
        let bits = value.to_bits();
        let sign = ((bits >> 16) & 0x8000) as u16;
        let exponent = ((bits >> 23) & 0xff) as i32 - 112;
        if exponent <= 0 {
            return sign;
        }
        sign | ((exponent as u16) << 10) | ((bits >> 13) & 0x3ff) as u16
    }

    fn values(count: usize, seed: usize) -> Vec<f32> {
        (0..count)
            .map(|i| ((i * 7919 + seed * 104_729) % 1000) as f32 / 500.0 - 1.0)
            .collect()
    }

    #[test]
    fn every_path_matches_the_plain_sum() {
        for (rows, depth, cols) in [
            (1, 37, 45),
            (1, 64, 64),
            (1, 130, 140),
            (3, 19, 70),
            (8, 33, 31),
            (45, 70, 100),
        ] {
            let at = 6;
            let weights: Vec<u16> = values(depth * cols, 1).into_iter().map(half).collect();
            let mut bytes = vec![0; at];
            bytes.extend(weights.iter().flat_map(|w| w.to_le_bytes()));
            let matrix = HalfMatrix { at, depth, cols };
            let input = values(rows * depth, 2);
            let mut expected = vec![0.0f64; rows * cols];
            for r in 0..rows {
                for k in 0..depth {
                    for c in 0..cols {
                        expected[r * cols + c] += f64::from(input[r * depth + k])
                            * f64::from(widen(weights[k * cols + c]));
                    }
                }
            }
            for threads in [1, 3] {
                let mut out = vec![f32::NAN; rows * cols];
                matmul(&bytes, &matrix, &input, rows, &mut out, threads);
                let worst = out
                    .iter()
                    .zip(&expected)
                    .map(|(&a, &b)| (f64::from(a) - b).abs())
                    .fold(0.0, f64::max);
                assert!(worst < 1e-4, "{rows}x{depth}x{cols} on {threads}: {worst}");
            }
        }
    }

    #[test]
    fn dot_4_rows_matches_dot_row() {
        for cols in [5, 16, 67, 130] {
            let depth = 8;
            let weights: Vec<u16> = values(depth * cols, 9).into_iter().map(half).collect();
            let mut bytes = vec![0u8; 4];
            bytes.extend(weights.iter().flat_map(|w| w.to_le_bytes()));
            let matrix = HalfMatrix { at: 4, depth, cols };
            let vector = values(cols, 10);
            let got = matrix.dot_4_rows(&bytes, 2, &vector);
            for (i, &actual) in got.iter().enumerate() {
                let want = matrix.dot_row(&bytes, 2 + i, &vector);
                assert!(
                    (actual - want).abs() < 1e-4,
                    "cols={cols} row={i}: {actual} vs {want}"
                );
            }
        }
    }
}
