use std::{
    ops::Deref,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use crate::{
    DeviceError, GapScope, Recovery, RestartPolicy, RxSink, SILENT_STREAM_TIMEOUT, SampleConverter,
    UNKNOWN_ERROR, Uncertainty, Worker, lock,
    worker::{Claim, Faults},
};

mod loss;
#[cfg(feature = "usb")]
mod usb;

pub use loss::{BlockGap, Counter, Loss, SequenceGap, Sequenced, Stamped, TimestampGap};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StreamFailure {
    pub reason: String,
    pub gone: bool,
}

#[derive(Debug)]
pub enum Next<B> {
    Block(B),
    Idle,
    Ended,
}

pub trait StopHandle: Clone + Send + Sync + 'static {
    fn stop(&self);
}

pub trait CaptureStream: Send + 'static {
    type Block: Deref<Target = [u8]>;
    type Stop: StopHandle;

    fn stop_handle(&self) -> Self::Stop;
    fn next_block(&self, timeout: Duration) -> Next<Self::Block>;
    /// What the transport lost just before `block`, asked once per block before it is converted.
    fn loss(&self, _block: &Self::Block, _bytes_per_sample: u64) -> Loss {
        Loss::None
    }
    fn failure(&self) -> StreamFailure;
    /// Whether a stream that is gone was closed on purpose by the far end.
    fn refused(&self) -> bool {
        false
    }
}

pub trait CaptureRadio: Send + Sync + 'static {
    type Stream: CaptureStream;

    fn arm(&self) -> Result<Self::Stream, DeviceError>;

    /// Arms again from the capture thread. A radio that dials gives up once `running` clears.
    fn rearm(&self, _running: &AtomicBool) -> Result<Self::Stream, DeviceError> {
        self.arm()
    }

    fn disarm(&self) {}

    /// The rate the radio streams at now, for a radio whose rate can change while it streams.
    fn streaming_rate(&self) -> Option<f64> {
        None
    }
}

#[derive(Clone, Copy, Debug)]
pub struct CaptureConfig {
    pub thread_name: &'static str,
    pub radio: &'static str,
    pub block_samples: usize,
    pub sample_rate: f64,
    pub poll: Duration,
    pub silence_timeout: Duration,
    pub restart: RestartPolicy,
}

impl CaptureConfig {
    #[must_use]
    pub fn with_sample_rate(mut self, rate: Option<f64>) -> Self {
        self.sample_rate = rate
            .filter(|rate| rate.is_finite() && *rate > 0.0)
            .unwrap_or(0.0);
        self
    }

    #[must_use]
    pub fn new(thread_name: &'static str, radio: &'static str) -> Self {
        Self {
            thread_name,
            radio,
            block_samples: 32_768,
            sample_rate: 0.0,
            poll: Duration::from_millis(100),
            silence_timeout: SILENT_STREAM_TIMEOUT,
            restart: RestartPolicy::default(),
        }
    }
}

const HOLD_POLL: Duration = Duration::from_millis(10);

#[derive(Debug, Default)]
struct HoldState {
    wanted: AtomicBool,
    capturing: AtomicBool,
    parked: Mutex<bool>,
    changed: Condvar,
}

impl HoldState {
    fn wanted(&self) -> bool {
        self.wanted.load(Ordering::Acquire)
    }

    fn set_parked(&self, parked: bool) {
        *lock(&self.parked) = parked;
        self.changed.notify_all();
    }

    /// Waits with the stream disarmed until the transmitter lets go or the capture stops.
    fn park(&self, running: &AtomicBool) {
        self.set_parked(true);
        let mut parked = lock(&self.parked);
        while self.wanted() && running.load(Ordering::Acquire) {
            parked = self
                .changed
                .wait_timeout(parked, HOLD_POLL)
                .map_or_else(|poisoned| poisoned.into_inner().0, |(guard, _)| guard);
        }
        *parked = false;
    }
}

/// Lets a half-duplex radio's transmitter take the front end from a running capture: the
/// capture disarms, waits, and re-arms into the same sink with the gap booked.
#[derive(Clone)]
pub struct RxHold {
    state: Arc<HoldState>,
    interrupt: Arc<dyn Fn() + Send + Sync>,
}

impl std::fmt::Debug for RxHold {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RxHold")
            .field("wanted", &self.state.wanted())
            .finish_non_exhaustive()
    }
}

impl RxHold {
    /// Returns once the receiver is off the front end, at once when none is running.
    pub fn hold(&self, timeout: Duration) -> Result<(), DeviceError> {
        self.state.wanted.store(true, Ordering::Release);
        (self.interrupt)();
        let deadline = Instant::now() + timeout;
        let mut parked = lock(&self.state.parked);
        while !*parked && self.state.capturing.load(Ordering::Acquire) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                drop(parked);
                self.release();
                return Err(DeviceError::Io(
                    "the receiver did not yield to the transmitter".to_string(),
                ));
            }
            parked = self
                .state
                .changed
                .wait_timeout(parked, left.min(HOLD_POLL))
                .map_or_else(|poisoned| poisoned.into_inner().0, |(guard, _)| guard);
        }
        Ok(())
    }

    pub fn release(&self) {
        self.state.wanted.store(false, Ordering::Release);
        self.state.changed.notify_all();
    }
}

pub struct Capture<R: CaptureRadio> {
    worker: Worker,
    stop: Arc<Mutex<Option<<R::Stream as CaptureStream>::Stop>>>,
    radio: Option<Arc<R>>,
    hold: Arc<HoldState>,
}

impl<R: CaptureRadio> std::fmt::Debug for Capture<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Capture")
            .field("running", &self.is_running())
            .finish_non_exhaustive()
    }
}

impl<R: CaptureRadio> Default for Capture<R> {
    fn default() -> Self {
        Self {
            worker: Worker::new(),
            stop: Arc::new(Mutex::new(None)),
            radio: None,
            hold: Arc::default(),
        }
    }
}

impl<R: CaptureRadio> Capture<R> {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn is_running(&self) -> bool {
        self.worker.is_running()
    }

    #[must_use]
    pub fn hold_handle(&self) -> RxHold {
        let stop = self.stop.clone();
        RxHold {
            state: self.hold.clone(),
            interrupt: Arc::new(move || {
                let stop = lock(&stop).clone();
                if let Some(stop) = stop {
                    stop.stop();
                }
            }),
        }
    }

    pub fn start<C: SampleConverter>(
        &mut self,
        radio: Arc<R>,
        converter: C,
        sink: RxSink,
        config: CaptureConfig,
    ) -> Result<(), DeviceError> {
        if self.is_running() {
            return Err(DeviceError::AlreadyStreaming);
        }
        let stream = match radio.arm() {
            Ok(stream) => stream,
            Err(error) => {
                radio.disarm();
                return Err(error);
            }
        };
        *lock(&self.stop) = Some(stream.stop_handle());
        self.hold.capturing.store(true, Ordering::Release);
        let stop = self.stop.clone();
        let armed = radio.clone();
        let hold = self.hold.clone();
        let faults = Faults::of([&sink]);
        let started = self
            .worker
            .start(config.thread_name, faults, move |running| {
                let _released = Claim::new(|| {
                    armed.disarm();
                    hold.capturing.store(false, Ordering::Release);
                    hold.set_parked(false);
                });
                let shared = Shared {
                    published: &stop,
                    running,
                    hold: &hold,
                };
                supervise(stream, &*armed, &shared, sink, converter, &config);
            });
        match started {
            Ok(()) => {
                self.radio = Some(radio);
                Ok(())
            }
            Err(e) => {
                self.hold.capturing.store(false, Ordering::Release);
                *lock(&self.stop) = None;
                radio.disarm();
                Err(e)
            }
        }
    }

    pub fn stop(&mut self) {
        self.worker.signal_stop();
        if let Some(radio) = &self.radio {
            radio.disarm();
        }
        let stop = lock(&self.stop).clone();
        if let Some(stop) = stop {
            stop.stop();
        }
        self.worker.join();
        if let Some(radio) = self.radio.take() {
            radio.disarm();
        }
        *lock(&self.stop) = None;
    }
}

impl<R: CaptureRadio> Drop for Capture<R> {
    fn drop(&mut self) {
        self.stop();
    }
}

/// What a running capture shares with the device that owns it.
struct Shared<'a, S: StopHandle> {
    published: &'a Mutex<Option<S>>,
    running: &'a AtomicBool,
    hold: &'a HoldState,
}

/// Runs the capture to its end, then takes the radio back once the last stream is dropped, so a
/// radio that lends its buffers to a stream is never torn down under one.
fn supervise<R: CaptureRadio, C: SampleConverter>(
    stream: R::Stream,
    radio: &R,
    shared: &Shared<'_, <R::Stream as CaptureStream>::Stop>,
    mut sink: RxSink,
    mut converter: C,
    config: &CaptureConfig,
) {
    restart_in_place(stream, radio, shared, &mut sink, &mut converter, config);
    radio.disarm();
}

fn restart_in_place<R: CaptureRadio, C: SampleConverter>(
    mut stream: R::Stream,
    radio: &R,
    shared: &Shared<'_, <R::Stream as CaptureStream>::Stop>,
    sink: &mut RxSink,
    converter: &mut C,
    config: &CaptureConfig,
) {
    let Shared {
        published,
        running,
        hold,
    } = *shared;
    let mut policy = config.restart;
    loop {
        let started = Instant::now();
        let Some((failure, quiet)) = drain(&stream, running, sink, converter, config, &hold.wanted)
        else {
            break;
        };
        if !running.load(Ordering::Acquire) {
            break;
        }
        if hold.wanted() {
            let held = Instant::now();
            drop(stream);
            radio.disarm();
            converter.reset();
            hold.park(running);
            let Some(fresh) = rearm(radio, running, &mut policy, sink, config, Duration::ZERO)
            else {
                break;
            };
            *lock(published) = Some(fresh.stop_handle());
            let deaf = (held.elapsed().as_secs_f64() * live_rate(radio, config)).ceil() as u64;
            sink.deaf(deaf);
            sink.realigned(Uncertainty::Rearmed, UNKNOWN_ERROR, GapScope::Lane);
            stream = fresh;
            continue;
        }
        if failure.gone {
            sink.fail(if stream.refused() {
                DeviceError::Refused(failure.reason)
            } else {
                DeviceError::Disconnected(failure.reason)
            });
            break;
        }
        let delivering = started.elapsed().saturating_sub(quiet);
        let Recovery::RetryAfter { attempt, delay } = policy.on_failure(delivering) else {
            sink.fail(DeviceError::Io(format!(
                "device lost after {} restart attempts: {}",
                policy.attempts() - 1,
                failure.reason
            )));
            break;
        };
        tracing::warn!(
            radio = config.radio,
            attempt,
            ?delay,
            reason = %failure.reason,
            "stream failed; restarting in place"
        );
        let recovering = Instant::now();
        drop(stream);
        converter.reset();
        let Some(fresh) = rearm(radio, running, &mut policy, sink, config, delay) else {
            break;
        };
        *lock(published) = Some(fresh.stop_handle());
        if !running.load(Ordering::Acquire) {
            break;
        }
        tracing::info!(radio = config.radio, attempt, "stream restarted");
        let lost =
            ((quiet + recovering.elapsed()).as_secs_f64() * live_rate(radio, config)).ceil() as u64;
        sink.dropped_estimate(lost, lost, GapScope::Lane);
        sink.realigned(Uncertainty::Rearmed, UNKNOWN_ERROR, GapScope::Lane);
        stream = fresh;
    }
}

fn live_rate<R: CaptureRadio>(radio: &R, config: &CaptureConfig) -> f64 {
    radio
        .streaming_rate()
        .filter(|rate| rate.is_finite() && *rate > 0.0)
        .unwrap_or(config.sample_rate)
}

fn rearm<R: CaptureRadio>(
    radio: &R,
    running: &AtomicBool,
    policy: &mut RestartPolicy,
    sink: &mut RxSink,
    config: &CaptureConfig,
    mut delay: Duration,
) -> Option<R::Stream> {
    loop {
        std::thread::sleep(delay);
        if !running.load(Ordering::Acquire) {
            return None;
        }
        let refused = match radio.rearm(running) {
            Ok(fresh) => return Some(fresh),
            Err(_) if !running.load(Ordering::Acquire) => return None,
            Err(error @ (DeviceError::Disconnected(_) | DeviceError::Refused(_))) => {
                sink.fail(error);
                return None;
            }
            Err(e) => e,
        };
        let Recovery::RetryAfter {
            attempt,
            delay: again,
        } = policy.on_failure(Duration::ZERO)
        else {
            sink.fail(DeviceError::Io(format!("stream restart failed: {refused}")));
            return None;
        };
        tracing::warn!(
            radio = config.radio,
            attempt,
            ?again,
            reason = %refused,
            "could not re-arm the radio; dialling again"
        );
        delay = again;
    }
}

pub fn drain_stream<S: CaptureStream, C: SampleConverter>(
    stream: &S,
    running: &AtomicBool,
    sink: &mut RxSink,
    converter: &mut C,
    config: &CaptureConfig,
) -> Option<StreamFailure> {
    let unheld = AtomicBool::new(false);
    drain(stream, running, sink, converter, config, &unheld).map(|(failure, _)| failure)
}

fn drain<S: CaptureStream, C: SampleConverter>(
    stream: &S,
    running: &AtomicBool,
    sink: &mut RxSink,
    converter: &mut C,
    config: &CaptureConfig,
    held: &AtomicBool,
) -> Option<(StreamFailure, Duration)> {
    let chunk_size = config.block_samples.max(1);
    let mut last_block = Instant::now();
    while running.load(Ordering::Acquire) {
        if held.load(Ordering::Acquire) {
            return Some((
                StreamFailure {
                    reason: "held for the transmitter".to_string(),
                    gone: false,
                },
                last_block.elapsed(),
            ));
        }
        match stream.next_block(config.poll) {
            Next::Block(block) => {
                last_block = Instant::now();
                let loss = stream.loss(&block, converter.bytes_per_sample());
                if loss.is_loss() {
                    converter.reset();
                }
                let samples = converter.convert(&block);
                book(loss, samples.len() as u64, sink, config);
                for chunk in samples.chunks(chunk_size) {
                    sink.push(chunk);
                }
            }
            Next::Idle => {
                if last_block.elapsed() >= config.silence_timeout {
                    return Some((
                        StreamFailure {
                            reason: format!("no samples for {:?}", config.silence_timeout),
                            gone: false,
                        },
                        last_block.elapsed(),
                    ));
                }
            }
            Next::Ended => return Some((stream.failure(), last_block.elapsed())),
        }
    }
    None
}

/// Books what the transport lost before a block of `delivered` samples, ahead of the block.
fn book(loss: Loss, delivered: u64, sink: &mut RxSink, config: &CaptureConfig) {
    match loss {
        Loss::None => {}
        Loss::Samples(gap) => {
            if gap.exact > 0 {
                sink.dropped(gap.exact);
            }
            if gap.estimated > 0 {
                sink.dropped_estimate(gap.estimated, gap.estimated, GapScope::Lane);
            }
        }
        Loss::Transfers(0) => {}
        Loss::Transfers(transfers) => {
            let lost = transfers.saturating_mul(delivered);
            tracing::warn!(
                radio = config.radio,
                transfers,
                lost,
                "transport dropped transfers"
            );
            let error = if lost == 0 { UNKNOWN_ERROR } else { lost };
            sink.dropped_estimate(lost, error, GapScope::Lane);
        }
        Loss::Unsized => sink.realigned(Uncertainty::Overflow, UNKNOWN_ERROR, GapScope::Lane),
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::VecDeque,
        sync::{
            atomic::{AtomicUsize, Ordering},
            mpsc,
        },
    };

    use super::*;
    use crate::{LaneEvent, Sample, SinkItem};

    #[derive(Clone, Debug)]
    enum Step {
        Block(Vec<u8>),
        After(Loss, Vec<u8>),
        AfterBytes(BlockGap, Vec<u8>),
        Quiet,
        Fail { reason: &'static str, gone: bool },
    }

    #[derive(Clone, Debug, Default)]
    struct FakeStop {
        stopped: Arc<AtomicBool>,
    }

    impl StopHandle for FakeStop {
        fn stop(&self) {
            self.stopped.store(true, Ordering::Release);
        }
    }

    #[derive(Debug)]
    struct FakeStream {
        steps: Mutex<VecDeque<Step>>,
        failure: Mutex<Option<StreamFailure>>,
        stop: FakeStop,
        stop_on_failure: Option<Arc<AtomicBool>>,
        loss: Mutex<Loss>,
        bytes: Mutex<Option<BlockGap>>,
    }

    impl CaptureStream for FakeStream {
        type Block = Vec<u8>;
        type Stop = FakeStop;

        fn stop_handle(&self) -> FakeStop {
            self.stop.clone()
        }

        fn next_block(&self, _timeout: Duration) -> Next<Vec<u8>> {
            let step = lock(&self.steps).pop_front();
            match step {
                Some(Step::Block(bytes)) => Next::Block(bytes),
                Some(Step::After(loss, bytes)) => {
                    *lock(&self.loss) = loss;
                    Next::Block(bytes)
                }
                Some(Step::AfterBytes(gap, bytes)) => {
                    *lock(&self.bytes) = Some(gap);
                    Next::Block(bytes)
                }
                Some(Step::Quiet) | None => Next::Idle,
                Some(Step::Fail { reason, gone }) => {
                    *lock(&self.failure) = Some(StreamFailure {
                        reason: reason.to_string(),
                        gone,
                    });
                    if let Some(running) = &self.stop_on_failure {
                        running.store(false, Ordering::Release);
                    }
                    Next::Ended
                }
            }
        }

        fn loss(&self, _block: &Vec<u8>, bytes_per_sample: u64) -> Loss {
            let bytes = lock(&self.bytes).take();
            bytes.map_or_else(
                || std::mem::take(&mut *lock(&self.loss)),
                |bytes| {
                    Loss::samples(BlockGap::from_bytes(
                        bytes.exact,
                        bytes.estimated,
                        bytes_per_sample,
                    ))
                },
            )
        }

        fn failure(&self) -> StreamFailure {
            lock(&self.failure).take().unwrap_or(StreamFailure {
                reason: "ended".to_string(),
                gone: false,
            })
        }
    }

    #[derive(Debug)]
    struct FakeRadio {
        streams: Mutex<VecDeque<Vec<Step>>>,
        arms: AtomicUsize,
        disarms: AtomicUsize,
        armed: AtomicBool,
        refuse_arm_from: AtomicUsize,
        refuse_arm_once: AtomicUsize,
        unplugged: AtomicBool,
        stop_on_failure: AtomicBool,
        running: Mutex<Option<Arc<AtomicBool>>>,
        rate: Mutex<Option<f64>>,
    }

    impl FakeRadio {
        fn with(streams: impl IntoIterator<Item = Vec<Step>>) -> Arc<Self> {
            Arc::new(Self {
                streams: Mutex::new(streams.into_iter().collect()),
                arms: AtomicUsize::new(0),
                disarms: AtomicUsize::new(0),
                armed: AtomicBool::new(false),
                refuse_arm_from: AtomicUsize::new(usize::MAX),
                refuse_arm_once: AtomicUsize::new(usize::MAX),
                unplugged: AtomicBool::new(false),
                stop_on_failure: AtomicBool::new(false),
                running: Mutex::new(None),
                rate: Mutex::new(None),
            })
        }

        fn arms(&self) -> usize {
            self.arms.load(Ordering::SeqCst)
        }

        fn disarms(&self) -> usize {
            self.disarms.load(Ordering::SeqCst)
        }

        fn is_armed(&self) -> bool {
            self.armed.load(Ordering::SeqCst)
        }

        fn stop_when_it_faults(&self) {
            self.stop_on_failure.store(true, Ordering::SeqCst);
        }

        fn refuse_arm_from(&self, n: usize) {
            self.refuse_arm_from.store(n, Ordering::SeqCst);
        }

        fn refuse_arm(&self, n: usize) {
            self.refuse_arm_once.store(n, Ordering::SeqCst);
        }

        fn unplugged_from(&self, n: usize) {
            self.unplugged.store(true, Ordering::SeqCst);
            self.refuse_arm_from(n);
        }
    }

    impl CaptureRadio for FakeRadio {
        type Stream = FakeStream;

        fn arm(&self) -> Result<FakeStream, DeviceError> {
            let nth = self.arms.fetch_add(1, Ordering::SeqCst);
            if nth == self.refuse_arm_once.load(Ordering::SeqCst) {
                return Err(DeviceError::Io("radio busy".to_string()));
            }
            if nth >= self.refuse_arm_from.load(Ordering::SeqCst) {
                return Err(if self.unplugged.load(Ordering::SeqCst) {
                    DeviceError::Disconnected("control transfer failed".to_string())
                } else {
                    DeviceError::Io("radio refused to arm".to_string())
                });
            }
            self.armed.store(true, Ordering::SeqCst);
            Ok(FakeStream {
                steps: Mutex::new(lock(&self.streams).pop_front().unwrap_or_default().into()),
                failure: Mutex::new(None),
                stop: FakeStop::default(),
                stop_on_failure: self
                    .stop_on_failure
                    .load(Ordering::SeqCst)
                    .then(|| lock(&self.running).clone())
                    .flatten(),
                loss: Mutex::new(Loss::None),
                bytes: Mutex::new(None),
            })
        }

        fn disarm(&self) {
            self.disarms.fetch_add(1, Ordering::SeqCst);
            self.armed.store(false, Ordering::SeqCst);
        }

        fn streaming_rate(&self) -> Option<f64> {
            *lock(&self.rate)
        }
    }

    #[derive(Debug)]
    struct FakeConverter {
        width: usize,
        out: Vec<Sample>,
        resets: Arc<AtomicUsize>,
    }

    impl FakeConverter {
        fn bytes(width: usize) -> Self {
            Self {
                width,
                out: Vec::new(),
                resets: Arc::new(AtomicUsize::new(0)),
            }
        }
    }

    impl Default for FakeConverter {
        fn default() -> Self {
            Self::bytes(1)
        }
    }

    impl SampleConverter for FakeConverter {
        fn convert(&mut self, bytes: &[u8]) -> &[Sample] {
            self.out.clear();
            self.out.extend(
                bytes
                    .chunks_exact(self.width)
                    .map(|sample| Sample::new(f32::from(sample[0]), 0.0)),
            );
            &self.out
        }

        fn reset(&mut self) {
            self.resets.fetch_add(1, Ordering::SeqCst);
        }

        fn bytes_per_sample(&self) -> u64 {
            self.width as u64
        }
    }

    #[derive(Debug)]
    struct BrokenConverter;

    impl SampleConverter for BrokenConverter {
        fn convert(&mut self, _bytes: &[u8]) -> &[Sample] {
            panic!("the converter broke");
        }

        fn reset(&mut self) {}
    }

    fn config() -> CaptureConfig {
        CaptureConfig {
            poll: Duration::from_millis(1),
            restart: RestartPolicy {
                base_delay: Duration::from_millis(1),
                max_delay: Duration::from_millis(1),
                ..RestartPolicy::default()
            },
            ..CaptureConfig::new("test-capture", "fake")
        }
    }

    #[derive(Debug)]
    struct Run {
        blocks: Vec<Vec<f32>>,
        starts: Vec<u64>,
        events: Vec<LaneEvent>,
        resets: usize,
        fault: Option<String>,
    }

    fn supervised(radio: &Arc<FakeRadio>, config: CaptureConfig) -> Run {
        supervised_with(radio, config, FakeConverter::default())
    }

    fn supervised_with(
        radio: &Arc<FakeRadio>,
        config: CaptureConfig,
        converter: FakeConverter,
    ) -> Run {
        let resets = converter.resets.clone();
        let running = Arc::new(AtomicBool::new(true));
        *lock(&radio.running) = Some(running.clone());
        let (block_tx, block_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let (fault_tx, fault_rx) = mpsc::channel();
        let sink = RxSink::with_items(
            move |item: SinkItem<'_>| match item {
                SinkItem::Samples { samples, index } => {
                    let _ = block_tx.send((index, samples.iter().map(|s| s.re).collect()));
                }
                SinkItem::Event(event) => {
                    let _ = event_tx.send(event);
                }
            },
            move |err| {
                let _ = fault_tx.send(err.to_string());
            },
        );
        let stream = radio.arm().expect("first arm");
        let published = Mutex::new(Some(stream.stop_handle()));
        let shared = Shared {
            published: &published,
            running: &running,
            hold: &HoldState::default(),
        };
        supervise(stream, &**radio, &shared, sink, converter, &config);
        let (starts, blocks) = block_rx.try_iter().unzip();
        Run {
            blocks,
            starts,
            events: event_rx.try_iter().collect(),
            resets: resets.load(Ordering::SeqCst),
            fault: fault_rx.try_recv().ok(),
        }
    }

    fn stalled() -> Vec<Step> {
        vec![Step::Fail {
            reason: "stalled",
            gone: false,
        }]
    }

    #[test]
    fn a_held_capture_leaves_the_front_end_and_resumes_into_the_same_sink() {
        let radio = FakeRadio::with([vec![Step::Block(vec![1, 2])], vec![Step::Block(vec![3])]]);
        let (block_tx, block_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let sink = RxSink::with_items(
            move |item: SinkItem<'_>| match item {
                SinkItem::Samples { samples, index } => {
                    let _ = block_tx.send((index, samples.len()));
                }
                SinkItem::Event(event) => {
                    let _ = event_tx.send(event);
                }
            },
            |_| {},
        );
        let mut capture = Capture::<FakeRadio>::new();
        let hold = capture.hold_handle();
        hold.hold(Duration::from_millis(50))
            .expect("nothing to hold before the capture starts");
        hold.release();
        let rate = Some(1_000_000.0);
        capture
            .start(
                radio.clone(),
                FakeConverter::default(),
                sink,
                config().with_sample_rate(rate),
            )
            .expect("started");
        assert_eq!(
            block_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("first block"),
            (0, 2)
        );

        hold.hold(Duration::from_secs(5))
            .expect("the receiver yields");
        assert!(!radio.is_armed(), "a held capture left the radio armed");
        assert_eq!(radio.arms(), 1);
        std::thread::sleep(Duration::from_millis(20));
        hold.release();

        let (index, len) = block_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("a block after the hold");
        assert_eq!(len, 1);
        assert!(index >= 2 + 20_000, "the hold booked {index} samples");
        assert_eq!(radio.arms(), 2);
        let rearmed = event_rx.try_iter().any(|event| {
            matches!(
                event,
                LaneEvent::Uncertain {
                    cause: Uncertainty::Rearmed,
                    ..
                }
            )
        });
        assert!(rearmed, "the lane was not told it re-armed");
        capture.stop();
        hold.hold(Duration::from_millis(50))
            .expect("nothing to hold once the capture stopped");
    }

    #[test]
    fn blocks_reach_the_sink_and_a_device_that_is_gone_ends_the_capture() {
        let radio = FakeRadio::with([vec![
            Step::Block(vec![1, 2]),
            Step::Fail {
                reason: "unplugged",
                gone: true,
            },
        ]]);
        let run = supervised(&radio, config());
        assert_eq!(run.blocks, vec![vec![1.0, 2.0]]);
        assert_eq!(
            run.fault.as_deref(),
            Some("the radio is no longer attached (unplugged)")
        );
        assert_eq!(radio.arms(), 1);
        assert!(!radio.is_armed(), "the supervisor disarms on its way out");
    }

    #[test]
    fn a_transient_failure_restarts_in_place_and_keeps_delivering() {
        let radio = FakeRadio::with([
            vec![
                Step::Block(vec![1]),
                Step::Fail {
                    reason: "stalled",
                    gone: false,
                },
            ],
            vec![
                Step::Block(vec![2]),
                Step::Fail {
                    reason: "unplugged",
                    gone: true,
                },
            ],
        ]);
        let run = supervised(&radio, config());
        assert_eq!(run.blocks, vec![vec![1.0], vec![2.0]]);
        assert_eq!(radio.arms(), 2, "the stream was re-armed once");
        assert!(
            run.fault.is_some_and(|fault| fault.contains("unplugged")),
            "only the unrecoverable failure reaches the engine"
        );
    }

    #[test]
    fn a_stop_racing_a_failure_never_re_arms() {
        let radio = FakeRadio::with([stalled(), stalled()]);
        radio.stop_when_it_faults();
        let run = supervised(&radio, config());
        assert_eq!(
            radio.arms(),
            1,
            "the radio must not be re-armed after a stop"
        );
        assert!(!radio.is_armed());
        assert!(run.fault.is_none(), "a requested stop is not a fault");
    }

    #[test]
    fn restarts_run_out_and_the_engine_hears_about_it() {
        let radio = FakeRadio::with([stalled(), stalled(), stalled(), stalled()]);
        let run = supervised(&radio, config());
        assert_eq!(radio.arms(), 4);
        let fault = run.fault.expect("a fault after the last attempt");
        assert!(fault.contains("after 3 restart attempts"), "{fault}");
        assert!(!radio.is_armed());
    }

    #[test]
    fn a_radio_that_cannot_re_arm_is_tried_again_until_the_budget_is_out() {
        let radio = FakeRadio::with([stalled()]);
        radio.refuse_arm_from(1);
        let run = supervised(&radio, config());
        let fault = run.fault.expect("a fault");
        assert!(fault.contains("stream restart failed"), "{fault}");
        assert_eq!(
            radio.arms(),
            4,
            "a radio that refuses once is dialled again, within the restart budget"
        );
    }

    #[test]
    fn a_radio_that_refuses_once_streams_again_on_the_next_attempt() {
        let radio = FakeRadio::with([
            stalled(),
            vec![
                Step::Block(vec![9]),
                Step::Fail {
                    reason: "unplugged",
                    gone: true,
                },
            ],
        ]);
        radio.refuse_arm(1);
        let run = supervised(&radio, config());
        assert_eq!(run.blocks, vec![vec![9.0]]);
        assert_eq!(
            radio.arms(),
            3,
            "the refused attempt did not end the stream"
        );
        let fault = run.fault.expect("the unplug ends it");
        assert!(!fault.contains("restart failed"), "{fault}");
    }

    #[test]
    fn a_radio_unplugged_mid_stream_reports_that_and_not_the_restart_it_tripped_over() {
        let radio = FakeRadio::with([stalled()]);
        radio.unplugged_from(1);
        let run = supervised(&radio, config());
        let fault = run.fault.expect("a fault");
        assert!(fault.contains("no longer attached"), "{fault}");
        assert!(
            !fault.contains("restart"),
            "an unplugged radio is not a restart failure: {fault}"
        );
    }

    #[test]
    fn a_silent_stream_is_treated_as_a_failure() {
        let quiet = || vec![Step::Quiet];
        let radio = FakeRadio::with([quiet(), quiet(), quiet(), quiet()]);
        let run = supervised(
            &radio,
            CaptureConfig {
                silence_timeout: Duration::ZERO,
                ..config()
            },
        );
        assert_eq!(
            radio.arms(),
            4,
            "silence is restarted like any other failure"
        );
        let fault = run.fault.expect("silence eventually faults the device");
        assert!(fault.contains("no samples for"), "{fault}");
    }

    #[test]
    fn a_stream_that_never_delivers_earns_no_fresh_budget_by_staying_silent() {
        let silence = Duration::from_millis(20);
        let radio = FakeRadio::with(Vec::new());
        let run = supervised(
            &radio,
            CaptureConfig {
                silence_timeout: silence,
                restart: RestartPolicy {
                    min_healthy: silence,
                    ..config().restart
                },
                ..config()
            },
        );
        assert_eq!(radio.arms(), 4, "the budget is spent, not renewed");
        let fault = run.fault.expect("a radio that never streams faults");
        assert!(fault.contains("no samples for"), "{fault}");
    }

    #[test]
    fn a_converted_block_is_split_into_sink_sized_pushes() {
        let radio = FakeRadio::with([vec![
            Step::Block(vec![1, 2, 3, 4, 5]),
            Step::Fail {
                reason: "done",
                gone: true,
            },
        ]]);
        let run = supervised(
            &radio,
            CaptureConfig {
                block_samples: 2,
                ..config()
            },
        );
        assert_eq!(
            run.blocks,
            vec![vec![1.0, 2.0], vec![3.0, 4.0], vec![5.0]],
            "the tail is pushed short rather than held back"
        );
    }

    fn gone() -> Step {
        Step::Fail {
            reason: "done",
            gone: true,
        }
    }

    fn gap(exact: u64, estimated: u64) -> BlockGap {
        BlockGap { exact, estimated }
    }

    type LossCase = (&'static str, Loss, [u64; 3], Vec<LaneEvent>, usize);

    fn estimated_gap(at: u64, error: u64) -> LaneEvent {
        LaneEvent::Uncertain {
            at,
            error,
            scope: GapScope::Lane,
            cause: Uncertainty::EstimatedGap,
        }
    }

    #[test]
    fn every_loss_a_stream_reports_is_booked_before_its_block() {
        let overflow = LaneEvent::Uncertain {
            at: 2,
            error: UNKNOWN_ERROR,
            scope: GapScope::Lane,
            cause: Uncertainty::Overflow,
        };
        let cases: [LossCase; 8] = [
            ("none", Loss::None, [0, 2, 4], vec![], 0),
            (
                "empty samples",
                Loss::Samples(gap(0, 0)),
                [0, 2, 4],
                vec![],
                0,
            ),
            ("no transfers", Loss::Transfers(0), [0, 2, 4], vec![], 0),
            ("exact", Loss::exact(3), [0, 5, 7], vec![], 1),
            (
                "estimated",
                Loss::estimated(5),
                [0, 7, 9],
                vec![estimated_gap(7, 5)],
                1,
            ),
            (
                "exact and estimated",
                Loss::samples(gap(3, 5)),
                [0, 10, 12],
                vec![estimated_gap(10, 5)],
                1,
            ),
            (
                "transfers",
                Loss::transfers(2),
                [0, 6, 8],
                vec![estimated_gap(6, 4)],
                1,
            ),
            ("unsized", Loss::Unsized, [0, 2, 4], vec![overflow], 1),
        ];
        for (name, loss, starts, events, resets) in cases {
            let radio = FakeRadio::with([vec![
                Step::Block(vec![1, 2]),
                Step::After(loss, vec![3, 4]),
                Step::Block(vec![5, 6]),
                gone(),
            ]]);
            let run = supervised(&radio, config());
            assert_eq!(
                run.blocks,
                vec![vec![1.0, 2.0], vec![3.0, 4.0], vec![5.0, 6.0]],
                "{name}"
            );
            assert_eq!(run.starts, starts, "{name}");
            assert_eq!(run.events, events, "{name}");
            assert_eq!(
                run.resets, resets,
                "{name}: only a loss breaks the converter's carry"
            );
        }
    }

    #[test]
    fn a_byte_gap_is_counted_in_samples_of_the_converter_width() {
        let radio = FakeRadio::with([vec![
            Step::Block(vec![1, 0, 0, 0]),
            Step::AfterBytes(gap(16, 8), vec![2, 0, 0, 0]),
            gone(),
        ]]);
        let run = supervised_with(&radio, config(), FakeConverter::bytes(4));
        assert_eq!(run.blocks, vec![vec![1.0], vec![2.0]]);
        assert_eq!(run.starts, vec![0, 7]);
        assert_eq!(run.events, vec![estimated_gap(7, 2)]);
    }

    #[test]
    fn transfers_lost_before_an_empty_block_have_an_unknown_error() {
        let radio = FakeRadio::with([vec![
            Step::Block(vec![1]),
            Step::After(Loss::transfers(1), Vec::new()),
            gone(),
        ]]);
        let run = supervised(&radio, config());
        assert_eq!(run.events, vec![estimated_gap(1, UNKNOWN_ERROR)]);
    }

    #[test]
    fn a_restart_books_its_gap_at_the_rate_the_radio_streams_now() {
        let radio = FakeRadio::with([stalled(), vec![Step::Block(vec![2]), gone()]]);
        *lock(&radio.rate) = Some(1_000_000.0);
        let run = supervised(&radio, config());
        let lost = run.events.iter().find_map(|event| match event {
            LaneEvent::Uncertain {
                error,
                cause: Uncertainty::EstimatedGap,
                ..
            } => Some(*error),
            _ => None,
        });
        assert!(
            lost.is_some_and(|lost| lost > 0),
            "the restart took time at the radio's rate: {:?}",
            run.events
        );
    }

    #[test]
    fn a_restarted_stream_reports_an_uncertain_timeline() {
        let radio = FakeRadio::with([
            vec![
                Step::Block(vec![1]),
                Step::Fail {
                    reason: "stalled",
                    gone: false,
                },
            ],
            vec![Step::Block(vec![2]), gone()],
        ]);
        let run = supervised(&radio, config().with_sample_rate(Some(1_000_000.0)));
        assert_eq!(run.blocks, vec![vec![1.0], vec![2.0]]);
        let [
            LaneEvent::Uncertain {
                at,
                error: lost,
                scope: GapScope::Lane,
                cause: Uncertainty::EstimatedGap,
            },
            rearmed,
        ] = run.events[..]
        else {
            panic!(
                "a restart books an estimated gap and a rearm: {:?}",
                run.events
            );
        };
        assert!(lost > 0, "the restart took time, so samples were lost");
        assert_eq!(at, 1 + lost);
        assert_eq!(
            rearmed,
            LaneEvent::Uncertain {
                at,
                error: UNKNOWN_ERROR,
                scope: GapScope::Lane,
                cause: Uncertainty::Rearmed,
            }
        );
        assert_eq!(run.starts, vec![0, at]);
    }

    #[test]
    fn a_capture_that_never_started_holds_no_radio_to_disturb() {
        let mut capture = Capture::<FakeRadio>::new();
        assert!(!capture.is_running());
        capture.stop();
        assert!(!capture.is_running());
    }

    #[test]
    fn stopping_leaves_the_radio_disarmed_however_it_raced() {
        for _ in 0..32 {
            let quiet = || vec![Step::Quiet];
            let radio = FakeRadio::with([stalled(), quiet(), quiet(), quiet()]);
            let mut capture = Capture::new();
            capture
                .start(
                    radio.clone(),
                    FakeConverter::default(),
                    RxSink::new(|_, _| {}),
                    config(),
                )
                .expect("start");
            capture.stop();
            assert!(!capture.is_running());
            assert!(!radio.is_armed(), "the radio was left armed after a stop");
            assert!(radio.disarms() > 0);
        }
    }

    #[test]
    fn a_hold_right_after_start_waits_for_the_receiver_to_let_go() {
        for _ in 0..32 {
            let quiet = || vec![Step::Quiet];
            let radio = FakeRadio::with([quiet(), quiet()]);
            let mut capture = Capture::new();
            let hold = capture.hold_handle();
            capture
                .start(
                    radio.clone(),
                    FakeConverter::default(),
                    RxSink::new(|_, _| {}),
                    config(),
                )
                .expect("start");
            hold.hold(Duration::from_secs(5))
                .expect("the receiver yields");
            assert!(
                !radio.is_armed(),
                "the hold returned with the receiver still on the front end"
            );
            hold.release();
            capture.stop();
        }
    }

    #[test]
    fn a_panicking_capture_faults_the_sink_and_lets_go_of_the_radio() {
        let radio = FakeRadio::with([vec![Step::Block(vec![1])]]);
        let (fault_tx, fault_rx) = mpsc::channel();
        let sink = RxSink::with_fatal_handler(
            |_, _| {},
            move |err| {
                let _ = fault_tx.send(err.to_string());
            },
        );
        let mut capture = Capture::new();
        capture
            .start(radio.clone(), BrokenConverter, sink, config())
            .expect("start");
        let fault = fault_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the panic reaches the engine");
        assert!(fault.contains("panicked"), "{fault}");
        assert!(fault.contains("the converter broke"), "{fault}");
        assert!(!radio.is_armed(), "a panicked capture left the radio armed");
        capture.stop();
    }

    #[test]
    fn a_second_start_is_refused_and_a_second_stop_is_a_no_op() {
        let quiet = || vec![Step::Quiet];
        let radio = FakeRadio::with([quiet(), quiet()]);
        let mut capture = Capture::new();
        capture
            .start(
                radio.clone(),
                FakeConverter::default(),
                RxSink::new(|_, _| {}),
                config(),
            )
            .expect("start");
        assert!(matches!(
            capture.start(
                radio.clone(),
                FakeConverter::default(),
                RxSink::new(|_, _| {}),
                config()
            ),
            Err(DeviceError::AlreadyStreaming)
        ));
        capture.stop();
        let after = radio.disarms();
        capture.stop();
        assert_eq!(radio.disarms(), after, "a stopped capture holds no radio");
        capture
            .start(
                radio,
                FakeConverter::default(),
                RxSink::new(|_, _| {}),
                config(),
            )
            .expect("restart");
    }

    #[test]
    fn a_radio_that_refuses_to_arm_never_starts_a_thread() {
        let radio = FakeRadio::with([]);
        radio.refuse_arm_from(0);
        let mut capture = Capture::new();
        let error = capture
            .start(
                radio.clone(),
                FakeConverter::default(),
                RxSink::new(|_, _| {}),
                config(),
            )
            .expect_err("arm refused");
        assert!(matches!(error, DeviceError::Io(_)));
        assert!(!capture.is_running());
        assert!(!radio.is_armed());
        assert_eq!(
            radio.disarms(),
            1,
            "an arm that failed half way is still taken back"
        );
    }
}
