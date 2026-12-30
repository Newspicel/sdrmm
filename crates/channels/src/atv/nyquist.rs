pub(super) const AM_TAPS: usize = 63;
pub(super) const AM_HALF: usize = AM_TAPS / 2;
#[cfg(not(target_arch = "aarch64"))]
const BLOCK: usize = 32;

/// Fused symmetric `even` and antisymmetric `odd` Nyquist-slope FIR: computes `even(re) - odd(im)`
/// in one pass with half the multiplies.
pub(super) fn filter_nyquist(
    re: &[f32],
    im: &[f32],
    even_half: &[f32; AM_HALF],
    even_mid: f32,
    odd_half: &[f32; AM_HALF],
    out: &mut [f32],
) {
    let last = AM_TAPS - 1;
    let done = filter_wide(re, im, even_half, even_mid, odd_half, out);
    for (offset, slot) in out[done..].iter_mut().enumerate() {
        let base = done + offset;
        let mut sum = even_mid * re[base + AM_HALF];
        for k in 0..AM_HALF {
            sum += even_half[k] * (re[base + last - k] + re[base + k])
                - odd_half[k] * (im[base + last - k] - im[base + k]);
        }
        *slot = sum;
    }
}

/// Filters as many leading outputs as fit whole vectors and returns how many.
#[cfg(target_arch = "aarch64")]
fn filter_wide(
    re: &[f32],
    im: &[f32],
    even_half: &[f32; AM_HALF],
    even_mid: f32,
    odd_half: &[f32; AM_HALF],
    out: &mut [f32],
) -> usize {
    use std::arch::aarch64::{
        vaddq_f32, vdupq_n_f32, vfmaq_f32, vfmsq_f32, vld1q_f32, vmulq_f32, vst1q_f32, vsubq_f32,
    };
    let last = AM_TAPS - 1;
    let mut done = 0usize;
    let len = out.len();
    let n16 = len & !15;
    let rp = re.as_ptr();
    let ip = im.as_ptr();
    let dp = out.as_mut_ptr();
    let emid = unsafe { vdupq_n_f32(even_mid) };
    unsafe {
        while done < n16 {
            let mut a0 = vmulq_f32(vld1q_f32(rp.add(done + AM_HALF)), emid);
            let mut a1 = vmulq_f32(vld1q_f32(rp.add(done + AM_HALF + 4)), emid);
            let mut a2 = vmulq_f32(vld1q_f32(rp.add(done + AM_HALF + 8)), emid);
            let mut a3 = vmulq_f32(vld1q_f32(rp.add(done + AM_HALF + 12)), emid);
            for k in 0..AM_HALF {
                let ek = vdupq_n_f32(even_half[k]);
                let ok = vdupq_n_f32(odd_half[k]);
                let lo = done + k;
                let hi = done + last - k;
                let r0 = vaddq_f32(vld1q_f32(rp.add(lo)), vld1q_f32(rp.add(hi)));
                let r1 = vaddq_f32(vld1q_f32(rp.add(lo + 4)), vld1q_f32(rp.add(hi + 4)));
                let r2 = vaddq_f32(vld1q_f32(rp.add(lo + 8)), vld1q_f32(rp.add(hi + 8)));
                let r3 = vaddq_f32(vld1q_f32(rp.add(lo + 12)), vld1q_f32(rp.add(hi + 12)));
                let i0 = vsubq_f32(vld1q_f32(ip.add(hi)), vld1q_f32(ip.add(lo)));
                let i1 = vsubq_f32(vld1q_f32(ip.add(hi + 4)), vld1q_f32(ip.add(lo + 4)));
                let i2 = vsubq_f32(vld1q_f32(ip.add(hi + 8)), vld1q_f32(ip.add(lo + 8)));
                let i3 = vsubq_f32(vld1q_f32(ip.add(hi + 12)), vld1q_f32(ip.add(lo + 12)));
                a0 = vfmsq_f32(vfmaq_f32(a0, r0, ek), i0, ok);
                a1 = vfmsq_f32(vfmaq_f32(a1, r1, ek), i1, ok);
                a2 = vfmsq_f32(vfmaq_f32(a2, r2, ek), i2, ok);
                a3 = vfmsq_f32(vfmaq_f32(a3, r3, ek), i3, ok);
            }
            vst1q_f32(dp.add(done), a0);
            vst1q_f32(dp.add(done + 4), a1);
            vst1q_f32(dp.add(done + 8), a2);
            vst1q_f32(dp.add(done + 12), a3);
            done += 16;
        }
        while done + 4 <= len {
            let mut a0 = vmulq_f32(vld1q_f32(rp.add(done + AM_HALF)), emid);
            for k in 0..AM_HALF {
                let ek = vdupq_n_f32(even_half[k]);
                let ok = vdupq_n_f32(odd_half[k]);
                let lo = done + k;
                let hi = done + last - k;
                let r0 = vaddq_f32(vld1q_f32(rp.add(lo)), vld1q_f32(rp.add(hi)));
                let i0 = vsubq_f32(vld1q_f32(ip.add(hi)), vld1q_f32(ip.add(lo)));
                a0 = vfmsq_f32(vfmaq_f32(a0, r0, ek), i0, ok);
            }
            vst1q_f32(dp.add(done), a0);
            done += 4;
        }
    }
    done
}

/// Filters as many leading outputs as fit whole blocks and returns how many.
#[cfg(not(target_arch = "aarch64"))]
fn filter_wide(
    re: &[f32],
    im: &[f32],
    even_half: &[f32; AM_HALF],
    even_mid: f32,
    odd_half: &[f32; AM_HALF],
    out: &mut [f32],
) -> usize {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
        return unsafe { filter_avx2(re, im, even_half, even_mid, odd_half, out) };
    }
    filter_blocks::<false>(re, im, even_half, even_mid, odd_half, out)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
fn filter_avx2(
    re: &[f32],
    im: &[f32],
    even_half: &[f32; AM_HALF],
    even_mid: f32,
    odd_half: &[f32; AM_HALF],
    out: &mut [f32],
) -> usize {
    filter_blocks::<true>(re, im, even_half, even_mid, odd_half, out)
}

#[cfg(not(target_arch = "aarch64"))]
#[inline(always)]
fn filter_blocks<const FMA: bool>(
    re: &[f32],
    im: &[f32],
    even_half: &[f32; AM_HALF],
    even_mid: f32,
    odd_half: &[f32; AM_HALF],
    out: &mut [f32],
) -> usize {
    const SPAN: usize = BLOCK + AM_TAPS - 1;
    let (blocks, _) = out.as_chunks_mut::<BLOCK>();
    let mut done = 0;
    for ((block, re), im) in blocks
        .iter_mut()
        .zip(re.windows(SPAN).step_by(BLOCK))
        .zip(im.windows(SPAN).step_by(BLOCK))
    {
        let mut sums = [0.0f32; BLOCK];
        for (sum, &mid) in sums.iter_mut().zip(&re[AM_HALF..]) {
            *sum = even_mid * mid;
        }
        for k in 0..AM_HALF {
            let hi = AM_TAPS - 1 - k;
            let (re_lo, re_hi) = (&re[k..k + BLOCK], &re[hi..hi + BLOCK]);
            let (im_lo, im_hi) = (&im[k..k + BLOCK], &im[hi..hi + BLOCK]);
            for lane in 0..BLOCK {
                let even = madd::<FMA>(even_half[k], re_lo[lane] + re_hi[lane], sums[lane]);
                sums[lane] = madd::<FMA>(odd_half[k], im_lo[lane] - im_hi[lane], even);
            }
        }
        *block = sums;
        done += BLOCK;
    }
    done
}

#[cfg(not(target_arch = "aarch64"))]
#[inline(always)]
fn madd<const FMA: bool>(a: f32, b: f32, sum: f32) -> f32 {
    if FMA { a.mul_add(b, sum) } else { a * b + sum }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_length_matches_the_two_filters_run_apart() {
        let even_half: [f32; AM_HALF] = std::array::from_fn(|k| (k as f32 * 0.7).sin());
        let odd_half: [f32; AM_HALF] = std::array::from_fn(|k| (k as f32 * 0.4).cos());
        let even_mid = 0.9;
        for len in [0, 1, 5, 31, 32, 33, 64, 111] {
            let span = len + AM_TAPS - 1;
            let re: Vec<f32> = (0..span).map(|n| (n as f32 * 1.3).sin()).collect();
            let im: Vec<f32> = (0..span).map(|n| (n as f32 * 0.9).cos()).collect();
            let mut out = vec![0.0; len];
            filter_nyquist(&re, &im, &even_half, even_mid, &odd_half, &mut out);
            for (n, &got) in out.iter().enumerate() {
                let mut want = f64::from(even_mid * re[n + AM_HALF]);
                for k in 0..AM_HALF {
                    let hi = n + AM_TAPS - 1 - k;
                    want += f64::from(even_half[k]) * f64::from(re[hi] + re[n + k])
                        - f64::from(odd_half[k]) * f64::from(im[hi] - im[n + k]);
                }
                assert!(
                    (f64::from(got) - want).abs() < 1e-4,
                    "{len} samples, output {n}: {got} is not {want}"
                );
            }
        }
    }
}
