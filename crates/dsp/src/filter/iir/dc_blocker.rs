use super::{STRIDE, flush_denormal};

#[derive(Clone, Debug, Default)]
pub struct DcBlocker {
    x1: f32,
    y1: f32,
}

impl DcBlocker {
    const POLE: f32 = 0.995;
    const POWERS: [f32; STRIDE + 1] = [
        1.0,
        Self::POLE,
        Self::POLE * Self::POLE,
        Self::POLE * Self::POLE * Self::POLE,
        Self::POLE * Self::POLE * Self::POLE * Self::POLE,
    ];

    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn process(&mut self, samples: &mut [f32]) {
        if !(self.x1.is_finite() && self.y1.is_finite()) {
            self.x1 = 0.0;
            self.y1 = 0.0;
        }
        #[cfg(target_arch = "aarch64")]
        let rest = self.process_neon(samples);
        #[cfg(not(target_arch = "aarch64"))]
        let rest = samples;
        let (strides, tail) = rest.as_chunks_mut::<STRIDE>();
        for stride in strides {
            self.stride(stride);
        }
        for s in tail {
            let y = *s - self.x1 + Self::POLE * self.y1;
            self.x1 = *s;
            self.y1 = y;
            *s = y;
        }
        self.y1 = flush_denormal(self.y1);
    }

    #[cfg(target_arch = "aarch64")]
    fn process_neon<'a>(&mut self, samples: &'a mut [f32]) -> &'a mut [f32] {
        use std::arch::aarch64::{
            vdupq_n_f32, vextq_f32, vfmaq_laneq_f32, vfmaq_n_f32, vgetq_lane_f32, vld1q_f32,
            vst1q_f32, vsubq_f32,
        };
        const A1: f32 = DcBlocker::POLE;
        const A2: f32 = A1 * A1;
        const A3: f32 = A2 * A1;
        const A4: f32 = A2 * A2;
        const A5: f32 = A4 * A1;
        const A6: f32 = A4 * A2;
        const A7: f32 = A4 * A3;
        const A8: f32 = A4 * A4;
        const A9: f32 = A8 * A1;
        const A10: f32 = A8 * A2;
        const A11: f32 = A8 * A3;
        const A12: f32 = A8 * A4;
        const A13: f32 = A12 * A1;
        const A14: f32 = A12 * A2;
        const A15: f32 = A12 * A3;
        const A16: f32 = A8 * A8;
        const W0: [f32; 4] = [A1, A2, A3, A4];
        const W4: [f32; 4] = [A5, A6, A7, A8];
        const W8: [f32; 4] = [A9, A10, A11, A12];
        const W12: [f32; 4] = [A13, A14, A15, A16];

        let (blocks, rest) = samples.as_chunks_mut::<16>();
        if blocks.is_empty() {
            return rest;
        }
        unsafe {
            let zero = vdupq_n_f32(0.0);
            let w0 = vld1q_f32(W0.as_ptr());
            let w4 = vld1q_f32(W4.as_ptr());
            let w8 = vld1q_f32(W8.as_ptr());
            let w12 = vld1q_f32(W12.as_ptr());
            let mut x_prev = vdupq_n_f32(self.x1);
            let mut y_prev = self.y1;
            for block in blocks {
                let p = block.as_mut_ptr();
                let x0 = vld1q_f32(p);
                let x1 = vld1q_f32(p.add(4));
                let x2 = vld1q_f32(p.add(8));
                let x3 = vld1q_f32(p.add(12));

                let d0 = vsubq_f32(x0, vextq_f32::<3>(x_prev, x0));
                let d1 = vsubq_f32(x1, vextq_f32::<3>(x0, x1));
                let d2 = vsubq_f32(x2, vextq_f32::<3>(x1, x2));
                let d3 = vsubq_f32(x3, vextq_f32::<3>(x2, x3));
                x_prev = x3;

                let t0 = vfmaq_n_f32(d0, vextq_f32::<3>(zero, d0), A1);
                let t1 = vfmaq_n_f32(d1, vextq_f32::<3>(zero, d1), A1);
                let t2 = vfmaq_n_f32(d2, vextq_f32::<3>(zero, d2), A1);
                let t3 = vfmaq_n_f32(d3, vextq_f32::<3>(zero, d3), A1);

                let p0 = vfmaq_n_f32(t0, vextq_f32::<2>(zero, t0), A2);
                let mut p1 = vfmaq_n_f32(t1, vextq_f32::<2>(zero, t1), A2);
                let mut p2 = vfmaq_n_f32(t2, vextq_f32::<2>(zero, t2), A2);
                let mut p3 = vfmaq_n_f32(t3, vextq_f32::<2>(zero, t3), A2);

                p1 = vfmaq_laneq_f32::<3>(p1, w0, p0);
                p3 = vfmaq_laneq_f32::<3>(p3, w0, p2);
                p2 = vfmaq_laneq_f32::<3>(p2, w0, p1);
                p3 = vfmaq_laneq_f32::<3>(p3, w4, p1);

                let y_cur = y_prev;
                y_prev = y_cur.mul_add(A16, vgetq_lane_f32::<3>(p3));

                vst1q_f32(p, vfmaq_n_f32(p0, w0, y_cur));
                vst1q_f32(p.add(4), vfmaq_n_f32(p1, w4, y_cur));
                vst1q_f32(p.add(8), vfmaq_n_f32(p2, w8, y_cur));
                vst1q_f32(p.add(12), vfmaq_n_f32(p3, w12, y_cur));
            }
            self.x1 = vgetq_lane_f32::<3>(x_prev);
            self.y1 = y_prev;
        }
        rest
    }

    fn stride(&mut self, stride: &mut [f32; STRIDE]) {
        let [x0, x1, x2, x3] = *stride;
        let [_, a1, a2, a3, a4] = Self::POWERS;
        let [d0, d1, d2, d3] = [x0 - self.x1, x1 - x0, x2 - x1, x3 - x2];
        let y = self.y1;
        let y0 = d0 + a1 * y;
        let y1 = d1 + a1 * d0 + a2 * y;
        let y2 = d2 + a1 * d1 + a2 * d0 + a3 * y;
        let y3 = d3 + a1 * d2 + a2 * d1 + a3 * d0 + a4 * y;
        *stride = [y0, y1, y2, y3];
        self.x1 = x3;
        self.y1 = y3;
    }
}

#[cfg(test)]
mod tests {
    use std::f32::consts::FRAC_1_SQRT_2;

    use super::*;
    use crate::testutil::real_tone;
    use crate::testutil::rms_r;

    #[test]
    fn strided_real_dc_blocking_matches_the_recursion_for_any_split() {
        let input: Vec<f32> = (0..1_003)
            .map(|n| ((n * 7919) % 4096) as f32 / 2048.0 - 0.7)
            .collect();
        let mut x1 = 0.0f64;
        let mut y1 = 0.0f64;
        let reference: Vec<f64> = input
            .iter()
            .map(|&x| {
                let y = f64::from(x) - x1 + f64::from(DcBlocker::POLE) * y1;
                x1 = f64::from(x);
                y1 = y;
                y
            })
            .collect();
        for split in [1, 3, 4, 5, 64, 1_003] {
            let mut blocker = DcBlocker::new();
            let mut output = input.clone();
            for chunk in output.chunks_mut(split) {
                blocker.process(chunk);
            }
            for (n, (&got, &want)) in output.iter().zip(&reference).enumerate() {
                assert!(
                    (f64::from(got) - want).abs() < 1e-4,
                    "split {split}, sample {n}: {got} vs {want}"
                );
            }
        }
    }

    #[test]
    fn dc_blocker_recovers_after_non_finite_sample() {
        let mut blocker = DcBlocker::new();
        let mut poisoned = vec![0.5f32; 480];
        poisoned[7] = f32::INFINITY;
        blocker.process(&mut poisoned);

        let mut tone = real_tone(1_000.0 / 48_000.0, 48_000);
        blocker.process(&mut tone);
        assert!(tone.iter().all(|v| v.is_finite()), "state still poisoned");
        let gain = rms_r(&tone[4_800..]) / FRAC_1_SQRT_2;
        assert!((0.891..1.122).contains(&gain), "post-recovery gain {gain}");
    }

    #[test]
    fn silence_settles_the_state_at_exactly_zero() {
        let mut blocker = DcBlocker::new();
        blocker.process(&mut [1.0; 480]);
        blocker.process(&mut vec![0.0; 48_000]);
        assert_eq!((blocker.x1, blocker.y1), (0.0, 0.0));
    }

    #[test]
    fn dc_blocker_kills_dc_and_passes_1_khz() {
        let mut blocker = DcBlocker::new();
        let mut dc = vec![1.0f32; 48_000];
        blocker.process(&mut dc);
        let tail = dc[dc.len() - 1].abs();
        assert!(tail < 0.01, "dc residue {tail}");

        let mut blocker = DcBlocker::new();
        let mut tone = real_tone(1_000.0 / 48_000.0, 48_000);
        blocker.process(&mut tone);
        let gain = rms_r(&tone[4_800..]) / FRAC_1_SQRT_2;
        assert!((0.891..1.122).contains(&gain), "1 kHz gain {gain}");
    }
}
