const LOWEST_DB: f32 = -256.0;
const CELLS_PER_DB: f32 = 32.0;
const CELLS: usize = 512 * CELLS_PER_DB as usize;
/// The most bins a window may hold, as a cell counts them in a byte.
pub(super) const WIDEST: usize = u8::MAX as usize;
/// The cell of a bin that holds no level.
const NO_CELL: u16 = u16::MAX;

/// The upper median of a window that slides over a spectrum, to half a cell.
///
/// Neighbouring windows share most of their bins, so a histogram that trades only the bins that
/// differ costs a fraction of a fresh selection for each window.
pub(super) struct SlidingMedian {
    /// How many bins of the window fall in each cell.
    counts: Vec<u8>,
    cells: Vec<u16>,
    low: usize,
    high: usize,
    held: usize,
    middle: usize,
    below: usize,
}

impl SlidingMedian {
    pub(super) fn new() -> Self {
        Self {
            counts: vec![0; CELLS],
            cells: Vec::new(),
            low: 0,
            high: 0,
            held: 0,
            middle: 0,
            below: 0,
        }
    }

    pub(super) fn load(&mut self, db: &[f32]) {
        self.move_to(self.high, self.high);
        self.cells.clear();
        self.cells.extend(db.iter().map(|&level| cell_of(level)));
        (self.low, self.high) = (0, 0);
    }

    /// Moves the window to `low..high`, neither edge before where it was, and reads its median.
    pub(super) fn slide_to(&mut self, low: usize, high: usize) -> Option<f32> {
        debug_assert!(high - low <= WIDEST);
        self.move_to(low, high);
        (self.held > 0).then(|| {
            self.settle();
            (self.middle as f32 + 0.5) / CELLS_PER_DB + LOWEST_DB
        })
    }

    fn move_to(&mut self, low: usize, high: usize) {
        for &cell in &self.cells[self.low..low] {
            if cell != NO_CELL {
                let cell = usize::from(cell);
                self.counts[cell] -= 1;
                self.held -= 1;
                self.below -= usize::from(cell < self.middle);
            }
        }
        for &cell in &self.cells[self.high..high] {
            if cell != NO_CELL {
                let cell = usize::from(cell);
                self.counts[cell] += 1;
                self.held += 1;
                self.below += usize::from(cell < self.middle);
            }
        }
        (self.low, self.high) = (low, high);
    }

    fn settle(&mut self) {
        let rank = self.held / 2;
        while self.below > rank {
            self.middle -= 1;
            self.below -= usize::from(self.counts[self.middle]);
        }
        loop {
            let reached = self.below + usize::from(self.counts[self.middle]);
            if reached > rank {
                return;
            }
            self.below = reached;
            self.middle += 1;
        }
    }
}

#[inline(always)]
fn cell_of(level_db: f32) -> u16 {
    let cell = ((level_db - LOWEST_DB) * CELLS_PER_DB).clamp(0.0, (CELLS - 1) as f32);
    if level_db.is_finite() {
        cell as i32 as u16
    } else {
        NO_CELL
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::{rng::Rng, stats::median};

    const HALF_CELL_DB: f32 = 0.5 / CELLS_PER_DB + 1e-4;

    #[test]
    fn it_reads_the_median_of_every_window_it_slides_over() {
        let mut rng = Rng::mixed(0x51DE);
        let mut sliding = SlidingMedian::new();
        for _ in 0..3 {
            let db: Vec<f32> = (0..700)
                .map(|bin| match bin {
                    200..320 => f32::NEG_INFINITY,
                    400..500 => -20.0 + rng.open_unit(),
                    bin if bin % 17 == 0 => f32::NAN,
                    _ => -90.0 + 20.0 * rng.open_unit(),
                })
                .collect();
            sliding.load(&db);
            for start in (0..db.len()).step_by(5) {
                let end = (start + 97).min(db.len());
                let mut window: Vec<f32> = db[start..end]
                    .iter()
                    .copied()
                    .filter(|level| level.is_finite())
                    .collect();
                match (sliding.slide_to(start, end), median(&mut window)) {
                    (Some(got), Some(want)) => {
                        assert!((got - want).abs() <= HALF_CELL_DB, "{got} vs {want}");
                    }
                    (got, want) => assert_eq!(got, want),
                }
            }
        }
    }

    #[test]
    fn levels_past_the_histogram_count_at_its_ends() {
        let mut sliding = SlidingMedian::new();
        sliding.load(&[-1e9, 1e9, 1e9]);
        assert!(sliding.slide_to(0, 1).unwrap() < LOWEST_DB + 1.0);
        assert!(sliding.slide_to(0, 3).unwrap() > 255.0);
    }
}
