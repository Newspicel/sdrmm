use std::ops::{Add, AddAssign};

/// Samples lost before a block: those the transport counted and those it could only guess.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BlockGap {
    pub exact: u64,
    pub estimated: u64,
}

impl BlockGap {
    #[must_use]
    pub fn from_bytes(exact: u64, estimated: u64, bytes_per_sample: u64) -> Self {
        let width = bytes_per_sample.max(1);
        Self {
            exact: exact.div_ceil(width),
            estimated: estimated.div_ceil(width),
        }
    }

    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.exact == 0 && self.estimated == 0
    }
}

impl Add for BlockGap {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self {
            exact: self.exact.saturating_add(other.exact),
            estimated: self.estimated.saturating_add(other.estimated),
        }
    }
}

impl AddAssign for BlockGap {
    fn add_assign(&mut self, other: Self) {
        *self = *self + other;
    }
}

/// What a transport lost just before one block. The capture books every variant the same way
/// for every driver, so a loss a driver reports cannot be dropped, logged only or booked late.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[must_use]
pub enum Loss {
    #[default]
    None,
    /// Samples the transport counted or estimated.
    Samples(BlockGap),
    /// Whole transfers, each guessed at the length of the block after them.
    Transfers(u64),
    /// A loss the transport flags but cannot size.
    Unsized,
}

impl Loss {
    pub const fn exact(samples: u64) -> Self {
        Self::samples(BlockGap {
            exact: samples,
            estimated: 0,
        })
    }

    pub const fn estimated(samples: u64) -> Self {
        Self::samples(BlockGap {
            exact: 0,
            estimated: samples,
        })
    }

    pub const fn samples(gap: BlockGap) -> Self {
        if gap.is_empty() {
            Self::None
        } else {
            Self::Samples(gap)
        }
    }

    pub const fn transfers(count: u64) -> Self {
        if count == 0 {
            Self::None
        } else {
            Self::Transfers(count)
        }
    }

    /// This loss, or an unsized one when the transport flagged a loss nothing else showed.
    pub const fn or_flagged(self, flagged: bool) -> Self {
        match self {
            Self::None if flagged => Self::Unsized,
            other => other,
        }
    }

    /// True when something was lost, so the samples either side of the block do not join.
    #[must_use]
    pub const fn is_loss(self) -> bool {
        match self {
            Self::None | Self::Transfers(0) => false,
            Self::Samples(gap) => !gap.is_empty(),
            Self::Transfers(_) | Self::Unsized => true,
        }
    }
}

/// A sequence number that wraps around its range.
pub trait Counter: Copy {
    /// A number at least this far ahead of the expected one is read as behind it.
    const HALF: u64;

    /// How far `self` is ahead of `expected`, modulo the counter's range.
    fn ahead_of(self, expected: Self) -> u64;

    #[must_use]
    fn advanced(self, by: u64) -> Self;
}

impl Counter for u32 {
    const HALF: u64 = 1 << 31;

    fn ahead_of(self, expected: Self) -> u64 {
        u64::from(self.wrapping_sub(expected))
    }

    fn advanced(self, by: u64) -> Self {
        self.wrapping_add(by as Self)
    }
}

impl Counter for u64 {
    const HALF: Self = 1 << 63;

    fn ahead_of(self, expected: Self) -> u64 {
        self.wrapping_sub(expected)
    }

    fn advanced(self, by: u64) -> Self {
        self.wrapping_add(by)
    }
}

/// Where a numbered message falls in its sequence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Sequenced {
    /// The first message: nothing before it counts as lost.
    First,
    Next,
    /// This many numbers were skipped before the message.
    Skipped(u64),
    /// On an ordered link, a number that repeats or runs back: the sender restarted its count.
    Restarted,
    /// On a link that reorders, a message that arrived after later ones. The caller drops it.
    Late,
    /// A skip longer than the link ever loses. The sequence did not move.
    Wild(u64),
}

/// Follows a sender's message or sample numbers and counts the numbers it skipped.
#[derive(Clone, Copy, Debug)]
pub struct SequenceGap<T> {
    expected: Option<T>,
    reorders: bool,
    max_skip: u64,
}

impl<T: Counter> SequenceGap<T> {
    /// A link that delivers in order, such as TCP: a number behind the expected one restarts.
    #[must_use]
    pub const fn ordered() -> Self {
        Self {
            expected: None,
            reorders: false,
            max_skip: u64::MAX,
        }
    }

    /// A link that may reorder, such as UDP: a number behind the expected one is late.
    #[must_use]
    pub const fn reordering() -> Self {
        Self {
            expected: None,
            reorders: true,
            max_skip: u64::MAX,
        }
    }

    /// Refuses a skip longer than `max_skip` numbers as `Sequenced::Wild`.
    #[must_use]
    pub const fn within(mut self, max_skip: u64) -> Self {
        self.max_skip = max_skip;
        self
    }

    /// Places a message numbered `number` that covers `span` numbers.
    pub fn place(&mut self, number: T, span: u64) -> Sequenced {
        let next = number.advanced(span);
        let Some(expected) = self.expected else {
            self.expected = Some(next);
            return Sequenced::First;
        };
        let ahead = number.ahead_of(expected);
        if ahead >= T::HALF {
            if self.reorders {
                return Sequenced::Late;
            }
            self.expected = Some(next);
            return Sequenced::Restarted;
        }
        if ahead > self.max_skip {
            return Sequenced::Wild(ahead);
        }
        self.expected = Some(next);
        if ahead == 0 {
            Sequenced::Next
        } else {
            Sequenced::Skipped(ahead)
        }
    }
}

/// Where a block's first time stamp falls against the end of the block before it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stamped {
    /// No earlier block to measure against, or no step to measure with.
    First,
    InStep,
    /// This many samples are missing before the block.
    Ahead(u64),
    /// The stamps ran back: the block overlaps the one before it.
    Behind,
}

/// Follows the time stamps a transport puts on each block and counts the samples between them.
#[derive(Clone, Copy, Debug, Default)]
pub struct TimestampGap {
    end: Option<f64>,
}

impl TimestampGap {
    /// Places a block of `count` samples, the first stamped `start` and each `per_sample` after
    /// the one before. A step that is not a positive finite number forgets the reference.
    pub fn step(&mut self, start: f64, count: u64, per_sample: f64) -> Stamped {
        if !(per_sample.is_finite() && per_sample > 0.0 && start.is_finite()) {
            self.end = None;
            return Stamped::First;
        }
        let Some(previous) = self.end.replace(start + count as f64 * per_sample) else {
            return Stamped::First;
        };
        let gap = start - previous;
        if gap > per_sample / 2.0 {
            Stamped::Ahead((gap / per_sample).round() as u64)
        } else if gap < -per_sample / 2.0 {
            Stamped::Behind
        } else {
            Stamped::InStep
        }
    }

    /// The samples the stamps show missing before the block, as an estimate, or an unsized loss
    /// when the transport `flagged` one the stamps do not show.
    pub fn place(&mut self, start: f64, count: u64, per_sample: f64, flagged: bool) -> Loss {
        let shown = match self.step(start, count, per_sample) {
            Stamped::Ahead(samples) => Loss::estimated(samples),
            Stamped::First | Stamped::InStep | Stamped::Behind => Loss::None,
        };
        shown.or_flagged(flagged)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type SequenceCase = (
        &'static str,
        SequenceGap<u32>,
        &'static [(u32, u64)],
        Sequenced,
    );
    type StampCase = (&'static str, &'static [(f64, u64)], f64, bool, Loss);

    fn gap(exact: u64, estimated: u64) -> BlockGap {
        BlockGap { exact, estimated }
    }

    #[test]
    fn a_part_sample_of_missing_bytes_rounds_up() {
        assert_eq!(BlockGap::from_bytes(5, 8, 4), gap(2, 2));
        assert_eq!(BlockGap::from_bytes(3, 0, 0), gap(3, 0));
    }

    #[test]
    fn gaps_add_part_by_part_and_saturate() {
        assert_eq!(gap(1, 2) + gap(3, 4), gap(4, 6));
        let mut total = gap(u64::MAX, 0);
        total += gap(1, 1);
        assert_eq!(total, gap(u64::MAX, 1));
    }

    #[test]
    fn an_empty_loss_is_no_loss() {
        assert_eq!(Loss::exact(0), Loss::None);
        assert_eq!(Loss::estimated(0), Loss::None);
        assert_eq!(Loss::transfers(0), Loss::None);
        assert_eq!(Loss::samples(BlockGap::default()), Loss::None);
        assert!(!Loss::Samples(BlockGap::default()).is_loss());
        assert!(!Loss::Transfers(0).is_loss());
        assert!(Loss::exact(1).is_loss());
        assert!(Loss::transfers(1).is_loss());
        assert!(Loss::Unsized.is_loss());
    }

    #[test]
    fn a_flag_is_unsized_only_when_nothing_sized_the_loss() {
        assert_eq!(Loss::None.or_flagged(false), Loss::None);
        assert_eq!(Loss::None.or_flagged(true), Loss::Unsized);
        assert_eq!(Loss::estimated(3).or_flagged(true), Loss::estimated(3));
    }

    #[test]
    fn a_sequence_counts_the_numbers_it_skipped() {
        let ordered = SequenceGap::<u32>::ordered;
        let reordering = SequenceGap::<u32>::reordering;
        let cases: [SequenceCase; 9] = [
            ("first", ordered(), &[(9, 1)], Sequenced::First),
            ("next", ordered(), &[(4, 1), (5, 1)], Sequenced::Next),
            ("gap", ordered(), &[(4, 1), (8, 1)], Sequenced::Skipped(3)),
            (
                "span",
                ordered(),
                &[(0, 10), (15, 10)],
                Sequenced::Skipped(5),
            ),
            (
                "wrap",
                ordered(),
                &[(u32::MAX, 1), (1, 1)],
                Sequenced::Skipped(1),
            ),
            ("repeat", ordered(), &[(7, 1), (7, 1)], Sequenced::Restarted),
            (
                "restart",
                ordered(),
                &[(500, 1), (0, 1)],
                Sequenced::Restarted,
            ),
            (
                "late",
                reordering(),
                &[(100, 10), (50, 10)],
                Sequenced::Late,
            ),
            (
                "wild",
                reordering().within(1_000),
                &[(0, 10), (2_000, 10)],
                Sequenced::Wild(1_990),
            ),
        ];
        for (name, mut sequence, numbers, expected) in cases {
            let placed = numbers
                .iter()
                .map(|&(number, span)| sequence.place(number, span))
                .last();
            assert_eq!(placed, Some(expected), "{name}");
        }
    }

    #[test]
    fn a_restart_follows_the_new_count_and_a_late_or_wild_number_does_not_move_it() {
        let mut ordered = SequenceGap::<u32>::ordered();
        ordered.place(500, 1);
        ordered.place(0, 1);
        assert_eq!(ordered.place(1, 1), Sequenced::Next);

        let mut reordering = SequenceGap::<u64>::reordering().within(100);
        reordering.place(100, 10);
        assert_eq!(reordering.place(50, 10), Sequenced::Late);
        assert_eq!(reordering.place(10_000, 10), Sequenced::Wild(9_890));
        assert_eq!(reordering.place(110, 10), Sequenced::Next);
    }

    #[test]
    fn a_wide_counter_wraps_too() {
        let mut sequence = SequenceGap::<u64>::reordering();
        assert_eq!(sequence.place(u64::MAX, 1), Sequenced::First);
        assert_eq!(sequence.place(0, 1), Sequenced::Next);
    }

    #[test]
    fn time_stamps_place_each_block_against_the_last() {
        let cases: [StampCase; 7] = [
            ("first", &[(5.0, 10)], 1.0, false, Loss::None),
            ("aligned", &[(0.0, 10), (10.0, 10)], 1.0, false, Loss::None),
            ("jitter", &[(0.0, 10), (10.4, 10)], 1.0, false, Loss::None),
            (
                "gap",
                &[(0.0, 10), (13.0, 10)],
                1.0,
                false,
                Loss::estimated(3),
            ),
            (
                "flagged gap",
                &[(0.0, 10), (13.0, 10)],
                1.0,
                true,
                Loss::estimated(3),
            ),
            (
                "flagged but aligned",
                &[(0.0, 10), (10.0, 10)],
                1.0,
                true,
                Loss::Unsized,
            ),
            (
                "non-finite step",
                &[(0.0, 10), (1e6, 10)],
                f64::INFINITY,
                false,
                Loss::None,
            ),
        ];
        for (name, blocks, per_sample, flagged, expected) in cases {
            let mut stamps = TimestampGap::default();
            let placed = blocks
                .iter()
                .map(|&(start, count)| stamps.place(start, count, per_sample, flagged))
                .last();
            assert_eq!(placed, Some(expected), "{name}");
        }
    }

    #[test]
    fn stamps_that_run_back_are_an_overlap_not_a_loss() {
        let mut stamps = TimestampGap::default();
        assert_eq!(stamps.step(1_000.0, 512, 1.0), Stamped::First);
        assert_eq!(stamps.step(1_512.0, 512, 1.0), Stamped::InStep);
        assert_eq!(stamps.step(10.0, 512, 1.0), Stamped::Behind);
        assert_eq!(stamps.step(522.0, 512, 1.0), Stamped::InStep);
    }

    #[test]
    fn a_step_that_becomes_known_starts_a_fresh_reference() {
        let mut stamps = TimestampGap::default();
        stamps.step(0.0, 10, 0.0);
        assert_eq!(stamps.step(500.0, 10, 2.0), Stamped::First);
        assert_eq!(stamps.step(530.0, 10, 2.0), Stamped::Ahead(5));
    }
}
