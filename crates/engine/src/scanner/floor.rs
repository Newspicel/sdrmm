use crate::runtime::SpectrumSnapshot;

const FLOOR_QUANTILE: f64 = 0.25;
/// Fewer clean bins than this read a floor too noisy to trust, so the whole block stands in.
const MIN_CLEAN_BINS: usize = 16;

#[derive(Default)]
pub(crate) struct NoiseFloor {
    scratch: Vec<f32>,
}

impl NoiseFloor {
    /// The floor of the `clean_hz` the anti-alias filter leaves flat around the centre, or of
    /// the whole block where that is unknown.
    ///
    /// The roll-off skirt framing a block sits tens of dB under the band it frames, so a floor
    /// read over the whole span lands in the skirt and every empty channel stands margins over
    /// it.
    pub(crate) fn of(&mut self, snapshot: &SpectrumSnapshot, clean_hz: f64) -> Option<f32> {
        let n = snapshot.db.len();
        if n == 0 || !snapshot.span_hz.is_finite() || snapshot.span_hz <= 0.0 {
            return None;
        }
        let guard = snapshot.lo_guard();
        self.scratch.clear();
        self.scratch.extend(
            clean_bins(n, f64::from(snapshot.span_hz), clean_hz)
                .filter(|i| !guard.as_ref().is_some_and(|g| g.contains(i)))
                .map(|i| snapshot.db[i]),
        );
        if self.scratch.is_empty() {
            return None;
        }
        let at = ((self.scratch.len() - 1) as f64 * FLOOR_QUANTILE) as usize;
        let (_, floor, _) = self.scratch.select_nth_unstable_by(at, f32::total_cmp);
        floor.is_finite().then_some(*floor)
    }
}

/// The middle bins of a block, as many as `clean_hz` covers.
fn clean_bins(n: usize, span_hz: f64, clean_hz: f64) -> std::ops::Range<usize> {
    if !clean_hz.is_finite() || clean_hz <= 0.0 || clean_hz >= span_hz {
        return 0..n;
    }
    let keep = (clean_hz / span_hz * n as f64).round() as usize;
    if keep < MIN_CLEAN_BINS {
        return 0..n;
    }
    let from = (n - keep) / 2;
    from..from + keep
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    const SPAN_HZ: f32 = 2_048_000.0;

    fn snapshot(db: Vec<f32>) -> SpectrumSnapshot {
        SpectrumSnapshot {
            seq: 1,
            timestamp: 0,
            center_hz: 200e6,
            span_hz: SPAN_HZ,
            db: Arc::from(db),
        }
    }

    #[test]
    fn a_wide_signal_over_most_of_the_span_does_not_become_the_floor() {
        let mut db = vec![-95.0f32; 1024];
        db[200..900].fill(-60.0);
        assert_eq!(NoiseFloor::default().of(&snapshot(db), 0.0), Some(-95.0));
    }

    #[test]
    fn the_skirt_outside_the_clean_span_is_not_the_floor() {
        let mut db = vec![-95.0f32; 1024];
        db[205..819].fill(-60.0);
        let clean_hz = f64::from(SPAN_HZ) * 0.6;
        assert_eq!(
            NoiseFloor::default().of(&snapshot(db), clean_hz),
            Some(-60.0),
            "the flat middle is the floor, not the skirt framing it"
        );
    }

    #[test]
    fn a_clean_span_too_thin_to_read_falls_back_to_the_whole_block() {
        let mut db = vec![-95.0f32; 1024];
        db[504..520].fill(-60.0);
        assert_eq!(NoiseFloor::default().of(&snapshot(db), 1.0), Some(-95.0));
    }

    #[test]
    fn an_empty_span_has_no_floor() {
        assert_eq!(NoiseFloor::default().of(&snapshot(Vec::new()), 0.0), None);
    }
}
