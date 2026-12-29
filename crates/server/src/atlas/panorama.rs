use sdrmm_wire::{AtlasPanorama, BandSweep, MAX_BAND_BINS, MAX_PANORAMA_POINTS, PanoramaQuery};

/// The most bins a panorama holds: a few bands side by side, never the whole dial at once.
const MAX_BINS: usize = 4 * MAX_BAND_BINS as usize;
const DEFAULT_POINTS: u32 = 1_024;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Cell {
    latest: f32,
    hold: f32,
    looks: u32,
    busy: u32,
    /// The round that wrote `latest`, zero before the first.
    round: u64,
    busy_round: u64,
}

/// The power of every bin an atlas was shown: the newest round, the peak of all rounds and how
/// often the bin stood over the noise. Bins sit on the grid the sweeps come on.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Panorama {
    step_hz: f64,
    first: i64,
    cells: Vec<Cell>,
    over: bool,
}

impl Panorama {
    /// Whether a sweep reached past what one panorama holds and was left out.
    pub(super) const fn over(&self) -> bool {
        self.over
    }

    /// The band it covers so far.
    pub(super) fn extent(&self) -> Option<(f64, f64)> {
        (!self.cells.is_empty()).then(|| {
            (
                self.first as f64 * self.step_hz,
                (self.first + self.cells.len() as i64) as f64 * self.step_hz,
            )
        })
    }

    /// Takes one stretch of round `round`, counted from one. A stretch on another grid starts
    /// the panorama again, since its bins no longer line up.
    pub(super) fn fold(&mut self, sweep: &BandSweep, round: u64) {
        let step_hz = sweep.step_hz;
        if !step_hz.is_finite()
            || step_hz <= 0.0
            || !sweep.first_hz.is_finite()
            || sweep.db.is_empty()
        {
            return;
        }
        if !self.cells.is_empty() && (self.step_hz - step_hz).abs() > step_hz * 1e-9 {
            *self = Self::default();
        }
        self.step_hz = step_hz;
        let from = (sweep.first_hz / step_hz).round() as i64;
        if !self.reach(from, sweep.db.len()) {
            self.over = true;
            return;
        }
        let at = usize::try_from(from - self.first).unwrap_or(0);
        for (cell, &db) in self.cells[at..].iter_mut().zip(&sweep.db) {
            if !db.is_finite() {
                continue;
            }
            if cell.round == round {
                cell.latest = cell.latest.max(db);
            } else {
                cell.latest = db;
                cell.looks += 1;
                cell.round = round;
            }
            cell.hold = if cell.looks == 1 && cell.round == round && cell.hold == 0.0 {
                db
            } else {
                cell.hold.max(db)
            };
            if sweep.busy(db) && cell.busy_round != round {
                cell.busy += 1;
                cell.busy_round = round;
            }
        }
    }

    /// Grows to hold `bins` bins from `from`. False when that is more than it may hold.
    fn reach(&mut self, from: i64, bins: usize) -> bool {
        if self.cells.is_empty() {
            if bins > MAX_BINS {
                return false;
            }
            self.first = from;
            self.cells.resize(bins, Cell::default());
            return true;
        }
        let past = (self.first + self.cells.len() as i64).max(from + bins as i64);
        let first = self.first.min(from);
        let Ok(total) = usize::try_from(past - first) else {
            return false;
        };
        if total > MAX_BINS {
            return false;
        }
        let before = usize::try_from(self.first - first).unwrap_or(0);
        if before > 0 {
            self.cells
                .splice(0..0, std::iter::repeat_n(Cell::default(), before));
            self.first = first;
        }
        self.cells.resize(total, Cell::default());
        true
    }

    /// What it holds of the stretch asked for, reduced to at most the bins asked for. Each
    /// reduced bin shows the peak and the busiest of the bins it stands for.
    pub(super) fn view(&self, query: PanoramaQuery) -> AtlasPanorama {
        let Some((low, high)) = self.extent() else {
            return AtlasPanorama::default();
        };
        let start = query
            .start_hz
            .filter(|hz| hz.is_finite())
            .map_or(low, |hz| hz.max(low));
        let stop = query
            .stop_hz
            .filter(|hz| hz.is_finite())
            .map_or(high, |hz| hz.min(high));
        if start >= stop {
            return AtlasPanorama {
                first_hz: start,
                step_hz: self.step_hz,
                ..AtlasPanorama::default()
            };
        }
        let points = query
            .points
            .unwrap_or(DEFAULT_POINTS)
            .clamp(1, MAX_PANORAMA_POINTS) as usize;
        let from = usize::try_from((start / self.step_hz).floor() as i64 - self.first).unwrap_or(0);
        let to = usize::try_from((stop / self.step_hz).ceil() as i64 - self.first)
            .unwrap_or(0)
            .clamp(from, self.cells.len());
        let each = (to - from).div_ceil(points).max(1);
        let mut view = AtlasPanorama {
            first_hz: (self.first + from as i64) as f64 * self.step_hz,
            step_hz: self.step_hz * each as f64,
            ..AtlasPanorama::default()
        };
        for cells in self.cells[from..to].chunks(each) {
            let looked = || cells.iter().filter(|cell| cell.looks > 0);
            view.latest
                .push(looked().map(|cell| cell.latest).reduce(f32::max));
            view.hold
                .push(looked().map(|cell| cell.hold).reduce(f32::max));
            view.occupancy.push(
                looked()
                    .map(|cell| cell.busy as f32 / cell.looks as f32)
                    .reduce(f32::max),
            );
        }
        view
    }
}
