use std::{thread::Thread, time::Duration};

use rtrb::{Producer, RingBuffer, chunks::WriteChunkUninit};
use sdrmm_device::{Latency, Supervised};

use crate::supervise;

/// Releases what the DSP thread retires on a thread of its own. A release that panics is
/// filed and the worker serves on.
pub(crate) struct Reclaimer<T> {
    queue: Producer<T>,
    worker: Supervised,
}

pub(crate) const QUEUE: usize = 64;

impl<T: Send + 'static> Reclaimer<T> {
    pub(crate) fn new(mut release: impl FnMut(T) + Send + 'static) -> std::io::Result<Self> {
        let (queue, mut receiver) = RingBuffer::new(QUEUE);
        let worker = supervise::helper("sdrmm-retire", Latency::Ordinary, move |stop| {
            loop {
                let last = stop.requested();
                while let Ok(value) = receiver.pop() {
                    supervise::unit(|| release(value));
                }
                if last {
                    break;
                }
                std::thread::park_timeout(Duration::from_millis(20));
            }
        })
        .map_err(std::io::Error::other)?;
        Ok(Self { queue, worker })
    }

    pub(crate) fn slot(&mut self) -> Option<Slot<'_, T>> {
        if !self.worker.alive() {
            return None;
        }
        let worker = self.worker.thread()?;
        let chunk = self.queue.write_chunk_uninit(1).ok()?;
        Some(Slot { chunk, worker })
    }

    pub(crate) fn room(&self) -> usize {
        if self.worker.alive() {
            self.queue.slots()
        } else {
            0
        }
    }
}

pub(crate) struct Slot<'a, T> {
    chunk: WriteChunkUninit<'a, T>,
    worker: &'a Thread,
}

impl<T> Slot<'_, T> {
    pub(crate) fn retire(self, value: T) {
        let Self { chunk, worker } = self;
        chunk.fill_from_iter(std::iter::once(value));
        worker.unpark();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    struct BlockingDrop(mpsc::Sender<()>, mpsc::Receiver<()>);
    impl Drop for BlockingDrop {
        fn drop(&mut self) {
            self.0.send(()).expect("entered");
            self.1
                .recv_timeout(Duration::from_secs(5))
                .expect("release");
        }
    }

    #[test]
    fn blocking_cleanup_does_not_block_the_producer() {
        let (entered, waiting) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let mut reclaimer = Reclaimer::new(drop).expect("worker");
        let slot = reclaimer.slot().expect("a free slot");
        slot.retire(BlockingDrop(entered, resume));
        waiting
            .recv_timeout(Duration::from_secs(5))
            .expect("cleanup started");
        assert!(reclaimer.slot().is_some());
        release.send(()).expect("release cleanup");
        drop(reclaimer);
    }

    #[test]
    fn a_full_queue_hands_out_no_slot_so_nothing_is_released_by_the_caller() {
        let (entered, waiting) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let mut reclaimer = Reclaimer::new(drop).expect("worker");
        reclaimer
            .slot()
            .expect("a free slot")
            .retire(Some(BlockingDrop(entered, resume)));
        waiting
            .recv_timeout(Duration::from_secs(5))
            .expect("cleanup started");
        let mut queued = 0;
        while let Some(slot) = reclaimer.slot() {
            slot.retire(None);
            queued += 1;
            assert!(queued <= QUEUE, "the queue never filled");
        }
        assert_eq!(reclaimer.room(), 0);
        assert!(reclaimer.slot().is_none());
        release.send(()).expect("release cleanup");
        drop(reclaimer);
    }

    #[test]
    fn a_release_that_panics_is_filed_and_the_next_is_still_released() {
        let (released, seen) = mpsc::channel();
        let mut reclaimer = Reclaimer::new(move |value: u32| {
            assert!(value != 1, "value {value} is bad");
            released.send(value).expect("released");
        })
        .expect("worker");
        for value in [1, 2] {
            reclaimer.slot().expect("a free slot").retire(value);
        }
        assert_eq!(seen.recv_timeout(Duration::from_secs(5)), Ok(2));
        assert!(reclaimer.slot().is_some());
        assert!(
            supervise::helper_faults()
                .iter()
                .any(|fault| fault.thread == "sdrmm-retire"
                    && fault.error.contains("value 1 is bad"))
        );
    }
}
