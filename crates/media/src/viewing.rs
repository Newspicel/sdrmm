use std::ops::Range;

use ffmpeg_the_third::codec::discard::Discard;

/// Coded pictures a new viewer waits for a keyframe before every picture is decoded anyway: a
/// stream refreshed in strips never sends one. About three seconds at 50 pictures a second.
const KEYFRAME_WAIT: u32 = 150;
/// The most pictures a stream may show before one coded ahead of them.
const REORDER: usize = 16;

/// What becomes of a decoded picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fate {
    Shown,
    /// Watched by nobody, or decoded from pictures that were skipped, so it only counts.
    Unseen,
    /// Counted as it was coded.
    Counted,
}

/// Which pictures a decoder decodes: every one while someone watches, else the keyframes alone,
/// which keep the errors known. A viewer who joins starts on the next keyframe, as every
/// picture before it refers to ones that were skipped. Pictures go by their number in coded
/// order, which the decoder hands back with each.
#[derive(Debug)]
pub struct Viewing {
    pub wanted: bool,
    next: usize,
    skipped: Range<usize>,
    waited: u32,
    resumed: Option<usize>,
}

impl Default for Viewing {
    fn default() -> Self {
        Self {
            wanted: true,
            next: 0,
            skipped: 0..0,
            waited: 0,
            resumed: None,
        }
    }
}

impl Viewing {
    pub const fn skipping(&self) -> bool {
        self.skipped.end == usize::MAX
    }

    /// Takes the next coded picture before it is decoded: its number, and what the decoder
    /// discards from it on when that changes.
    pub fn coded(&mut self, keyframe: bool) -> (usize, Option<Discard>) {
        let number = self.next;
        self.next += 1;
        if !self.skipping() {
            if self.wanted {
                return (number, None);
            }
            self.skipped = number..usize::MAX;
            self.resumed = None;
            self.waited = 0;
            return (number, Some(Discard::NonKey));
        }
        if !self.wanted {
            self.waited = 0;
            return (number, None);
        }
        self.waited += 1;
        if !keyframe && self.waited <= KEYFRAME_WAIT {
            return (number, None);
        }
        self.skipped.end = number;
        self.resumed = Some(number);
        (number, Some(Discard::Default))
    }

    /// Takes the decoded picture coded as `number`. Those shown before the keyframe decoding
    /// resumed on, though coded after it, refer to pictures the decoder never saw.
    pub fn decoded(&mut self, number: usize) -> Fate {
        if self.skipped.contains(&number) {
            return Fate::Counted;
        }
        if number < self.skipped.end {
            return Fate::Unseen;
        }
        if let Some(from) = self.resumed {
            if (from + 1..=from + REORDER).contains(&number) {
                return Fate::Unseen;
            }
            if number >= from {
                self.resumed = None;
            }
        }
        Fate::Shown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_viewer_joins_on_a_keyframe_without_the_pictures_leading_it() {
        let mut viewing = Viewing::default();
        assert_eq!(viewing.coded(true), (0, None));
        viewing.wanted = false;
        assert_eq!(viewing.coded(false), (1, Some(Discard::NonKey)));
        assert_eq!(viewing.decoded(0), Fate::Unseen);
        assert_eq!(viewing.decoded(1), Fate::Counted);
        viewing.wanted = true;
        assert_eq!(viewing.coded(false), (2, None));
        assert_eq!(viewing.coded(true), (3, Some(Discard::Default)));
        assert_eq!(viewing.coded(false), (4, None));
        assert_eq!(viewing.coded(false), (5, None));
        assert_eq!(viewing.decoded(2), Fate::Counted);
        assert_eq!(viewing.decoded(4), Fate::Unseen);
        assert_eq!(viewing.decoded(3), Fate::Shown);
        assert_eq!(viewing.decoded(5), Fate::Shown);
    }

    #[test]
    fn a_stream_without_keyframes_plays_after_the_wait() {
        let mut viewing = Viewing {
            wanted: false,
            ..Viewing::default()
        };
        viewing.coded(false);
        viewing.wanted = true;
        for _ in 0..KEYFRAME_WAIT {
            assert_eq!(viewing.coded(false).1, None);
        }
        let (number, discard) = viewing.coded(false);
        assert_eq!(discard, Some(Discard::Default));
        assert_eq!(viewing.decoded(number), Fate::Shown);
    }

    #[test]
    fn a_lost_keyframe_holds_no_more_than_the_pictures_it_could_lead() {
        let mut viewing = Viewing {
            wanted: false,
            ..Viewing::default()
        };
        viewing.coded(false);
        viewing.wanted = true;
        let (from, _) = viewing.coded(true);
        assert_eq!(viewing.decoded(from + REORDER), Fate::Unseen);
        assert_eq!(viewing.decoded(from + REORDER + 1), Fate::Shown);
    }
}
