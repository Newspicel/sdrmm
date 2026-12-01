//! What a decoder lost: frames it rejected and input it skipped.

use std::ops::{Add, AddAssign};

/// Rejected frames and skipped blocks, each saturating at `u32::MAX`. It only grows, so a count
/// kept in one can never be stored back smaller.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    rejected: u32,
    skipped: u32,
}

impl Tally {
    #[must_use]
    pub const fn new(rejected: u32, skipped: u32) -> Self {
        Self { rejected, skipped }
    }

    #[must_use]
    pub const fn rejected(self) -> u32 {
        self.rejected
    }

    #[must_use]
    pub const fn skipped(self) -> u32 {
        self.skipped
    }

    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.rejected == 0 && self.skipped == 0
    }

    pub const fn reject(&mut self, count: u32) {
        self.rejected = self.rejected.saturating_add(count);
    }

    pub const fn skip(&mut self, count: u32) {
        self.skipped = self.skipped.saturating_add(count);
    }
}

impl AddAssign for Tally {
    fn add_assign(&mut self, other: Self) {
        self.reject(other.rejected);
        self.skip(other.skipped);
    }
}

impl Add for Tally {
    type Output = Self;

    fn add(mut self, other: Self) -> Self {
        self += other;
        self
    }
}
