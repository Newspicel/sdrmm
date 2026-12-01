/// Frames one window tells apart at most; a busier channel forgets its oldest first.
const MOST_SEEN: usize = 64;
const FNV_OFFSET: u64 = 0xCBF2_9CE4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01B3;

/// A frame's length and FNV-1a hash: what tells two frames apart without keeping either.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Digest {
    len: usize,
    hash: u64,
}

impl Digest {
    fn of(frame: &[u8]) -> Self {
        let hash = frame.iter().fold(FNV_OFFSET, |hash, &byte| {
            (hash ^ u64::from(byte)).wrapping_mul(FNV_PRIME)
        });
        Self {
            len: frame.len(),
            hash,
        }
    }
}

/// Frames heard within the last `window` samples, to pass each transmission on once. It keeps
/// a digest of each frame in room held from the start, so remembering one allocates nothing.
pub struct RecentFrames {
    window: u64,
    clock: u64,
    seen: Vec<(u64, Digest)>,
}

impl RecentFrames {
    #[must_use]
    pub fn new(window: u64) -> Self {
        Self {
            window,
            clock: 0,
            seen: Vec::with_capacity(MOST_SEEN),
        }
    }

    pub fn advance(&mut self, samples: usize) {
        self.clock += samples as u64;
        let (clock, window) = (self.clock, self.window);
        self.seen
            .retain(|(at, _)| clock.saturating_sub(*at) < window);
    }

    /// True the first time `frame` turns up inside the window, which it then remembers.
    pub fn first(&mut self, frame: &[u8]) -> bool {
        let digest = Digest::of(frame);
        if self.seen.iter().any(|(_, seen)| *seen == digest) {
            return false;
        }
        if self.seen.len() == MOST_SEEN {
            self.seen.remove(0);
        }
        self.seen.push((self.clock, digest));
        true
    }

    pub fn clear(&mut self) {
        self.seen.clear();
    }
}
