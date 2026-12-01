use super::MAX_SNAPSHOTS;
use crate::radar::cfar::Hit;

/// A cluster while it grows: its peak, power-weighted centroid sums and strongest cells.
///
/// Rows are counted on from the seed across the Doppler wrap, so a patch that straddles it
/// keeps one centroid and one span.
#[derive(Clone, Copy, Debug)]
pub(super) struct Growth {
    pub(super) peak: Hit,
    peak_row: i64,
    weight: f64,
    row_sum: f64,
    gate_sum: f64,
    pub(super) cells: u32,
    min_row: i64,
    max_row: i64,
    pub(super) strongest: [(f32, u32, u32); MAX_SNAPSHOTS],
    pub(super) held: usize,
}

impl Growth {
    pub(super) fn new(seed: Hit) -> Self {
        let row = i64::from(seed.row);
        Self {
            peak: seed,
            peak_row: row,
            weight: 0.0,
            row_sum: 0.0,
            gate_sum: 0.0,
            cells: 0,
            min_row: row,
            max_row: row,
            strongest: [(0.0, 0, 0); MAX_SNAPSHOTS],
            held: 0,
        }
    }

    /// Adds `hit`, whose row counted on from the seed is `row`.
    pub(super) fn absorb(&mut self, hit: Hit, row: i64) {
        if hit.power > self.peak.power {
            self.peak = hit;
            self.peak_row = row;
        }
        let weight = f64::from(hit.power.max(0.0));
        self.weight += weight;
        self.row_sum += weight * row as f64;
        self.gate_sum += weight * f64::from(hit.gate);
        self.cells += 1;
        self.min_row = self.min_row.min(row);
        self.max_row = self.max_row.max(row);
        let entry = (hit.power, hit.row, hit.gate);
        if self.held < MAX_SNAPSHOTS {
            self.strongest[self.held] = entry;
            self.held += 1;
        } else if let Some(weakest) = self.strongest.iter_mut().min_by(|a, b| a.0.total_cmp(&b.0))
            && weakest.0 < hit.power
        {
            *weakest = entry;
        }
    }

    pub(super) fn rows_spanned(&self) -> u32 {
        (self.max_row - self.min_row + 1) as u32
    }

    /// The centroid, its row counted from where the peak's own row is.
    pub(super) fn centroid(&self) -> (f32, f32) {
        if self.weight > 0.0 {
            let shift = (i64::from(self.peak.row) - self.peak_row) as f64;
            (
                (self.row_sum / self.weight + shift) as f32,
                (self.gate_sum / self.weight) as f32,
            )
        } else {
            (self.peak.row as f32, self.peak.gate as f32)
        }
    }
}
