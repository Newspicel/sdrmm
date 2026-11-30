use std::{fmt, sync::mpsc};

use rtrb::Consumer;

/// The reading end of a feed, which can tell when its writer is done with it.
pub(crate) trait Spent {
    /// The writer let go and everything it wrote has been read.
    fn spent(&self) -> bool;
}

impl<T> Spent for Consumer<T> {
    fn spent(&self) -> bool {
        self.is_abandoned() && self.is_empty()
    }
}

/// The reading end of a feed that outlives its writer. When a restart replaces the runtime that
/// writes it, the relay reads what the old writer left, then moves on to the feed queued for the
/// new one. It ends only when its feed is spent with none queued, so a writer gone for good still
/// shows as a stopped feed.
///
/// The queue is read at the moment the current feed is found spent, so a feed queued before the
/// old writer let go is never missed.
pub(crate) struct Relay<F> {
    feed: F,
    queued: mpsc::Receiver<F>,
}

/// Queues the feeds a [`Relay`] moves on to. A feed must be queued before the writer of the one
/// read now lets go, or the relay may end first.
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
    /// The feed was spent and none was queued.
    Ended,
}

/// The relay is gone, so nothing would read a queued feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RelayEnded;

pub(crate) fn relay<F>(first: F) -> (Relay<F>, Refeed<F>) {
    let (queue, queued) = mpsc::channel();
    (
        Relay {
            feed: first,
            queued,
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
