use std::collections::{HashSet, VecDeque};

/// Frames one window tells apart unless its owner asks for more.
const MOST_SEEN: usize = 64;
const FNV_OFFSET: u64 = 0xCBF2_9CE4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01B3;

/// A frame's length and FNV-1a hash: what tells two frames apart without keeping either.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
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
/// A busier channel than its room allows for forgets its oldest frame first.
pub struct RecentFrames {
    window: u64,
    clock: u64,
    most: usize,
    order: VecDeque<(u64, Digest)>,
    seen: HashSet<Digest>,
}

impl RecentFrames {
    #[must_use]
    pub fn new(window: u64) -> Self {
        Self::holding(window, MOST_SEEN)
    }

    /// Room for `most` frames. The set holds twice that: a hash table more than half full
    /// grows, where a roomier one clears its removed entries in place.
    #[must_use]
    pub fn holding(window: u64, most: usize) -> Self {
        let most = most.max(1);
        Self {
            window,
            clock: 0,
            most,
            order: VecDeque::with_capacity(most),
            seen: HashSet::with_capacity(2 * most),
        }
    }

    pub fn advance(&mut self, samples: usize) {
        self.clock += samples as u64;
        while let Some(&(at, _)) = self.order.front()
            && self.clock.saturating_sub(at) >= self.window
        {
            self.forget_oldest();
        }
    }

    fn forget_oldest(&mut self) {
        if let Some((_, digest)) = self.order.pop_front() {
            self.seen.remove(&digest);
        }
    }

    /// True the first time `frame` turns up inside the window, which it then remembers.
    pub fn first(&mut self, frame: &[u8]) -> bool {
        let digest = Digest::of(frame);
        if self.seen.contains(&digest) {
            return false;
        }
        if self.order.len() == self.most {
            self.forget_oldest();
        }
        self.order.push_back((self.clock, digest));
        self.seen.insert(digest)
    }

    pub fn clear(&mut self) {
        self.order.clear();
        self.seen.clear();
    }
}
