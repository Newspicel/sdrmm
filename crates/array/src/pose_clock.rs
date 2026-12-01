/// How many poses the least offset is taken over. A short window lets jitter move it.
const WINDOW: usize = 256;
/// The longest delivery read as delay. A fix that never arrives sooner comes from a clock that
/// is off.
const LONGEST_DELAY_NS: i64 = 500_000_000;
/// Half the limit a clock leaves at, so a delay near the limit cannot flip it back and forth.
const AGREEING_DELAY_NS: i64 = LONGEST_DELAY_NS / 2;
/// How many poses in a row must sit clear of every older one before the clock is read as set.
const RUN: usize = 16;
/// How far clear they must sit. A busy link stretches delays without any clock being set.
const STEP_SLACK_NS: i64 = 100_000_000;

#[derive(Clone, Debug)]
pub struct PoseClock {
    offsets: [i64; WINDOW],
    next: usize,
    filled: usize,
    off: bool,
    steps: u64,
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
            steps: 0,
        }
    }

    /// How often the source's clock was seen to be set.
    #[must_use]
    pub const fn steps(&self) -> u64 {
        self.steps
    }

    /// The host time a fix was taken at. A synced fix is on the host's clock by its exchange
    /// and is taken at its word, however late it comes. So is an unsynced one whose clock
    /// agrees with the host. One that is off, or ahead of its own delivery, is placed through
    /// the least offset seen.
    pub fn taken_ns(&mut self, fix_time_ns: i64, received_ns: i64, synced: bool) -> i64 {
        if synced {
            self.forget();
            return fix_time_ns;
        }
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

    /// Offsets seen on the source's own clock say nothing once it stamps on the host's.
    const fn forget(&mut self) {
        self.next = 0;
        self.filled = 0;
        self.off = false;
    }

    fn least_offset(&mut self, fix_time_ns: i64, received_ns: i64) -> i64 {
        let offset = received_ns.saturating_sub(fix_time_ns);
        self.offsets[self.next] = offset;
        self.next = (self.next + 1) % WINDOW;
        self.filled = (self.filled + 1).min(WINDOW);
        if self.was_set() {
            self.keep_run();
        }
        self.offsets[..self.filled]
            .iter()
            .copied()
            .fold(offset, i64::min)
    }

    /// The offset of the pose `back` poses before the newest.
    const fn nth_newest(&self, back: usize) -> i64 {
        self.offsets[(self.next + WINDOW - 1 - back) % WINDOW]
    }

    /// The least and the most of the offsets from `from` to `to` poses back.
    fn span(&self, from: usize, to: usize) -> (i64, i64) {
        (from..to)
            .map(|back| self.nth_newest(back))
            .fold((i64::MAX, i64::MIN), |(least, most), offset| {
                (least.min(offset), most.max(offset))
            })
    }

    /// Jitter keeps coming back to the least offset. A run of poses that all sit clear of
    /// every older one, past the widest delay seen or under the least, comes from a clock that
    /// was set. A stalled link lets go of its poses at once, so their offsets fan out wider
    /// than jitter ever spread them, and that is still delay.
    fn was_set(&self) -> bool {
        if self.filled < 2 * RUN {
            return false;
        }
        let (run_least, run_most) = self.span(0, RUN);
        let (held_least, held_most) = self.span(RUN, self.filled);
        let reach = held_most
            .saturating_sub(held_least)
            .saturating_add(STEP_SLACK_NS);
        let clear = run_least > held_least.saturating_add(reach)
            || run_most < held_least.saturating_sub(STEP_SLACK_NS);
        clear && run_most.saturating_sub(run_least) <= reach
    }

    /// Starts the window again from the run, which already holds the new least.
    fn keep_run(&mut self) {
        let mut run = [0; RUN];
        for (back, offset) in run.iter_mut().enumerate() {
            *offset = self.nth_newest(back);
        }
        self.offsets[..RUN].copy_from_slice(&run);
        self.next = RUN;
        self.filled = RUN;
        self.steps += 1;
    }
}

/// The heavy-jitter link the pose tests share.
#[cfg(test)]
pub(crate) mod jitter {
    use sdrmm_modem_test_support::ber::rng::Rng;

    pub(crate) const DELIVERY_S: f64 = 0.05;

    /// Every pose late, each by its own delay.
    pub(crate) fn late(seed: u64, poses: usize) -> Vec<f64> {
        let mut rng = Rng::new(seed);
        (0..poses)
            .map(|_| DELIVERY_S + 0.25 * rng.uniform())
            .collect()
    }

    /// When each pose comes in, taken `every_s` apart: none overtakes the one before it.
    pub(crate) fn arrivals(delays: &[f64], every_s: f64) -> Vec<f64> {
        let mut latest = f64::NEG_INFINITY;
        delays
            .iter()
            .enumerate()
            .map(|(pose, delay)| {
                latest = latest.max(pose as f64 * every_s + delay);
                latest
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: i64 = 1_000_000;
    const EVERY_S: f64 = 0.05;
    const SET_AT: usize = 400;
    const POSES: usize = 800;

    /// How many ms after it was taken each pose lands, for a fix clock `ahead_ms` ahead that is
    /// set `step_ms` on at pose `SET_AT`.
    fn landings(clock: &mut PoseClock, seed: u64, ahead_ms: i64, step_ms: i64) -> Vec<f64> {
        let arrivals = jitter::arrivals(&jitter::late(seed, POSES), EVERY_S);
        arrivals
            .iter()
            .enumerate()
            .map(|(pose, arrival_s)| {
                let taken_ns = (pose as f64 * EVERY_S * 1e9) as i64;
                let ahead_ns = (ahead_ms + if pose >= SET_AT { step_ms } else { 0 }) * MS;
                let received_ns = (arrival_s * 1e9) as i64;
                let placed = clock.taken_ns(taken_ns + ahead_ns, received_ns, false);
                (placed - taken_ns) as f64 / MS as f64
            })
            .collect()
    }

    #[test]
    fn a_clock_set_under_jitter_is_followed_within_the_run() {
        const SECOND_MS: i64 = 1_000;
        const HOUR_MS: i64 = 3_600 * SECOND_MS;
        let fastest = jitter::DELIVERY_S * 1e3 - 1.0;
        for (ahead_ms, step_ms) in [
            (-5 * SECOND_MS, -SECOND_MS),
            (-5 * SECOND_MS, SECOND_MS),
            (-5 * SECOND_MS, -HOUR_MS),
            (-5 * SECOND_MS, HOUR_MS),
            (0, -SECOND_MS),
            (0, SECOND_MS),
            (0, -HOUR_MS),
            (0, HOUR_MS),
        ] {
            for seed in 0..200 {
                let mut clock = PoseClock::new();
                let landed = landings(&mut clock, seed, ahead_ms, step_ms);
                let case = format!("seed {seed}, {ahead_ms} ms ahead, set {step_ms} ms on");
                assert_eq!(clock.steps(), 1, "{case}");
                let followed = &landed[SET_AT + RUN - 1..];
                assert!(
                    followed.iter().all(|ms| (fastest..=300.0).contains(ms)),
                    "{case}: a pose landed outside the link's own delays"
                );
                let settled = &landed[SET_AT + 40..];
                assert!(
                    settled.iter().all(|ms| (fastest..=175.0).contains(ms)),
                    "{case}: two seconds on a pose still lands late"
                );
            }
        }
    }

    #[test]
    fn jitter_alone_never_reads_as_a_clock_that_was_set() {
        for seed in 0..200 {
            for ahead_ms in [0, -5_000, 5_000] {
                let mut clock = PoseClock::new();
                let landed = landings(&mut clock, seed, ahead_ms, 0);
                assert_eq!(clock.steps(), 0, "seed {seed}, {ahead_ms} ms ahead");
                assert!(landed.iter().all(|ms| (0.0..=300.0).contains(ms)));
            }
        }
    }

    #[test]
    fn a_stalled_link_is_delay_however_long_it_stalls() {
        let mut clock = PoseClock::new();
        let late_ms = |pose: i64| match pose {
            100..160 => 3_000 - (pose - 100) * 50,
            _ => 60 + pose % 7 * 30,
        };
        for pose in 0..300 {
            let fix = pose * 50 * MS;
            let placed = clock.taken_ns(fix, fix + late_ms(pose) * MS, false);
            assert_eq!(placed, fix, "pose {pose}");
        }
        assert_eq!(clock.steps(), 0);
    }

    #[test]
    fn a_run_one_pose_short_is_not_yet_a_clock_that_was_set() {
        let mut clock = PoseClock::new();
        let behind = |pose: i64| if pose >= 40 { 1_000 } else { 0 };
        let mut placed = Vec::new();
        for pose in 0..40 + RUN as i64 {
            let fix = pose * 50 * MS;
            let taken = clock.taken_ns(fix - behind(pose) * MS, fix + 60 * MS, false);
            placed.push((taken - fix) / MS);
        }
        assert!(placed[..40].iter().all(|&ms| ms == 0));
        assert!(placed[40..39 + RUN].iter().all(|&ms| ms == -1_000));
        assert_eq!(placed[39 + RUN], 60, "the last pose of the run restarts it");
        assert_eq!(clock.steps(), 1);
    }

    #[test]
    fn an_agreeing_fix_clock_is_taken_at_its_word_however_late_it_arrives() {
        let mut clock = PoseClock::new();
        for (step, late_ms) in [300, 55, 480, 120, 51, 260].into_iter().enumerate() {
            let fix = 1_000 * MS + step as i64 * 50 * MS;
            assert_eq!(clock.taken_ns(fix, fix + late_ms * MS, false), fix);
        }
    }

    #[test]
    fn a_fix_clock_that_is_off_is_placed_by_its_least_offset() {
        let mut behind = PoseClock::new();
        assert_eq!(behind.taken_ns(1_000 * MS, 6_300 * MS, false), 6_300 * MS);
        assert_eq!(behind.taken_ns(1_050 * MS, 6_170 * MS, false), 6_170 * MS);
        assert_eq!(
            behind.taken_ns(1_100 * MS, 6_400 * MS, false),
            6_220 * MS,
            "a late delivery keeps the least offset seen"
        );
        for step in 0..WINDOW as i64 - 2 {
            let fix = 1_150 * MS + step * 50 * MS;
            assert_eq!(
                behind.taken_ns(fix, fix + 5_200 * MS, false),
                fix + 5_120 * MS
            );
        }
        let fix = 20_000 * MS;
        assert_eq!(
            behind.taken_ns(fix, fix + 5_200 * MS, false),
            fix + 5_200 * MS,
            "an offset older than the window is forgotten"
        );
        let mut ahead = PoseClock::new();
        assert_eq!(ahead.taken_ns(10_000 * MS, 8_100 * MS, false), 8_100 * MS);
        assert_eq!(ahead.taken_ns(10_050 * MS, 8_400 * MS, false), 8_150 * MS);
    }

    #[test]
    fn a_synced_fix_is_taken_at_its_word_whatever_its_delay() {
        let mut clock = PoseClock::new();
        for (step, late_ms) in [900, 2_500, 601, 40, -3].into_iter().enumerate() {
            let fix = 1_000 * MS + step as i64 * 50 * MS;
            assert_eq!(clock.taken_ns(fix, fix + late_ms * MS, true), fix);
        }
    }

    #[test]
    fn a_synced_fix_forgets_what_the_sources_own_clock_showed() {
        let mut clock = PoseClock::new();
        assert_eq!(clock.taken_ns(9_000 * MS, 5_400 * MS, false), 5_400 * MS);
        assert_eq!(clock.taken_ns(5_450 * MS, 5_500 * MS, true), 5_450 * MS);
        assert_eq!(
            clock.taken_ns(5_500 * MS, 5_560 * MS, false),
            5_500 * MS,
            "the hour it ran ahead is gone"
        );
    }

    #[test]
    fn a_delay_near_the_limit_does_not_flip_the_clock() {
        let mut clock = PoseClock::new();
        let late = |clock: &mut PoseClock, fix_ms: i64, late_ms: i64| {
            clock.taken_ns(fix_ms * MS, (fix_ms + late_ms) * MS, false) - fix_ms * MS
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
                clock.taken_ns(fix, fix + late * MS, false) - fix
            })
            .collect();
        assert!(mapped[10..].iter().all(|&offset| offset == 5_050 * MS));
    }
}
