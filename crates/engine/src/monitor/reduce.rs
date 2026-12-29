use sdrmm_wire::SWEEP_SIGNAL_MARGIN_DB;

use crate::{runtime::SpectrumSnapshot, scanner::NoiseFloor};

/// How far over the noise floor the mean of [`BLOCK_BINS`] neighbours has to stand, which
/// catches a signal wider than a bin long before any single bin clears
/// [`SWEEP_SIGNAL_MARGIN_DB`].
const BLOCK_MARGIN_DB: f32 = 12.0;
const BLOCK_BINS: usize = 16;
/// The most bins one stretch holds, whatever is asked of it.
const MAX_STRETCH_BINS: usize = 1 << 20;

/// Reduces spectrum frames to the peak of each bin of a swept band. The bins sit on a grid
/// counted from 0 Hz, so stretches taken at different tunings line up.
#[derive(Default)]
pub(super) struct Reducer {
    step_hz: f64,
    first: i64,
    db: Vec<f32>,
    floor: NoiseFloor,
    floor_db: Option<f32>,
}

impl Reducer {
    /// Starts an empty stretch over `low..high` in bins of `step_hz`.
    pub(super) fn open(&mut self, (low, high): (f64, f64), step_hz: f64) {
        self.step_hz = step_hz;
        self.first = (low / step_hz).floor() as i64;
        let past = (high / step_hz).ceil() as i64;
        let bins = usize::try_from(past - self.first)
            .unwrap_or(0)
            .min(MAX_STRETCH_BINS);
        self.db.clear();
        self.db.resize(bins, f32::NEG_INFINITY);
        self.floor_db = None;
    }

    pub(super) const fn step_hz(&self) -> f64 {
        self.step_hz
    }

    /// The noise floor of the frame folded last.
    pub(super) const fn floor_db(&self) -> Option<f32> {
        self.floor_db
    }

    fn edges(&self) -> (f64, f64) {
        (
            self.first as f64 * self.step_hz,
            (self.first + self.db.len() as i64) as f64 * self.step_hz,
        )
    }

    /// Folds what the clean part of `frame` shows of the stretch into it, each bin at its
    /// peak. True when a signal stands over the noise there.
    pub(super) fn fold(&mut self, frame: &SpectrumSnapshot, clean_hz: f64) -> bool {
        self.fold_within(frame, clean_hz, clean_half(frame, clean_hz))
    }

    /// [`Self::fold`] over the whole of `frame`, roll-off included. The blocks of a firmware
    /// sweep tile the band edge to edge, so what one leaves out no other holds.
    pub(super) fn fold_whole(&mut self, frame: &SpectrumSnapshot, clean_hz: f64) -> bool {
        self.fold_within(frame, clean_hz, f64::from(frame.span_hz) / 2.0)
    }

    fn fold_within(&mut self, frame: &SpectrumSnapshot, clean_hz: f64, half: f64) -> bool {
        let bins = frame.db.len();
        let span_hz = f64::from(frame.span_hz);
        if bins == 0 || !span_hz.is_finite() || span_hz <= 0.0 || self.db.is_empty() {
            return false;
        }
        let Some(floor) = self.floor.of(frame, clean_hz) else {
            return false;
        };
        self.floor_db = Some(floor);
        let bin_hz = span_hz / bins as f64;
        let (low, high) = self.edges();
        let low = low.max(frame.center_hz - half);
        let high = high.min(frame.center_hz + half);
        if low >= high {
            return false;
        }
        let middle = bins as f64 / 2.0;
        let at = |hz: f64| (hz - frame.center_hz) / bin_hz + middle;
        let from = (at(low).ceil().max(0.0) as usize).min(bins);
        let to = (at(high).ceil().max(0.0) as usize).min(bins);
        let guard = frame.lo_guard();
        let mut busy = false;
        let (mut sum, mut held) = (0.0f32, 0usize);
        for index in from..to {
            let db = frame.db[index];
            if !db.is_finite() || guard.as_ref().is_some_and(|guard| guard.contains(&index)) {
                continue;
            }
            let hz = frame.center_hz + (index as f64 - middle) * bin_hz;
            let slot = (hz / self.step_hz).floor() as i64 - self.first;
            if let Some(peak) = usize::try_from(slot)
                .ok()
                .and_then(|slot| self.db.get_mut(slot))
            {
                *peak = peak.max(db);
            }
            busy |= db >= floor + SWEEP_SIGNAL_MARGIN_DB;
            sum += db;
            held += 1;
            if held == BLOCK_BINS {
                busy |= sum / BLOCK_BINS as f32 >= floor + BLOCK_MARGIN_DB;
                (sum, held) = (0.0, 0);
            }
        }
        busy
    }

    /// The stretch in runs of at most `most` bins, each with the lower edge of its first bin.
    /// Bins at either end that no frame reached are left off. One inside, such as under the
    /// radio's own carrier, reads as the noise floor.
    pub(super) fn stretches(&self, most: usize) -> Vec<(f64, Vec<f32>)> {
        let Some(floor) = self.floor_db else {
            return Vec::new();
        };
        let Some(from) = self.db.iter().position(|db| db.is_finite()) else {
            return Vec::new();
        };
        let to = self
            .db
            .iter()
            .rposition(|db| db.is_finite())
            .map_or(from, |last| last + 1);
        self.db[from..to]
            .chunks(most.max(1))
            .enumerate()
            .map(|(run, db)| {
                let first = self.first + (from + run * most.max(1)) as i64;
                (
                    first as f64 * self.step_hz,
                    db.iter()
                        .map(|db| if db.is_finite() { *db } else { floor })
                        .collect(),
                )
            })
            .collect()
    }
}

/// Half of what a frame shows clear of the anti-alias filter's roll-off.
pub(super) fn clean_half(frame: &SpectrumSnapshot, clean_hz: f64) -> f64 {
    let span_hz = f64::from(frame.span_hz);
    if clean_hz.is_finite() && clean_hz > 0.0 {
        clean_hz.min(span_hz) / 2.0
    } else {
        span_hz / 2.0
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    const BINS: usize = 4_096;
    const SPAN_HZ: f32 = 4_096_000.0;
    const CENTER_HZ: f64 = 100_000_000.0;
    const CLEAN_HZ: f64 = 3_200_000.0;

    fn noise(seed: u64) -> Vec<f32> {
        let mut state = seed;
        (0..BINS)
            .map(|_| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                let uniform = ((state >> 11) as f64 + 1.0) / (1u64 << 53) as f64;
                (-90.0 + 10.0 * (-uniform.ln()).log10()) as f32
            })
            .collect()
    }

    fn frame(db: Vec<f32>) -> SpectrumSnapshot {
        SpectrumSnapshot {
            seq: 0,
            timestamp: 0,
            center_hz: CENTER_HZ,
            span_hz: SPAN_HZ,
            db: Arc::from(db),
        }
    }

    fn bin_of(hz: f64) -> usize {
        ((hz - CENTER_HZ) / 1_000.0 + BINS as f64 / 2.0) as usize
    }

    fn reducer(band: (f64, f64), step_hz: f64) -> Reducer {
        let mut reducer = Reducer::default();
        reducer.open(band, step_hz);
        reducer
    }

    #[test]
    fn noise_alone_is_not_a_signal() {
        for seed in 1..200 {
            let mut reducer = reducer((99e6, 101e6), 1_000.0);
            assert!(!reducer.fold(&frame(noise(seed)), CLEAN_HZ), "seed {seed}");
        }
    }

    #[test]
    fn a_carrier_and_a_wide_signal_both_stand_over_the_noise() {
        let mut carrier = noise(7);
        carrier[bin_of(100_500_000.0)] = -50.0;
        assert!(reducer((99e6, 101e6), 1_000.0).fold(&frame(carrier), CLEAN_HZ));

        let mut wide = noise(7);
        for db in &mut wide[bin_of(99_400_000.0)..bin_of(99_600_000.0)] {
            *db += 12.0;
        }
        assert!(reducer((99e6, 101e6), 1_000.0).fold(&frame(wide), CLEAN_HZ));
    }

    #[test]
    fn a_signal_outside_the_stretch_or_the_clean_passband_does_not_count() {
        let mut beside = noise(3);
        beside[bin_of(100_900_000.0)] = -40.0;
        assert!(!reducer((99.5e6, 100.5e6), 1_000.0).fold(&frame(beside), CLEAN_HZ));

        let mut skirt = noise(3);
        skirt[bin_of(101_900_000.0)] = -40.0;
        assert!(!reducer((98e6, 102e6), 1_000.0).fold(&frame(skirt), CLEAN_HZ));
    }

    #[test]
    fn each_bin_keeps_its_peak_on_a_grid_counted_from_zero() {
        let mut db = vec![-90.0f32; BINS];
        db[bin_of(100_303_000.0)] = -30.0;
        db[bin_of(100_307_000.0)] = -45.0;
        let mut reducer = reducer((100_101_000.0, 100_499_000.0), 5_000.0);
        reducer.fold(&frame(db.clone()), CLEAN_HZ);
        db[bin_of(100_307_000.0)] = -20.0;
        reducer.fold(&frame(db), CLEAN_HZ);
        let stretches = reducer.stretches(1_024);
        assert_eq!(stretches.len(), 1);
        let (first_hz, bins) = &stretches[0];
        assert_eq!(*first_hz, 100_100_000.0);
        assert_eq!(bins.len(), 80);
        assert_eq!(bins[40], -30.0, "100.300 to 100.305 MHz");
        assert_eq!(bins[41], -20.0, "the later frame raised it");
        assert_eq!(bins[42], -90.0);
    }

    #[test]
    fn the_radios_own_carrier_reads_as_noise_and_unreached_ends_are_left_off() {
        let mut db = vec![-90.0f32; BINS];
        db[BINS / 2] = -10.0;
        let mut reducer = reducer((96e6, 104e6), 1_000.0);
        assert!(
            !reducer.fold(&frame(db), CLEAN_HZ),
            "the carrier is no signal"
        );
        let stretches = reducer.stretches(1_024);
        let bins: usize = stretches.iter().map(|(_, db)| db.len()).sum();
        assert_eq!(bins, 3_200, "only the clean passband was reached");
        assert_eq!(stretches[0].0, 98_400_000.0);
        assert!(stretches.iter().all(|(_, db)| db.len() <= 1_024));
        assert!(
            stretches
                .iter()
                .flat_map(|(_, db)| db)
                .all(|db| *db == -90.0)
        );
        assert_eq!(stretches[1].0, 98_400_000.0 + 1_024_000.0);
    }

    #[test]
    fn a_firmware_block_is_taken_edge_to_edge() {
        let mut db = noise(5);
        db[bin_of(101_900_000.0)] = -40.0;
        let mut reducer = reducer((98e6, 102e6), 1_000.0);
        assert!(reducer.fold_whole(&frame(db), CLEAN_HZ));
        let bins: usize = reducer
            .stretches(1_024)
            .iter()
            .map(|(_, db)| db.len())
            .sum();
        assert_eq!(bins, 4_000);
    }

    #[test]
    fn a_stretch_no_frame_reached_sends_nothing() {
        let mut reducer = reducer((300e6, 301e6), 1_000.0);
        assert!(!reducer.fold(&frame(noise(1)), CLEAN_HZ));
        assert!(reducer.stretches(1_024).is_empty());
        assert!(Reducer::default().stretches(1_024).is_empty());
    }
}
