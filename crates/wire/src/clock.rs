use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

const WINDOW: usize = 16;

/// One two-way time exchange in microseconds since the Unix epoch: `sent_us` on the asker's
/// clock, the other two on the answerer's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ClockReply {
    pub sent_us: i64,
    pub received_us: i64,
    pub replied_us: i64,
}

/// What added to the asker's clock reads the answerer's, as far as an exchange can tell: the
/// way out cannot have taken less than no time, nor the way back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockSample {
    pub least_us: i64,
    pub most_us: i64,
}

impl ClockSample {
    #[must_use]
    pub const fn offset_us(self) -> i64 {
        self.least_us.midpoint(self.most_us)
    }

    /// The time on the wire, there and back. Half of it bounds the error of the offset.
    #[must_use]
    pub const fn delay_us(self) -> i64 {
        self.most_us.saturating_sub(self.least_us)
    }

    const fn within(self, other: Self) -> Self {
        Self {
            least_us: if self.least_us > other.least_us {
                self.least_us
            } else {
                other.least_us
            },
            most_us: if self.most_us < other.most_us {
                self.most_us
            } else {
                other.most_us
            },
        }
    }
}

impl ClockReply {
    /// Reads the exchange whose answer came back at `returned_us` on the asker's clock. None
    /// when the stamps cannot be one exchange.
    #[must_use]
    pub fn sample(&self, returned_us: i64) -> Option<ClockSample> {
        let most_us = self.received_us.checked_sub(self.sent_us)?;
        let least_us = self.replied_us.checked_sub(returned_us)?;
        let held = self.replied_us.checked_sub(self.received_us)?;
        (held >= 0 && least_us <= most_us).then_some(ClockSample { least_us, most_us })
    }
}

/// The answerer's clock as the last exchanges bound it together: the quickest way out and the
/// quickest way back need not be one exchange, so jitter one way does not spoil the other.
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

    /// Takes a sample. One the others leave no room for says a clock was set, so they go.
    pub fn push(&mut self, sample: ClockSample) {
        let room = self.bounds().map(|held| held.within(sample));
        if room.is_some_and(|room| room.least_us > room.most_us) {
            *self = Self::new();
        }
        self.samples[self.next] = Some(sample);
        self.next = (self.next + 1) % WINDOW;
    }

    /// What every exchange held allows.
    #[must_use]
    pub fn bounds(&self) -> Option<ClockSample> {
        self.samples
            .iter()
            .flatten()
            .copied()
            .reduce(ClockSample::within)
    }

    #[must_use]
    pub fn offset_us(&self) -> Option<i64> {
        self.bounds().map(ClockSample::offset_us)
    }

    #[must_use]
    pub fn is_full(&self) -> bool {
        self.samples.iter().all(Option::is_some)
    }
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

    fn taken(ahead_us: i64, out_us: i64, back_us: i64) -> ClockSample {
        exchange(ahead_us, 0, out_us, back_us).expect("one exchange")
    }

    #[test]
    fn an_even_exchange_finds_the_offset_at_any_distance() {
        for ahead_us in [0, 5_000_000, -5_000_000, HOUR_US, -HOUR_US] {
            let sample = exchange(ahead_us, 1_000, 20_000, 20_000).expect("one exchange");
            assert_eq!(sample.offset_us(), ahead_us);
            assert_eq!(sample.delay_us(), 40_000);
        }
    }

    #[test]
    fn an_uneven_exchange_is_off_by_half_the_difference() {
        let sample = exchange(HOUR_US, 1_000, 30_000, 10_000).expect("one exchange");
        assert_eq!(sample.offset_us(), HOUR_US + 10_000);
        assert_eq!(sample.delay_us(), 40_000);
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
    fn the_filter_joins_the_quickest_way_out_with_the_quickest_way_back() {
        let mut filter = ClockFilter::new();
        assert_eq!(filter.offset_us(), None);
        filter.push(taken(HOUR_US, 20_000, 150_000));
        assert_eq!(filter.offset_us(), Some(HOUR_US - 65_000));
        filter.push(taken(HOUR_US, 90_000, 22_000));
        assert_eq!(
            filter.offset_us(),
            Some(HOUR_US - 1_000),
            "neither exchange was quick both ways"
        );
        assert_eq!(filter.bounds().map(ClockSample::delay_us), Some(42_000));
        assert!(!filter.is_full());
        for _ in 0..WINDOW - 2 {
            filter.push(taken(HOUR_US, 60_000, 60_000));
        }
        assert_eq!(filter.offset_us(), Some(HOUR_US - 1_000));
        assert!(filter.is_full());
        filter.push(taken(HOUR_US, 60_000, 60_000));
        assert_eq!(
            filter.offset_us(),
            Some(HOUR_US + 19_000),
            "the quick way out is forgotten a window later"
        );
        filter.push(taken(HOUR_US, 60_000, 60_000));
        assert_eq!(filter.offset_us(), Some(HOUR_US));
    }

    #[test]
    fn a_clock_that_was_set_starts_the_filter_again() {
        let mut filter = ClockFilter::new();
        for _ in 0..WINDOW {
            filter.push(taken(HOUR_US, 2_000, 2_000));
        }
        filter.push(taken(HOUR_US + 250_000, 30_000, 30_000));
        assert_eq!(filter.offset_us(), Some(HOUR_US + 250_000));
        assert!(!filter.is_full());
    }
}
