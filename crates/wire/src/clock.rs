use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

const WINDOW: usize = 8;

/// One two-way time exchange in microseconds since the Unix epoch: `sent_us` on the asker's
/// clock, the other two on the answerer's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ClockReply {
    pub sent_us: i64,
    pub received_us: i64,
    pub replied_us: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockSample {
    /// Added to the asker's clock, it reads the answerer's.
    pub offset_us: i64,
    /// The time on the wire, there and back. Half of it bounds the error of `offset_us`.
    pub delay_us: i64,
}

impl ClockReply {
    /// Reads the exchange whose answer came back at `returned_us` on the asker's clock. None
    /// when the stamps cannot be one exchange.
    #[must_use]
    pub fn sample(&self, returned_us: i64) -> Option<ClockSample> {
        let out = self.received_us.checked_sub(self.sent_us)?;
        let back = self.replied_us.checked_sub(returned_us)?;
        let held = self.replied_us.checked_sub(self.received_us)?;
        let delay_us = returned_us.checked_sub(self.sent_us)?.checked_sub(held)?;
        (held >= 0 && delay_us >= 0).then(|| ClockSample {
            offset_us: out.midpoint(back),
            delay_us,
        })
    }
}

/// The answerer's clock as the last exchanges show it. The one with the least delay is the
/// least bent by the wire.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClockFilter {
    samples: [Option<ClockSample>; WINDOW],
    next: usize,
}

impl ClockFilter {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            samples: [None; WINDOW],
            next: 0,
        }
    }

    /// Takes a sample. One that no delay reconciles with the best held says a clock was set,
    /// so the older ones go.
    pub fn push(&mut self, sample: ClockSample) {
        if self.best().is_some_and(|best| !agree(best, sample)) {
            *self = Self::new();
        }
        self.samples[self.next] = Some(sample);
        self.next = (self.next + 1) % WINDOW;
    }

    #[must_use]
    pub fn best(&self) -> Option<ClockSample> {
        self.samples
            .iter()
            .flatten()
            .copied()
            .min_by_key(|sample| sample.delay_us)
    }

    #[must_use]
    pub fn offset_us(&self) -> Option<i64> {
        self.best().map(|sample| sample.offset_us)
    }

    #[must_use]
    pub fn is_full(&self) -> bool {
        self.samples.iter().all(Option::is_some)
    }
}

fn agree(a: ClockSample, b: ClockSample) -> bool {
    let reach = a.delay_us.saturating_add(b.delay_us) / 2;
    a.offset_us.saturating_sub(b.offset_us).saturating_abs() <= reach
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR_US: i64 = 3_600_000_000;

    fn exchange(ahead_us: i64, sent_us: i64, out_us: i64, back_us: i64) -> Option<ClockSample> {
        let received_us = sent_us + ahead_us + out_us;
        ClockReply {
            sent_us,
            received_us,
            replied_us: received_us + 40,
        }
        .sample(sent_us + out_us + 40 + back_us)
    }

    #[test]
    fn an_even_exchange_finds_the_offset_at_any_distance() {
        for ahead_us in [0, 5_000_000, -5_000_000, HOUR_US, -HOUR_US] {
            assert_eq!(
                exchange(ahead_us, 1_000, 20_000, 20_000),
                Some(ClockSample {
                    offset_us: ahead_us,
                    delay_us: 40_000
                })
            );
        }
    }

    #[test]
    fn an_uneven_exchange_is_off_by_half_the_difference() {
        let sample = exchange(HOUR_US, 1_000, 30_000, 10_000).expect("one exchange");
        assert_eq!(sample.offset_us, HOUR_US + 10_000);
        assert_eq!(sample.delay_us, 40_000);
    }

    #[test]
    fn stamps_that_cannot_be_one_exchange_give_no_sample() {
        let backwards = ClockReply {
            sent_us: 1_000,
            received_us: 5_000,
            replied_us: 4_000,
        };
        assert_eq!(backwards.sample(2_000), None);
        let too_soon = ClockReply {
            sent_us: 1_000,
            received_us: 5_000,
            replied_us: 9_000,
        };
        assert_eq!(too_soon.sample(3_000), None);
        let overflowing = ClockReply {
            sent_us: i64::MIN,
            received_us: i64::MAX,
            replied_us: i64::MAX,
        };
        assert_eq!(overflowing.sample(0), None);
    }

    #[test]
    fn the_filter_keeps_the_exchange_with_the_least_delay() {
        let mut filter = ClockFilter::new();
        assert_eq!(filter.offset_us(), None);
        for (out_us, back_us) in [(90_000, 20_000), (21_000, 20_000), (20_000, 150_000)] {
            filter.push(exchange(HOUR_US, 0, out_us, back_us).expect("one exchange"));
        }
        assert_eq!(filter.offset_us(), Some(HOUR_US + 500));
        assert!(!filter.is_full());
        for _ in 0..5 {
            filter.push(exchange(HOUR_US, 0, 60_000, 20_000).expect("one exchange"));
        }
        assert_eq!(filter.offset_us(), Some(HOUR_US + 500));
        assert!(filter.is_full());
        for _ in 0..2 {
            filter.push(exchange(HOUR_US, 0, 60_000, 20_000).expect("one exchange"));
        }
        assert_eq!(
            filter.offset_us(),
            Some(HOUR_US + 20_000),
            "the best exchange is forgotten after eight more"
        );
    }

    #[test]
    fn a_clock_that_was_set_starts_the_filter_again() {
        let mut filter = ClockFilter::new();
        for _ in 0..8 {
            filter.push(exchange(HOUR_US, 0, 2_000, 2_000).expect("one exchange"));
        }
        filter.push(exchange(HOUR_US + 250_000, 0, 30_000, 30_000).expect("one exchange"));
        assert_eq!(filter.offset_us(), Some(HOUR_US + 250_000));
        assert!(!filter.is_full());
    }
}
