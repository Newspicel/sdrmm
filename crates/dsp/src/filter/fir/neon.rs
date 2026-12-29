use std::arch::aarch64::{
    float32x4_t, float32x4x2_t, float32x4x4_t, vaddq_f32, vaddvq_f32, vdupq_n_f32, vfmaq_f32,
    vfmaq_laneq_f32, vfmaq_n_f32, vld1q_f32, vld1q_f32_x4, vpaddq_f32, vrev64q_f32, vst1q_f32,
    vst1q_f32_x4, vst2q_f32,
};

use num_complex::Complex;

use super::{
    kernel::{BLOCK_FLOATS, interpolated_plane_tail, plane_tail},
    plan::{Plan, reach_of},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Isa;

#[expect(clippy::unused_self, reason = "same interface as the x86 Isa")]
impl Isa {
    pub(crate) fn detect() -> Self {
        Self
    }

    #[cfg(test)]
    pub(crate) fn available() -> Vec<Self> {
        vec![Self]
    }

    pub(crate) fn real_blocks<const FOLD: bool>(
        self,
        floats: &[f32],
        plan: &Plan<f32>,
        out: &mut [f32],
    ) {
        unsafe { blocks(floats, plan, out, |p, plan| real_sliding_block(p, plan)) }
    }

    pub(crate) fn complex_real_blocks<const FOLD: bool>(
        self,
        floats: &[f32],
        plan: &Plan<f32>,
        out: &mut [f32],
    ) {
        unsafe { blocks(floats, plan, out, |p, plan| sliding_block(p, plan)) }
    }

    pub(crate) fn complex_blocks<const FOLD: bool>(
        self,
        floats: &[f32],
        plan: &Plan<Complex<f32>>,
        out: &mut [f32],
    ) {
        unsafe { blocks(floats, plan, out, |p, plan| complex_sliding_block(p, plan)) }
    }

    #[cfg(test)]
    #[inline(always)]
    pub(crate) unsafe fn plane_dot<const N: usize>(
        self,
        re: [*const f32; N],
        im: [*const f32; N],
        taps: &[f32],
    ) -> [Complex<f32>; N] {
        unsafe { plane_dot(re, im, taps) }
    }

    #[expect(clippy::too_many_arguments, reason = "strided SIMD batch dot")]
    #[inline(always)]
    pub(crate) unsafe fn plane_dot_strided(
        self,
        re_base: *const f32,
        im_base: *const f32,
        stride: usize,
        taps: &[f32],
        outputs: usize,
        out_base: *mut Complex<f32>,
        out_stride: usize,
    ) {
        unsafe {
            plane_dot_strided(
                re_base, im_base, stride, taps, outputs, out_base, out_stride,
            );
        }
    }

    #[inline(always)]
    pub(crate) fn plane_interpolated(
        self,
        re: &[f32],
        im: &[f32],
        lower: &[f32],
        slope: &[f32],
        mu: f32,
    ) -> Complex<f32> {
        plane_interpolated(re, im, lower, slope, mu)
    }
}

type Block = [float32x4_t; 4];

const SETS: usize = 4;

#[target_feature(enable = "neon")]
fn zero() -> Block {
    [vdupq_n_f32(0.0); 4]
}

#[target_feature(enable = "neon")]
fn load(values: &[f32; 4]) -> float32x4_t {
    unsafe { vld1q_f32(values.as_ptr()) }
}

#[target_feature(enable = "neon")]
unsafe fn load_block(floats: *const f32, offset: usize) -> Block {
    let loaded = unsafe { vld1q_f32_x4(floats.add(offset)) };
    [loaded.0, loaded.1, loaded.2, loaded.3]
}

#[target_feature(enable = "neon")]
unsafe fn store(block: Block, lanes: &mut [f32; BLOCK_FLOATS]) {
    unsafe {
        vst1q_f32_x4(
            lanes.as_mut_ptr(),
            float32x4x4_t(block[0], block[1], block[2], block[3]),
        );
    }
}

/// Runs `sum` over each block of outputs, storing straight into `out`.
#[target_feature(enable = "neon")]
#[inline]
unsafe fn blocks<C>(
    floats: &[f32],
    plan: &Plan<C>,
    out: &mut [f32],
    sum: impl Fn(*const f32, &Plan<C>) -> Block,
) {
    let Some(floats) = reach_of(floats, plan, out) else {
        return;
    };
    let base = floats.as_ptr();
    for (index, lanes) in out.as_chunks_mut::<BLOCK_FLOATS>().0.iter_mut().enumerate() {
        unsafe { store(sum(base.add(index * BLOCK_FLOATS), plan), lanes) };
    }
}

#[target_feature(enable = "neon")]
fn add(a: Block, b: Block) -> Block {
    [
        vaddq_f32(a[0], b[0]),
        vaddq_f32(a[1], b[1]),
        vaddq_f32(a[2], b[2]),
        vaddq_f32(a[3], b[3]),
    ]
}

#[target_feature(enable = "neon")]
fn add_product(sum: Block, samples: Block, tap: f32) -> Block {
    [
        vfmaq_n_f32(sum[0], samples[0], tap),
        vfmaq_n_f32(sum[1], samples[1], tap),
        vfmaq_n_f32(sum[2], samples[2], tap),
        vfmaq_n_f32(sum[3], samples[3], tap),
    ]
}

#[target_feature(enable = "neon")]
unsafe fn slid(window: Block, floats: *const f32, offset: usize) -> Block {
    [window[1], window[2], window[3], unsafe {
        vld1q_f32(floats.add(offset))
    }]
}

#[target_feature(enable = "neon")]
#[inline]
unsafe fn sliding_block(floats: *const f32, plan: &Plan<f32>) -> Block {
    let mut sums = [zero(); SETS];
    for row in &plan.rows {
        let taps = &plan.row_taps[row.taps.clone()];
        unsafe { sliding_row(&mut sums, floats.add(row.offset), taps) };
    }
    add(add(sums[0], sums[1]), add(sums[2], sums[3]))
}

#[target_feature(enable = "neon")]
#[inline]
unsafe fn sliding_row(sums: &mut [Block; SETS], base: *const f32, taps: &[f32]) {
    let mut even = unsafe { load_block(base, 0) };
    let mut odd = if taps.len() > 1 {
        unsafe { load_block(base, 2) }
    } else {
        zero()
    };
    let (quads, rest) = taps.as_chunks::<4>();
    for (index, quad) in quads.iter().enumerate() {
        let at = 8 * index;
        if index > 0 {
            even = unsafe { slid(even, base, at + 12) };
            odd = unsafe { slid(odd, base, at + 14) };
        }
        let taps = load(quad);
        sums[0] = add_product_lane::<0>(sums[0], even, taps);
        sums[1] = add_product_lane::<1>(sums[1], odd, taps);
        even = unsafe { slid(even, base, at + 16) };
        odd = unsafe { slid(odd, base, at + 18) };
        sums[2] = add_product_lane::<2>(sums[2], even, taps);
        sums[3] = add_product_lane::<3>(sums[3], odd, taps);
    }
    let at = 8 * quads.len();
    let moved = !quads.is_empty();
    if let Some(&tap) = rest.first() {
        if moved {
            even = unsafe { slid(even, base, at + 12) };
        }
        sums[0] = add_product(sums[0], even, tap);
    }
    if let Some(&tap) = rest.get(1) {
        if moved {
            odd = unsafe { slid(odd, base, at + 14) };
        }
        sums[1] = add_product(sums[1], odd, tap);
    }
    if let Some(&tap) = rest.get(2) {
        even = unsafe { slid(even, base, at + 16) };
        sums[2] = add_product(sums[2], even, tap);
    }
}

#[target_feature(enable = "neon")]
#[inline]
unsafe fn real_sliding_block(floats: *const f32, plan: &Plan<f32>) -> Block {
    let mut sums = [zero(); SETS];
    for row in &plan.rows {
        let taps = &plan.row_taps[row.taps.clone()];
        unsafe { real_sliding_row(&mut sums, floats.add(row.offset), taps) };
    }
    add(add(sums[0], sums[1]), add(sums[2], sums[3]))
}

#[target_feature(enable = "neon")]
fn add_product_lane<const LANE: i32>(sum: Block, samples: Block, taps: float32x4_t) -> Block {
    [
        vfmaq_laneq_f32::<LANE>(sum[0], samples[0], taps),
        vfmaq_laneq_f32::<LANE>(sum[1], samples[1], taps),
        vfmaq_laneq_f32::<LANE>(sum[2], samples[2], taps),
        vfmaq_laneq_f32::<LANE>(sum[3], samples[3], taps),
    ]
}

#[target_feature(enable = "neon")]
unsafe fn load_add_product_lane<const LANE: i32>(
    sum: Block,
    base: *const f32,
    offset: usize,
    taps: float32x4_t,
) -> Block {
    unsafe {
        [
            vfmaq_laneq_f32::<LANE>(sum[0], vld1q_f32(base.add(offset)), taps),
            vfmaq_laneq_f32::<LANE>(sum[1], vld1q_f32(base.add(offset + 4)), taps),
            vfmaq_laneq_f32::<LANE>(sum[2], vld1q_f32(base.add(offset + 8)), taps),
            vfmaq_laneq_f32::<LANE>(sum[3], vld1q_f32(base.add(offset + 12)), taps),
        ]
    }
}

#[target_feature(enable = "neon")]
#[inline]
unsafe fn real_sliding_row(sums: &mut [Block; SETS], base: *const f32, taps: &[f32]) {
    let mut w0 = unsafe { load_block(base, 0) };
    let mut w1 = if taps.len() > 1 {
        unsafe { load_block(base, 1) }
    } else {
        zero()
    };
    let mut w2 = if taps.len() > 2 {
        unsafe { load_block(base, 2) }
    } else {
        zero()
    };
    let (quads, rest) = taps.as_chunks::<SETS>();
    for (index, quad) in quads.iter().enumerate() {
        let at = SETS * index;
        if index > 0 {
            w0 = unsafe { slid(w0, base, at + 12) };
            w1 = unsafe { slid(w1, base, at + 13) };
            w2 = unsafe { slid(w2, base, at + 14) };
        }
        let vt = load(quad);
        sums[0] = add_product_lane::<0>(sums[0], w0, vt);
        sums[1] = add_product_lane::<1>(sums[1], w1, vt);
        sums[2] = add_product_lane::<2>(sums[2], w2, vt);
        sums[3] = unsafe { load_add_product_lane::<3>(sums[3], base, at + 3, vt) };
    }
    let at = SETS * quads.len();
    let moved = !quads.is_empty();
    if let Some(&tap) = rest.first() {
        if moved {
            w0 = unsafe { slid(w0, base, at + 12) };
        }
        sums[0] = add_product(sums[0], w0, tap);
    }
    if let Some(&tap) = rest.get(1) {
        if moved {
            w1 = unsafe { slid(w1, base, at + 13) };
        }
        sums[1] = add_product(sums[1], w1, tap);
    }
    if let Some(&tap) = rest.get(2) {
        if moved {
            w2 = unsafe { slid(w2, base, at + 14) };
        }
        sums[2] = add_product(sums[2], w2, tap);
    }
}

pub(crate) fn real_to_complex_blocks(
    floats: &[f32],
    rows: &[(usize, std::ops::Range<usize>)],
    taps_re: &[f32],
    taps_im: &[f32],
    reach: usize,
    out: &mut [Complex<f32>],
) {
    let whole = out.len() & !15;
    let (full, tail) = out.split_at_mut(whole);
    unsafe {
        if whole > 0 {
            assert!(whole - 16 + reach <= floats.len());
            let base = floats.as_ptr();
            for (index, chunk) in full.as_chunks_mut::<16>().0.iter_mut().enumerate() {
                real_to_complex_block(
                    base.add(index * 16),
                    rows,
                    taps_re,
                    taps_im,
                    chunk.as_mut_ptr().cast(),
                );
            }
        }
        if !tail.is_empty() {
            assert!(whole + reach <= floats.len());
            let mut scratch = [Complex::new(0.0, 0.0); 16];
            real_to_complex_block(
                floats.as_ptr().add(whole),
                rows,
                taps_re,
                taps_im,
                scratch.as_mut_ptr().cast(),
            );
            tail.copy_from_slice(&scratch[..tail.len()]);
        }
    }
}

#[target_feature(enable = "neon")]
#[inline]
unsafe fn real_to_complex_block(
    base: *const f32,
    rows: &[(usize, std::ops::Range<usize>)],
    taps_re: &[f32],
    taps_im: &[f32],
    dst: *mut f32,
) {
    let mut re0 = zero();
    let mut re1 = zero();
    let mut im0 = zero();
    let mut im1 = zero();
    for (offset, range) in rows {
        unsafe {
            real_to_complex_row(
                &mut re0,
                &mut re1,
                &mut im0,
                &mut im1,
                base.add(*offset),
                &taps_re[range.clone()],
                &taps_im[range.clone()],
            );
        }
    }
    let re = add(re0, re1);
    let im = add(im0, im1);
    unsafe {
        vst2q_f32(dst, float32x4x2_t(re[0], im[0]));
        vst2q_f32(dst.add(8), float32x4x2_t(re[1], im[1]));
        vst2q_f32(dst.add(16), float32x4x2_t(re[2], im[2]));
        vst2q_f32(dst.add(24), float32x4x2_t(re[3], im[3]));
    }
}

#[target_feature(enable = "neon")]
#[inline]
unsafe fn real_to_complex_row(
    re0: &mut Block,
    re1: &mut Block,
    im0: &mut Block,
    im1: &mut Block,
    base: *const f32,
    taps_re: &[f32],
    taps_im: &[f32],
) {
    let (re_quads, re_rest) = taps_re.as_chunks::<4>();
    let (im_quads, im_rest) = taps_im.as_chunks::<4>();
    for (index, (rq, iq)) in re_quads.iter().zip(im_quads).enumerate() {
        let at = 4 * index;
        let tr = load(rq);
        let ti = load(iq);
        let s0 = unsafe { load_block(base, at) };
        *re0 = add_product_lane::<0>(*re0, s0, tr);
        *im0 = add_product_lane::<0>(*im0, s0, ti);
        let s1 = unsafe { load_block(base, at + 1) };
        *re1 = add_product_lane::<1>(*re1, s1, tr);
        *im1 = add_product_lane::<1>(*im1, s1, ti);
        let s2 = unsafe { load_block(base, at + 2) };
        *re0 = add_product_lane::<2>(*re0, s2, tr);
        *im0 = add_product_lane::<2>(*im0, s2, ti);
        let s3 = unsafe { load_block(base, at + 3) };
        *re1 = add_product_lane::<3>(*re1, s3, tr);
        *im1 = add_product_lane::<3>(*im1, s3, ti);
    }
    let at = 4 * re_quads.len();
    for (k, (&tr, &ti)) in re_rest.iter().zip(im_rest).enumerate() {
        let s = unsafe { load_block(base, at + k) };
        if k & 1 == 0 {
            *re0 = add_product(*re0, s, tr);
            *im0 = add_product(*im0, s, ti);
        } else {
            *re1 = add_product(*re1, s, tr);
            *im1 = add_product(*im1, s, ti);
        }
    }
}

#[target_feature(enable = "neon")]
fn rotated(by_re: float32x4_t, by_im: float32x4_t) -> float32x4_t {
    let sign = load(&[-1.0, 1.0, -1.0, 1.0]);
    vfmaq_f32(by_re, vrev64q_f32(by_im), sign)
}

#[target_feature(enable = "neon")]
#[inline]
unsafe fn complex_sliding_block(floats: *const f32, plan: &Plan<Complex<f32>>) -> Block {
    let mut sets = [[zero(); 2]; 2];
    for row in &plan.rows {
        let taps = &plan.row_taps[row.taps.clone()];
        unsafe { complex_sliding_row(&mut sets, floats.add(row.offset), taps) };
    }
    let by_re = add(sets[0][0], sets[1][0]);
    let by_im = add(sets[0][1], sets[1][1]);
    [
        rotated(by_re[0], by_im[0]),
        rotated(by_re[1], by_im[1]),
        rotated(by_re[2], by_im[2]),
        rotated(by_re[3], by_im[3]),
    ]
}

#[target_feature(enable = "neon")]
#[inline]
unsafe fn complex_sliding_row(sets: &mut [[Block; 2]; 2], base: *const f32, taps: &[Complex<f32>]) {
    let mut even = unsafe { load_block(base, 0) };
    let mut odd = if taps.len() > 1 {
        unsafe { load_block(base, 2) }
    } else {
        zero()
    };
    let (pairs, rest) = taps.as_chunks::<2>();
    for (index, pair) in pairs.iter().enumerate() {
        if index > 0 {
            let at = 4 * index;
            even = unsafe { slid(even, base, at + 12) };
            odd = unsafe { slid(odd, base, at + 14) };
        }
        let taps = unsafe { vld1q_f32(pair.as_ptr().cast()) };
        sets[0][0] = add_product_lane::<0>(sets[0][0], even, taps);
        sets[0][1] = add_product_lane::<1>(sets[0][1], even, taps);
        sets[1][0] = add_product_lane::<2>(sets[1][0], odd, taps);
        sets[1][1] = add_product_lane::<3>(sets[1][1], odd, taps);
    }
    if let Some(&tap) = rest.first() {
        if !pairs.is_empty() {
            let at = 4 * pairs.len();
            even = unsafe { slid(even, base, at + 12) };
        }
        sets[0][0] = add_product(sets[0][0], even, tap.re);
        sets[0][1] = add_product(sets[0][1], even, tap.im);
    }
}

#[cfg(test)]
#[inline(always)]
unsafe fn plane_dot<const N: usize>(
    re: [*const f32; N],
    im: [*const f32; N],
    taps: &[f32],
) -> [Complex<f32>; N] {
    let (blocks, _) = taps.as_chunks::<8>();
    unsafe {
        let mut sums = [[[vdupq_n_f32(0.0); 2]; 2]; N];
        for (index, block) in blocks.iter().enumerate() {
            let (low, high) = (vld1q_f32(block.as_ptr()), vld1q_f32(block.as_ptr().add(4)));
            let at = 8 * index;
            for ((sum, re), im) in sums.iter_mut().zip(re).zip(im) {
                let (re, im) = (re.add(at), im.add(at));
                sum[0] = [
                    vfmaq_f32(sum[0][0], vld1q_f32(re), low),
                    vfmaq_f32(sum[0][1], vld1q_f32(im), low),
                ];
                sum[1] = [
                    vfmaq_f32(sum[1][0], vld1q_f32(re.add(4)), high),
                    vfmaq_f32(sum[1][1], vld1q_f32(im.add(4)), high),
                ];
            }
        }
        std::array::from_fn(|output| {
            let [low, high] = sums[output];
            let sum = Complex::new(
                vaddvq_f32(vaddq_f32(low[0], high[0])),
                vaddvq_f32(vaddq_f32(low[1], high[1])),
            );
            plane_tail(sum, re[output], im[output], taps, 8 * blocks.len())
        })
    }
}

#[inline(always)]
unsafe fn plane_dot_strided(
    mut re_base: *const f32,
    mut im_base: *const f32,
    stride: usize,
    taps: &[f32],
    mut outputs: usize,
    mut out_base: *mut Complex<f32>,
    out_stride: usize,
) {
    let (blocks, tail) = taps.as_chunks::<8>();
    let has_tail = !tail.is_empty();
    let tail_from = 8 * blocks.len();
    unsafe {
        while outputs >= 4 {
            let r0 = re_base;
            let r1 = re_base.add(stride);
            let r2 = re_base.add(2 * stride);
            let r3 = re_base.add(3 * stride);
            let i0 = im_base;
            let i1 = im_base.add(stride);
            let i2 = im_base.add(2 * stride);
            let i3 = im_base.add(3 * stride);
            let mut sr0_lo = vdupq_n_f32(0.0);
            let mut si0_lo = vdupq_n_f32(0.0);
            let mut sr0_hi = vdupq_n_f32(0.0);
            let mut si0_hi = vdupq_n_f32(0.0);
            let mut sr1_lo = vdupq_n_f32(0.0);
            let mut si1_lo = vdupq_n_f32(0.0);
            let mut sr1_hi = vdupq_n_f32(0.0);
            let mut si1_hi = vdupq_n_f32(0.0);
            let mut sr2_lo = vdupq_n_f32(0.0);
            let mut si2_lo = vdupq_n_f32(0.0);
            let mut sr2_hi = vdupq_n_f32(0.0);
            let mut si2_hi = vdupq_n_f32(0.0);
            let mut sr3_lo = vdupq_n_f32(0.0);
            let mut si3_lo = vdupq_n_f32(0.0);
            let mut sr3_hi = vdupq_n_f32(0.0);
            let mut si3_hi = vdupq_n_f32(0.0);
            let mut at = 0usize;
            for block in blocks {
                let low = vld1q_f32(block.as_ptr());
                let high = vld1q_f32(block.as_ptr().add(4));
                sr0_lo = vfmaq_f32(sr0_lo, vld1q_f32(r0.add(at)), low);
                si0_lo = vfmaq_f32(si0_lo, vld1q_f32(i0.add(at)), low);
                sr0_hi = vfmaq_f32(sr0_hi, vld1q_f32(r0.add(at + 4)), high);
                si0_hi = vfmaq_f32(si0_hi, vld1q_f32(i0.add(at + 4)), high);

                sr1_lo = vfmaq_f32(sr1_lo, vld1q_f32(r1.add(at)), low);
                si1_lo = vfmaq_f32(si1_lo, vld1q_f32(i1.add(at)), low);
                sr1_hi = vfmaq_f32(sr1_hi, vld1q_f32(r1.add(at + 4)), high);
                si1_hi = vfmaq_f32(si1_hi, vld1q_f32(i1.add(at + 4)), high);

                sr2_lo = vfmaq_f32(sr2_lo, vld1q_f32(r2.add(at)), low);
                si2_lo = vfmaq_f32(si2_lo, vld1q_f32(i2.add(at)), low);
                sr2_hi = vfmaq_f32(sr2_hi, vld1q_f32(r2.add(at + 4)), high);
                si2_hi = vfmaq_f32(si2_hi, vld1q_f32(i2.add(at + 4)), high);

                sr3_lo = vfmaq_f32(sr3_lo, vld1q_f32(r3.add(at)), low);
                si3_lo = vfmaq_f32(si3_lo, vld1q_f32(i3.add(at)), low);
                sr3_hi = vfmaq_f32(sr3_hi, vld1q_f32(r3.add(at + 4)), high);
                si3_hi = vfmaq_f32(si3_hi, vld1q_f32(i3.add(at + 4)), high);
                at += 8;
            }
            let r_vec = vpaddq_f32(
                vpaddq_f32(vaddq_f32(sr0_lo, sr0_hi), vaddq_f32(sr1_lo, sr1_hi)),
                vpaddq_f32(vaddq_f32(sr2_lo, sr2_hi), vaddq_f32(sr3_lo, sr3_hi)),
            );
            let i_vec = vpaddq_f32(
                vpaddq_f32(vaddq_f32(si0_lo, si0_hi), vaddq_f32(si1_lo, si1_hi)),
                vpaddq_f32(vaddq_f32(si2_lo, si2_hi), vaddq_f32(si3_lo, si3_hi)),
            );
            let mut re_arr = [0.0f32; 4];
            let mut im_arr = [0.0f32; 4];
            vst1q_f32(re_arr.as_mut_ptr(), r_vec);
            vst1q_f32(im_arr.as_mut_ptr(), i_vec);
            let mut c0 = Complex::new(re_arr[0], im_arr[0]);
            let mut c1 = Complex::new(re_arr[1], im_arr[1]);
            let mut c2 = Complex::new(re_arr[2], im_arr[2]);
            let mut c3 = Complex::new(re_arr[3], im_arr[3]);
            if has_tail {
                c0 = plane_tail(c0, r0, i0, taps, tail_from);
                c1 = plane_tail(c1, r1, i1, taps, tail_from);
                c2 = plane_tail(c2, r2, i2, taps, tail_from);
                c3 = plane_tail(c3, r3, i3, taps, tail_from);
            }
            out_base.write(c0);
            out_base.add(out_stride).write(c1);
            out_base.add(2 * out_stride).write(c2);
            out_base.add(3 * out_stride).write(c3);
            re_base = re_base.add(4 * stride);
            im_base = im_base.add(4 * stride);
            out_base = out_base.add(4 * out_stride);
            outputs -= 4;
        }
        if outputs >= 2 {
            let r0 = re_base;
            let r1 = re_base.add(stride);
            let i0 = im_base;
            let i1 = im_base.add(stride);
            let mut sr0_lo = vdupq_n_f32(0.0);
            let mut si0_lo = vdupq_n_f32(0.0);
            let mut sr0_hi = vdupq_n_f32(0.0);
            let mut si0_hi = vdupq_n_f32(0.0);
            let mut sr1_lo = vdupq_n_f32(0.0);
            let mut si1_lo = vdupq_n_f32(0.0);
            let mut sr1_hi = vdupq_n_f32(0.0);
            let mut si1_hi = vdupq_n_f32(0.0);
            let mut at = 0usize;
            for block in blocks {
                let low = vld1q_f32(block.as_ptr());
                let high = vld1q_f32(block.as_ptr().add(4));
                sr0_lo = vfmaq_f32(sr0_lo, vld1q_f32(r0.add(at)), low);
                si0_lo = vfmaq_f32(si0_lo, vld1q_f32(i0.add(at)), low);
                sr0_hi = vfmaq_f32(sr0_hi, vld1q_f32(r0.add(at + 4)), high);
                si0_hi = vfmaq_f32(si0_hi, vld1q_f32(i0.add(at + 4)), high);

                sr1_lo = vfmaq_f32(sr1_lo, vld1q_f32(r1.add(at)), low);
                si1_lo = vfmaq_f32(si1_lo, vld1q_f32(i1.add(at)), low);
                sr1_hi = vfmaq_f32(sr1_hi, vld1q_f32(r1.add(at + 4)), high);
                si1_hi = vfmaq_f32(si1_hi, vld1q_f32(i1.add(at + 4)), high);
                at += 8;
            }
            let r01 = vpaddq_f32(vaddq_f32(sr0_lo, sr0_hi), vaddq_f32(sr1_lo, sr1_hi));
            let i01 = vpaddq_f32(vaddq_f32(si0_lo, si0_hi), vaddq_f32(si1_lo, si1_hi));
            let pair = vpaddq_f32(r01, i01);
            let mut arr = [0.0f32; 4];
            vst1q_f32(arr.as_mut_ptr(), pair);
            let mut c0 = Complex::new(arr[0], arr[2]);
            let mut c1 = Complex::new(arr[1], arr[3]);
            if has_tail {
                c0 = plane_tail(c0, r0, i0, taps, tail_from);
                c1 = plane_tail(c1, r1, i1, taps, tail_from);
            }
            out_base.write(c0);
            out_base.add(out_stride).write(c1);
            re_base = re_base.add(2 * stride);
            im_base = im_base.add(2 * stride);
            out_base = out_base.add(2 * out_stride);
            outputs -= 2;
        }
        if outputs == 1 {
            let mut sr_lo = vdupq_n_f32(0.0);
            let mut si_lo = vdupq_n_f32(0.0);
            let mut sr_hi = vdupq_n_f32(0.0);
            let mut si_hi = vdupq_n_f32(0.0);
            let mut at = 0usize;
            for block in blocks {
                let low = vld1q_f32(block.as_ptr());
                let high = vld1q_f32(block.as_ptr().add(4));
                sr_lo = vfmaq_f32(sr_lo, vld1q_f32(re_base.add(at)), low);
                si_lo = vfmaq_f32(si_lo, vld1q_f32(im_base.add(at)), low);
                sr_hi = vfmaq_f32(sr_hi, vld1q_f32(re_base.add(at + 4)), high);
                si_hi = vfmaq_f32(si_hi, vld1q_f32(im_base.add(at + 4)), high);
                at += 8;
            }
            let mut c = Complex::new(
                vaddvq_f32(vaddq_f32(sr_lo, sr_hi)),
                vaddvq_f32(vaddq_f32(si_lo, si_hi)),
            );
            if has_tail {
                c = plane_tail(c, re_base, im_base, taps, tail_from);
            }
            out_base.write(c);
        }
    }
}

#[inline(always)]
fn interpolated_quad(
    sum: [float32x4_t; 2],
    re: &[f32; 4],
    im: &[f32; 4],
    lower: &[f32; 4],
    slope: &[f32; 4],
    mu: f32,
) -> [float32x4_t; 2] {
    unsafe {
        let taps = vfmaq_n_f32(load(lower), load(slope), mu);
        [
            vfmaq_f32(sum[0], load(re), taps),
            vfmaq_f32(sum[1], load(im), taps),
        ]
    }
}

#[inline(always)]
fn plane_interpolated(
    re: &[f32],
    im: &[f32],
    lower: &[f32],
    slope: &[f32],
    mu: f32,
) -> Complex<f32> {
    let (re_octs, re_rest) = re.as_chunks::<8>();
    let (im_octs, im_rest) = im.as_chunks::<8>();
    let (lo_octs, lo_rest) = lower.as_chunks::<8>();
    let (sl_octs, sl_rest) = slope.as_chunks::<8>();
    unsafe {
        let mut sum_re0 = vdupq_n_f32(0.0);
        let mut sum_im0 = vdupq_n_f32(0.0);
        let mut sum_re1 = vdupq_n_f32(0.0);
        let mut sum_im1 = vdupq_n_f32(0.0);
        for ((re, im), (lo, sl)) in re_octs.iter().zip(im_octs).zip(lo_octs.iter().zip(sl_octs)) {
            let t0 = vfmaq_n_f32(vld1q_f32(lo.as_ptr()), vld1q_f32(sl.as_ptr()), mu);
            let t1 = vfmaq_n_f32(
                vld1q_f32(lo.as_ptr().add(4)),
                vld1q_f32(sl.as_ptr().add(4)),
                mu,
            );
            sum_re0 = vfmaq_f32(sum_re0, vld1q_f32(re.as_ptr()), t0);
            sum_im0 = vfmaq_f32(sum_im0, vld1q_f32(im.as_ptr()), t0);
            sum_re1 = vfmaq_f32(sum_re1, vld1q_f32(re.as_ptr().add(4)), t1);
            sum_im1 = vfmaq_f32(sum_im1, vld1q_f32(im.as_ptr().add(4)), t1);
        }
        if re_rest.is_empty() {
            return Complex::new(
                vaddvq_f32(vaddq_f32(sum_re0, sum_re1)),
                vaddvq_f32(vaddq_f32(sum_im0, sum_im1)),
            );
        }
        let (re_quads, re_tail) = re_rest.as_chunks::<4>();
        let (im_quads, im_tail) = im_rest.as_chunks::<4>();
        let (lo_quads, lo_tail) = lo_rest.as_chunks::<4>();
        let (sl_quads, sl_tail) = sl_rest.as_chunks::<4>();
        for ((re, im), (lo, sl)) in re_quads
            .iter()
            .zip(im_quads)
            .zip(lo_quads.iter().zip(sl_quads))
        {
            let [r, i] = interpolated_quad([sum_re0, sum_im0], re, im, lo, sl, mu);
            sum_re0 = r;
            sum_im0 = i;
        }
        let sum = Complex::new(
            vaddvq_f32(vaddq_f32(sum_re0, sum_re1)),
            vaddvq_f32(vaddq_f32(sum_im0, sum_im1)),
        );
        interpolated_plane_tail(sum, re_tail, im_tail, lo_tail, sl_tail, mu)
    }
}
