//! Frames no lane mended, counted once.

/// Frames whose FCS no repair mended, keyed by their first `KEY` bytes. AFSK runs several
/// lanes and each hears every frame, so a failure counts once, and only when no lane decoded a
/// frame with the same key within `settle` samples. It holds at most `KEPT` frames of each, so
/// it never allocates once made; a failure past that counts at once.
#[derive(Debug)]
pub struct Unmended<const KEY: usize> {
    settle: u64,
    clock: u64,
    heard: Vec<(u64, [u8; KEY])>,
    pending: Vec<(u64, [u8; KEY])>,
    overflow: u32,
}

const KEPT: usize = 64;

impl<const KEY: usize> Unmended<KEY> {
    #[must_use]
    pub fn new(settle: u64) -> Self {
        Self {
            settle,
            clock: 0,
            heard: Vec::with_capacity(KEPT),
            pending: Vec::with_capacity(KEPT),
            overflow: 0,
        }
    }

    /// Moves the clock on and returns how many failures waited out their time unmended.
    pub fn advance(&mut self, samples: usize) -> u32 {
        self.clock = self.clock.saturating_add(samples as u64);
        let (clock, settle) = (self.clock, self.settle);
        self.heard
            .retain(|(at, _)| clock.saturating_sub(*at) < settle);
        let before = self.pending.len();
        self.pending
            .retain(|(at, _)| clock.saturating_sub(*at) < settle);
        let settled = u32::try_from(before - self.pending.len()).unwrap_or(u32::MAX);
        settled.saturating_add(std::mem::take(&mut self.overflow))
    }

    /// A lane decoded `frame`: a failure with its key was another lane's miss.
    pub fn decoded(&mut self, frame: &[u8]) {
        let Some(key) = key::<KEY>(frame) else {
            return;
        };
        self.pending.retain(|(_, seen)| *seen != key);
        if self.heard.len() < KEPT {
            self.heard.push((self.clock, key));
        }
    }

    /// A lane could not mend `frame`.
    pub fn failed(&mut self, frame: &[u8]) {
        let Some(key) = key::<KEY>(frame) else {
            return;
        };
        let known = self.heard.iter().any(|(_, seen)| *seen == key)
            || self.pending.iter().any(|(_, seen)| *seen == key);
        if known {
            return;
        }
        if self.pending.len() < KEPT {
            self.pending.push((self.clock, key));
        } else {
            self.overflow = self.overflow.saturating_add(1);
        }
    }
}

fn key<const KEY: usize>(frame: &[u8]) -> Option<[u8; KEY]> {
    frame.get(..KEY)?.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::Unmended;

    #[test]
    fn a_failure_counts_once_and_only_when_no_lane_mended_it() {
        let mut votes = Unmended::<2>::new(10);
        votes.failed(&[1, 2, 9]);
        votes.failed(&[1, 2, 8]);
        votes.failed(&[3, 4, 9]);
        votes.decoded(&[3, 4, 7]);
        assert_eq!(votes.advance(9), 0);
        assert_eq!(votes.advance(1), 1);
        votes.decoded(&[5, 6]);
        votes.failed(&[5, 6]);
        assert_eq!(votes.advance(10), 0);
    }
}
