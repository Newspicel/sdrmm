use super::LevelSample;

/// How many levels wait at once. One more and the oldest gives up.
const PENDING_CAPACITY: usize = 64;

/// Levels heard before the heading they were heard at has come in, oldest first.
pub(super) struct Pending {
    t: [f64; PENDING_CAPACITY],
    level: [f32; PENDING_CAPACITY],
    start: usize,
    len: usize,
}

impl Pending {
    pub(super) const fn new() -> Self {
        Self {
            t: [0.0; PENDING_CAPACITY],
            level: [0.0; PENDING_CAPACITY],
            start: 0,
            len: 0,
        }
    }

    pub(super) const fn clear(&mut self) {
        self.start = 0;
        self.len = 0;
    }

    /// Whether the oldest level had to make room.
    pub(super) const fn push(&mut self, sample: LevelSample) -> bool {
        let full = self.len == PENDING_CAPACITY;
        if full {
            self.pop();
        }
        let slot = (self.start + self.len) % PENDING_CAPACITY;
        self.t[slot] = sample.t_s;
        self.level[slot] = sample.level_db;
        self.len += 1;
        full
    }

    pub(super) const fn pop(&mut self) {
        if self.len > 0 {
            self.start = (self.start + 1) % PENDING_CAPACITY;
            self.len -= 1;
        }
    }

    pub(super) fn oldest(&self) -> Option<LevelSample> {
        (self.len > 0).then(|| self.at(self.start))
    }

    pub(super) fn newest(&self) -> Option<LevelSample> {
        let last = self.len.checked_sub(1)?;
        Some(self.at((self.start + last) % PENDING_CAPACITY))
    }

    const fn at(&self, slot: usize) -> LevelSample {
        LevelSample {
            t_s: self.t[slot],
            level_db: self.level[slot],
        }
    }
}
