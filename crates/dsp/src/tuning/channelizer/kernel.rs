use super::planes::Planes;
use crate::math::fastmath::madd;

/// Sums each of the `BINS` polyphase branches of `taps` against the window into `partial`.
pub(super) fn fir_fixed<const BINS: usize>(
    taps: &[f32],
    window_re: &[f32],
    window_im: &[f32],
    partial: &mut Planes,
) {
    #[cfg(target_arch = "aarch64")]
    if BINS.is_multiple_of(4) {
        fir_fixed_neon::<BINS>(taps, window_re, window_im, partial);
        return;
    }
    let mut re = [0.0f32; BINS];
    let mut im = [0.0f32; BINS];
    let (taps, _) = taps.as_chunks::<BINS>();
    let (window_re, _) = window_re.as_chunks::<BINS>();
    let (window_im, _) = window_im.as_chunks::<BINS>();
    for ((tap, sample_re), sample_im) in taps.iter().zip(window_re).zip(window_im) {
        for slot in 0..BINS {
            re[slot] = madd(tap[slot], sample_re[slot], re[slot]);
            im[slot] = madd(tap[slot], sample_im[slot], im[slot]);
        }
    }
    partial.re.copy_from_slice(&re);
    partial.im.copy_from_slice(&im);
}

#[cfg(target_arch = "aarch64")]
fn fir_fixed_neon<const BINS: usize>(
    taps: &[f32],
    window_re: &[f32],
    window_im: &[f32],
    partial: &mut Planes,
) {
    use std::arch::aarch64::{vaddq_f32, vdupq_n_f32, vfmaq_f32, vld1q_f32, vst1q_f32};
    let quads = BINS / 4;
    let chunks = (taps.len() / BINS)
        .min(window_re.len() / BINS)
        .min(window_im.len() / BINS);
    assert!(partial.re.len() == BINS && partial.im.len() == BINS);
    unsafe {
        let mut acc_re0 = [vdupq_n_f32(0.0); 4];
        let mut acc_im0 = [vdupq_n_f32(0.0); 4];
        let mut acc_re1 = [vdupq_n_f32(0.0); 4];
        let mut acc_im1 = [vdupq_n_f32(0.0); 4];
        let mut tp = taps.as_ptr();
        let mut rp = window_re.as_ptr();
        let mut ip = window_im.as_ptr();
        let pairs = chunks / 2;
        for _ in 0..pairs {
            for q in 0..quads {
                let off = q * 4;
                let vt0 = vld1q_f32(tp.add(off));
                acc_re0[q] = vfmaq_f32(acc_re0[q], vt0, vld1q_f32(rp.add(off)));
                acc_im0[q] = vfmaq_f32(acc_im0[q], vt0, vld1q_f32(ip.add(off)));
            }
            let tp1 = tp.add(BINS);
            let rp1 = rp.add(BINS);
            let ip1 = ip.add(BINS);
            for q in 0..quads {
                let off = q * 4;
                let vt1 = vld1q_f32(tp1.add(off));
                acc_re1[q] = vfmaq_f32(acc_re1[q], vt1, vld1q_f32(rp1.add(off)));
                acc_im1[q] = vfmaq_f32(acc_im1[q], vt1, vld1q_f32(ip1.add(off)));
            }
            tp = tp.add(2 * BINS);
            rp = rp.add(2 * BINS);
            ip = ip.add(2 * BINS);
        }
        if chunks & 1 != 0 {
            for q in 0..quads {
                let off = q * 4;
                let vt = vld1q_f32(tp.add(off));
                acc_re0[q] = vfmaq_f32(acc_re0[q], vt, vld1q_f32(rp.add(off)));
                acc_im0[q] = vfmaq_f32(acc_im0[q], vt, vld1q_f32(ip.add(off)));
            }
        }
        let dst_re = partial.re.as_mut_ptr();
        let dst_im = partial.im.as_mut_ptr();
        for q in 0..quads {
            vst1q_f32(dst_re.add(q * 4), vaddq_f32(acc_re0[q], acc_re1[q]));
            vst1q_f32(dst_im.add(q * 4), vaddq_f32(acc_im0[q], acc_im1[q]));
        }
    }
}

/// [`fir_fixed`] for any bin count.
pub(super) fn fir_any(
    bins: usize,
    taps: &[f32],
    window_re: &[f32],
    window_im: &[f32],
    partial: &mut Planes,
) {
    partial.re.fill(0.0);
    partial.im.fill(0.0);
    for ((tap, re), im) in taps
        .chunks_exact(bins)
        .zip(window_re.chunks_exact(bins))
        .zip(window_im.chunks_exact(bins))
    {
        for (((acc_re, acc_im), &tap), (&re, &im)) in partial
            .re
            .iter_mut()
            .zip(partial.im.iter_mut())
            .zip(tap)
            .zip(re.iter().zip(im))
        {
            *acc_re = madd(tap, re, *acc_re);
            *acc_im = madd(tap, im, *acc_im);
        }
    }
}

/// Turns the branch sums into the wanted bins through one twiddle row per branch.
pub(super) fn rotate_fixed<const BINS: usize, const PADDED: usize>(
    partial: &Planes,
    table: &Planes,
    sums: &mut Planes,
) {
    #[cfg(target_arch = "aarch64")]
    if PADDED.is_multiple_of(4) && PADDED <= 16 {
        rotate_fixed_neon::<BINS, PADDED>(partial, table, sums);
        return;
    }
    let mut sum_re = [0.0f32; PADDED];
    let mut sum_im = [0.0f32; PADDED];
    let pre = &partial.re[..BINS];
    let pim = &partial.im[..BINS];
    let (rows_re, _) = table.re[..BINS * PADDED].as_chunks::<PADDED>();
    let (rows_im, _) = table.im[..BINS * PADDED].as_chunks::<PADDED>();
    for slot in 0..BINS {
        let (a, b) = (pre[slot], pim[slot]);
        let (c, d) = (&rows_re[slot], &rows_im[slot]);
        for lane in 0..PADDED {
            sum_re[lane] = madd(-b, d[lane], madd(a, c[lane], sum_re[lane]));
            sum_im[lane] = madd(b, c[lane], madd(a, d[lane], sum_im[lane]));
        }
    }
    sums.re.copy_from_slice(&sum_re);
    sums.im.copy_from_slice(&sum_im);
}

#[cfg(target_arch = "aarch64")]
fn rotate_fixed_neon<const BINS: usize, const PADDED: usize>(
    partial: &Planes,
    table: &Planes,
    sums: &mut Planes,
) {
    use std::arch::aarch64::{
        vaddq_f32, vdupq_n_f32, vfmaq_n_f32, vfmsq_n_f32, vld1q_f32, vst1q_f32,
    };
    let quads = PADDED / 4;
    assert!(
        partial.re.len() >= BINS
            && partial.im.len() >= BINS
            && table.re.len() >= BINS * PADDED
            && table.im.len() >= BINS * PADDED
            && sums.re.len() == PADDED
            && sums.im.len() == PADDED
    );
    unsafe {
        let mut sr0 = [vdupq_n_f32(0.0); 4];
        let mut si0 = [vdupq_n_f32(0.0); 4];
        let mut sr1 = [vdupq_n_f32(0.0); 4];
        let mut si1 = [vdupq_n_f32(0.0); 4];
        let pre = partial.re.as_ptr();
        let pim = partial.im.as_ptr();
        let mut tre = table.re.as_ptr();
        let mut tim = table.im.as_ptr();
        let mut slot = 0;
        while slot + 2 <= BINS {
            let a0 = *pre.add(slot);
            let b0 = *pim.add(slot);
            let a1 = *pre.add(slot + 1);
            let b1 = *pim.add(slot + 1);
            let tre1 = tre.add(PADDED);
            let tim1 = tim.add(PADDED);
            for q in 0..quads {
                let off = q * 4;
                let c0 = vld1q_f32(tre.add(off));
                let d0 = vld1q_f32(tim.add(off));
                sr0[q] = vfmsq_n_f32(vfmaq_n_f32(sr0[q], c0, a0), d0, b0);
                si0[q] = vfmaq_n_f32(vfmaq_n_f32(si0[q], d0, a0), c0, b0);

                let c1 = vld1q_f32(tre1.add(off));
                let d1 = vld1q_f32(tim1.add(off));
                sr1[q] = vfmsq_n_f32(vfmaq_n_f32(sr1[q], c1, a1), d1, b1);
                si1[q] = vfmaq_n_f32(vfmaq_n_f32(si1[q], d1, a1), c1, b1);
            }
            tre = tre.add(2 * PADDED);
            tim = tim.add(2 * PADDED);
            slot += 2;
        }
        if slot < BINS {
            let a = *pre.add(slot);
            let b = *pim.add(slot);
            for q in 0..quads {
                let off = q * 4;
                let c = vld1q_f32(tre.add(off));
                let d = vld1q_f32(tim.add(off));
                sr0[q] = vfmsq_n_f32(vfmaq_n_f32(sr0[q], c, a), d, b);
                si0[q] = vfmaq_n_f32(vfmaq_n_f32(si0[q], d, a), c, b);
            }
        }
        let dst_re = sums.re.as_mut_ptr();
        let dst_im = sums.im.as_mut_ptr();
        for q in 0..quads {
            vst1q_f32(dst_re.add(q * 4), vaddq_f32(sr0[q], sr1[q]));
            vst1q_f32(dst_im.add(q * 4), vaddq_f32(si0[q], si1[q]));
        }
    }
}

#[cfg(target_arch = "aarch64")]
#[inline(always)]
pub(super) fn fir_rotate_neon<const BINS: usize, const PADDED: usize>(
    taps: &[f32],
    window_re: &[f32],
    window_im: &[f32],
    table: &Planes,
    sums_re: &mut [f32],
    sums_im: &mut [f32],
) {
    use std::arch::aarch64::{
        vaddq_f32, vdupq_n_f32, vfmaq_f32, vfmaq_laneq_f32, vfmsq_laneq_f32, vld1q_f32, vst1q_f32,
    };
    let bin_quads = BINS / 4;
    let out_quads = PADDED / 4;
    let chunks = (taps.len() / BINS)
        .min(window_re.len() / BINS)
        .min(window_im.len() / BINS);
    assert!(
        table.re.len() >= BINS * PADDED
            && table.im.len() >= BINS * PADDED
            && sums_re.len() >= PADDED
            && sums_im.len() >= PADDED
    );
    unsafe {
        let mut p_re0 = [vdupq_n_f32(0.0); 4];
        let mut p_im0 = [vdupq_n_f32(0.0); 4];
        let mut p_re1 = [vdupq_n_f32(0.0); 4];
        let mut p_im1 = [vdupq_n_f32(0.0); 4];
        let mut tp = taps.as_ptr();
        let mut rp = window_re.as_ptr();
        let mut ip = window_im.as_ptr();
        if chunks == 16 {
            for _ in 0..8 {
                for q in 0..bin_quads {
                    let off = q * 4;
                    let vt0 = vld1q_f32(tp.add(off));
                    p_re0[q] = vfmaq_f32(p_re0[q], vt0, vld1q_f32(rp.add(off)));
                    p_im0[q] = vfmaq_f32(p_im0[q], vt0, vld1q_f32(ip.add(off)));
                }
                let tp1 = tp.add(BINS);
                let rp1 = rp.add(BINS);
                let ip1 = ip.add(BINS);
                for q in 0..bin_quads {
                    let off = q * 4;
                    let vt1 = vld1q_f32(tp1.add(off));
                    p_re1[q] = vfmaq_f32(p_re1[q], vt1, vld1q_f32(rp1.add(off)));
                    p_im1[q] = vfmaq_f32(p_im1[q], vt1, vld1q_f32(ip1.add(off)));
                }
                tp = tp.add(2 * BINS);
                rp = rp.add(2 * BINS);
                ip = ip.add(2 * BINS);
            }
        } else {
            let pairs = chunks / 2;
            for _ in 0..pairs {
                for q in 0..bin_quads {
                    let off = q * 4;
                    let vt0 = vld1q_f32(tp.add(off));
                    p_re0[q] = vfmaq_f32(p_re0[q], vt0, vld1q_f32(rp.add(off)));
                    p_im0[q] = vfmaq_f32(p_im0[q], vt0, vld1q_f32(ip.add(off)));
                }
                let tp1 = tp.add(BINS);
                let rp1 = rp.add(BINS);
                let ip1 = ip.add(BINS);
                for q in 0..bin_quads {
                    let off = q * 4;
                    let vt1 = vld1q_f32(tp1.add(off));
                    p_re1[q] = vfmaq_f32(p_re1[q], vt1, vld1q_f32(rp1.add(off)));
                    p_im1[q] = vfmaq_f32(p_im1[q], vt1, vld1q_f32(ip1.add(off)));
                }
                tp = tp.add(2 * BINS);
                rp = rp.add(2 * BINS);
                ip = ip.add(2 * BINS);
            }
            if chunks & 1 != 0 {
                for q in 0..bin_quads {
                    let off = q * 4;
                    let vt = vld1q_f32(tp.add(off));
                    p_re0[q] = vfmaq_f32(p_re0[q], vt, vld1q_f32(rp.add(off)));
                    p_im0[q] = vfmaq_f32(p_im0[q], vt, vld1q_f32(ip.add(off)));
                }
            }
        }
        let mut sr0 = [vdupq_n_f32(0.0); 3];
        let mut si0 = [vdupq_n_f32(0.0); 3];
        let mut sr1 = [vdupq_n_f32(0.0); 3];
        let mut si1 = [vdupq_n_f32(0.0); 3];
        let mut tre = table.re.as_ptr();
        let mut tim = table.im.as_ptr();
        for g in 0..bin_quads {
            let vr = vaddq_f32(p_re0[g], p_re1[g]);
            let vi = vaddq_f32(p_im0[g], p_im1[g]);
            let tre1 = tre.add(PADDED);
            let tim1 = tim.add(PADDED);
            let tre2 = tre.add(2 * PADDED);
            let tim2 = tim.add(2 * PADDED);
            let tre3 = tre.add(3 * PADDED);
            let tim3 = tim.add(3 * PADDED);
            for q in 0..out_quads {
                let off = q * 4;
                let c0 = vld1q_f32(tre.add(off));
                let d0 = vld1q_f32(tim.add(off));
                sr0[q] = vfmsq_laneq_f32::<0>(vfmaq_laneq_f32::<0>(sr0[q], c0, vr), d0, vi);
                si0[q] = vfmaq_laneq_f32::<0>(vfmaq_laneq_f32::<0>(si0[q], d0, vr), c0, vi);

                let c1 = vld1q_f32(tre1.add(off));
                let d1 = vld1q_f32(tim1.add(off));
                sr1[q] = vfmsq_laneq_f32::<1>(vfmaq_laneq_f32::<1>(sr1[q], c1, vr), d1, vi);
                si1[q] = vfmaq_laneq_f32::<1>(vfmaq_laneq_f32::<1>(si1[q], d1, vr), c1, vi);

                let c2 = vld1q_f32(tre2.add(off));
                let d2 = vld1q_f32(tim2.add(off));
                sr0[q] = vfmsq_laneq_f32::<2>(vfmaq_laneq_f32::<2>(sr0[q], c2, vr), d2, vi);
                si0[q] = vfmaq_laneq_f32::<2>(vfmaq_laneq_f32::<2>(si0[q], d2, vr), c2, vi);

                let c3 = vld1q_f32(tre3.add(off));
                let d3 = vld1q_f32(tim3.add(off));
                sr1[q] = vfmsq_laneq_f32::<3>(vfmaq_laneq_f32::<3>(sr1[q], c3, vr), d3, vi);
                si1[q] = vfmaq_laneq_f32::<3>(vfmaq_laneq_f32::<3>(si1[q], d3, vr), c3, vi);
            }
            tre = tre.add(4 * PADDED);
            tim = tim.add(4 * PADDED);
        }
        let dst_re = sums_re.as_mut_ptr();
        let dst_im = sums_im.as_mut_ptr();
        for q in 0..out_quads {
            vst1q_f32(dst_re.add(q * 4), vaddq_f32(sr0[q], sr1[q]));
            vst1q_f32(dst_im.add(q * 4), vaddq_f32(si0[q], si1[q]));
        }
    }
}

/// [`rotate_fixed`] for any bin and lane count.
pub(super) fn rotate(partial: &Planes, table: &Planes, padded: usize, sums: &mut Planes) {
    sums.re.fill(0.0);
    sums.im.fill(0.0);
    for (((&a, &b), c), d) in partial
        .re
        .iter()
        .zip(&partial.im)
        .zip(table.re.chunks_exact(padded))
        .zip(table.im.chunks_exact(padded))
    {
        for (((sum_re, sum_im), &c), &d) in sums.re.iter_mut().zip(sums.im.iter_mut()).zip(c).zip(d)
        {
            *sum_re = madd(-b, d, madd(a, c, *sum_re));
            *sum_im = madd(b, c, madd(a, d, *sum_im));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{super::planes::twiddle_table, *};

    fn ramp(len: usize, step: usize, modulus: usize) -> Vec<f32> {
        (0..len)
            .map(|k| ((k * step) % modulus) as f32 / modulus as f32 - 0.5)
            .collect()
    }

    fn assert_planes_close(a: &Planes, b: &Planes, tolerance: f32) {
        for (a, b) in a.re.iter().chain(&a.im).zip(b.re.iter().chain(&b.im)) {
            assert!((a - b).abs() < tolerance, "{a} vs {b}");
        }
    }

    #[test]
    fn the_fixed_and_general_filters_agree() {
        let (taps, re, im) = (ramp(192, 37, 101), ramp(192, 13, 29), ramp(192, 7, 31));
        let mut fixed = Planes::zeroed(12);
        let mut general = Planes::zeroed(12);
        fir_fixed::<12>(&taps, &re, &im, &mut fixed);
        fir_any(12, &taps, &re, &im, &mut general);
        assert_planes_close(&fixed, &general, 1e-5);
    }

    #[test]
    fn the_fixed_and_general_rotations_agree() {
        let partial = Planes {
            re: (0..12).map(|k| k as f32 * 0.1 - 0.5).collect(),
            im: (0..12).map(|k| 0.3 - k as f32 * 0.05).collect(),
        };
        let table = twiddle_table(12, &[-5, -2, 0, 1, 3, 4, 5, -1, -3, 2]).swap_remove(7);
        let mut fixed = Planes::zeroed(12);
        let mut general = Planes::zeroed(12);
        rotate_fixed::<12, 12>(&partial, &table, &mut fixed);
        rotate(&partial, &table, 12, &mut general);
        assert_planes_close(&fixed, &general, 1e-5);
    }

    #[test]
    fn ten_bins_match_the_general_path() {
        let (taps, re, im) = (ramp(160, 37, 101), ramp(160, 13, 29), ramp(160, 7, 31));
        let mut fixed = Planes::zeroed(10);
        let mut general = Planes::zeroed(10);
        fir_fixed::<10>(&taps, &re, &im, &mut fixed);
        fir_any(10, &taps, &re, &im, &mut general);
        let table = twiddle_table(10, &[-4, -3, -2, -1, 0, 1, 2, 3, 4]).swap_remove(3);
        let mut rotated = Planes::zeroed(12);
        let mut reference = Planes::zeroed(12);
        rotate_fixed::<10, 12>(&fixed, &table, &mut rotated);
        rotate(&general, &table, 12, &mut reference);
        assert_planes_close(&rotated, &reference, 1e-4);
    }
}
