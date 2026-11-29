use std::time::{Duration, Instant};

/// How late a block may be and still count as on time; above what a sleeping thread overshoots.
const TOLERANCE: Duration = Duration::from_millis(30);
const MAX_CUSHION: Duration = Duration::from_secs(2);
/// How much of a stall the cushion is made to cover, so the next one like it passes unheard.
const HEADROOM: f64 = 1.5;
/// The schedule runs this much fast, so a sender whose clock is ahead of ours cannot pile up
/// samples without end.
const CREEP: f64 = 50e-6;
/// How often the schedule gives up the lateness every block since had in common.
const SETTLE: Duration = Duration::from_secs(1);

/// Hands blocks on at the rate they were sampled at. A network delivers a stream in bursts, and
/// what reads it expects a radio's steady flow, so after a stall the blocks are held back by a
/// cushion that covers the next one. A stream that never stalls is passed straight through.
///
/// A block that is a little late is handed on at once and the schedule stays, so the backlog a
/// coarse sleep leaves behind is caught up. Only the lateness every block of the last second
/// shared moves the schedule: that is a sender whose clock runs slow, not a backlog.
#[derive(Debug, Default)]
pub struct Pacer {
    due: Option<Instant>,
    cushion: Duration,
    shared_lateness: Option<Duration>,
    settle_at: Option<Instant>,
}

impl Pacer {
    /// How long the block that arrived at `now`, `span` of samples long, waits before it is
    /// handed on.
    pub fn admit(&mut self, now: Instant, span: Duration) -> Duration {
        let due = self.due.unwrap_or(now);
        let late = now.saturating_duration_since(due);
        let schedule = if late > TOLERANCE {
            self.cushion = self.cushion.max(late.mul_f64(HEADROOM)).min(MAX_CUSHION);
            self.shared_lateness = None;
            now + self.cushion
        } else {
            due + self.settled(now, late)
        };
        self.due = Some(schedule + span.mul_f64(1.0 - CREEP));
        schedule.saturating_duration_since(now)
    }

    fn settled(&mut self, now: Instant, late: Duration) -> Duration {
        let shared = self.shared_lateness.map_or(late, |shared| shared.min(late));
        self.shared_lateness = Some(shared);
        if self.settle_at.is_some_and(|at| now < at) {
            return Duration::ZERO;
        }
        self.settle_at = Some(now + SETTLE);
        self.shared_lateness = None;
        shared
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLOCK: Duration = Duration::from_millis(10);

    fn ms(millis: u64) -> Duration {
        Duration::from_millis(millis)
    }

    fn near(waited: Duration, expected: Duration) -> bool {
        waited.abs_diff(expected) < ms(1)
    }

    #[test]
    fn a_steady_stream_is_passed_straight_through() {
        let start = Instant::now();
        let mut pacer = Pacer::default();
        for block in 0..100 {
            let wait = pacer.admit(start + BLOCK * block, BLOCK);
            assert!(wait < ms(1), "block {block} waited {wait:?}");
        }
    }

    #[test]
    fn a_burst_is_spread_over_the_time_it_was_sampled_in() {
        let start = Instant::now();
        let mut pacer = Pacer::default();
        let waits: Vec<Duration> = (0..4).map(|_| pacer.admit(start, BLOCK)).collect();
        assert_eq!(waits[0], Duration::ZERO);
        for (block, wait) in waits.iter().enumerate().skip(1) {
            let spread = BLOCK * block as u32;
            assert!(near(*wait, spread), "block {block} waited {wait:?}");
        }
    }

    #[test]
    fn a_stall_buys_a_cushion_that_covers_the_next_one() {
        let start = Instant::now();
        let mut pacer = Pacer::default();
        pacer.admit(start, BLOCK);
        let stalled = start + BLOCK + ms(200);
        let held = pacer.admit(stalled, BLOCK);
        assert!(near(held, ms(300)), "{held:?}");
        let burst = pacer.admit(stalled, BLOCK);
        assert!(burst > ms(309), "the backlog queues behind the cushion");
        let after_another_stall = stalled + ms(250);
        assert!(
            pacer.admit(after_another_stall, BLOCK) > ms(60),
            "a stall inside the cushion is not heard"
        );
    }

    #[test]
    fn a_little_lateness_is_followed_without_a_cushion() {
        let start = Instant::now();
        let mut pacer = Pacer::default();
        pacer.admit(start, BLOCK);
        assert_eq!(pacer.admit(start + BLOCK + ms(20), BLOCK), Duration::ZERO);
        assert_eq!(
            pacer.admit(start + BLOCK * 2 + ms(20), BLOCK),
            Duration::ZERO
        );
    }

    #[test]
    fn a_sleep_coarser_than_a_block_does_not_slow_the_stream() {
        const SHORT_BLOCK: Duration = Duration::from_millis(3);
        const COARSE_SLEEP: Duration = Duration::from_millis(16);
        const BLOCKS: u32 = 2_000;
        let start = Instant::now();
        let mut now = start;
        let mut pacer = Pacer::default();
        for _ in 0..BLOCKS {
            let wait = pacer.admit(now, SHORT_BLOCK);
            now += if wait.is_zero() {
                Duration::from_micros(50)
            } else {
                wait.max(COARSE_SLEEP)
            };
        }
        let sampled = SHORT_BLOCK * BLOCKS;
        let taken = now - start;
        assert!(
            taken < sampled.mul_f64(1.02),
            "{sampled:?} of samples took {taken:?}"
        );
        assert!(taken > sampled.mul_f64(0.98), "handed on early: {taken:?}");
    }

    #[test]
    fn a_sender_whose_clock_runs_slow_is_followed_without_a_cushion() {
        let slow = BLOCK.mul_f64(1.0 + 200e-6);
        let start = Instant::now();
        let mut pacer = Pacer::default();
        for block in 0..60_000 {
            let wait = pacer.admit(start + slow * block, BLOCK);
            assert_eq!(wait, Duration::ZERO, "block {block}");
        }
        assert_eq!(pacer.cushion, Duration::ZERO);
    }

    #[test]
    fn the_cushion_never_grows_past_its_limit() {
        let start = Instant::now();
        let mut pacer = Pacer::default();
        pacer.admit(start, BLOCK);
        let held = pacer.admit(start + Duration::from_secs(60), BLOCK);
        assert_eq!(held, MAX_CUSHION);
    }
}
