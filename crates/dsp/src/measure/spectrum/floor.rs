mod sliding;

use self::sliding::SlidingMedian;
use crate::math::stats::{finite_quantile, median};

/// The median of exponentially distributed power sits `ln 2` below the mean, and a detection
/// threshold quoted in dB over the noise is understood against the mean.
const MEDIAN_TO_MEAN_DB: f32 = 1.591_745_2;

const SPAN_FLOOR_HALF_BINS: usize = 48;
const SPAN_FLOOR_STRIDE_BINS: usize = 8;
const SPAN_FLOOR_PERCENTILE: f32 = 0.2;
const _: () = assert!(2 * SPAN_FLOOR_HALF_BINS < sliding::WIDEST);

/// A noise floor measured from each bin's own neighbourhood rather than from one figure for the
/// whole span.
///
/// A global percentile is only the noise floor when the span is mostly noise. One strong signal
/// drags a wide skirt of its own keying energy across the span, and every bin of that skirt then
/// stands far above the global figure even though nothing is transmitting there.
pub struct NoiseFloor {
    half: usize,
    stride: usize,
    cells: Vec<f32>,
    knots: Vec<f32>,
}

/// One noise floor for a whole span: a low quantile of the local floors along it.
pub struct SpanFloor {
    window: SlidingMedian,
    knots: Vec<f32>,
    curve: Vec<f32>,
    scratch: Vec<f32>,
}

impl NoiseFloor {
    #[must_use]
    pub fn new(half: usize, stride: usize) -> Self {
        let half = half.max(1);
        Self {
            half,
            stride: stride.max(1),
            cells: Vec::with_capacity(2 * half + 1),
            knots: Vec::new(),
        }
    }

    /// Holds room for spectra of up to `bins` bins, so the first one grows nothing.
    #[must_use]
    pub fn holding(mut self, bins: usize) -> Self {
        self.knots.reserve(bins / self.stride + 2);
        self
    }

    /// Writes the estimated mean noise power in dB for every bin of `power_db`.
    pub fn estimate(&mut self, power_db: &[f32], out: &mut Vec<f32>) {
        self.knots.clear();
        for centre in knot_centres(power_db.len(), self.stride) {
            let value = self.mean_at(power_db, centre);
            self.knots.push(value);
        }
        join_knots(&self.knots, self.stride, power_db.len(), out);
    }

    fn mean_at(&mut self, power_db: &[f32], centre: usize) -> f32 {
        let (low, high) = window_around(centre, self.half, power_db.len());
        self.cells.clear();
        self.cells.extend(
            power_db[low..high]
                .iter()
                .copied()
                .filter(|v| v.is_finite()),
        );
        median(&mut self.cells).map_or(f32::NEG_INFINITY, |middle| middle + MEDIAN_TO_MEAN_DB)
    }
}

/// Every `stride`th bin of a spectrum, and its last one.
fn knot_centres(bins: usize, stride: usize) -> impl Iterator<Item = usize> {
    let last = bins.checked_sub(1);
    (0..last.unwrap_or(0)).step_by(stride).chain(last)
}

fn window_around(centre: usize, half: usize, bins: usize) -> (usize, usize) {
    (centre.saturating_sub(half), (centre + half + 1).min(bins))
}

/// Draws straight lines through `knots`, one value for each of `bins` bins.
fn join_knots(knots: &[f32], stride: usize, bins: usize, out: &mut Vec<f32>) {
    out.clear();
    out.resize(bins, f32::NEG_INFINITY);
    if let [only] = knots {
        out.fill(*only);
        return;
    }
    for (span, pair) in knots.windows(2).enumerate() {
        let start = span * stride;
        let end = (start + stride).min(bins - 1);
        let (from, to) = (pair[0], pair[1]);
        let width = (end - start) as f32;
        for (offset, slot) in out[start..=end].iter_mut().enumerate() {
            *slot = from + (to - from) * offset as f32 / width;
        }
    }
}

impl Default for SpanFloor {
    fn default() -> Self {
        Self {
            window: SlidingMedian::new(),
            knots: Vec::new(),
            curve: Vec::new(),
            scratch: Vec::new(),
        }
    }
}

impl SpanFloor {
    pub fn read(&mut self, db: &[f32]) -> Option<f32> {
        self.window.load(db);
        self.knots.clear();
        for centre in knot_centres(db.len(), SPAN_FLOOR_STRIDE_BINS) {
            let (low, high) = window_around(centre, SPAN_FLOOR_HALF_BINS, db.len());
            let middle = self.window.slide_to(low, high);
            self.knots
                .push(middle.map_or(f32::NEG_INFINITY, |middle| middle + MEDIAN_TO_MEAN_DB));
        }
        join_knots(
            &self.knots,
            SPAN_FLOOR_STRIDE_BINS,
            db.len(),
            &mut self.curve,
        );
        finite_quantile(&self.curve, &mut self.scratch, SPAN_FLOOR_PERCENTILE)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::{math::db::Decibels, math::rng::Rng};

    pub(in crate::measure::spectrum) fn exponential_power_db(
        len: usize,
        mean_db: f32,
        seed: u64,
    ) -> Vec<f32> {
        let mut rng = Rng::mixed(seed);
        (0..len)
            .map(|_| mean_db + (-rng.open_unit().ln()).power_to_db())
            .collect()
    }

    #[test]
    fn the_floor_reads_mean_noise_beside_busy_channels() {
        let mut db = exponential_power_db(4_096, -90.0, 0xF00D);
        for cell in db.iter_mut().step_by(10) {
            *cell = -30.0;
        }
        let floor = SpanFloor::default().read(&db).unwrap();
        assert!((floor - -90.0).abs() < 1.5, "floor read {floor}");
        assert_eq!(SpanFloor::default().read(&[f32::NEG_INFINITY; 4]), None);
    }

    #[test]
    fn the_floor_looks_past_a_skirt_over_most_of_the_span() {
        let mut db = exponential_power_db(4_096, -100.0, 0x5C1A);
        for cell in &mut db[800..3_300] {
            *cell += 8.0;
        }
        let floor = SpanFloor::default().read(&db).unwrap();
        assert!((floor - -100.0).abs() < 1.5, "floor read {floor}");
    }

    fn busy_scene(bins: usize, seed: u64, kind: u64) -> Vec<f32> {
        let mut db = exponential_power_db(bins, -90.0, seed);
        for (bin, level) in db.iter_mut().enumerate() {
            let at = bin as f32 / bins as f32;
            let added = match kind {
                0 => 0.0,
                1 if (at * 40.0).fract() < 0.3 => 40.0,
                2 => (60.0 - 540.0 * (at - 0.4).abs()).max(0.0),
                3 if (at * 200.0).fract() < 0.6 => 30.0,
                4 => 6.0 * (at * std::f32::consts::TAU).sin(),
                5 if (0.2..0.5).contains(&at) => f32::NEG_INFINITY,
                _ => 0.0,
            };
            *level += added;
        }
        db
    }

    #[test]
    fn the_span_floor_agrees_with_a_fresh_median_for_every_window() {
        let mut span = SpanFloor::default();
        let mut local = NoiseFloor::new(SPAN_FLOOR_HALF_BINS, SPAN_FLOOR_STRIDE_BINS);
        let (mut curve, mut scratch) = (Vec::new(), Vec::new());
        for bins in [1, 2, 9, 60, 97, 512, 2_048, 4_096, 16_384] {
            for kind in 0..6 {
                for seed in 1..6 {
                    let db = busy_scene(bins, seed * 7_919 + kind, kind);
                    local.estimate(&db, &mut curve);
                    let want = finite_quantile(&curve, &mut scratch, SPAN_FLOOR_PERCENTILE);
                    match (span.read(&db), want) {
                        (Some(got), Some(want)) => assert!(
                            (got - want).abs() < 0.03,
                            "{bins} bins, scene {kind}: {got} vs {want}"
                        ),
                        (got, want) => assert_eq!(got, want, "{bins} bins, scene {kind}"),
                    }
                }
            }
        }
        assert_eq!(span.read(&[]), None);
    }

    #[test]
    fn the_local_floor_reads_the_mean_power_of_noise() {
        for mean_db in [-90.0f32, -20.0, 12.0] {
            let power = exponential_power_db(4_096, mean_db, 0x5EED);
            let mut floor = Vec::new();
            NoiseFloor::new(48, 8).estimate(&power, &mut floor);
            assert_eq!(floor.len(), power.len());
            let worst = floor
                .iter()
                .map(|value| (value - mean_db).abs())
                .fold(0.0f32, f32::max);
            assert!(worst < 2.0, "mean {mean_db} dB read off by {worst} dB");
        }
    }

    #[test]
    fn a_carrier_does_not_lift_the_floor_it_stands_on() {
        let mut power = exponential_power_db(4_096, -80.0, 0x1234);
        let mut plain = Vec::new();
        NoiseFloor::new(48, 8).estimate(&power, &mut plain);
        for cell in &mut power[2_046..2_050] {
            *cell = 0.0;
        }
        let mut lifted = Vec::new();
        NoiseFloor::new(48, 8).estimate(&power, &mut lifted);
        let worst = plain
            .iter()
            .zip(&lifted)
            .map(|(before, after)| (after - before).abs())
            .fold(0.0f32, f32::max);
        assert!(
            worst < 1.0,
            "an 80 dB carrier moved the floor by {worst} dB"
        );
    }

    #[test]
    fn the_floor_follows_a_raised_shoulder_instead_of_averaging_it_away() {
        let mut power = exponential_power_db(4_096, -80.0, 0xABCD);
        for cell in &mut power[2_048..3_072] {
            *cell += 30.0;
        }
        let mut floor = Vec::new();
        NoiseFloor::new(48, 8).estimate(&power, &mut floor);
        assert!((floor[2_600] - -50.0).abs() < 2.0, "{}", floor[2_600]);
        assert!((floor[1_000] - -80.0).abs() < 2.0, "{}", floor[1_000]);
    }
}
