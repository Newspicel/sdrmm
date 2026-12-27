/// The peak of the bins each output column covers, so a narrow carrier never falls between
/// columns.
pub fn columns(db: &[f32], out: &mut [f32]) {
    if db.is_empty() || out.is_empty() {
        out.fill(f32::NAN);
        return;
    }
    let per = db.len() as f64 / out.len() as f64;
    for (index, column) in out.iter_mut().enumerate() {
        let start = ((index as f64 * per) as usize).min(db.len() - 1);
        let end = (((index + 1) as f64 * per).ceil() as usize).clamp(start + 1, db.len());
        *column = db[start..end]
            .iter()
            .copied()
            .fold(f32::NEG_INFINITY, f32::max);
    }
}

/// The frequency at `fraction` (0 left, 1 right) across a view.
#[must_use]
pub fn hz_at(center_hz: f64, span_hz: f64, fraction: f64) -> f64 {
    (fraction - 0.5).mul_add(span_hz, center_hz)
}

/// Where `hz` sits across a view, 0 left and 1 right; outside that when off screen.
#[must_use]
pub fn fraction_of(center_hz: f64, span_hz: f64, hz: f64) -> f64 {
    if span_hz <= 0.0 {
        return 0.5;
    }
    (hz - center_hz) / span_hz + 0.5
}

/// The strongest level between `low_hz` and `high_hz` of a spectrum spanning `span_hz`
/// around `center_hz`: what a signal meter shows.
#[must_use]
pub fn peak_between(
    db: &[f32],
    center_hz: f64,
    span_hz: f64,
    low_hz: f64,
    high_hz: f64,
) -> Option<f32> {
    if db.is_empty() || span_hz <= 0.0 {
        return None;
    }
    let bins = db.len() as f64;
    let bin = |hz: f64| (fraction_of(center_hz, span_hz, hz) * bins).clamp(0.0, bins) as usize;
    let (start, end) = (bin(low_hz.min(high_hz)), bin(low_hz.max(high_hz)));
    db[start..end.max(start + 1).min(db.len())]
        .iter()
        .copied()
        .filter(|level| level.is_finite())
        .reduce(f32::max)
}

/// A floor and ceiling that follow the trace: the noise at the bottom, headroom above.
#[derive(Clone, Copy, Debug)]
pub struct Range {
    pub floor: f32,
    pub ceiling: f32,
}

impl Default for Range {
    fn default() -> Self {
        Self {
            floor: -120.0,
            ceiling: -20.0,
        }
    }
}

impl Range {
    const FOLLOW: f32 = 0.05;
    const BELOW_NOISE_DB: f32 = 5.0;
    const SPAN_DB: f32 = 70.0;

    /// Eases toward the noise floor of `columns`.
    pub fn follow(&mut self, columns: &[f32]) {
        let Some(noise) = noise_floor(columns) else {
            return;
        };
        let target = noise - Self::BELOW_NOISE_DB;
        self.floor += (target - self.floor) * Self::FOLLOW;
        self.ceiling = self.floor + Self::SPAN_DB;
    }
}

/// The 20th percentile level: what most of a band sits at when nothing is on it.
#[must_use]
pub fn noise_floor(columns: &[f32]) -> Option<f32> {
    let mut finite: Vec<f32> = columns
        .iter()
        .copied()
        .filter(|db| db.is_finite())
        .collect();
    if finite.is_empty() {
        return None;
    }
    let at = finite.len() / 5;
    let (_, value, _) = finite.select_nth_unstable_by(at, f32::total_cmp);
    Some(*value)
}

/// A signal meter that moves like a needle: up fast so a burst shows, down slow so a gap does
/// not drop it, with the highest reading of the last second held.
#[derive(Clone, Copy, Debug, Default)]
pub struct Meter {
    level: Option<f32>,
    peak: Option<f32>,
    held_s: f32,
}

impl Meter {
    const ATTACK_S: f32 = 0.01;
    const DECAY_S: f32 = 0.3;
    const HOLD_S: f32 = 1.0;

    /// Takes a reading `dt_s` seconds after the last.
    pub fn update(&mut self, reading: Option<f32>, dt_s: f32) {
        let Some(reading) = reading.filter(|db| db.is_finite()) else {
            *self = Self::default();
            return;
        };
        let level = self.level.unwrap_or(reading);
        let tau = if reading > level {
            Self::ATTACK_S
        } else {
            Self::DECAY_S
        };
        let ease = 1.0 - (-dt_s.max(0.0) / tau).exp();
        self.level = Some((reading - level).mul_add(ease, level));
        self.held_s += dt_s;
        if self.peak.is_none_or(|peak| reading >= peak) || self.held_s > Self::HOLD_S {
            self.peak = Some(reading);
            self.held_s = 0.0;
        }
    }

    #[must_use]
    pub const fn level(&self) -> Option<f32> {
        self.level
    }

    #[must_use]
    pub const fn peak(&self) -> Option<f32> {
        self.peak
    }
}

/// The highest each column reached lately, sinking back slowly: the dim line behind a trace.
#[derive(Clone, Debug, Default)]
pub struct PeakHold {
    held: Vec<f32>,
}

impl PeakHold {
    const SINK_DB_PER_S: f32 = 8.0;

    pub fn update(&mut self, columns: &[f32], dt_s: f32) {
        if self.held.len() != columns.len() {
            self.held = columns.to_vec();
            return;
        }
        let sink = Self::SINK_DB_PER_S * dt_s.max(0.0);
        for (held, now) in self.held.iter_mut().zip(columns) {
            *held = if held.is_finite() {
                (*held - sink).max(*now)
            } else {
                *now
            };
        }
    }

    #[must_use]
    pub fn held(&self) -> &[f32] {
        &self.held
    }
}

/// The last readings of one value, oldest first, for a trace beside its number.
#[derive(Clone, Debug)]
pub struct History {
    values: std::collections::VecDeque<f32>,
    kept: usize,
}

impl History {
    #[must_use]
    pub fn new(kept: usize) -> Self {
        Self {
            values: std::collections::VecDeque::with_capacity(kept),
            kept,
        }
    }

    pub fn push(&mut self, value: f32) {
        if self.values.len() == self.kept {
            self.values.pop_front();
        }
        self.values.push_back(value);
    }

    pub fn iter(&self) -> impl Iterator<Item = f32> + '_ {
        self.values.iter().copied()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.values.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
}

/// The newest waterfall rows as RGBA, kept in a ring so a new row costs one row.
pub struct Waterfall {
    width: usize,
    height: usize,
    rgba: Vec<u8>,
    newest: usize,
}

impl Waterfall {
    /// A waterfall of `width` columns and `height` rows, all at the palette floor.
    #[must_use]
    pub fn new(width: usize, height: usize) -> Self {
        let floor = crate::palette::Palette::default().color(f32::NEG_INFINITY, 0.0, 1.0);
        Self {
            width,
            height,
            rgba: floor.repeat(width * height),
            newest: 0,
        }
    }

    #[must_use]
    pub const fn width(&self) -> usize {
        self.width
    }

    #[must_use]
    pub const fn height(&self) -> usize {
        self.height
    }

    /// Paints `columns` as the newest row.
    pub fn push(&mut self, columns: &[f32], palette: &crate::palette::Palette, range: Range) {
        if self.height == 0 {
            return;
        }
        self.newest = (self.newest + self.height - 1) % self.height;
        let row = &mut self.rgba[self.newest * self.width * 4..(self.newest + 1) * self.width * 4];
        for (pixel, db) in row.as_chunks_mut::<4>().0.iter_mut().zip(columns) {
            *pixel = palette.color(*db, range.floor, range.ceiling);
        }
    }

    /// The rows newest first, as the two runs of the ring.
    #[must_use]
    pub fn runs(&self) -> [&[u8]; 2] {
        let split = self.newest * self.width * 4;
        let (older, newer) = self.rgba.split_at(split);
        [newer, older]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::Palette;

    #[test]
    fn a_column_keeps_its_peak() {
        let db = [-100.0, -20.0, -100.0, -100.0, -100.0, -100.0, -100.0, -90.0];
        let mut out = [0.0; 2];
        columns(&db, &mut out);
        assert_eq!(out, [-20.0, -90.0]);
    }

    #[test]
    fn more_columns_than_bins_repeat_bins() {
        let mut out = [0.0; 4];
        columns(&[-1.0, -2.0], &mut out);
        assert_eq!(out, [-1.0, -1.0, -2.0, -2.0]);
    }

    #[test]
    fn hz_and_fraction_invert() {
        let hz = hz_at(100e6, 2e6, 0.75);
        assert_eq!(hz, 100.5e6);
        assert_eq!(fraction_of(100e6, 2e6, hz), 0.75);
    }

    #[test]
    fn the_peak_stays_inside_the_band() {
        let mut db = vec![-100.0; 100];
        db[10] = -10.0;
        db[60] = -40.0;
        assert_eq!(peak_between(&db, 0.0, 100.0, 5.0, 20.0), Some(-40.0));
        assert_eq!(peak_between(&db, 0.0, 100.0, -45.0, -35.0), Some(-10.0));
        assert_eq!(peak_between(&[], 0.0, 100.0, 0.0, 1.0), None);
    }

    #[test]
    fn range_eases_toward_noise() {
        let mut range = Range::default();
        for _ in 0..500 {
            range.follow(&[-90.0; 64]);
        }
        assert!((range.floor + 95.0).abs() < 0.5, "{range:?}");
    }

    #[test]
    fn the_meter_rises_fast_and_falls_slow() {
        let mut meter = Meter::default();
        meter.update(Some(-100.0), 0.03);
        meter.update(Some(-40.0), 0.03);
        assert!(meter.level().unwrap() > -45.0, "{meter:?}");
        meter.update(Some(-100.0), 0.03);
        assert!(meter.level().unwrap() > -50.0, "{meter:?}");
        assert_eq!(meter.peak(), Some(-40.0));
        meter.update(None, 0.03);
        assert_eq!(meter.level(), None);
    }

    #[test]
    fn the_peak_hold_sinks_back() {
        let mut hold = PeakHold::default();
        hold.update(&[-20.0, -90.0], 0.0);
        hold.update(&[-90.0, -90.0], 1.0);
        assert_eq!(hold.held(), [-28.0, -90.0]);
    }

    #[test]
    fn history_keeps_the_last() {
        let mut history = History::new(2);
        for value in [1.0, 2.0, 3.0] {
            history.push(value);
        }
        assert_eq!(history.iter().collect::<Vec<_>>(), [2.0, 3.0]);
    }

    #[test]
    fn waterfall_runs_list_newest_first() {
        let palette = Palette::default();
        let mut fall = Waterfall::new(1, 3);
        let range = Range {
            floor: 0.0,
            ceiling: 1.0,
        };
        fall.push(&[0.0], &palette, range);
        fall.push(&[1.0], &palette, range);
        let rows: Vec<u8> = fall.runs().concat();
        assert_eq!(&rows[0..4], &palette.color(1.0, 0.0, 1.0));
        assert_eq!(&rows[4..8], &palette.color(0.0, 0.0, 1.0));
        assert_eq!(rows.len(), 12);
    }
}
