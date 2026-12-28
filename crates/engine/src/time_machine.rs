use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};

use arc_swap::ArcSwapOption;
use num_complex::Complex;
use rtrb::{Consumer, Producer, RingBuffer};
use sdrmm_device::{Latency, Stop};
use sdrmm_recorder::{BYTES_PER_SAMPLE, SigmfError, SigmfWriter};
use sdrmm_wire::PositionFix;

use crate::{
    EngineError,
    armed::{Armed, Writer},
    relay::{Follow, Refeed, Relay, Spent, lasting_relay},
};

const FEED_SECONDS: f64 = 0.5;
const MIN_FEED_CAPACITY: usize = 1 << 16;
const MAX_FEED_CAPACITY: usize = 1 << 23;
const MARK_CAPACITY: usize = 64;
const IDLE_SLEEP: Duration = Duration::from_millis(2);

fn feed_capacity(sample_rate: f64) -> usize {
    ((sample_rate * FEED_SECONDS).ceil() as usize).clamp(MIN_FEED_CAPACITY, MAX_FEED_CAPACITY)
}

#[repr(u8)]
enum FeedFault {
    Overflow = 1,
    MarkOverflow = 2,
    KeeperStopped = 3,
    Lost = 4,
}

#[derive(Clone, Copy, Debug)]
enum FeedMark {
    Center { at: u64, center_hz: f64 },
    Gap { at: u64, missing: u64 },
}

impl FeedMark {
    const fn at(&self) -> u64 {
        match *self {
            Self::Center { at, .. } | Self::Gap { at, .. } => at,
        }
    }

    const fn shifted(self, by: u64) -> Self {
        match self {
            Self::Center { at, center_hz } => Self::Center {
                at: at + by,
                center_hz,
            },
            Self::Gap { at, missing } => Self::Gap {
                at: at + by,
                missing,
            },
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct TimeMachineShared {
    held: AtomicU64,
    captured: AtomicU64,
    capturing: AtomicBool,
    lost: AtomicU64,
    error: ArcSwapOption<String>,
    feed_fault: AtomicU8,
}

impl TimeMachineShared {
    pub(crate) fn held(&self) -> u64 {
        self.held.load(Ordering::Relaxed)
    }

    pub(crate) fn captured(&self) -> u64 {
        self.captured.load(Ordering::Relaxed)
    }

    pub(crate) fn captured_bytes(&self) -> u64 {
        self.captured() * BYTES_PER_SAMPLE
    }

    pub(crate) fn capturing(&self) -> bool {
        self.capturing.load(Ordering::Acquire)
    }

    pub(crate) fn expect_capture(&self) {
        self.captured.store(0, Ordering::Relaxed);
        self.capturing.store(true, Ordering::Release);
    }

    pub(crate) fn error(&self) -> Option<String> {
        self.error
            .load_full()
            .map(|error| (*error).clone())
            .or_else(|| match self.feed_fault.load(Ordering::Acquire) {
                code if code == FeedFault::Overflow as u8 => Some(format!(
                    "history feed overflowed: {} samples never reached the buffer",
                    self.lost.load(Ordering::Relaxed)
                )),
                code if code == FeedFault::MarkOverflow as u8 => {
                    Some("history mark queue overflow: keeper too slow".to_owned())
                }
                code if code == FeedFault::KeeperStopped as u8 => {
                    Some("the history keeper stopped".to_owned())
                }
                _ => None,
            })
    }

    pub(crate) fn fail(&self, message: String) {
        self.error.store(Some(Arc::new(message)));
    }

    /// As [`Self::fail`], for a history that ends here: the tap that feeds it stops too.
    pub(crate) fn lose(&self, message: String) {
        self.fail(message);
        self.feed_fault
            .store(FeedFault::Lost as u8, Ordering::Release);
    }

    /// A faulted feed takes no samples from any later tap, so the keeper stops waiting for one.
    fn feed_faulted(&self) -> bool {
        self.feed_fault.load(Ordering::Acquire) >= FeedFault::MarkOverflow as u8
    }
}

pub(crate) struct TimeMachineTap {
    samples: Producer<Complex<f32>>,
    marks: Producer<FeedMark>,
    shared: Arc<TimeMachineShared>,
    pushed: u64,
    expected: Option<u64>,
    center_hz: f64,
}

pub(crate) struct Feed {
    samples: Consumer<Complex<f32>>,
    marks: Consumer<FeedMark>,
}

impl Spent for Feed {
    fn spent(&self) -> bool {
        self.samples.spent()
    }
}

fn feed(
    shared: &Arc<TimeMachineShared>,
    sample_rate: f64,
    center_hz: f64,
) -> (TimeMachineTap, Feed) {
    let (samples_tx, samples) = RingBuffer::<Complex<f32>>::new(feed_capacity(sample_rate));
    let (marks_tx, marks) = RingBuffer::<FeedMark>::new(MARK_CAPACITY);
    let tap = TimeMachineTap {
        samples: samples_tx,
        marks: marks_tx,
        shared: shared.clone(),
        pushed: 0,
        expected: None,
        center_hz,
    };
    (tap, Feed { samples, marks })
}

impl TimeMachineTap {
    pub(crate) fn feeds(&self, shared: &Arc<TimeMachineShared>) -> bool {
        Arc::ptr_eq(&self.shared, shared)
    }

    /// `total` is the lane's sample index of `samples[0]`; a jump in it is a capture loss the
    /// keeper writes down as a gap.
    #[must_use]
    pub(crate) fn push(&mut self, samples: &[Complex<f32>], total: u64, center_hz: f64) -> bool {
        if self.shared.feed_fault.load(Ordering::Acquire) >= FeedFault::MarkOverflow as u8 {
            return false;
        }
        if samples.is_empty() {
            return true;
        }
        if self.samples.is_abandoned() {
            self.shared
                .feed_fault
                .store(FeedFault::KeeperStopped as u8, Ordering::Release);
            return false;
        }
        if let Some(expected) = self.expected.replace(total + samples.len() as u64)
            && expected != total
            && !self.mark(FeedMark::Gap {
                at: self.pushed,
                missing: total.saturating_sub(expected),
            })
        {
            return false;
        }
        if center_hz != self.center_hz {
            let mark = FeedMark::Center {
                at: self.pushed,
                center_hz,
            };
            if !self.mark(mark) {
                return false;
            }
            self.center_hz = center_hz;
        }
        if self.samples.push_entire_slice(samples).is_ok() {
            self.pushed += samples.len() as u64;
            return true;
        }
        self.shared
            .lost
            .fetch_add(samples.len() as u64, Ordering::Relaxed);
        self.shared
            .feed_fault
            .store(FeedFault::Overflow as u8, Ordering::Release);
        self.mark(FeedMark::Gap {
            at: self.pushed,
            missing: samples.len() as u64,
        })
    }

    fn mark(&mut self, mark: FeedMark) -> bool {
        if self.marks.push(mark).is_ok() {
            return true;
        }
        self.shared
            .feed_fault
            .store(FeedFault::MarkOverflow as u8, Ordering::Release);
        false
    }
}

pub(crate) enum TimeMachineCommand {
    Capture(Box<SigmfWriter>),
    Stop,
    Position(Option<Box<PositionFix>>),
}

#[derive(Clone, Debug)]
pub(crate) struct TimeMachineControl {
    tx: mpsc::Sender<TimeMachineCommand>,
}

impl TimeMachineControl {
    pub(crate) fn send(&self, command: TimeMachineCommand) -> Result<(), EngineError> {
        self.tx
            .send(command)
            .map_err(|_| EngineError::Recording("the history keeper stopped".to_owned()))
    }
}

/// Hands the keeper a new feed when the runtime behind it restarts. The keeper waits for one
/// for as long as this lives.
pub(crate) struct TimeMachineRefeed {
    feeds: Refeed<Feed>,
    shared: Arc<TimeMachineShared>,
    sample_rate: f64,
}

impl TimeMachineRefeed {
    /// The keeper drains the current feed, then picks this one up and writes the seam down as
    /// a gap. Its first block always marks its tuning, since the keeper cannot know it.
    pub(crate) fn tap(&self) -> Result<TimeMachineTap, EngineError> {
        let (tap, next) = feed(&self.shared, self.sample_rate, f64::NAN);
        self.feeds
            .queue(next)
            .map_err(|_| EngineError::Recording("the history keeper stopped".to_owned()))?;
        Ok(tap)
    }
}

struct Marks {
    base_hz: f64,
    list: VecDeque<FeedMark>,
}

impl Marks {
    fn new(center_hz: f64) -> Self {
        Self {
            base_hz: center_hz,
            list: VecDeque::new(),
        }
    }

    fn push(&mut self, mark: FeedMark) {
        self.list.push_back(mark);
    }

    fn center_at(&self, at: u64) -> f64 {
        self.list
            .iter()
            .rev()
            .find_map(|mark| match *mark {
                FeedMark::Center {
                    at: when,
                    center_hz,
                } if when <= at => Some(center_hz),
                _ => None,
            })
            .unwrap_or(self.base_hz)
    }

    fn missing_at(&self, at: u64) -> Option<u64> {
        self.list
            .iter()
            .filter_map(|mark| match *mark {
                FeedMark::Gap { at: when, missing } if when == at => Some(missing),
                _ => None,
            })
            .reduce(|sum, missing| sum + missing)
    }

    fn next_after(&self, at: u64) -> Option<u64> {
        self.list
            .iter()
            .find(|mark| mark.at() > at)
            .map(FeedMark::at)
    }

    fn trim(&mut self, before: u64) {
        while self.list.front().is_some_and(|mark| mark.at() <= before) {
            if let Some(FeedMark::Center { center_hz, .. }) = self.list.pop_front() {
                self.base_hz = center_hz;
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Epoch {
    at: u64,
    time: jiff::Timestamp,
    rate: f64,
}

impl Epoch {
    fn instant_of(&self, at: u64) -> jiff::Timestamp {
        let offset = (at as f64 - self.at as f64) / self.rate;
        let nanos = (offset * 1e9).clamp(i64::MIN as f64, i64::MAX as f64) as i64;
        self.time
            .checked_add(jiff::SignedDuration::from_nanos(nanos))
            .unwrap_or(self.time)
    }

    fn time_of(&self, at: u64) -> String {
        self.instant_of(at).to_string()
    }
}

struct Capture {
    writer: SigmfWriter,
    center_hz: f64,
}

/// What reaches a running history keeper: its control, its counters and its size. The keeper
/// thread itself is the writer of the [`Armed`] sink that [`start`] returns, whose first tap
/// goes with the refeed so rolling back lets go of both before the keeper is joined.
pub(crate) struct TimeMachineHandle {
    control: TimeMachineControl,
    shared: Arc<TimeMachineShared>,
    capacity: u64,
}

impl TimeMachineHandle {
    pub(crate) fn control(&self) -> TimeMachineControl {
        self.control.clone()
    }

    pub(crate) fn shared(&self) -> &Arc<TimeMachineShared> {
        &self.shared
    }

    pub(crate) fn capacity(&self) -> u64 {
        self.capacity
    }
}

pub(crate) fn start(
    capacity: u64,
    sample_rate: f64,
    center_hz: f64,
) -> Result<
    (
        TimeMachineHandle,
        Armed<(TimeMachineTap, TimeMachineRefeed)>,
    ),
    EngineError,
> {
    let held = usize::try_from(capacity).map_err(|_| {
        EngineError::Recording("the requested history does not fit in this machine".to_owned())
    })?;
    if held == 0 {
        return Err(EngineError::Recording(
            "a history of no samples holds nothing to capture".to_owned(),
        ));
    }
    let mut ring: Vec<Complex<f32>> = Vec::new();
    ring.try_reserve_exact(held).map_err(|_| {
        EngineError::Recording(format!(
            "cannot hold {} MiB of history: the allocation was refused",
            capacity * BYTES_PER_SAMPLE / (1 << 20)
        ))
    })?;
    ring.resize(held, Complex::new(0.0, 0.0));

    let (control_tx, control_rx) = mpsc::channel();
    let shared = Arc::new(TimeMachineShared::default());
    let (tap, first) = feed(&shared, sample_rate, center_hz);
    let (first, feeds) = lasting_relay(first);
    let (keeper_shared, failed) = (shared.clone(), shared.clone());
    let keeper = Writer::spawn(
        "sdrmm-timemachine",
        Latency::Ordinary,
        move |fault| failed.fail(fault),
        move |stop| {
            Keeper {
                ring,
                write: 0,
                filled: 0,
                next: 0,
                marks: Marks::new(center_hz),
                epoch: Epoch {
                    at: 0,
                    time: jiff::Timestamp::now(),
                    rate: sample_rate,
                },
                capture: None,
                shared: keeper_shared,
                position: None,
                base: 0,
                seam: false,
            }
            .run(first, &control_rx, &stop);
        },
    )
    .map_err(|error| {
        EngineError::Recording(format!("spawn time machine keeper thread: {error}"))
    })?;
    let refeed = TimeMachineRefeed {
        feeds,
        shared: shared.clone(),
        sample_rate,
    };
    Ok((
        TimeMachineHandle {
            control: TimeMachineControl { tx: control_tx },
            shared,
            capacity,
        },
        Armed::new((tap, refeed), keeper),
    ))
}

struct Keeper {
    ring: Vec<Complex<f32>>,
    write: usize,
    filled: usize,
    next: u64,
    marks: Marks,
    epoch: Epoch,
    capture: Option<Capture>,
    shared: Arc<TimeMachineShared>,
    position: Option<PositionFix>,
    base: u64,
    seam: bool,
}

impl Keeper {
    fn run(
        mut self,
        mut relay: Relay<Feed>,
        control: &mpsc::Receiver<TimeMachineCommand>,
        stop: &Stop,
    ) {
        loop {
            self.drain_control(control);
            let feed = relay.feed_mut();
            if self.drain_samples(&mut feed.samples, &mut feed.marks) {
                continue;
            }
            if !feed.spent() {
                if stop.sleep(IDLE_SLEEP) {
                    continue;
                }
                self.close();
                return;
            }
            self.drain_control(control);
            self.drain_marks(&mut relay.feed_mut().marks);
            match relay.follow() {
                Follow::Reading => {}
                Follow::Moved => {
                    self.base = self.next;
                    self.seam = true;
                }
                Follow::Waiting if !self.shared.feed_faulted() && stop.sleep(IDLE_SLEEP) => {}
                Follow::Waiting | Follow::Ended => {
                    self.close();
                    return;
                }
            }
        }
    }

    /// Marks where the next feed joins on, once its first samples are in. The samples the swap
    /// cost are estimated from the wall clock, and a capture opens a new segment there.
    fn splice(&mut self) {
        let now = jiff::Timestamp::now();
        let lost = (now - self.epoch.instant_of(self.next))
            .as_secs_f64()
            .max(0.0);
        self.marks.push(FeedMark::Gap {
            at: self.next,
            missing: (lost * self.epoch.rate).round() as u64,
        });
        self.epoch.at = self.next;
        self.epoch.time = now;
    }

    fn drain_control(&mut self, control: &mpsc::Receiver<TimeMachineCommand>) {
        while let Ok(command) = control.try_recv() {
            match command {
                TimeMachineCommand::Capture(writer) => self.begin(*writer),
                TimeMachineCommand::Stop => self.close(),
                TimeMachineCommand::Position(fix) => {
                    self.position = fix.map(|fix| *fix);
                    if let Some(capture) = self.capture.as_mut() {
                        capture.writer.set_position(self.position.as_ref());
                    }
                }
            }
        }
    }

    fn drain_marks(&mut self, marks: &mut Consumer<FeedMark>) {
        while let Ok(mark) = marks.pop() {
            self.marks.push(mark.shifted(self.base));
        }
    }

    fn drain_samples(
        &mut self,
        samples: &mut Consumer<Complex<f32>>,
        marks: &mut Consumer<FeedMark>,
    ) -> bool {
        let available = samples.slots();
        if available == 0 {
            return false;
        }
        let Ok(chunk) = samples.read_chunk(available) else {
            return false;
        };
        if std::mem::take(&mut self.seam) {
            self.splice();
        }
        self.drain_marks(marks);
        let (first, second) = chunk.as_slices();
        let mut written = Ok(());
        for slice in [first, second] {
            if slice.is_empty() {
                continue;
            }
            let at = self.next;
            append(
                &mut self.ring,
                &mut self.write,
                &mut self.filled,
                &mut self.next,
                slice,
            );
            if written.is_ok()
                && let Some(capture) = self.capture.as_mut()
            {
                written = emit(capture, &self.marks, &self.epoch, at, slice);
            }
            self.marks.trim(self.next - self.filled as u64);
        }
        chunk.commit_all();
        self.epoch.at = self.next;
        self.epoch.time = jiff::Timestamp::now();
        self.shared
            .held
            .store(self.filled as u64, Ordering::Relaxed);
        if let Some(capture) = self.capture.as_ref() {
            self.shared
                .captured
                .store(capture.writer.samples_written(), Ordering::Relaxed);
        }
        if let Err(error) = written {
            self.fail(&error);
        }
        true
    }

    fn begin(&mut self, writer: SigmfWriter) {
        self.close();
        let first = self.next - self.filled as u64;
        let center_hz = self.marks.center_at(first);
        let mut capture = Capture { writer, center_hz };
        capture.writer.add_capture(center_hz);
        capture.writer.stamp_capture(&self.epoch.time_of(first));
        capture.writer.set_position(self.position.as_ref());
        let (head, tail) = window(&self.ring, self.write, self.filled);
        let written = emit(&mut capture, &self.marks, &self.epoch, first, head).and_then(|()| {
            emit(
                &mut capture,
                &self.marks,
                &self.epoch,
                first + head.len() as u64,
                tail,
            )
        });
        self.shared
            .captured
            .store(capture.writer.samples_written(), Ordering::Relaxed);
        self.shared.capturing.store(true, Ordering::Release);
        self.capture = Some(capture);
        if let Err(error) = written {
            self.fail(&error);
        }
    }

    fn fail(&mut self, error: &SigmfError) {
        self.shared
            .fail(format!("time machine capture write failed: {error}"));
        self.close();
    }

    fn close(&mut self) {
        let Some(capture) = self.capture.take() else {
            return;
        };
        if let Err(error) = capture.writer.finalize() {
            self.shared
                .fail(format!("time machine capture finalize failed: {error}"));
        }
        self.shared.capturing.store(false, Ordering::Release);
    }
}

fn append(
    ring: &mut [Complex<f32>],
    write: &mut usize,
    filled: &mut usize,
    next: &mut u64,
    samples: &[Complex<f32>],
) {
    let capacity = ring.len();
    let tail = &samples[samples.len().saturating_sub(capacity)..];
    let first = tail.len().min(capacity - *write);
    ring[*write..*write + first].copy_from_slice(&tail[..first]);
    ring[..tail.len() - first].copy_from_slice(&tail[first..]);
    *write = (*write + tail.len()) % capacity;
    *filled = (*filled + tail.len()).min(capacity);
    *next += samples.len() as u64;
}

fn window(
    ring: &[Complex<f32>],
    write: usize,
    filled: usize,
) -> (&[Complex<f32>], &[Complex<f32>]) {
    let capacity = ring.len();
    let start = (write + capacity - filled) % capacity;
    if start + filled <= capacity {
        (&ring[start..start + filled], &[])
    } else {
        let head = capacity - start;
        (&ring[start..], &ring[..filled - head])
    }
}

fn emit(
    capture: &mut Capture,
    marks: &Marks,
    epoch: &Epoch,
    at: u64,
    samples: &[Complex<f32>],
) -> Result<(), SigmfError> {
    let mut offset = 0usize;
    while offset < samples.len() {
        let position = at + offset as u64;
        if let Some(missing) = marks.missing_at(position) {
            capture.writer.skip(missing, &epoch.time_of(position));
        }
        let center_hz = marks.center_at(position);
        if center_hz != capture.center_hz {
            capture.writer.add_capture(center_hz);
            capture.writer.stamp_capture(&epoch.time_of(position));
            capture.center_hz = center_hz;
        }
        let until = marks.next_after(position).unwrap_or(u64::MAX);
        let take = ((until - position) as usize).min(samples.len() - offset);
        capture
            .writer
            .write_block(&samples[offset..offset + take])?;
        offset += take;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use sdrmm_recorder::SigmfReader;
    use sdrmm_test_support::{assert_no_alloc, measure_throughput};
    use tempfile::TempDir;

    use super::*;

    const RATE: f64 = 48_000.0;

    fn feed(
        capacity: usize,
        marks_capacity: usize,
    ) -> (TimeMachineTap, Consumer<Complex<f32>>, Consumer<FeedMark>) {
        let (samples, reader) = RingBuffer::new(capacity);
        let (marks, marker) = RingBuffer::new(marks_capacity);
        (
            TimeMachineTap {
                samples,
                marks,
                shared: Arc::new(TimeMachineShared::default()),
                pushed: 0,
                expected: None,
                center_hz: 100e6,
            },
            reader,
            marker,
        )
    }

    impl TimeMachineTap {
        fn push_on(&mut self, samples: &[Complex<f32>], center_hz: f64) -> bool {
            let total = self.expected.unwrap_or(0);
            self.push(samples, total, center_hz)
        }
    }

    fn keeper(capacity: usize, shared: Arc<TimeMachineShared>) -> Keeper {
        Keeper {
            ring: vec![Complex::new(0.0, 0.0); capacity],
            write: 0,
            filled: 0,
            next: 0,
            marks: Marks::new(100e6),
            epoch: Epoch {
                at: 0,
                time: jiff::Timestamp::now(),
                rate: RATE,
            },
            capture: None,
            shared,
            position: None,
            base: 0,
            seam: false,
        }
    }

    #[test]
    fn a_disk_stall_keeps_two_hundred_milliseconds_of_history_at_radio_rates() {
        for rate in [48_000.0, 2_400_000.0, 3_200_000.0, 20_000_000.0] {
            let (mut tap, mut samples, _) = feed(feed_capacity(rate), 1);
            let block = [Complex::new(0.25, -0.5); 2048];
            let total = (rate * 0.2) as usize;
            for at in (0..total).step_by(block.len()) {
                assert!(tap.push_on(&block[..block.len().min(total - at)], 100e6));
            }
            assert_eq!(tap.shared.lost.load(Ordering::Relaxed), 0, "{rate} S/s");
            assert!(tap.shared.error().is_none());
            assert_eq!(samples.slots(), total);
            let chunk = samples.read_chunk(total).expect("buffered history");
            let (first, second) = chunk.as_slices();
            assert!(first.iter().chain(second).all(|sample| *sample == block[0]));
            chunk.commit_all();
            assert!(tap.push_on(&block, 100e6));
            assert_eq!(samples.slots(), block.len());
        }
    }

    #[test]
    fn history_feed_memory_is_bounded_at_extreme_rates() {
        assert_eq!(feed_capacity(1.0), MIN_FEED_CAPACITY);
        assert_eq!(feed_capacity(2_400_000.0), 1_200_000);
        assert_eq!(feed_capacity(20_000_000.0), MAX_FEED_CAPACITY);
        assert_eq!(feed_capacity(f64::MAX), MAX_FEED_CAPACITY);
    }

    #[test]
    fn history_feed_failures_report_without_allocating_on_the_producer() {
        let (mut tap, reader, _) = feed(4, 1);
        let samples = ramp(0, 3);
        assert!(tap.push_on(&samples, 100e6));
        assert_no_alloc("history overflow", || assert!(tap.push_on(&samples, 100e6)));
        assert_eq!(tap.shared.lost.load(Ordering::Relaxed), 3);
        assert!(tap.shared.error().expect("overflow").contains("3 samples"));
        drop(reader);
        assert_no_alloc("history stopped", || assert!(!tap.push_on(&samples, 100e6)));
        assert!(tap.shared.error().expect("stopped").contains("stopped"));
    }

    #[test]
    fn history_retune_overflow_stops_without_allocating_or_restarting() {
        let (mut tap, reader, mut marks) = feed(16, 1);
        let samples = ramp(0, 3);
        assert!(tap.push_on(&samples, 101e6));
        assert_no_alloc("history retune overflow", || {
            assert!(!tap.push_on(&samples, 102e6));
        });
        marks.pop().expect("first retune");
        assert!(!tap.push_on(&samples, 103e6));
        assert_eq!(reader.slots(), 3);
        assert!(tap.shared.error().expect("overflow").contains("mark"));
    }

    #[test]
    fn an_overflowing_feed_marks_the_gap_it_spliced_over() {
        let dir = TempDir::new().expect("tempdir");
        let stem = dir.path().join("spliced-history");
        let (mut tap, mut samples, mut marks) = feed(4, 4);
        let mut keeper = keeper(16, tap.shared.clone());
        keeper.begin(SigmfWriter::create(&stem, RATE, 100e6, "test").expect("writer"));
        assert!(tap.push_on(&ramp(0, 4), 100e6));
        assert!(tap.push_on(&ramp(4, 3), 100e6));
        assert!(keeper.drain_samples(&mut samples, &mut marks));
        assert!(tap.push_on(&ramp(7, 2), 100e6));
        assert!(keeper.drain_samples(&mut samples, &mut marks));
        keeper.close();
        let reader = SigmfReader::open(&stem).expect("recording");
        let captures = &reader.meta().captures;
        assert_eq!(captures.len(), 2);
        assert_eq!(captures[1].sample_start, 4);
        assert_eq!(captures[1].global_index, Some(7));
        assert!(captures[1].datetime.is_some());
        assert_eq!(reader.total_samples(), 6);
        assert!(tap.shared.error().expect("overflow").contains("3 samples"));
    }

    #[test]
    fn a_capture_loss_in_the_lane_marks_a_gap_without_allocating() {
        let dir = TempDir::new().expect("tempdir");
        let stem = dir.path().join("lossy-history");
        let (mut tap, mut samples, mut marks) = feed(16, 4);
        let mut keeper = keeper(16, tap.shared.clone());
        keeper.begin(SigmfWriter::create(&stem, RATE, 100e6, "test").expect("writer"));
        let (first, second) = (ramp(0, 4), ramp(10, 3));
        assert!(tap.push(&first, 0, 100e6));
        assert_no_alloc("history capture loss", || {
            assert!(tap.push(&second, 10, 100e6));
        });
        assert!(keeper.drain_samples(&mut samples, &mut marks));
        keeper.close();
        let reader = SigmfReader::open(&stem).expect("recording");
        let captures = &reader.meta().captures;
        assert_eq!(captures.len(), 2);
        assert_eq!(captures[1].sample_start, 4);
        assert_eq!(captures[1].global_index, Some(10));
        assert!(captures[1].datetime.is_some());
        assert_eq!(reader.total_samples(), 7);
        assert!(
            tap.shared.error().is_none(),
            "a capture loss is no feed fault"
        );
    }

    #[test]
    fn a_keeper_waits_out_a_lost_feed_and_marks_the_seam() {
        let dir = TempDir::new().expect("tempdir");
        let stem = dir.path().join("refed");
        let (handle, armed) = start(1_024, RATE, 100e6).expect("armed");
        let ((mut tap, refeed), mut keeper) = armed.commit();
        let control = handle.control();
        assert!(tap.push(&ramp(0, 256), 0, 100e6));
        settle(&handle, 256);
        let writer = SigmfWriter::create(&stem, RATE, 100e6, "test").expect("writer");
        control
            .send(TimeMachineCommand::Capture(Box::new(writer)))
            .expect("capture");
        wait_capture(&handle, 256);

        drop(tap);
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            !keeper.is_finished(),
            "the keeper took a lost feed for its end"
        );
        let mut refed = refeed.tap().expect("refeed");
        assert!(refed.push(&ramp(256, 128), 0, 101e6));
        wait_capture(&handle, 384);
        assert!(handle.shared().capturing(), "the capture survived the swap");
        control.send(TimeMachineCommand::Stop).expect("stop");
        drop(refed);
        drop(refeed);
        keeper.finish();

        let reader = SigmfReader::open(&stem).expect("read back");
        assert_eq!(reader.total_samples(), 384);
        let captures = &reader.meta().captures;
        assert_eq!(captures.len(), 2, "{captures:?}");
        assert_eq!(captures[1].sample_start, 256);
        assert_eq!(captures[1].frequency, Some(101e6));
        let global = captures[1]
            .global_index
            .expect("the seam has a global index");
        assert!(
            global >= 256 + (0.04 * RATE) as u64,
            "50 ms of swap left only {} samples",
            global - 256
        );
        assert!(captures[1].datetime.is_some());
    }

    #[test]
    fn retunes_published_with_new_samples_reach_the_same_recording_chunk() {
        let dir = TempDir::new().expect("tempdir");
        let stem = dir.path().join("concurrent-retune");
        let (mut tap, mut samples, mut marks) = feed(16, 4);
        let mut keeper = keeper(16, tap.shared.clone());
        keeper.begin(SigmfWriter::create(&stem, RATE, 100e6, "test").expect("writer"));
        keeper.drain_marks(&mut marks);
        assert!(tap.push_on(&ramp(0, 3), 101e6));
        assert!(keeper.drain_samples(&mut samples, &mut marks));
        keeper.close();
        let reader = SigmfReader::open(&stem).expect("recording");
        assert_eq!(reader.meta().captures[0].frequency, Some(101e6));
        assert_eq!(reader.total_samples(), 3);
    }

    #[test]
    fn recording_keeps_retunes_that_have_already_left_the_history_window() {
        let dir = TempDir::new().expect("tempdir");
        let stem = dir.path().join("short-history");
        let (mut tap, mut samples, mut marks) = feed(16, 4);
        let mut keeper = keeper(4, tap.shared.clone());
        keeper.begin(SigmfWriter::create(&stem, RATE, 100e6, "test").expect("writer"));
        assert!(tap.push_on(&ramp(0, 2), 100e6));
        assert!(tap.push_on(&ramp(2, 6), 101e6));
        assert!(keeper.drain_samples(&mut samples, &mut marks));
        keeper.close();
        let mut reader = SigmfReader::open(&stem).expect("recording");
        let captures = &reader.meta().captures;
        assert_eq!(captures.len(), 2);
        assert_eq!(captures[0].frequency, Some(100e6));
        assert_eq!(captures[1].sample_start, 2);
        assert_eq!(captures[1].frequency, Some(101e6));
        let mut actual = [Complex::new(0.0, 0.0); 8];
        assert_eq!(reader.read_block(&mut actual).expect("samples"), 8);
        assert_eq!(actual.as_slice(), ramp(0, 8));
    }

    #[test]
    fn history_ring_copy_reuses_storage_and_meets_radio_rate() {
        let mut ring = vec![Complex::new(0.0, 0.0); 2_000_003];
        let samples = ramp(0, 8192);
        let (mut write, mut filled, mut next) = (0, 0, 0);
        let mut transfer = || {
            append(&mut ring, &mut write, &mut filled, &mut next, &samples);
            std::hint::black_box(&ring);
        };
        assert_no_alloc("history ring", &mut transfer);
        let msps = measure_throughput(200, samples.len() as u64, transfer);
        eprintln!("history ring {msps:.1} MS/s");
        assert!(msps > 20.0, "history cannot sustain HackRF: {msps} MS/s");
    }

    #[test]
    fn ragged_history_windows_match_a_sample_queue() {
        for capacity in [1, 2, 7, 32, 127] {
            let mut ring = vec![Complex::new(0.0, 0.0); capacity];
            let (mut write, mut filled, mut next) = (0, 0, 0);
            let mut expected = VecDeque::new();
            for len in [0, 1, 3, 7, 31, 256, 0, 2, 127, 4, 17] {
                let samples = ramp(next, len);
                expected.extend(samples.iter().copied());
                while expected.len() > capacity {
                    expected.pop_front();
                }
                append(&mut ring, &mut write, &mut filled, &mut next, &samples);
                let (first, second) = window(&ring, write, filled);
                assert!(first.iter().chain(second).eq(expected.iter()));
                assert_eq!(filled, expected.len());
            }
        }
    }

    fn ramp(from: u64, len: usize) -> Vec<Complex<f32>> {
        (0..len)
            .map(|i| Complex::new((from + i as u64) as f32, 0.0))
            .collect()
    }

    fn settle(handle: &TimeMachineHandle, held: u64) {
        for _ in 0..500 {
            if handle.shared().held() >= held {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!(
            "the keeper never took {held} samples, it holds {}",
            handle.shared().held()
        );
    }

    fn wait_capture(handle: &TimeMachineHandle, samples: u64) {
        for _ in 0..500 {
            if handle.shared().captured() >= samples {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!(
            "the capture never reached {samples} samples, it wrote {}",
            handle.shared().captured()
        );
    }

    #[test]
    fn the_window_keeps_only_the_last_n_samples() {
        let (handle, armed) = start(1_024, RATE, 100e6).expect("armed");
        let ((mut tap, _), mut keeper) = armed.commit();
        assert!(tap.push_on(&ramp(0, 4_096), 100e6));
        settle(&handle, 1_024);
        assert_eq!(handle.shared().held(), 1_024);
        assert_eq!(handle.capacity(), 1_024);
        drop(tap);
        keeper.finish();
    }

    #[test]
    fn a_capture_lays_down_the_buffered_past_then_keeps_recording() {
        let dir = TempDir::new().expect("tempdir");
        let stem = dir.path().join("tm");
        let (handle, armed) = start(1_024, RATE, 100e6).expect("armed");
        let ((mut tap, _), mut keeper) = armed.commit();
        let control = handle.control();

        assert!(tap.push_on(&ramp(0, 1_024), 100e6));
        settle(&handle, 1_024);
        let writer = SigmfWriter::create(&stem, RATE, 100e6, "test").expect("writer");
        control
            .send(TimeMachineCommand::Capture(Box::new(writer)))
            .expect("capture");
        wait_capture(&handle, 1_024);
        assert!(handle.shared().capturing());

        assert!(tap.push_on(&ramp(1_024, 512), 100e6));
        wait_capture(&handle, 1_536);
        control.send(TimeMachineCommand::Stop).expect("stop");
        drop(tap);
        keeper.finish();

        let reader = SigmfReader::open(&stem).expect("read back");
        assert_eq!(reader.total_samples(), 1_536);
        assert_eq!(reader.meta().captures.len(), 1);
    }

    #[test]
    fn a_retune_inside_the_window_lands_as_its_own_capture_segment() {
        let dir = TempDir::new().expect("tempdir");
        let stem = dir.path().join("retuned");
        let (handle, armed) = start(1_024, RATE, 100e6).expect("armed");
        let ((mut tap, _), mut keeper) = armed.commit();
        let control = handle.control();

        assert!(tap.push_on(&ramp(0, 256), 100e6));
        assert!(tap.push_on(&ramp(256, 256), 101e6));
        settle(&handle, 512);
        let writer = SigmfWriter::create(&stem, RATE, 101e6, "test").expect("writer");
        control
            .send(TimeMachineCommand::Capture(Box::new(writer)))
            .expect("capture");
        wait_capture(&handle, 512);
        control.send(TimeMachineCommand::Stop).expect("stop");
        drop(tap);
        keeper.finish();

        let reader = SigmfReader::open(&stem).expect("read back");
        let captures = &reader.meta().captures;
        assert_eq!(captures.len(), 2);
        assert_eq!(captures[0].frequency, Some(100e6));
        assert_eq!(captures[1].sample_start, 256);
        assert_eq!(captures[1].frequency, Some(101e6));
        assert!(captures[0].datetime.is_some(), "the past is stamped");
    }

    #[test]
    fn the_oldest_sample_is_stamped_before_the_capture_was_asked_for() {
        let dir = TempDir::new().expect("tempdir");
        let stem = dir.path().join("stamped");
        let (handle, armed) = start(48_000, RATE, 100e6).expect("armed");
        let ((mut tap, _), mut keeper) = armed.commit();
        let control = handle.control();
        assert!(tap.push_on(&ramp(0, 48_000), 100e6));
        settle(&handle, 48_000);
        let asked = jiff::Timestamp::now();
        let fix = PositionFix {
            latitude: 52.52,
            longitude: 13.405,
            altitude_m: None,
            accuracy_m: None,
            speed_mps: None,
            track_deg: None,
            time: "2026-08-14T12:00:00Z".to_owned(),
            time_synced: false,
            attitude: sdrmm_wire::Attitude::default(),
        };
        control
            .send(TimeMachineCommand::Position(Some(Box::new(fix))))
            .expect("position");
        let writer = SigmfWriter::create(&stem, RATE, 100e6, "test").expect("writer");
        control
            .send(TimeMachineCommand::Capture(Box::new(writer)))
            .expect("capture");
        wait_capture(&handle, 48_000);
        control.send(TimeMachineCommand::Stop).expect("stop");
        drop(tap);
        keeper.finish();

        let reader = SigmfReader::open(&stem).expect("read back");
        assert!(reader.meta().captures[0].geolocation.is_some());
        let stamp: jiff::Timestamp = reader.meta().captures[0]
            .datetime
            .as_deref()
            .expect("stamped")
            .parse()
            .expect("a timestamp");
        let back = (asked - stamp).as_secs_f64();
        assert!(
            (0.5..2.0).contains(&back),
            "one second of history was stamped {back} s before the press"
        );
    }

    #[test]
    fn a_window_wider_than_the_buffer_keeps_the_newest_samples() {
        let mut ring = vec![Complex::new(0.0, 0.0); 4];
        let (mut write, mut filled, mut next) = (0usize, 0usize, 0u64);
        append(&mut ring, &mut write, &mut filled, &mut next, &ramp(0, 10));
        assert_eq!((filled, next), (4, 10));
        let (head, tail) = window(&ring, write, filled);
        let held: Vec<f32> = head.iter().chain(tail).map(|sample| sample.re).collect();
        assert_eq!(held, vec![6.0, 7.0, 8.0, 9.0]);
    }
}
