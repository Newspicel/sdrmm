use super::Cfar;
use super::detector::{Hit, count_gt, is_hit, order_statistic, os_probe};
use crate::radar::strongest::Strongest;
use crate::radar::threshold::{CfarStatistic, os_order};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Span {
    start: usize,
    len: usize,
}

impl Span {
    const fn end(self) -> usize {
        self.start + self.len
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Window {
    left: Span,
    right: Span,
    edge: bool,
}

impl Cfar {
    pub(super) fn detect_range_row(
        &mut self,
        line: &[f32],
        row: usize,
        out: &mut Vec<Hit>,
        keep: &mut Strongest,
    ) {
        match self.spec.stat {
            CfarStatistic::Ca => self.detect_range_ca(line, row, out, keep),
            CfarStatistic::Go => self.detect_range_go(line, row, out, keep),
            CfarStatistic::Os { rank } => self.detect_range_os(line, row, rank, out, keep),
        }
    }

    fn detect_range_ca(&self, line: &[f32], row: usize, out: &mut Vec<Hit>, keep: &mut Strongest) {
        let spec = self.spec;
        let gates = self.gates;
        let reach = spec.guard_range + spec.train_range;
        let interior_start = spec.min_gate.max(reach).min(gates);
        let interior_end = gates.saturating_sub(reach).max(interior_start);
        let prefix = &self.prefix;
        let inv_full = 1.0 / (2 * spec.train_range) as f64;
        let factor = spec.alpha.max(spec.min_snr);
        for (gate, &cell) in line
            .iter()
            .enumerate()
            .skip(spec.min_gate)
            .take(interior_start.saturating_sub(spec.min_gate))
        {
            self.detect_range_ca_edge(gate, cell, row, out, keep);
        }
        if interior_start < interior_end {
            let count = interior_end - interior_start;
            let cells = &line[interior_start..interior_end];
            let l_hi = &prefix[interior_start - spec.guard_range..interior_end - spec.guard_range];
            let l_lo = &prefix[interior_start - reach..interior_end - reach];
            let r_hi = &prefix[interior_start + reach + 1..=interior_end + reach];
            let r_lo =
                &prefix[interior_start + spec.guard_range + 1..=interior_end + spec.guard_range];
            let mut idx = 0;
            #[cfg(target_arch = "aarch64")]
            {
                use std::arch::aarch64::{
                    vaddq_f64, vandq_u32, vcgeq_f32, vcgtq_f32, vcombine_f32, vcvt_f32_f64,
                    vdupq_n_f32, vld1q_f32, vld1q_f64, vmaxvq_u32, vmulq_f32, vmulq_n_f64,
                    vsubq_f64,
                };
                let n = count & !3;
                unsafe {
                    let cp = cells.as_ptr();
                    let lhp = l_hi.as_ptr();
                    let llp = l_lo.as_ptr();
                    let rhp = r_hi.as_ptr();
                    let rlp = r_lo.as_ptr();
                    let vzero = vdupq_n_f32(0.0);
                    let vfactor = vdupq_n_f32(factor);
                    let valpha = vdupq_n_f32(spec.alpha);
                    while idx < n {
                        let s0 = vaddq_f64(
                            vsubq_f64(vld1q_f64(lhp.add(idx)), vld1q_f64(llp.add(idx))),
                            vsubq_f64(vld1q_f64(rhp.add(idx)), vld1q_f64(rlp.add(idx))),
                        );
                        let s1 = vaddq_f64(
                            vsubq_f64(vld1q_f64(lhp.add(idx + 2)), vld1q_f64(llp.add(idx + 2))),
                            vsubq_f64(vld1q_f64(rhp.add(idx + 2)), vld1q_f64(rlp.add(idx + 2))),
                        );
                        let noise = vcombine_f32(
                            vcvt_f32_f64(vmulq_n_f64(s0, inv_full)),
                            vcvt_f32_f64(vmulq_n_f64(s1, inv_full)),
                        );
                        let cell = vld1q_f32(cp.add(idx));
                        let pos = vcgtq_f32(noise, vzero);
                        let above_factor = vcgeq_f32(cell, vmulq_f32(vfactor, noise));
                        let above_alpha = vcgtq_f32(cell, vmulq_f32(valpha, noise));
                        let mask = vandq_u32(pos, vandq_u32(above_factor, above_alpha));
                        if vmaxvq_u32(mask) != 0 {
                            for k in 0..4 {
                                let j = idx + k;
                                let c = cells[j];
                                let n_val =
                                    (((l_hi[j] - l_lo[j]) + (r_hi[j] - r_lo[j])) * inv_full) as f32;
                                if n_val > 0.0 && c >= factor * n_val && c > spec.alpha * n_val {
                                    offer_hit(out, keep, row, interior_start + j, c, n_val);
                                }
                            }
                        }
                        idx += 4;
                    }
                }
            }
            while idx < count {
                let cell = cells[idx];
                let noise = (((l_hi[idx] - l_lo[idx]) + (r_hi[idx] - r_lo[idx])) * inv_full) as f32;
                if noise > 0.0 && cell >= factor * noise && cell > spec.alpha * noise {
                    offer_hit(out, keep, row, interior_start + idx, cell, noise);
                }
                idx += 1;
            }
        }
        for (gate, &cell) in line.iter().enumerate().skip(interior_end) {
            self.detect_range_ca_edge(gate, cell, row, out, keep);
        }
    }

    fn detect_range_ca_edge(
        &self,
        gate: usize,
        cell: f32,
        row: usize,
        out: &mut Vec<Hit>,
        keep: &mut Strongest,
    ) {
        let spec = self.spec;
        let w = range_window(gate, self.gates, spec.guard_range, spec.train_range);
        let count = w.left.len + w.right.len;
        if count == 0 {
            return;
        }
        let prefix = &self.prefix;
        let total = (prefix[w.left.end()] - prefix[w.left.start])
            + (prefix[w.right.end()] - prefix[w.right.start]);
        let noise = total as f32 / count as f32;
        if is_hit(cell, noise, spec.alpha, spec.min_snr) {
            offer_hit(out, keep, row, gate, cell, noise);
        }
    }

    fn detect_range_go(&self, line: &[f32], row: usize, out: &mut Vec<Hit>, keep: &mut Strongest) {
        let spec = self.spec;
        let gates = self.gates;
        let prefix = &self.prefix;
        for (gate, &cell) in line.iter().enumerate().skip(spec.min_gate) {
            let w = range_window(gate, gates, spec.guard_range, spec.train_range);
            let count = w.left.len + w.right.len;
            if count == 0 {
                continue;
            }
            let left_sum = prefix[w.left.end()] - prefix[w.left.start];
            let right_sum = prefix[w.right.end()] - prefix[w.right.start];
            let (noise, factor) = if w.edge {
                (
                    (left_sum + right_sum) as f32 / count as f32,
                    spec.alpha_edge,
                )
            } else {
                let left = left_sum as f32 / w.left.len as f32;
                let right = right_sum as f32 / w.right.len as f32;
                (left.max(right), spec.alpha)
            };
            if is_hit(cell, noise, factor, spec.min_snr) {
                keep.offer(
                    out,
                    Hit {
                        row: row as u32,
                        gate: gate as u32,
                        power: cell,
                        noise,
                    },
                    |hit| hit.power,
                );
            }
        }
    }

    fn detect_range_os(
        &mut self,
        line: &[f32],
        row: usize,
        rank: f32,
        out: &mut Vec<Hit>,
        keep: &mut Strongest,
    ) {
        let spec = self.spec;
        let gates = self.gates;
        for (gate, &cell) in line.iter().enumerate().skip(spec.min_gate) {
            if cell <= 0.0 || cell.is_nan() {
                continue;
            }
            let w = range_window(gate, gates, spec.guard_range, spec.train_range);
            let count = w.left.len + w.right.len;
            if count == 0 {
                continue;
            }
            let (noise, factor) = if w.edge {
                let total = (self.prefix[w.left.end()] - self.prefix[w.left.start])
                    + (self.prefix[w.right.end()] - self.prefix[w.right.start]);
                (total as f32 / count as f32, spec.alpha_edge)
            } else {
                let probe = os_probe(cell, spec.alpha, spec.min_snr);
                let max_gt = count - os_order(rank, count);
                let gt = count_gt(&line[w.left.start..w.left.end()], probe)
                    + count_gt(&line[w.right.start..w.right.end()], probe);
                if gt > max_gt {
                    continue;
                }
                self.scratch.clear();
                self.scratch
                    .extend_from_slice(&line[w.left.start..w.left.end()]);
                self.scratch
                    .extend_from_slice(&line[w.right.start..w.right.end()]);
                (order_statistic(&mut self.scratch, rank), spec.alpha)
            };
            if is_hit(cell, noise, factor, spec.min_snr) {
                keep.offer(
                    out,
                    Hit {
                        row: row as u32,
                        gate: gate as u32,
                        power: cell,
                        noise,
                    },
                    |hit| hit.power,
                );
            }
        }
    }
}

fn range_window(gate: usize, gates: usize, guard: usize, train: usize) -> Window {
    let left_avail = gate.saturating_sub(guard);
    let right_first = gate + guard + 1;
    let right_avail = gates.saturating_sub(right_first);
    let mut left = train.min(left_avail);
    let mut right = train.min(right_avail);
    if left < train {
        right = right_avail.min(2 * train - left);
    }
    if right < train {
        left = left_avail.min(2 * train - right);
    }
    Window {
        left: Span {
            start: left_avail - left,
            len: left,
        },
        right: Span {
            start: right_first.min(gates),
            len: right,
        },
        edge: left < train || right < train,
    }
}

#[cold]
fn offer_hit(
    out: &mut Vec<Hit>,
    keep: &mut Strongest,
    row: usize,
    gate: usize,
    power: f32,
    noise: f32,
) {
    keep.offer(
        out,
        Hit {
            row: row as u32,
            gate: gate as u32,
            power,
            noise,
        },
        |hit| hit.power,
    );
}

pub(super) fn fill_prefix(prefix: &mut [f64], line: &[f32]) {
    prefix[0] = 0.0;
    let dst = &mut prefix[1..];
    let len = dst.len().min(line.len());
    let mut i = 0;
    #[cfg(target_arch = "aarch64")]
    let mut running = {
        use std::arch::aarch64::{
            vaddq_f64, vcvt_f64_f32, vcvt_high_f64_f32, vdupq_laneq_f64, vdupq_n_f64, vextq_f64,
            vget_low_f32, vgetq_lane_f64, vld1q_f32, vst1q_f64,
        };
        let n = len & !3;
        unsafe {
            let zero = vdupq_n_f64(0.0);
            let mut base = zero;
            let sp = line.as_ptr();
            let dp = dst.as_mut_ptr();
            while i < n {
                let v = vld1q_f32(sp.add(i));
                let a = vcvt_f64_f32(vget_low_f32(v));
                let b = vcvt_high_f64_f32(v);
                let p0 = vaddq_f64(a, vextq_f64::<1>(zero, a));
                let p1 = vaddq_f64(b, vextq_f64::<1>(zero, b));
                let p1 = vaddq_f64(p1, vdupq_laneq_f64::<1>(p0));
                let o0 = vaddq_f64(p0, base);
                let o1 = vaddq_f64(p1, base);
                vst1q_f64(dp.add(i), o0);
                vst1q_f64(dp.add(i + 2), o1);
                base = vdupq_laneq_f64::<1>(o1);
                i += 4;
            }
            vgetq_lane_f64::<0>(base)
        }
    };
    #[cfg(not(target_arch = "aarch64"))]
    let mut running = 0.0f64;
    while i < len {
        running += f64::from(line[i]);
        dst[i] = running;
        i += 1;
    }
}
