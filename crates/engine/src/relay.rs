use std::{fmt, sync::mpsc};

use rtrb::Consumer;

/// The reading end of a feed, which can tell when its writer is done with it.
pub(crate) trait Spent {
    /// The writer let go and everything it wrote has been read.
    fn spent(&self) -> bool;

    /// The writer died holding the feed. Whoever queues the feeds hears of it later, so the
    /// relay waits for the next one.
    fn orphaned(&self) -> bool {
        false
    }
}

impl<T> Spent for Consumer<T> {
    fn spent(&self) -> bool {
        self.is_abandoned() && self.is_empty()
    }
}

/// The reading end of a feed that outlives its writer. When a restart replaces the runtime that
/// writes it, the relay reads what the old writer left, then moves on to the feed queued for the
/// new one. It ends only when its feed is spent with none queued, so a writer gone for good still
/// shows as a stopped feed. A feed its writer died on is waited on until the next is queued.
///
/// The queue is read at the moment the current feed is found spent, so a feed queued before the
/// old writer let go is never missed.
pub(crate) struct Relay<F> {
    feed: F,
    queued: mpsc::Receiver<F>,
    lasting: bool,
}

/// Queues the feeds a [`Relay`] moves on to. For a relay made by [`relay`], a feed must be
/// queued before the writer of the one read now lets go, or the relay may end first. A writer
/// that dies instead leaves the relay waiting.
pub(crate) struct Refeed<F> {
    queue: mpsc::Sender<F>,
}

/// What [`Relay::follow`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Follow {
    /// The feed may still bring more.
    Reading,
    /// The feed was spent, and the relay now reads the next one.
    Moved,
    /// The feed was spent with none queued, and the [`Refeed`] may still queue one.
    Waiting,
    /// The feed was spent and no other is coming.
    Ended,
}

/// The relay is gone, so nothing would read a queued feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RelayEnded;

/// A relay that ends with its feed when none is queued.
pub(crate) fn relay<F>(first: F) -> (Relay<F>, Refeed<F>) {
    linked(first, false)
}

/// A relay that waits for a next feed for as long as its [`Refeed`] lives, so a writer that
/// died without a word does not end it. Its owner drops the [`Refeed`] to end it.
pub(crate) fn lasting_relay<F>(first: F) -> (Relay<F>, Refeed<F>) {
    linked(first, true)
}

fn linked<F>(first: F, lasting: bool) -> (Relay<F>, Refeed<F>) {
    let (queue, queued) = mpsc::channel();
    (
        Relay {
            feed: first,
            queued,
            lasting,
        },
        Refeed { queue },
    )
}

impl<F> Relay<F> {
    pub(crate) const fn feed(&self) -> &F {
        &self.feed
    }

    pub(crate) const fn feed_mut(&mut self) -> &mut F {
        &mut self.feed
    }
}

impl<F: Spent> Relay<F> {
    /// Moves on to the next queued feed once the current one is spent.
    pub(crate) fn follow(&mut self) -> Follow {
        if !self.feed.spent() {
            return Follow::Reading;
        }
        match self.queued.try_recv() {
            Ok(next) => {
                self.feed = next;
                Follow::Moved
            }
            Err(mpsc::TryRecvError::Empty) if self.lasting || self.feed.orphaned() => {
                Follow::Waiting
            }
            Err(_) => Follow::Ended,
        }
    }
}

impl<F> Refeed<F> {
    pub(crate) fn queue(&self, feed: F) -> Result<(), RelayEnded> {
        self.queue.send(feed).map_err(|_| RelayEnded)
    }
}

impl<F> Clone for Refeed<F> {
    fn clone(&self) -> Self {
        Self {
            queue: self.queue.clone(),
        }
    }
}

impl<F> fmt::Debug for Refeed<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Refeed").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use rtrb::RingBuffer;

    use super::*;

    #[test]
    fn a_relay_reads_its_feed_out_then_moves_to_the_queued_one() {
        let (mut first, ring) = RingBuffer::<u8>::new(4);
        let (mut relay, refeed) = relay(ring);
        first.push(1).expect("room");
        let (mut second, next) = RingBuffer::<u8>::new(4);
        refeed.queue(next).expect("queued");
        drop(first);
        assert_eq!(relay.follow(), Follow::Reading, "a sample is still waiting");
        assert_eq!(relay.feed_mut().pop(), Ok(1));
        assert_eq!(relay.follow(), Follow::Moved);
        second.push(2).expect("room");
        assert_eq!(relay.feed_mut().pop(), Ok(2));
        assert_eq!(relay.follow(), Follow::Reading);
    }

    #[test]
    fn a_relay_ends_when_its_writer_lets_go_with_nothing_queued() {
        let (writer, ring) = RingBuffer::<u8>::new(4);
        let (mut relay, refeed) = relay(ring);
        assert_eq!(relay.follow(), Follow::Reading);
        drop(writer);
        assert_eq!(relay.follow(), Follow::Ended);
        drop(relay);
        let (_, late) = RingBuffer::<u8>::new(4);
        assert_eq!(refeed.queue(late), Err(RelayEnded));
    }

    #[test]
    fn a_lasting_relay_waits_for_a_feed_until_its_refeed_is_gone() {
        let (writer, ring) = RingBuffer::<u8>::new(4);
        let (mut relay, refeed) = lasting_relay(ring);
        drop(writer);
        assert_eq!(relay.follow(), Follow::Waiting);
        let (mut late_writer, late) = RingBuffer::<u8>::new(4);
        refeed.queue(late).expect("queued");
        assert_eq!(relay.follow(), Follow::Moved);
        late_writer.push(3).expect("room");
        drop(late_writer);
        assert_eq!(relay.follow(), Follow::Reading);
        assert_eq!(relay.feed_mut().pop(), Ok(3));
        assert_eq!(relay.follow(), Follow::Waiting);
        drop(refeed);
        assert_eq!(relay.follow(), Follow::Ended);
    }

    struct Orphan(bool);

    impl Spent for Orphan {
        fn spent(&self) -> bool {
            true
        }

        fn orphaned(&self) -> bool {
            self.0
        }
    }

    #[test]
    fn a_relay_waits_on_a_feed_its_writer_died_on_until_the_next_is_queued() {
        let (mut relay, refeed) = relay(Orphan(true));
        assert_eq!(relay.follow(), Follow::Waiting);
        refeed.queue(Orphan(false)).expect("queued");
        assert_eq!(relay.follow(), Follow::Moved);
        assert_eq!(relay.follow(), Follow::Ended);
    }

    #[test]
    fn a_relay_on_a_feed_its_writer_died_on_ends_with_its_refeed() {
        let (mut relay, refeed) = relay(Orphan(true));
        drop(refeed);
        assert_eq!(relay.follow(), Follow::Ended);
    }

    #[test]
    fn a_feed_queued_before_the_writer_lets_go_is_never_missed() {
        for _ in 0..1_000 {
            let (writer, ring) = RingBuffer::<u8>::new(4);
            let (mut relay, refeed) = relay(ring);
            let (_next_writer, next) = RingBuffer::<u8>::new(4);
            let handover = std::thread::spawn(move || {
                refeed.queue(next).expect("queued");
                drop(writer);
            });
            let followed = loop {
                match relay.follow() {
                    Follow::Reading => std::hint::spin_loop(),
                    found => break found,
                }
            };
            handover.join().expect("handover");
            assert_eq!(followed, Follow::Moved);
        }
    }
}
