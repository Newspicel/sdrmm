use std::{io, sync::Arc, time::Duration};

use rtrb::{Consumer, Producer, RingBuffer};
use sdrmm_device::{Latency, Supervised};

use crate::{metrics::QueueMetrics, supervise};

pub(crate) mod channel;
pub(crate) mod recording;
pub(crate) mod spare;
pub(crate) mod spectrum;

/// How long an idle worker waits before it polls on its own.
const POLL_EVERY: Duration = Duration::from_millis(20);

struct Pending<T> {
    packet: Box<T>,
    queued: u64,
    predecessor: Option<Arc<std::sync::atomic::AtomicBool>>,
}

impl<T> Pending<T> {
    fn wait_for_predecessor(&self) {
        wait_for_completion(self.predecessor.as_deref());
    }
}

fn wait_for_completion(completed: Option<&std::sync::atomic::AtomicBool>) {
    while completed.is_some_and(|done| !done.load(std::sync::atomic::Ordering::Acquire)) {
        std::thread::park_timeout(Duration::from_millis(1));
    }
}

struct Completed(Arc<std::sync::atomic::AtomicBool>);
impl Drop for Completed {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Release);
    }
}

pub(crate) struct Publisher<T> {
    ready: Producer<Pending<T>>,
    metrics: Arc<QueueMetrics>,
    free: Consumer<Box<T>>,
    spare: Option<Box<T>>,
    /// Packets submitted since the worker was last woken.
    unheard: usize,
    wake_after: usize,
    worker: Supervised,
    completed: Arc<std::sync::atomic::AtomicBool>,
    predecessor: Option<Arc<std::sync::atomic::AtomicBool>>,
}

impl<T: Send + 'static> Publisher<T> {
    pub(crate) fn new(
        name: &str,
        capacity: usize,
        make: impl FnMut() -> T,
        publish: impl FnMut(&mut T) + Send + 'static,
        poll: impl FnMut() + Send + 'static,
    ) -> io::Result<Self> {
        Self::with_metrics(
            name,
            capacity,
            make,
            publish,
            poll,
            Arc::new(QueueMetrics::default()),
        )
    }

    /// Starts the worker that publishes what the DSP thread submits. A packet whose
    /// publication panics is counted as dropped, the panic is filed, and the worker serves on.
    pub(crate) fn with_metrics(
        name: &str,
        capacity: usize,
        mut make: impl FnMut() -> T,
        mut publish: impl FnMut(&mut T) + Send + 'static,
        mut poll: impl FnMut() + Send + 'static,
        metrics: Arc<QueueMetrics>,
    ) -> io::Result<Self> {
        metrics.capacity(capacity);
        let observed = metrics.clone();
        let (ready, mut pending) = RingBuffer::<Pending<T>>::new(capacity);
        let (mut recycled, free) = RingBuffer::new(capacity);
        for _ in 0..capacity {
            recycled
                .push(Box::new(make()))
                .map_err(|_| io::Error::other("publication buffer pool initialization failed"))?;
        }
        let completed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let finished = Completed(completed.clone());
        let mut publish = move |packet: &mut Pending<T>| {
            packet.wait_for_predecessor();
            observed.oldest(packet.queued);
            if supervise::unit(|| publish(&mut packet.packet)).is_none() {
                observed.dropped(1);
            }
            observed.pop(1);
        };
        let worker = supervise::helper(name, Latency::Ordinary, move |stop| {
            let _finished = finished;
            loop {
                poll();
                while let Ok(mut packet) = pending.pop() {
                    publish(&mut packet);
                    if recycled.push(packet.packet).is_err() {
                        return;
                    }
                }
                if stop.requested() {
                    while let Ok(mut packet) = pending.pop() {
                        publish(&mut packet);
                    }
                    break;
                }
                std::thread::park_timeout(POLL_EVERY);
            }
        })
        .map_err(io::Error::other)?;
        Ok(Self {
            ready,
            metrics,
            free,
            spare: None,
            unheard: 0,
            wake_after: 1,
            worker,
            completed,
            predecessor: None,
        })
    }

    /// Wakes the worker once a quarter of the queue waits instead of on every packet, for an
    /// owner that submits hundreds a second. Fewer go out within the worker's own poll, or on
    /// [`Self::wake`].
    pub(crate) fn in_batches(mut self) -> Self {
        self.wake_after = (self.ready.buffer().capacity() / 4).max(1);
        self
    }

    /// Wakes the worker if it has not heard of every packet.
    pub(crate) fn wake(&mut self) {
        if self.unheard > 0 {
            self.unheard = 0;
            self.rouse();
        }
    }

    /// Wakes the worker to poll, with or without a packet.
    pub(crate) fn rouse(&self) {
        if let Some(thread) = self.worker.thread() {
            thread.unpark();
        }
    }

    pub(crate) fn follow(&mut self, previous: &Self) {
        self.predecessor = Some(previous.completed.clone());
    }

    pub(crate) fn submit(&mut self, fill: impl FnOnce(&mut T)) -> bool {
        if !self.worker.alive() {
            return false;
        }
        let Some(mut packet) = self.spare.take().or_else(|| self.free.pop().ok()) else {
            self.metrics.dropped(1);
            return false;
        };
        if self
            .predecessor
            .as_ref()
            .is_some_and(|done| done.load(std::sync::atomic::Ordering::Acquire))
        {
            self.predecessor = None;
        }
        fill(&mut packet);
        self.metrics.push(1);
        match self.ready.push(Pending {
            packet,
            queued: self.metrics.now(),
            predecessor: self.predecessor.clone(),
        }) {
            Ok(()) => {
                self.unheard += 1;
                if self.unheard >= self.wake_after {
                    self.wake();
                }
                true
            }
            Err(rtrb::PushError::Full(packet)) => {
                self.metrics.pop(1);
                self.metrics.dropped(1);
                self.spare = Some(packet.packet);
                false
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn flush(&self) {
        self.rouse();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while self.free.slots() != self.free.buffer().capacity() {
            assert!(
                std::time::Instant::now() < deadline,
                "publisher did not drain"
            );
            std::thread::yield_now();
        }
    }
}

impl<T> Drop for Publisher<T> {
    fn drop(&mut self) {
        wait_for_completion(self.predecessor.as_deref());
        self.worker.stop_and_join();
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
            mpsc,
        },
        time::Instant,
    };

    use sdrmm_test_support::{CountingAlloc, assert_no_alloc};

    use super::*;

    #[global_allocator]
    static ALLOC: CountingAlloc = CountingAlloc::new();

    #[test]
    fn saturation_is_nonblocking_and_recycled_buffers_preserve_order_without_allocating() {
        let (entered, waiting) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let observed = Arc::new(Mutex::new(Vec::new()));
        let received = observed.clone();
        let mut first = true;
        let mut publisher = Publisher::new(
            "test-publish",
            4,
            || vec![0u64; 16],
            move |packet| {
                if first {
                    first = false;
                    entered.send(()).expect("signal worker entered");
                    resume
                        .recv_timeout(Duration::from_secs(5))
                        .expect("release worker");
                }
                received.lock().expect("results").push(packet[0]);
            },
            || {},
        )
        .expect("publisher");
        assert!(publisher.submit(|packet| packet[0] = 0));
        waiting
            .recv_timeout(Duration::from_secs(5))
            .expect("worker started");
        let mut accepted = [false; 4];
        assert_no_alloc("publication while consumer is blocked", || {
            for (index, result) in accepted.iter_mut().enumerate() {
                *result = publisher.submit(|packet| packet[0] = index as u64 + 1);
            }
        });
        release.send(()).expect("release");
        assert_eq!(accepted, [true, true, true, false]);
        publisher.flush();
        for sequence in 4..20 {
            assert_no_alloc("recycled publication", || {
                assert!(publisher.submit(|packet| packet[0] = sequence));
            });
            publisher.flush();
        }
        drop(publisher);
        assert_eq!(
            *observed.lock().expect("results"),
            (0..20).collect::<Vec<_>>()
        );
    }

    #[test]
    fn replacement_publishes_after_its_retired_predecessor_without_blocking_dsp() {
        let (entered, waiting) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let (sent, received) = mpsc::channel();
        let first_sent = sent.clone();
        let mut previous = Publisher::new(
            "old-publisher",
            4,
            || 0u32,
            move |value| {
                entered.send(()).expect("entered");
                resume.recv_timeout(Duration::from_secs(5)).expect("resume");
                first_sent.send(*value).expect("old frame");
            },
            || {},
        )
        .expect("old publisher");
        previous.submit(|value| *value = 1);
        waiting
            .recv_timeout(Duration::from_secs(5))
            .expect("blocked publisher");
        let mut next = Publisher::new(
            "new-publisher",
            4,
            || 0u32,
            move |value| {
                sent.send(*value).expect("new frame");
            },
            || {},
        )
        .expect("new publisher");
        next.follow(&previous);
        let retirement = std::thread::spawn(move || drop(previous));
        assert_no_alloc("replacement publication", || {
            assert!(next.submit(|value| *value = 2));
        });
        assert!(received.recv_timeout(Duration::from_millis(20)).is_err());
        release.send(()).expect("resume old publisher");
        assert_eq!(
            received.recv_timeout(Duration::from_secs(5)).expect("old"),
            1
        );
        assert_eq!(
            received.recv_timeout(Duration::from_secs(5)).expect("new"),
            2
        );
        retirement.join().expect("retirement");
    }

    #[test]
    fn an_idle_publisher_sleeps_between_polls_and_a_filling_queue_wakes_it() {
        let polls = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let counted = polls.clone();
        let started = std::time::Instant::now();
        let mut publisher = Publisher::new(
            "test-idle",
            4,
            || 0u32,
            |_| {},
            move || {
                counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            },
        )
        .expect("publisher");
        std::thread::sleep(Duration::from_millis(200));
        let polled = polls.load(std::sync::atomic::Ordering::Relaxed);
        let most = started.elapsed().as_millis() / POLL_EVERY.as_millis() + 2;
        assert!(u128::from(polled) <= most, "{polled} polls, {most} at most");

        let started = std::time::Instant::now();
        for round in 0..200 {
            for _ in 0..2 {
                assert!(publisher.submit(|packet| *packet = round));
            }
            publisher.flush();
        }
        assert!(
            started.elapsed() < 200 * POLL_EVERY,
            "a filling queue waited out the sleep: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_publication_that_panics_is_counted_and_the_worker_serves_on() {
        let (sent, received) = mpsc::channel();
        let metrics = Arc::new(QueueMetrics::default());
        let mut publisher = Publisher::with_metrics(
            "test-publish-fault",
            4,
            || 0u32,
            move |value| {
                assert!(*value != 1, "packet {value} is bad");
                sent.send(*value).expect("published");
            },
            || {},
            metrics.clone(),
        )
        .expect("publisher");
        for value in [1, 2] {
            assert!(publisher.submit(|packet| *packet = value));
        }
        assert_eq!(received.recv_timeout(Duration::from_secs(5)), Ok(2));
        drop(publisher);
        let dropped = metrics.dropped_counter();
        assert_eq!(dropped.load(std::sync::atomic::Ordering::Relaxed), 1);
        let faults = supervise::helper_faults();
        let fault = faults
            .iter()
            .find(|fault| fault.thread == "test-publish-fault")
            .expect("the panic was filed");
        assert_eq!(fault.panics, 1);
        assert!(fault.error.contains("packet 1 is bad"), "{}", fault.error);
    }

    fn polled(every: impl Fn(Publisher<u32>, &AtomicUsize)) {
        let polls = Arc::new(AtomicUsize::new(0));
        let counted = polls.clone();
        let publisher = Publisher::new(
            "test-poll",
            64,
            || 0u32,
            |_| {},
            move || {
                counted.fetch_add(1, Ordering::Relaxed);
            },
        )
        .expect("publisher");
        every(publisher, &polls);
    }

    #[test]
    fn an_idle_worker_parks_between_polls() {
        polled(|_publisher, polls| {
            std::thread::sleep(Duration::from_millis(200));
            assert!((1..=30).contains(&polls.load(Ordering::Relaxed)));
        });
    }

    #[test]
    fn a_rouse_and_a_packet_reach_a_parked_worker_before_its_poll() {
        polled(|mut publisher, polls| {
            let started = Instant::now();
            for round in 0..60 {
                std::thread::sleep(Duration::from_micros(500));
                let seen = polls.load(Ordering::Relaxed);
                if round % 2 == 0 {
                    publisher.rouse();
                } else {
                    assert!(publisher.submit(|_| {}));
                }
                while polls.load(Ordering::Relaxed) == seen {
                    std::thread::yield_now();
                }
            }
            assert!(started.elapsed() < POLL_EVERY * 30, "the worker slept on");
        });
    }

    #[test]
    fn a_batching_publisher_wakes_at_a_quarter_or_when_told() {
        polled(|publisher, _| {
            let mut publisher = publisher.in_batches();
            for waiting in 1..16 {
                assert!(publisher.submit(|_| {}));
                assert_eq!(publisher.unheard, waiting);
            }
            assert!(publisher.submit(|_| {}));
            assert_eq!(publisher.unheard, 0);
            assert!(publisher.submit(|_| {}));
            assert_no_alloc("waking a publisher", || publisher.wake());
            assert_eq!(publisher.unheard, 0);
        });
    }

    #[test]
    fn shutdown_drains_pending_publications() {
        let values = Arc::new(Mutex::new(Vec::new()));
        let received = values.clone();
        let mut publisher = Publisher::new(
            "test-drain",
            8,
            || 0,
            move |value| {
                received.lock().expect("values").push(*value);
            },
            || {},
        )
        .expect("publisher");
        for value in 0..8 {
            assert!(publisher.submit(|packet| *packet = value));
        }
        drop(publisher);
        assert_eq!(*values.lock().expect("values"), (0..8).collect::<Vec<_>>());
    }

    #[test]
    fn an_empty_replacement_cannot_release_a_later_publisher_before_its_predecessor() {
        let (entered, waiting) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let (sent, received) = mpsc::channel();
        let first_sent = sent.clone();
        let mut first = Publisher::new(
            "first",
            4,
            || 0u32,
            move |value| {
                entered.send(()).unwrap();
                resume.recv_timeout(Duration::from_secs(5)).unwrap();
                first_sent.send(*value).unwrap();
            },
            || {},
        )
        .unwrap();
        first.submit(|value| *value = 1);
        waiting.recv_timeout(Duration::from_secs(5)).unwrap();
        let mut empty = Publisher::new("empty", 4, || 0u32, |_| {}, || {}).unwrap();
        empty.follow(&first);
        let mut last = Publisher::new(
            "last",
            4,
            || 0u32,
            move |value| {
                sent.send(*value).unwrap();
            },
            || {},
        )
        .unwrap();
        last.follow(&empty);
        let retire_first = std::thread::spawn(move || drop(first));
        let retire_empty = std::thread::spawn(move || drop(empty));
        assert!(last.submit(|value| *value = 3));
        let premature = received.recv_timeout(Duration::from_millis(30)).ok();
        release.send(()).unwrap();
        retire_first.join().unwrap();
        retire_empty.join().unwrap();
        assert!(
            premature.is_none(),
            "publication overtook its predecessor: {premature:?}"
        );
        assert_eq!(received.recv_timeout(Duration::from_secs(5)).unwrap(), 1);
        assert_eq!(received.recv_timeout(Duration::from_secs(5)).unwrap(), 3);
    }

    #[test]
    fn recording_publication_failures_are_reported_without_allocating() {
        let (audio, _audio_blocks, audio_state) =
            crate::audio_recording::create_tap(48_000.0, false);
        let (iq, _iq_blocks, iq_state) = crate::recording::create_tap(48_000.0);
        assert_no_alloc("recording failure reporting", || {
            audio.publication_failed();
            iq.publication_failed();
        });
        assert!(
            audio_state
                .error()
                .expect("audio fault")
                .contains("publication")
        );
        assert!(iq_state.error().expect("IQ fault").contains("publication"));
        assert!(!iq.healthy());
    }
}
