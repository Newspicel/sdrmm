/// The phone's clock: the system's, or one a test sets off it by a fixed amount.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PhoneClock {
    ahead_us: i64,
}

impl PhoneClock {
    #[must_use]
    pub const fn system() -> Self {
        Self { ahead_us: 0 }
    }

    /// The system's clock, `ahead_us` ahead.
    #[must_use]
    pub const fn ahead_by(ahead_us: i64) -> Self {
        Self { ahead_us }
    }

    /// Microseconds since the Unix epoch.
    #[must_use]
    pub fn now_us(self) -> i64 {
        jiff::Timestamp::now()
            .as_microsecond()
            .saturating_add(self.ahead_us)
    }

    #[must_use]
    pub fn now_ms(self) -> i64 {
        self.now_us().div_euclid(1_000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clock_set_ahead_reads_that_much_later() {
        const HOUR_US: i64 = 3_600_000_000;
        let before = PhoneClock::system().now_us();
        let ahead = PhoneClock::ahead_by(HOUR_US).now_us();
        let behind = PhoneClock::ahead_by(-HOUR_US).now_ms();
        let after = PhoneClock::system().now_us();
        assert!((before + HOUR_US..=after + HOUR_US).contains(&ahead));
        assert!(((before - HOUR_US) / 1_000..=(after - HOUR_US) / 1_000).contains(&behind));
        assert_eq!(PhoneClock::default(), PhoneClock::system());
    }
}
