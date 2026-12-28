use std::sync::Arc;

use super::{Correction, Kernel, ParityCheck};

const TARGET: f32 = 1_024.0;
/// The most fixed-point steps a log-likelihood ratio of one is given, so a word of faint
/// ratios keeps 64 of them clear of saturation.
const FINEST: f32 = 512.0;
const CEILING: f32 = i16::MAX as f32;
const LANES: usize = 16;
/// One `size`-square circulant of a quasi-cyclic parity-check matrix: row `lane` of its layer
/// checks variable `base + (lane + shift) % size`. An `open` circulant leaves out the rows
/// that wrap around, as the first column of an accumulator staircase does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Circulant {
    pub base: usize,
    pub shift: usize,
    pub open: bool,
}

impl Circulant {
    /// The variable row `lane` checks, if any.
    #[must_use]
    pub const fn variable(self, lane: usize, size: usize) -> Option<usize> {
        if self.open && lane < size - self.shift {
            None
        } else {
            Some(self.base + (lane + self.shift) % size)
        }
    }
}

/// A quasi-cyclic code as layers of circulants. Layer `l` holds checks `l * size..(l + 1) *
/// size` in [`QcLayout::check`] order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QcLayout {
    size: usize,
    variables: usize,
    circulants: Vec<Circulant>,
    bounds: Vec<usize>,
    degree: usize,
}

impl QcLayout {
    /// `None` when a circulant reaches past `variables` or shifts by a full turn.
    #[must_use]
    pub fn new(size: usize, variables: usize, layers: Vec<Vec<Circulant>>) -> Option<Self> {
        let fits =
            |circulant: &Circulant| circulant.shift < size && circulant.base + size <= variables;
        if size == 0 || layers.iter().flatten().any(|circulant| !fits(circulant)) {
            return None;
        }
        let degree = layers.iter().map(Vec::len).max().unwrap_or(0);
        let mut bounds = Vec::with_capacity(layers.len() + 1);
        bounds.push(0);
        let mut circulants = Vec::new();
        for layer in layers {
            circulants.extend(layer);
            bounds.push(circulants.len());
        }
        Some(Self {
            size,
            variables,
            circulants,
            bounds,
            degree,
        })
    }

    #[must_use]
    pub const fn size(&self) -> usize {
        self.size
    }

    #[must_use]
    pub const fn layers(&self) -> usize {
        self.bounds.len() - 1
    }

    #[must_use]
    pub const fn variables(&self) -> usize {
        self.variables
    }

    #[must_use]
    pub fn layer(&self, layer: usize) -> &[Circulant] {
        &self.circulants[self.bounds[layer]..self.bounds[layer + 1]]
    }

    #[must_use]
    pub const fn check(&self, layer: usize, lane: usize) -> usize {
        layer * self.size + lane
    }

    /// Every `(check, variable)` pair the circulants describe.
    pub fn pairs(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        (0..self.layers()).flat_map(move |layer| {
            self.layer(layer).iter().flat_map(move |&circulant| {
                (0..self.size).filter_map(move |lane| {
                    Some((
                        self.check(layer, lane),
                        circulant.variable(lane, self.size)?,
                    ))
                })
            })
        })
    }

    /// The same code as a plain sparse matrix.
    #[must_use]
    pub fn parity_check(&self) -> ParityCheck {
        let pairs: Vec<_> = self.pairs().collect();
        ParityCheck::from_edges(self.layers() * self.size, self.variables, &pairs)
    }
}

/// Layered min-sum with the [`Correction`] that brings it to sum-product on a check's three
/// weakest inputs, on 16-bit fixed point, all rows of a circulant at once. Input
/// log-likelihood ratios must be true ones, 2y/sigma^2 for an antipodal bit. They are scaled
/// so their mean magnitude is 1024, or by [`FINEST`] if that is less, which keeps small
/// values resolvable and large ones clear of saturation.
pub struct QuasiCyclic {
    layout: Arc<QcLayout>,
    kernel: Kernel,
    correction: Correction,
    stride: usize,
    totals: Vec<i16>,
    messages: Vec<i16>,
    gathered: Vec<i16>,
    parity: Vec<i16>,
}

impl QuasiCyclic {
    #[must_use]
    pub fn new(layout: QcLayout) -> Self {
        Self::sharing(Arc::new(layout))
    }

    /// A decoder of `layout`, which other decoders may hold too.
    #[must_use]
    pub fn sharing(layout: Arc<QcLayout>) -> Self {
        let stride = layout.size.next_multiple_of(LANES);
        let scratch = layout.degree * stride;
        Self {
            messages: vec![0; layout.circulants.len() * stride],
            gathered: vec![0; scratch],
            parity: vec![0; stride],
            totals: vec![0; layout.variables],
            kernel: Kernel::detect(),
            correction: Correction::default(),
            stride,
            layout,
        }
    }

    #[must_use]
    pub fn layout(&self) -> &QcLayout {
        &self.layout
    }

    /// Decodes words of `layout` from now on. Its working memory grows only for a code larger
    /// than any it held before, so one that has adopted every code it will meet moves from
    /// one to the next without allocating.
    pub fn adopt(&mut self, layout: &Arc<QcLayout>) {
        if Arc::ptr_eq(&self.layout, layout) {
            return;
        }
        self.stride = layout.size.next_multiple_of(LANES);
        self.messages
            .resize(layout.circulants.len() * self.stride, 0);
        self.gathered.resize(layout.degree * self.stride, 0);
        self.parity.resize(self.stride, 0);
        self.totals.resize(layout.variables, 0);
        self.layout = Arc::clone(layout);
    }

    pub const fn set_kernel(&mut self, kernel: Kernel) {
        self.kernel = kernel;
    }

    /// The quantized posterior per variable.
    #[must_use]
    pub fn totals(&self) -> &[i16] {
        &self.totals
    }

    /// Starts a new word; `place` maps an index into `llrs` to its variable.
    pub fn load(&mut self, llrs: &[f32], place: impl Fn(usize) -> usize) {
        let scale = self.calibrate(llrs);
        for (bit, &llr) in llrs.iter().enumerate() {
            self.totals[place(bit)] = quantize(llr, scale);
        }
        self.messages.fill(0);
    }

    /// Starts a new word whose first `information` bits sit linearly and whose parity bits are
    /// stored column-wise across `layers` rows of `layout.size()` lanes.
    pub fn load_column_parity(&mut self, llrs: &[f32], information: usize, layers: usize) {
        let scale = self.calibrate(llrs);
        let group = self.layout.size;
        quantize_slice(&llrs[..information], scale, &mut self.totals[..information]);
        let parity_llrs = &llrs[information..];
        let parity_totals = &mut self.totals[information..];
        let mut buf = [0i16; 256];
        let mut cursor = 0;
        for lane in 0..group {
            let mut layer = 0;
            while layer < layers {
                let chunk = (layers - layer).min(buf.len());
                quantize_slice(
                    &parity_llrs[cursor..cursor + chunk],
                    scale,
                    &mut buf[..chunk],
                );
                for (offset, &value) in buf[..chunk].iter().enumerate() {
                    parity_totals[(layer + offset) * group + lane] = value;
                }
                cursor += chunk;
                layer += chunk;
            }
        }
        self.messages.fill(0);
    }

    /// The fixed-point scale for `llrs`, with the correction set to match it.
    fn calibrate(&mut self, llrs: &[f32]) -> f32 {
        let scale = scale(llrs);
        self.correction = Correction::new(scale);
        scale
    }

    /// Sweeps every layer until the hard decisions check, at most `limit + 1` sweeps. Returns
    /// the sweeps it took; a word whose hard decisions already check takes none.
    pub fn run(&mut self, limit: usize) -> Option<usize> {
        if self.hard_decisions_check() {
            return Some(0);
        }
        (1..=limit + 1).find(|_| {
            self.sweep();
            self.hard_decisions_check()
        })
    }

    /// The hard decisions of the first `hard.len()` variables.
    pub fn harden(&self, hard: &mut [bool]) {
        for (bit, &total) in hard.iter_mut().zip(&self.totals) {
            *bit = total < 0;
        }
    }

    /// Whether every check holds on the signs of the totals, at a fraction of a sweep's cost.
    fn hard_decisions_check(&mut self) -> bool {
        let size = self.layout.size;
        let (row, parity) = (&mut self.gathered[..self.stride], &mut self.parity);
        (0..self.layout.layers()).all(|layer| {
            parity.fill(0);
            for &circulant in self.layout.layer(layer) {
                gather(&self.totals, circulant, size, row);
                for (check, &total) in parity.iter_mut().zip(row.iter()) {
                    *check ^= total;
                }
            }
            parity[..size].iter().all(|&check| check >= 0)
        })
    }

    fn sweep(&mut self) {
        for layer in 0..self.layout.layers() {
            self.update(layer);
        }
    }

    fn update(&mut self, layer: usize) {
        let stride = self.stride;
        let size = self.layout.size;
        let circulants = self.layout.layer(layer);
        let rows = circulants.len() * stride;
        let first = self.layout.bounds[layer] * stride;
        let messages = &mut self.messages[first..first + rows];
        for (circulant, row) in circulants
            .iter()
            .zip(self.gathered.chunks_exact_mut(stride))
        {
            gather(&self.totals, *circulant, size, row);
        }
        self.kernel.update(
            stride,
            self.correction,
            &mut self.gathered[..rows],
            messages,
        );
        for ((circulant, delta), message) in circulants
            .iter()
            .zip(self.gathered.chunks_exact(stride))
            .zip(messages.chunks_exact_mut(stride))
        {
            scatter(&mut self.totals, *circulant, size, delta, message);
        }
    }
}

fn scale(llrs: &[f32]) -> f32 {
    #[cfg(target_arch = "aarch64")]
    let sum = {
        use std::arch::aarch64::{
            vabsq_f32, vaddq_f32, vaddvq_f32, vdupq_n_f32, vld1q_f32, vminq_f32,
        };
        let (blocks, rest) = llrs.as_chunks::<16>();
        unsafe {
            let cap = vdupq_n_f32(CEILING);
            let mut s0 = vdupq_n_f32(0.0);
            let mut s1 = vdupq_n_f32(0.0);
            let mut s2 = vdupq_n_f32(0.0);
            let mut s3 = vdupq_n_f32(0.0);
            for block in blocks {
                let p = block.as_ptr();
                s0 = vaddq_f32(s0, vminq_f32(vabsq_f32(vld1q_f32(p)), cap));
                s1 = vaddq_f32(s1, vminq_f32(vabsq_f32(vld1q_f32(p.add(4))), cap));
                s2 = vaddq_f32(s2, vminq_f32(vabsq_f32(vld1q_f32(p.add(8))), cap));
                s3 = vaddq_f32(s3, vminq_f32(vabsq_f32(vld1q_f32(p.add(12))), cap));
            }
            let tail: f32 = rest.iter().map(|llr| llr.abs().min(CEILING)).sum();
            vaddvq_f32(vaddq_f32(vaddq_f32(s0, s1), vaddq_f32(s2, s3))) + tail
        }
    };
    #[cfg(target_arch = "x86_64")]
    let sum: f32 = if std::arch::is_x86_feature_detected!("avx2") {
        unsafe { scale_sum_avx2(llrs) }
    } else {
        scale_sum_scalar(llrs)
    };
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    let sum: f32 = scale_sum_scalar(llrs);
    let mean = sum / llrs.len().max(1) as f32;
    if mean.is_normal() {
        (TARGET / mean).min(FINEST)
    } else {
        1.0
    }
}

#[cfg(not(target_arch = "aarch64"))]
fn scale_sum_scalar(llrs: &[f32]) -> f32 {
    let mut acc = [0.0f32; 4];
    let (quads, tail) = llrs.as_chunks::<4>();
    for q in quads {
        for k in 0..4 {
            acc[k] += q[k].abs().min(CEILING);
        }
    }
    acc.iter().sum::<f32>() + tail.iter().map(|llr| llr.abs().min(CEILING)).sum::<f32>()
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn scale_sum_avx2(llrs: &[f32]) -> f32 {
    use std::arch::x86_64::{
        _mm_add_ps, _mm_add_ss, _mm_cvtss_f32, _mm_movehdup_ps, _mm_movehl_ps, _mm256_add_ps,
        _mm256_andnot_ps, _mm256_castps256_ps128, _mm256_extractf128_ps, _mm256_loadu_ps,
        _mm256_min_ps, _mm256_set1_ps, _mm256_setzero_ps,
    };
    let (blocks, rest) = llrs.as_chunks::<32>();
    let sign_mask = _mm256_set1_ps(-0.0);
    let cap = _mm256_set1_ps(CEILING);
    let mut s0 = _mm256_setzero_ps();
    let mut s1 = _mm256_setzero_ps();
    let mut s2 = _mm256_setzero_ps();
    let mut s3 = _mm256_setzero_ps();
    for block in blocks {
        let p = block.as_ptr();
        unsafe {
            s0 = _mm256_add_ps(
                s0,
                _mm256_min_ps(_mm256_andnot_ps(sign_mask, _mm256_loadu_ps(p)), cap),
            );
            s1 = _mm256_add_ps(
                s1,
                _mm256_min_ps(_mm256_andnot_ps(sign_mask, _mm256_loadu_ps(p.add(8))), cap),
            );
            s2 = _mm256_add_ps(
                s2,
                _mm256_min_ps(_mm256_andnot_ps(sign_mask, _mm256_loadu_ps(p.add(16))), cap),
            );
            s3 = _mm256_add_ps(
                s3,
                _mm256_min_ps(_mm256_andnot_ps(sign_mask, _mm256_loadu_ps(p.add(24))), cap),
            );
        }
    }
    let (eights, tail) = rest.as_chunks::<8>();
    for eight in eights {
        let v = unsafe { _mm256_loadu_ps(eight.as_ptr()) };
        s0 = _mm256_add_ps(s0, _mm256_min_ps(_mm256_andnot_ps(sign_mask, v), cap));
    }
    let sum = _mm256_add_ps(_mm256_add_ps(s0, s1), _mm256_add_ps(s2, s3));
    let hi = _mm256_extractf128_ps::<1>(sum);
    let lo = _mm256_castps256_ps128(sum);
    let v = _mm_add_ps(lo, hi);
    let shuf = _mm_movehdup_ps(v);
    let sums = _mm_add_ps(v, shuf);
    let total = _mm_cvtss_f32(_mm_add_ss(sums, _mm_movehl_ps(shuf, sums)));
    total + tail.iter().map(|llr| llr.abs().min(CEILING)).sum::<f32>()
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn quantize_slice_avx2(llrs: &[f32], scale: f32, out: &mut [i16]) -> usize {
    use std::arch::x86_64::{
        _mm256_cvtps_epi32, _mm256_loadu_ps, _mm256_max_ps, _mm256_min_ps, _mm256_mul_ps,
        _mm256_packs_epi32, _mm256_permute4x64_epi64, _mm256_set1_ps, _mm256_storeu_si256,
    };
    let len = llrs.len().min(out.len());
    let n = len & !15;
    let sp = llrs.as_ptr();
    let dp = out.as_mut_ptr();
    let vs = _mm256_set1_ps(scale);
    let hi = _mm256_set1_ps(CEILING);
    let lo = _mm256_set1_ps(-CEILING);
    let mut done = 0;
    while done < n {
        unsafe {
            let a = _mm256_min_ps(
                _mm256_max_ps(_mm256_mul_ps(_mm256_loadu_ps(sp.add(done)), vs), lo),
                hi,
            );
            let b = _mm256_min_ps(
                _mm256_max_ps(_mm256_mul_ps(_mm256_loadu_ps(sp.add(done + 8)), vs), lo),
                hi,
            );
            let ia = _mm256_cvtps_epi32(a);
            let ib = _mm256_cvtps_epi32(b);
            let packed = _mm256_permute4x64_epi64::<0xD8>(_mm256_packs_epi32(ia, ib));
            _mm256_storeu_si256(dp.add(done).cast(), packed);
        }
        done += 16;
    }
    done
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn accumulate_avx2(target: &mut [i16], delta: &[i16]) -> usize {
    use std::arch::x86_64::{_mm256_adds_epi16, _mm256_loadu_si256, _mm256_storeu_si256};
    let len = target.len().min(delta.len());
    let tp = target.as_mut_ptr();
    let dp = delta.as_ptr();
    let mut done = 0;
    while done + 16 <= len {
        unsafe {
            let sum = _mm256_adds_epi16(
                _mm256_loadu_si256(tp.add(done).cast()),
                _mm256_loadu_si256(dp.add(done).cast()),
            );
            _mm256_storeu_si256(tp.add(done).cast(), sum);
        }
        done += 16;
    }
    done
}

#[inline(always)]
fn quantize(llr: f32, scale: f32) -> i16 {
    (llr * scale).round().clamp(-CEILING, CEILING) as i16
}

fn quantize_slice(llrs: &[f32], scale: f32, out: &mut [i16]) {
    let len = llrs.len().min(out.len());
    #[cfg(target_arch = "aarch64")]
    let done = {
        use std::arch::aarch64::{
            vcombine_s16, vcvtq_s32_f32, vdupq_n_f32, vld1q_f32, vmaxq_f32, vminq_f32, vmovn_s32,
            vmulq_f32, vrndaq_f32, vst1q_s16,
        };
        let n = len & !7;
        let mut done = 0;
        unsafe {
            let sp = llrs.as_ptr();
            let dp = out.as_mut_ptr();
            let vs = vdupq_n_f32(scale);
            let hi = vdupq_n_f32(CEILING);
            let lo = vdupq_n_f32(-CEILING);
            while done < n {
                let a = vminq_f32(
                    vmaxq_f32(vrndaq_f32(vmulq_f32(vld1q_f32(sp.add(done)), vs)), lo),
                    hi,
                );
                let b = vminq_f32(
                    vmaxq_f32(vrndaq_f32(vmulq_f32(vld1q_f32(sp.add(done + 4)), vs)), lo),
                    hi,
                );
                let packed = vcombine_s16(vmovn_s32(vcvtq_s32_f32(a)), vmovn_s32(vcvtq_s32_f32(b)));
                vst1q_s16(dp.add(done), packed);
                done += 8;
            }
        }
        done
    };
    #[cfg(target_arch = "x86_64")]
    let done = if std::arch::is_x86_feature_detected!("avx2") {
        unsafe { quantize_slice_avx2(llrs, scale, out) }
    } else {
        0
    };
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    let done = 0;
    for (dst, &llr) in out[done..len].iter_mut().zip(&llrs[done..len]) {
        *dst = quantize(llr, scale);
    }
}

fn gather(totals: &[i16], circulant: Circulant, size: usize, row: &mut [i16]) {
    let split = size - circulant.shift;
    let source = &totals[circulant.base..circulant.base + size];
    if circulant.open {
        row[..split].fill(i16::MAX);
    } else {
        row[..split].copy_from_slice(&source[circulant.shift..]);
    }
    row[split..size].copy_from_slice(&source[..circulant.shift]);
    row[size..].fill(i16::MAX);
}

fn scatter(
    totals: &mut [i16],
    circulant: Circulant,
    size: usize,
    delta: &[i16],
    message: &mut [i16],
) {
    let split = size - circulant.shift;
    let target = &mut totals[circulant.base..circulant.base + size];
    let (head, tail) = target.split_at_mut(circulant.shift);
    if circulant.open {
        message[..split].fill(0);
    } else {
        accumulate(tail, &delta[..split]);
    }
    accumulate(head, &delta[split..size]);
}

fn accumulate(target: &mut [i16], delta: &[i16]) {
    let len = target.len().min(delta.len());
    #[cfg(target_arch = "aarch64")]
    let done = {
        use std::arch::aarch64::{vld1q_s16, vqaddq_s16, vst1q_s16};
        let mut done = 0;
        unsafe {
            let tp = target.as_mut_ptr();
            let dp = delta.as_ptr();
            while done + 8 <= len {
                let sum = vqaddq_s16(vld1q_s16(tp.add(done)), vld1q_s16(dp.add(done)));
                vst1q_s16(tp.add(done), sum);
                done += 8;
            }
        }
        done
    };
    #[cfg(target_arch = "x86_64")]
    let done = if std::arch::is_x86_feature_detected!("avx2") {
        unsafe { accumulate_avx2(target, delta) }
    } else {
        0
    };
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    let done = 0;
    for (total, &change) in target[done..len].iter_mut().zip(&delta[done..len]) {
        *total = total.saturating_add(change);
    }
}
