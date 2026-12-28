use std::arch::x86_64::{
    __m128, __m128d, _mm_add_pd, _mm_add_ps, _mm_cvtps_pd, _mm_cvtsd_f64, _mm_cvtss_f32,
    _mm_loadu_ps, _mm_movehl_ps, _mm_mul_pd, _mm_mul_ps, _mm_set1_ps, _mm_setzero_pd,
    _mm_setzero_ps, _mm_shuffle_pd, _mm_shuffle_ps, _mm_storeu_ps, _mm_sub_pd, _mm_sub_ps,
    _mm_unpackhi_pd, _mm_unpackhi_ps, _mm_unpacklo_ps,
};

use num_complex::Complex;

use super::super::{FOLD_CHUNK, scalar};

#[target_feature(enable = "sse2")]
fn hsum_f32(v: __m128) -> f32 {
    let pair = _mm_add_ps(v, _mm_movehl_ps(v, v));
    _mm_cvtss_f32(_mm_add_ps(pair, _mm_shuffle_ps::<0x55>(pair, pair)))
}

#[target_feature(enable = "sse2")]
fn hsum_f64(v: __m128d) -> f64 {
    _mm_cvtsd_f64(_mm_add_pd(v, _mm_unpackhi_pd(v, v)))
}

/// Four samples as their real and imaginary parts.
#[target_feature(enable = "sse2")]
fn load_split(samples: &[Complex<f32>; 4]) -> (__m128, __m128) {
    let p = samples.as_ptr().cast::<f32>();
    let (low, high) = unsafe { (_mm_loadu_ps(p), _mm_loadu_ps(p.add(4))) };
    (
        _mm_shuffle_ps::<0x88>(low, high),
        _mm_shuffle_ps::<0xDD>(low, high),
    )
}

#[target_feature(enable = "sse2")]
fn store_joined(samples: &mut [Complex<f32>; 4], re: __m128, im: __m128) {
    let p = samples.as_mut_ptr().cast::<f32>();
    unsafe {
        _mm_storeu_ps(p, _mm_unpacklo_ps(re, im));
        _mm_storeu_ps(p.add(4), _mm_unpackhi_ps(re, im));
    }
}

/// Running sums of `left * right`, or of `left.conj() * right` when `CONJ`.
#[derive(Clone, Copy)]
struct Products<const CONJ: bool> {
    re: __m128,
    im: __m128,
}

impl<const CONJ: bool> Products<CONJ> {
    #[target_feature(enable = "sse2")]
    fn zero() -> Self {
        Self {
            re: _mm_setzero_ps(),
            im: _mm_setzero_ps(),
        }
    }

    #[target_feature(enable = "sse2")]
    fn add(self, left: &[Complex<f32>; 4], right: &[Complex<f32>; 4]) -> Self {
        let (ar, ai) = load_split(left);
        let (br, bi) = load_split(right);
        let re = _mm_add_ps(self.re, _mm_mul_ps(ar, br));
        let im = _mm_add_ps(self.im, _mm_mul_ps(ar, bi));
        let (turned_re, turned_im) = (_mm_mul_ps(ai, bi), _mm_mul_ps(ai, br));
        if CONJ {
            Self {
                re: _mm_add_ps(re, turned_re),
                im: _mm_sub_ps(im, turned_im),
            }
        } else {
            Self {
                re: _mm_sub_ps(re, turned_re),
                im: _mm_add_ps(im, turned_im),
            }
        }
    }

    #[target_feature(enable = "sse2")]
    fn sum(self, other: Self) -> Complex<f32> {
        Complex::new(
            hsum_f32(_mm_add_ps(self.re, other.re)),
            hsum_f32(_mm_add_ps(self.im, other.im)),
        )
    }
}

/// The product sum of the whole quads, and the samples left over.
#[target_feature(enable = "sse2")]
fn sum_products<'a, const CONJ: bool>(
    left: &'a [Complex<f32>],
    right: &'a [Complex<f32>],
) -> (Complex<f32>, &'a [Complex<f32>], &'a [Complex<f32>]) {
    let (a_quads, a_tail) = left.as_chunks::<4>();
    let (b_quads, b_tail) = right.as_chunks::<4>();
    let (a_pairs, a_rest) = a_quads.as_chunks::<2>();
    let (b_pairs, b_rest) = b_quads.as_chunks::<2>();
    let mut even = Products::<CONJ>::zero();
    let mut odd = Products::<CONJ>::zero();
    for (a, b) in a_pairs.iter().zip(b_pairs) {
        even = even.add(&a[0], &b[0]);
        odd = odd.add(&a[1], &b[1]);
    }
    for (a, b) in a_rest.iter().zip(b_rest) {
        even = even.add(a, b);
    }
    (even.sum(odd), a_tail, b_tail)
}

#[target_feature(enable = "sse2")]
pub(super) fn cross_sum(left: &[Complex<f32>], right: &[Complex<f32>]) -> Complex<f64> {
    let mut total = Complex::new(0.0f64, 0.0);
    for (a, b) in left.chunks(FOLD_CHUNK).zip(right.chunks(FOLD_CHUNK)) {
        let (sum, a_tail, b_tail) = sum_products::<true>(a, b);
        total += Complex::new(f64::from(sum.re), -f64::from(sum.im));
        total += scalar::cross_sum(a_tail, b_tail);
    }
    total
}

#[target_feature(enable = "sse2")]
pub(super) fn conj_dot(left: &[Complex<f32>], right: &[Complex<f32>]) -> Complex<f32> {
    let (sum, a_tail, b_tail) = sum_products::<true>(left, right);
    sum + scalar::conj_dot(a_tail, b_tail)
}

#[target_feature(enable = "sse2")]
pub(super) fn dot(left: &[Complex<f32>], right: &[Complex<f32>]) -> Complex<f32> {
    let (sum, a_tail, b_tail) = sum_products::<false>(left, right);
    sum + scalar::dot(a_tail, b_tail)
}

#[target_feature(enable = "sse2")]
fn widened(pair: &[Complex<f32>; 2]) -> [__m128d; 2] {
    let v = unsafe { _mm_loadu_ps(pair.as_ptr().cast()) };
    [_mm_cvtps_pd(v), _mm_cvtps_pd(_mm_movehl_ps(v, v))]
}

#[target_feature(enable = "sse2")]
pub(super) fn dot_f64(left: &[Complex<f32>], right: &[Complex<f32>]) -> Complex<f64> {
    let (a_pairs, a_tail) = left.as_chunks::<2>();
    let (b_pairs, b_tail) = right.as_chunks::<2>();
    let zero = _mm_setzero_pd();
    let mut same = [zero; 2];
    let mut turned = [zero; 2];
    for (a, b) in a_pairs.iter().zip(b_pairs) {
        for (lane, (va, vb)) in widened(a).into_iter().zip(widened(b)).enumerate() {
            let swapped = _mm_shuffle_pd::<1>(vb, vb);
            same[lane] = _mm_add_pd(same[lane], _mm_mul_pd(va, vb));
            turned[lane] = _mm_add_pd(turned[lane], _mm_mul_pd(va, swapped));
        }
    }
    let same = _mm_add_pd(same[0], same[1]);
    let turned = _mm_add_pd(turned[0], turned[1]);
    let re = _mm_cvtsd_f64(_mm_sub_pd(same, _mm_unpackhi_pd(same, same)));
    Complex::new(re, hsum_f64(turned)) + scalar::dot_f64(a_tail, b_tail)
}

#[target_feature(enable = "sse2")]
pub(super) fn sum_norm_sqr(samples: &[Complex<f32>]) -> f32 {
    let (blocks, tail) = samples.as_chunks::<8>();
    let mut sums = [_mm_setzero_ps(); 4];
    for block in blocks {
        let p = block.as_ptr().cast::<f32>();
        for (lane, sum) in sums.iter_mut().enumerate() {
            let v = unsafe { _mm_loadu_ps(p.add(4 * lane)) };
            *sum = _mm_add_ps(*sum, _mm_mul_ps(v, v));
        }
    }
    let [s0, s1, s2, s3] = sums;
    hsum_f32(_mm_add_ps(_mm_add_ps(s0, s1), _mm_add_ps(s2, s3))) + scalar::sum_norm_sqr(tail)
}

#[target_feature(enable = "sse2")]
pub(super) fn axpy_norm_sqr(
    target: &mut [Complex<f32>],
    source: &[Complex<f32>],
    gain: Complex<f32>,
) -> f32 {
    let (h_quads, h_tail) = target.as_chunks_mut::<4>();
    let (u_quads, u_tail) = source.as_chunks::<4>();
    let (gr, gi) = (_mm_set1_ps(gain.re), _mm_set1_ps(gain.im));
    let mut norm_re = _mm_setzero_ps();
    let mut norm_im = _mm_setzero_ps();
    for (h, u) in h_quads.iter_mut().zip(u_quads) {
        let (ur, ui) = load_split(u);
        let (hr, hi) = load_split(h);
        let re = _mm_add_ps(hr, _mm_sub_ps(_mm_mul_ps(ur, gr), _mm_mul_ps(ui, gi)));
        let im = _mm_add_ps(hi, _mm_add_ps(_mm_mul_ps(ur, gi), _mm_mul_ps(ui, gr)));
        store_joined(h, re, im);
        norm_re = _mm_add_ps(norm_re, _mm_mul_ps(re, re));
        norm_im = _mm_add_ps(norm_im, _mm_mul_ps(im, im));
    }
    hsum_f32(_mm_add_ps(norm_re, norm_im)) + scalar::axpy_norm_sqr(h_tail, u_tail, gain)
}
