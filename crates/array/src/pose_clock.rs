const WINDOW: usize = 64;
/// The longest delivery read as delay. A fix that never arrives sooner comes from a clock that
/// is off.
const LONGEST_DELAY_NS: i64 = 500_000_000;
/// Half the limit a clock leaves at, so a delay near the limit cannot flip it back and forth.
const AGREEING_DELAY_NS: i64 = LONGEST_DELAY_NS / 2;

#[derive(Clone, Debug)]
pub struct PoseClock {
    offsets: [i64; WINDOW],
    next: usize,
    filled: usize,
    off: bool,
}

impl Default for PoseClock {
    fn default() -> Self {
        Self::new()
    }
}

impl PoseClock {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            offsets: [0; WINDOW],
            next: 0,
            filled: 0,
            off: false,
        }
    }

    /// The host time a fix was taken at. A fix clock that agrees with the host, as a synced one
    /// does, is taken at its word, so a late delivery moves nothing. One that is off, or ahead
    /// of its own delivery, is placed through the least offset seen.
    pub fn taken_ns(&mut self, fix_time_ns: i64, received_ns: i64) -> i64 {
        let least = self.least_offset(fix_time_ns, received_ns);
        let limit = if self.off {
            AGREEING_DELAY_NS
        } else {
            LONGEST_DELAY_NS
        };
        self.off = least > limit;
        let shift = if self.off { least } else { least.min(0) };
        fix_time_ns.saturating_add(shift)
    }

    fn least_offset(&mut self, fix_time_ns: i64, received_ns: i64) -> i64 {
        let offset = received_ns.saturating_sub(fix_time_ns);
        self.offsets[self.next] = offset;
        self.next = (self.next + 1) % WINDOW;
        self.filled = (self.filled + 1).min(WINDOW);
        self.offsets[..self.filled]
            .iter()
            .copied()
            .fold(offset, i64::min)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: i64 = 1_000_000;

    #[test]
    fn an_agreeing_fix_clock_is_taken_at_its_word_however_late_it_arrives() {
        let mut clock = PoseClock::new();
        for (step, late_ms) in [300, 55, 480, 120, 51, 260].into_iter().enumerate() {
            let fix = 1_000 * MS + step as i64 * 50 * MS;
            assert_eq!(clock.taken_ns(fix, fix + late_ms * MS), fix);
        }
    }

    #[test]
    fn a_fix_clock_that_is_off_is_placed_by_its_least_offset() {
        let mut behind = PoseClock::new();
        assert_eq!(behind.taken_ns(1_000 * MS, 6_300 * MS), 6_300 * MS);
        assert_eq!(behind.taken_ns(1_050 * MS, 6_170 * MS), 6_170 * MS);
        assert_eq!(
            behind.taken_ns(1_100 * MS, 6_400 * MS),
            6_220 * MS,
            "a late delivery keeps the least offset seen"
        );
        for step in 0..62 {
            let fix = 1_150 * MS + step * 50 * MS;
            assert_eq!(behind.taken_ns(fix, fix + 5_200 * MS), fix + 5_120 * MS);
        }
        let fix = 5_000 * MS;
        assert_eq!(
            behind.taken_ns(fix, fix + 5_200 * MS),
            fix + 5_200 * MS,
            "an offset older than 64 poses is forgotten"
        );
        let mut ahead = PoseClock::new();
        assert_eq!(ahead.taken_ns(10_000 * MS, 8_100 * MS), 8_100 * MS);
        assert_eq!(ahead.taken_ns(10_050 * MS, 8_400 * MS), 8_150 * MS);
    }

    #[test]
    fn a_delay_near_the_limit_does_not_flip_the_clock() {
        let mut clock = PoseClock::new();
        let late = |clock: &mut PoseClock, fix_ms: i64, late_ms: i64| {
            clock.taken_ns(fix_ms * MS, (fix_ms + late_ms) * MS) - fix_ms * MS
        };
        assert_eq!(
            late(&mut clock, 0, 510),
            510 * MS,
            "past the limit it is off"
        );
        assert_eq!(
            late(&mut clock, 50, 490),
            490 * MS,
            "and stays off just under it"
        );
        assert_eq!(
            late(&mut clock, 100, 240),
            0,
            "well under it the clock agrees"
        );
        assert_eq!(late(&mut clock, 150, 490), 0);
    }

    #[test]
    fn jittered_delivery_of_a_clock_that_is_off_maps_to_an_even_track() {
        let mut clock = PoseClock::new();
        let jitter = [50, 300, 120, 55, 260, 180, 51, 90, 240, 70];
        let mapped: Vec<i64> = (0..200)
            .map(|step| {
                let fix = step * 50 * MS;
                let late = 5_000 + jitter[step as usize % jitter.len()];
                clock.taken_ns(fix, fix + late * MS) - fix
            })
            .collect();
        assert!(mapped[10..].iter().all(|&offset| offset == 5_050 * MS));
    }
}
