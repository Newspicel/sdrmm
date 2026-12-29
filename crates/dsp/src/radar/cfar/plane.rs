use std::ops::Range;

#[cfg(not(target_arch = "aarch64"))]
use super::detector::count_gt;
use super::detector::{Hit, is_hit, order_statistic, os_probe};
use super::{CLUTTER_FILL, Cfar, MAX_PAD};
use crate::radar::strongest::Strongest;
use crate::radar::threshold::{CfarStatistic, os_order};

#[derive(Clone, Copy, Default)]
struct PlaneRow {
    base: usize,
    clutter: bool,
    guarded: bool,
}

impl Cfar {
    pub(super) fn build_table(&mut self, power: &[f32]) {
        let (rows, gates) = (self.rows, self.gates);
        let pad = self.spec.pad();
        let stride = gates + 1;
        let padded = rows + 2 * pad;
        self.table[..stride].fill(0.0);
        for padded_row in 0..padded {
            let row = (padded_row as i64 - pad as i64).rem_euclid(rows as i64) as usize;
            let clutter = self.spec.is_clutter(row, rows);
            let line = &power[row * gates..(row + 1) * gates];
            let (above, here) = self.table.split_at_mut((padded_row + 1) * stride);
            let above = &above[padded_row * stride..];
            let here = &mut here[..stride];
            here[0] = 0.0;
            if clutter {
                for gate in 0..gates {
                    here[gate + 1] = above[gate + 1] + (gate + 1) as f64 * f64::from(CLUTTER_FILL);
                }
            } else {
                add_row_prefix(&mut here[1..], &above[1..], line);
            }
        }
    }

    fn rect(&self, rows: Range<usize>, gates: Range<usize>) -> f64 {
        let stride = self.gates + 1;
        let at = |row: usize, gate: usize| self.table[row * stride + gate];
        at(rows.end, gates.end) - at(rows.start, gates.end) - at(rows.end, gates.start)
            + at(rows.start, gates.start)
    }

    pub(super) fn plane_noise(&mut self, power: &[f32], row: usize, gate: usize) -> (f32, f32) {
        let spec = self.spec;
        let pad = spec.pad();
        let outer_rows = row..row + 2 * pad + 1;
        let guard_rows = row + pad - spec.guard_doppler..row + pad + spec.guard_doppler + 1;
        let reach = spec.guard_range + spec.train_range;
        let width = (2 * reach + 1).min(self.gates);
        let start = gate.saturating_sub(reach).min(self.gates - width);
        let outer = start..start + width;
        let guard = gate.saturating_sub(spec.guard_range).max(start)
            ..(gate + spec.guard_range + 1).min(outer.end);
        let count = outer_rows.len() * outer.len() - guard_rows.len() * guard.len();
        if count == 0 {
            return (0.0, spec.alpha);
        }
        let total =
            self.rect(outer_rows.clone(), outer.clone()) - self.rect(guard_rows, guard.clone());
        let mean = (total / count as f64) as f32;
        let left = outer.start..guard.start;
        let right = guard.end..outer.end;
        let edge = left.len() < spec.train_range || right.len() < spec.train_range;
        match spec.stat {
            CfarStatistic::Ca => (mean, spec.alpha),
            _ if edge => (mean, spec.alpha_edge),
            CfarStatistic::Go => {
                let side = |gates: Range<usize>| {
                    (self.rect(outer_rows.clone(), gates.clone())
                        / (outer_rows.len() * gates.len()) as f64) as f32
                };
                (side(left).max(side(right)), spec.alpha)
            }
            CfarStatistic::Os { rank } => {
                self.gather_plane(power, row, &outer, &guard);
                (order_statistic(&mut self.scratch, rank), spec.alpha)
            }
        }
    }

    pub(super) fn detect_plane_os_row(
        &mut self,
        power: &[f32],
        row: usize,
        out: &mut Vec<Hit>,
        keep: &mut Strongest,
    ) {
        let spec = self.spec;
        let CfarStatistic::Os { rank } = spec.stat else {
            return;
        };
        let pad = spec.pad();
        let row_count = 2 * pad + 1;
        let guard_doppler = spec.guard_doppler as i64;
        let mut plane_rows = [PlaneRow::default(); 2 * MAX_PAD + 1];
        for (slot, offset) in plane_rows[..row_count]
            .iter_mut()
            .zip(-(pad as i64)..=pad as i64)
        {
            let source = (row as i64 + offset).rem_euclid(self.rows as i64) as usize;
            *slot = PlaneRow {
                base: source * self.gates,
                clutter: spec.is_clutter(source, self.rows),
                guarded: offset.abs() <= guard_doppler,
            };
        }
        let rows = &plane_rows[..row_count];
        let mut unguarded = [0usize; 2 * MAX_PAD + 1];
        let mut unguarded_len = 0usize;
        let mut guarded = [0usize; 2 * MAX_PAD + 1];
        let mut guarded_len = 0usize;
        let mut clutter_unguarded = 0usize;
        let mut clutter_guarded = 0usize;
        for &r in rows {
            if r.clutter {
                if r.guarded {
                    clutter_guarded += 1;
                } else {
                    clutter_unguarded += 1;
                }
            } else if r.guarded {
                guarded[guarded_len] = r.base;
                guarded_len += 1;
            } else {
                unguarded[unguarded_len] = r.base;
                unguarded_len += 1;
            }
        }
        let outer_rows = row..row + row_count;
        let guard_rows = row + pad - spec.guard_doppler..row + pad + spec.guard_doppler + 1;
        let reach = spec.guard_range + spec.train_range;
        let width = (2 * reach + 1).min(self.gates);
        let guard_row_count = 2 * spec.guard_doppler + 1;
        let line = &power[row * self.gates..(row + 1) * self.gates];
        let interior_start = spec.min_gate.max(reach).min(self.gates);
        let interior_end = self.gates.saturating_sub(reach).max(interior_start);
        for (gate, &cell) in line
            .iter()
            .enumerate()
            .skip(spec.min_gate)
            .take(interior_start.saturating_sub(spec.min_gate))
        {
            self.detect_plane_os_edge_cell(
                &outer_rows,
                &guard_rows,
                row,
                gate,
                cell,
                reach,
                width,
                row_count,
                guard_row_count,
                out,
                keep,
            );
        }
        if interior_start < interior_end {
            let full_guard = 2 * spec.guard_range + 1;
            let count = row_count * width - guard_row_count * full_guard;
            if count > 0 {
                let max_gt = count - os_order(rank, count);
                let clutter_cells =
                    clutter_unguarded * width + clutter_guarded * (2 * spec.train_range);
                let unguarded_bases = &unguarded[..unguarded_len];
                let guarded_bases = &guarded[..guarded_len];
                assert!(
                    unguarded_bases
                        .iter()
                        .chain(guarded_bases)
                        .all(|base| base + self.gates <= power.len())
                );
                let mut gate = interior_start;
                while gate + 8 <= interior_end && width >= 8 {
                    let group = &line[gate..gate + 8];
                    if let Some(max_cell) = finite_max(group) {
                        if max_cell <= 0.0 {
                            gate += 8;
                            continue;
                        }
                        let probe = os_probe(max_cell, spec.alpha, spec.min_snr);
                        let common_t = spec.train_range.saturating_sub(7);
                        let g_bases = if common_t > 0 { guarded_bases } else { &[] };
                        let crowded = unsafe {
                            exceeds_gt_split(
                                power,
                                unguarded_bases,
                                g_bases,
                                clutter_cells,
                                gate - reach + 7,
                                width - 7,
                                gate + spec.guard_range + 8,
                                common_t,
                                probe,
                                max_gt,
                            )
                        };
                        if crowded {
                            gate += 8;
                            continue;
                        }
                    }
                    for half in [gate, gate + 4] {
                        self.detect_plane_os_quad(
                            power,
                            rows,
                            unguarded_bases,
                            guarded_bases,
                            clutter_cells,
                            line,
                            row,
                            half,
                            reach,
                            width,
                            rank,
                            max_gt,
                            out,
                            keep,
                        );
                    }
                    gate += 8;
                }
                while gate + 4 <= interior_end && width >= 4 {
                    self.detect_plane_os_quad(
                        power,
                        rows,
                        unguarded_bases,
                        guarded_bases,
                        clutter_cells,
                        line,
                        row,
                        gate,
                        reach,
                        width,
                        rank,
                        max_gt,
                        out,
                        keep,
                    );
                    gate += 4;
                }
                while gate < interior_end {
                    self.detect_plane_os_cell(
                        power,
                        rows,
                        unguarded_bases,
                        guarded_bases,
                        clutter_cells,
                        row,
                        gate,
                        line[gate],
                        reach,
                        width,
                        rank,
                        max_gt,
                        out,
                        keep,
                    );
                    gate += 1;
                }
            }
        }
        for (gate, &cell) in line.iter().enumerate().skip(interior_end) {
            self.detect_plane_os_edge_cell(
                &outer_rows,
                &guard_rows,
                row,
                gate,
                cell,
                reach,
                width,
                row_count,
                guard_row_count,
                out,
                keep,
            );
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "interior OS-CFAR quad shares row state"
    )]
    fn detect_plane_os_quad(
        &mut self,
        power: &[f32],
        rows: &[PlaneRow],
        unguarded_bases: &[usize],
        guarded_bases: &[usize],
        clutter_cells: usize,
        line: &[f32],
        row: usize,
        gate: usize,
        reach: usize,
        width: usize,
        rank: f32,
        max_gt: usize,
        out: &mut Vec<Hit>,
        keep: &mut Strongest,
    ) {
        let spec = self.spec;
        if let Some(max_cell) = finite_max(&line[gate..gate + 4]) {
            if max_cell <= 0.0 {
                return;
            }
            let probe = os_probe(max_cell, spec.alpha, spec.min_snr);
            let common_t = spec.train_range.saturating_sub(3);
            let g_bases = if common_t > 0 { guarded_bases } else { &[] };
            let crowded = unsafe {
                exceeds_gt_split(
                    power,
                    unguarded_bases,
                    g_bases,
                    clutter_cells,
                    gate - reach + 3,
                    width - 3,
                    gate + spec.guard_range + 4,
                    common_t,
                    probe,
                    max_gt,
                )
            };
            if crowded {
                return;
            }
        }
        for k in 0..4 {
            let g = gate + k;
            self.detect_plane_os_cell(
                power,
                rows,
                unguarded_bases,
                guarded_bases,
                clutter_cells,
                row,
                g,
                line[g],
                reach,
                width,
                rank,
                max_gt,
                out,
                keep,
            );
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "interior OS-CFAR cell shares row state"
    )]
    fn detect_plane_os_cell(
        &mut self,
        power: &[f32],
        rows: &[PlaneRow],
        unguarded_bases: &[usize],
        guarded_bases: &[usize],
        clutter_cells: usize,
        row: usize,
        gate: usize,
        cell: f32,
        reach: usize,
        width: usize,
        rank: f32,
        max_gt: usize,
        out: &mut Vec<Hit>,
        keep: &mut Strongest,
    ) {
        let spec = self.spec;
        if cell <= 0.0 || cell.is_nan() {
            return;
        }
        let probe = os_probe(cell, spec.alpha, spec.min_snr);
        let outer_start = gate - reach;
        let right_start = gate + spec.guard_range + 1;
        let crowded = unsafe {
            exceeds_gt_split(
                power,
                unguarded_bases,
                guarded_bases,
                clutter_cells,
                outer_start,
                width,
                right_start,
                spec.train_range,
                probe,
                max_gt,
            )
        };
        if crowded {
            return;
        }
        let outer = outer_start..outer_start + width;
        let left = outer_start..gate - spec.guard_range;
        let right = right_start..outer_start + width;
        self.gather_plane_rows(power, rows, &outer, &left, &right);
        let noise = order_statistic(&mut self.scratch, rank);
        if is_hit(cell, noise, spec.alpha, spec.min_snr) {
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

    #[expect(clippy::too_many_arguments, reason = "edge cell shares row state")]
    fn detect_plane_os_edge_cell(
        &self,
        outer_rows: &Range<usize>,
        guard_rows: &Range<usize>,
        row: usize,
        gate: usize,
        cell: f32,
        reach: usize,
        width: usize,
        row_count: usize,
        guard_row_count: usize,
        out: &mut Vec<Hit>,
        keep: &mut Strongest,
    ) {
        let spec = self.spec;
        if cell <= 0.0 || cell.is_nan() {
            return;
        }
        let start = gate.saturating_sub(reach).min(self.gates - width);
        let outer = start..start + width;
        let guard = gate.saturating_sub(spec.guard_range).max(start)
            ..(gate + spec.guard_range + 1).min(outer.end);
        let count = row_count * outer.len() - guard_row_count * guard.len();
        if count == 0 {
            return;
        }
        let total = self.rect(outer_rows.clone(), outer) - self.rect(guard_rows.clone(), guard);
        let mean = (total / count as f64) as f32;
        if is_hit(cell, mean, spec.alpha_edge, spec.min_snr) {
            keep.offer(
                out,
                Hit {
                    row: row as u32,
                    gate: gate as u32,
                    power: cell,
                    noise: mean,
                },
                |hit| hit.power,
            );
        }
    }

    fn gather_plane_rows(
        &mut self,
        power: &[f32],
        rows: &[PlaneRow],
        outer: &Range<usize>,
        left: &Range<usize>,
        right: &Range<usize>,
    ) {
        self.scratch.clear();
        for &plane_row in rows {
            if plane_row.clutter {
                let cells = if plane_row.guarded {
                    left.len() + right.len()
                } else {
                    outer.len()
                };
                self.scratch
                    .extend(std::iter::repeat_n(CLUTTER_FILL, cells));
            } else if plane_row.guarded {
                self.scratch.extend_from_slice(
                    &power[plane_row.base + left.start..plane_row.base + left.end],
                );
                self.scratch.extend_from_slice(
                    &power[plane_row.base + right.start..plane_row.base + right.end],
                );
            } else {
                self.scratch.extend_from_slice(
                    &power[plane_row.base + outer.start..plane_row.base + outer.end],
                );
            }
        }
    }

    fn gather_plane(
        &mut self,
        power: &[f32],
        row: usize,
        outer: &Range<usize>,
        guard: &Range<usize>,
    ) {
        let spec = self.spec;
        let pad = spec.pad() as i64;
        let guard_doppler = spec.guard_doppler as i64;
        self.scratch.clear();
        for offset in -pad..=pad {
            let source = (row as i64 + offset).rem_euclid(self.rows as i64) as usize;
            let clutter = spec.is_clutter(source, self.rows);
            let line = &power[source * self.gates..(source + 1) * self.gates];
            for gate in outer.clone() {
                if offset.abs() <= guard_doppler && guard.contains(&gate) {
                    continue;
                }
                self.scratch
                    .push(if clutter { CLUTTER_FILL } else { line[gate] });
            }
        }
    }
}

#[inline]
fn finite_max(values: &[f32]) -> Option<f32> {
    let mut best = 0.0f32;
    for &v in values {
        if v.is_nan() {
            return None;
        }
        if v > best {
            best = v;
        }
    }
    Some(best)
}

fn add_row_prefix(here: &mut [f64], above: &[f64], line: &[f32]) {
    let len = here.len().min(above.len()).min(line.len());
    let mut i = 0;
    #[cfg(target_arch = "aarch64")]
    let mut running = {
        use std::arch::aarch64::{
            vaddq_f64, vcvt_f64_f32, vcvt_high_f64_f32, vdupq_laneq_f64, vdupq_n_f64, vextq_f64,
            vget_low_f32, vgetq_lane_f64, vld1q_f32, vld1q_f64, vst1q_f64,
        };
        let n = len & !3;
        unsafe {
            let zero = vdupq_n_f64(0.0);
            let mut base = zero;
            let sp = line.as_ptr();
            let ap = above.as_ptr();
            let hp = here.as_mut_ptr();
            while i < n {
                let v = vld1q_f32(sp.add(i));
                let a = vcvt_f64_f32(vget_low_f32(v));
                let b = vcvt_high_f64_f32(v);
                let p0 = vaddq_f64(a, vextq_f64::<1>(zero, a));
                let p1 = vaddq_f64(b, vextq_f64::<1>(zero, b));
                let p1 = vaddq_f64(p1, vdupq_laneq_f64::<1>(p0));
                let o0 = vaddq_f64(p0, base);
                let o1 = vaddq_f64(p1, base);
                vst1q_f64(hp.add(i), vaddq_f64(vld1q_f64(ap.add(i)), o0));
                vst1q_f64(hp.add(i + 2), vaddq_f64(vld1q_f64(ap.add(i + 2)), o1));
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
        here[i] = above[i] + running;
        i += 1;
    }
}

/// Whether more than `max_gt` training cells exceed `probe`.
///
/// # Safety
/// Every base must leave `outer_start + width` and `right_start + train_range` cells inside
/// `power`.
#[expect(clippy::too_many_arguments, reason = "hot inner OS-CFAR probe")]
#[inline]
unsafe fn exceeds_gt_split(
    power: &[f32],
    unguarded_bases: &[usize],
    guarded_bases: &[usize],
    clutter_cells: usize,
    outer_start: usize,
    width: usize,
    right_start: usize,
    train_range: usize,
    probe: f32,
    max_gt: usize,
) -> bool {
    let mut gt = if CLUTTER_FILL > probe {
        clutter_cells
    } else {
        0
    };
    if gt > max_gt {
        return true;
    }
    #[cfg(target_arch = "aarch64")]
    {
        use std::arch::aarch64::{
            vaddq_u32, vaddvq_u32, vandq_u32, vcgtq_f32, vdupq_n_f32, vdupq_n_u32, vld1q_f32,
            vld1q_u32, vsubq_u32,
        };
        const TAIL_MASKS: [[u32; 4]; 4] = [
            [0, 0, 0, 0],
            [0, 0, 0, u32::MAX],
            [0, 0, u32::MAX, u32::MAX],
            [0, u32::MAX, u32::MAX, u32::MAX],
        ];
        let (quads_w, tail_w) = (width / 4, width & 3);
        let (quads_t, tail_t) = (train_range / 4, train_range & 3);
        let cells = power.as_ptr();
        unsafe {
            let limit = vdupq_n_f32(probe);
            let mask_w = vld1q_u32(TAIL_MASKS[tail_w].as_ptr());
            let mask_t = vld1q_u32(TAIL_MASKS[tail_t].as_ptr());
            let mut above0 = vdupq_n_u32(0);
            let mut above1 = vdupq_n_u32(0);
            let mut seen = gt;
            for &base in unguarded_bases {
                let row = cells.add(base + outer_start);
                if width >= 4 {
                    let mut quad = 0;
                    while quad + 1 < quads_w {
                        above0 = vsubq_u32(above0, vcgtq_f32(vld1q_f32(row.add(4 * quad)), limit));
                        above1 =
                            vsubq_u32(above1, vcgtq_f32(vld1q_f32(row.add(4 * quad + 4)), limit));
                        quad += 2;
                    }
                    if quad < quads_w {
                        above0 = vsubq_u32(above0, vcgtq_f32(vld1q_f32(row.add(4 * quad)), limit));
                    }
                    if tail_w != 0 {
                        let tail_cmp =
                            vandq_u32(vcgtq_f32(vld1q_f32(row.add(width - 4)), limit), mask_w);
                        above1 = vsubq_u32(above1, tail_cmp);
                    }
                } else {
                    for cell in 0..width {
                        gt += usize::from(*row.add(cell) > probe);
                    }
                }
                seen += width;
                if seen > max_gt {
                    gt += vaddvq_u32(vaddq_u32(above0, above1)) as usize;
                    if gt > max_gt {
                        return true;
                    }
                    above0 = vdupq_n_u32(0);
                    above1 = vdupq_n_u32(0);
                    seen = gt;
                }
            }
            for &base in guarded_bases {
                let left = cells.add(base + outer_start);
                let right = cells.add(base + right_start);
                if train_range >= 4 {
                    for quad in 0..quads_t {
                        above0 = vsubq_u32(above0, vcgtq_f32(vld1q_f32(left.add(4 * quad)), limit));
                        above1 =
                            vsubq_u32(above1, vcgtq_f32(vld1q_f32(right.add(4 * quad)), limit));
                    }
                    if tail_t != 0 {
                        above0 = vsubq_u32(
                            above0,
                            vandq_u32(
                                vcgtq_f32(vld1q_f32(left.add(train_range - 4)), limit),
                                mask_t,
                            ),
                        );
                        above1 = vsubq_u32(
                            above1,
                            vandq_u32(
                                vcgtq_f32(vld1q_f32(right.add(train_range - 4)), limit),
                                mask_t,
                            ),
                        );
                    }
                } else {
                    for cell in 0..train_range {
                        gt += usize::from(*left.add(cell) > probe);
                        gt += usize::from(*right.add(cell) > probe);
                    }
                }
                seen += 2 * train_range;
                if seen > max_gt {
                    gt += vaddvq_u32(vaddq_u32(above0, above1)) as usize;
                    if gt > max_gt {
                        return true;
                    }
                    above0 = vdupq_n_u32(0);
                    above1 = vdupq_n_u32(0);
                    seen = gt;
                }
            }
            gt += vaddvq_u32(vaddq_u32(above0, above1)) as usize;
        }
        gt > max_gt
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        for &base in unguarded_bases {
            gt += count_gt(
                &power[base + outer_start..base + outer_start + width],
                probe,
            );
            if gt > max_gt {
                return true;
            }
        }
        for &base in guarded_bases {
            gt += count_gt(
                &power[base + outer_start..base + outer_start + train_range],
                probe,
            );
            gt += count_gt(
                &power[base + right_start..base + right_start + train_range],
                probe,
            );
            if gt > max_gt {
                return true;
            }
        }
        false
    }
}
