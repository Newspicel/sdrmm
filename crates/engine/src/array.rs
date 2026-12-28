mod aggregator;
mod align;
mod batch;
mod board;
mod capture;
mod controller;
mod correct;
mod dedicated;
mod host;
mod record;
mod tap;
pub(crate) mod tier;
mod track;
pub(crate) mod tuner;
mod warm;
mod window;
mod worker;

use std::{
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread::Thread,
};

use rtrb::{Consumer, Producer, RingBuffer};
use sdrmm_array::{GeoFix, MAX_LANES};
use sdrmm_device::{GapScope, Supervised, lock};
use sdrmm_wire::{
    ArrayCalRecord, ArrayFailure, ArrayNode, ArrayOrientation, ArrayTune, ArrayTuningMode,
    Coherence, ProcessorParams, SurfaceFrame,
};
use tokio::sync::broadcast;

pub use sdrmm_array::ProcessorAction;

use crate::EngineError;

pub(crate) use aggregator::AggregatorExit;
#[cfg(test)]
pub(crate) use aggregator::{PoseRing, oriented};
pub(crate) use board::StatusBoard;
pub(crate) use capture::{
    CaptureBuffers, CaptureJob, CaptureRequest, Solution, SolveFailure, SolveSummary,
};
pub(crate) use controller::{
    ControlCommand, ControlConfig, NoiseSwitch, SyncContext, spawn_controller,
};
pub(crate) use correct::CorrectionSet;
use correct::{correction_stage, spawn_stage};
pub(crate) use dedicated::{DedicatedPlan, DedicatedRunner, Prepared, engine_host};
pub(crate) use host::{
    ArrayShape, HostPlan, HostSinks, ProcessorHost, ProcessorStats, SteerInput, SteerMailbox,
};
pub(crate) use record::{ArrayRecording, RecordShared, RecordTap, arm as arm_recording};
pub(crate) use tap::{LaneFeed, TapPort, TapWriter};
pub(crate) use tier::TierDecision;
pub(crate) use window::BlankCause;
pub(crate) use worker::spawn_worker;

pub(crate) const COMMAND_SLOTS: usize = 64;
pub(crate) const CONTROL_EVENT_SLOTS: usize = 256;

static NEXT_RUNTIME: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
pub(crate) const fn align_notes() -> align::AlignNotes {
    align::AlignNotes::new()
}

#[cfg(test)]
pub(crate) fn noted_marks(notes: &align::AlignNotes) -> Vec<sdrmm_device::LaneMark> {
    notes
        .as_slice()
        .iter()
        .filter_map(|note| match note {
            align::AlignNote::Mark { mark, .. } => Some(*mark),
            _ => None,
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LaneRef {
    pub device_set: u32,
    pub stream: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ArraySpec {
    pub node: String,
    pub lanes: Vec<Option<LaneRef>>,
    pub settings: ArrayNode,
    pub tune: Option<ArrayTune>,
    pub warm: Option<ArrayCalRecord>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProcessorSpec {
    pub node: String,
    pub array: String,
    pub params: ProcessorParams,
    pub lane_ports: Vec<String>,
    pub steer_from: Option<String>,
}

#[derive(Clone, Debug)]
pub enum ArrayEvent {
    Report {
        processor: String,
        reading: Arc<sdrmm_array::Reading>,
    },
    Surface {
        processor: String,
        seq: u32,
        surface: Arc<SurfaceFrame>,
    },
    Solved {
        array: String,
        record: ArrayCalRecord,
    },
}

pub(crate) trait ArrayControl: Send + Sync {
    fn switch_array_noise(&self, node: &str, device_set: u32, on: bool) -> Result<(), EngineError>;
    fn step_array_gain(&self, node: &str, db: f64) -> Result<(), EngineError>;

    fn sync_context(&self, node: &str) -> Result<SyncContext, EngineError>;
    fn clock_drift(&self, node: &str, ppm: Option<f64>) -> Result<(), EngineError>;
    fn rebuild_processors(&self, node: &str) -> Result<(), EngineError>;
}

pub(crate) struct CommandQueue {
    producer: Mutex<Producer<Command>>,
    aggregator: OnceLock<Thread>,
}

impl CommandQueue {
    pub(crate) fn new() -> (Self, Consumer<Command>) {
        let (producer, consumer) = RingBuffer::new(COMMAND_SLOTS);
        (
            Self {
                producer: Mutex::new(producer),
                aggregator: OnceLock::new(),
            },
            consumer,
        )
    }

    pub(crate) fn send(&self, command: Command) -> Result<(), EngineError> {
        lock(&self.producer)
            .push(command)
            .map_err(|_| EngineError::Array(ArrayFailure::Busy))?;
        if let Some(thread) = self.aggregator.get() {
            thread.unpark();
        }
        Ok(())
    }

    fn wake(&self, thread: Thread) {
        let _ = self.aggregator.set(thread);
    }
}

pub(crate) enum Command {
    SwapFeeds {
        slots: Vec<(usize, LaneFeed)>,
    },
    LanesLost {
        slots: Vec<usize>,
    },
    ReplaceHost {
        host: Box<ProcessorHost>,
    },
    RemoveHost {
        node: String,
    },
    ApplyParams {
        node: String,
        params: Box<sdrmm_array::Params>,
    },
    SwapVirtual {
        node: String,
        port: usize,
        sink: crate::runtime::VirtualLaneSink,
    },
    Action {
        node: String,
        action: ProcessorAction,
    },
    Frame {
        frame: Box<LiveFrame>,
    },
    Capture {
        request: CaptureRequest,
    },
    Recalibrate,
    Record {
        writer: Option<Box<RecordTap>>,
    },
    Pose {
        sample: PoseSample,
    },
    CommitDedicated {
        node: String,
        prepared: Prepared,
        tuned: Tuned,
    },
    #[cfg(any(test, feature = "probe"))]
    Hold(Box<dyn FnOnce() + Send>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PoseSample {
    pub(crate) host_ns: i64,
    pub(crate) heading_deg: Option<f64>,
    pub(crate) heading_sigma_deg: f32,
    pub(crate) yaw_rate_dps: Option<f32>,
    pub(crate) fix: Option<GeoFix>,
    pub(crate) moving: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LiveFrame {
    pub(crate) sample_rate: f64,
    pub(crate) center_hz: f64,
    pub(crate) lane_centers_hz: Vec<f64>,
    /// How far above the array's tuning the centres here sit, while a recording that retuned plays.
    pub(crate) shift_hz: f64,
    pub(crate) orientation: ArrayOrientation,
    pub(crate) tier: Coherence,
    pub(crate) keeps_phase: bool,
    pub(crate) needs_time: bool,
    pub(crate) tuning: ArrayTuningMode,
    pub(crate) dc_block: bool,
    pub(crate) in_flight: u64,
    pub(crate) devices: [u8; MAX_LANES],
}

impl LiveFrame {
    pub(crate) fn lanes(&self) -> usize {
        self.lane_centers_hz.len().min(MAX_LANES)
    }

    /// This frame as heard `shifts` above its lanes' centres.
    pub(crate) fn shifted(&self, shifts: &[f64; MAX_LANES]) -> Self {
        let mut heard = self.clone();
        heard.shift(self, shifts);
        heard
    }

    /// Takes on `nominal` heard `shifts` above its lanes' centres, without allocating while the
    /// lanes stay as many.
    pub(crate) fn shift(&mut self, nominal: &Self, shifts: &[f64; MAX_LANES]) {
        let mut centers = std::mem::take(&mut self.lane_centers_hz);
        centers.clear();
        centers.extend(
            nominal
                .lane_centers_hz
                .iter()
                .zip(shifts)
                .map(|(center, shift)| center + shift),
        );
        let shift_hz = array_shift(&shifts[..nominal.lanes()]);
        *self = Self {
            sample_rate: nominal.sample_rate,
            center_hz: nominal.center_hz + shift_hz,
            lane_centers_hz: centers,
            shift_hz,
            orientation: nominal.orientation,
            tier: nominal.tier,
            keeps_phase: nominal.keeps_phase,
            needs_time: nominal.needs_time,
            tuning: nominal.tuning,
            dc_block: nominal.dc_block,
            in_flight: nominal.in_flight,
            devices: nominal.devices,
        };
    }

    pub(crate) fn one_device(&self) -> bool {
        let lanes = &self.devices[..self.lanes()];
        lanes.iter().all(|device| Some(device) == lanes.first())
    }

    pub(crate) fn same_device(&self, a: usize, b: usize) -> bool {
        self.devices
            .get(a)
            .is_some_and(|device| Some(device) == self.devices.get(b))
    }

    pub(crate) fn latency_ns(&self) -> i64 {
        if self.sample_rate.is_finite() && self.sample_rate > 0.0 {
            (self.in_flight as f64 * 1e9 / self.sample_rate).round() as i64
        } else {
            0
        }
    }
}

/// What an array's centre moves by when its lanes move by `shifts`: the middle of their span.
pub(crate) fn array_shift(shifts: &[f64]) -> f64 {
    let Some(first) = shifts.first() else {
        return 0.0;
    };
    let (low, high) = shifts.iter().fold((*first, *first), |(low, high), shift| {
        (low.min(*shift), high.max(*shift))
    });
    low + (high - low) / 2.0
}

/// The centres a processor was last built on or retuned to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Tuned {
    center_hz: f64,
    centers: [f64; MAX_LANES],
}

impl Tuned {
    pub(crate) fn of(frame: &LiveFrame) -> Self {
        let mut centers = [0.0; MAX_LANES];
        centers[..frame.lanes()].copy_from_slice(&frame.lane_centers_hz[..frame.lanes()]);
        Self {
            center_hz: frame.center_hz,
            centers,
        }
    }
}

pub(crate) enum Retired {
    Host(Box<ProcessorHost>),
    Feed(LaneFeed),
    Correction(Box<CorrectionSet>),
    Solution(Box<Solution>),
    Command(Command),
    Frame(Box<LiveFrame>),
    Record(Box<RecordTap>),
    Sink(crate::runtime::VirtualLaneSink),
    Runner(Box<dyn DedicatedRunner>),
    Buffers(Box<CaptureBuffers>),
    Params(Box<sdrmm_array::Params>),
    Prepared(Prepared),
    Node(String),
}

impl Retired {
    pub(crate) const fn blocks_on_release(&self) -> bool {
        matches!(
            self,
            Self::Host(_) | Self::Runner(_) | Self::Prepared(Prepared::Rebuild(_))
        )
    }

    pub(crate) fn release(self) {
        match self {
            Self::Runner(runner) | Self::Prepared(Prepared::Rebuild(runner)) => {
                if let Err(error) = runner.retire().join() {
                    tracing::error!(%error, "a retired array runner did not stop cleanly");
                }
            }
            Self::Host(host) => host.retire(),
            Self::Feed(feed) => drop(feed),
            Self::Correction(set) => drop(set),
            Self::Solution(solution) => drop(solution),
            Self::Command(command) => drop(command),
            Self::Frame(frame) => drop(frame),
            Self::Record(record) => drop(record),
            Self::Sink(sink) => drop(sink),
            Self::Buffers(buffers) => drop(buffers),
            Self::Params(params) => drop(params),
            Self::Prepared(prepared) => drop(prepared),
            Self::Node(node) => drop(node),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[expect(clippy::large_enum_variant)]
pub(crate) enum AggregatorEvent {
    Captured {
        id: u32,
    },
    CaptureRefused {
        id: u32,
    },
    Solved {
        id: u32,
        summary: SolveSummary,
        shift_hz: f64,
    },
    SolveFailed {
        id: u32,
        failure: SolveFailure,
    },
    NoiseOnset {
        at: u64,
    },
    NoiseEnded {
        at: u64,
    },
    NoiseNotSeen,
    BlankEnded {
        cause: BlankCause,
        at: u64,
    },
    Uncertain {
        lane: usize,
        error: u64,
        scope: GapScope,
    },
    Clipped {
        lane: usize,
    },
    LaneStopped {
        lane: usize,
    },
    /// New feeds were taken in and their lanes marked searching.
    FeedsSwapped,
    Ended,
    Resumed,
}

pub(crate) struct RuntimeSetup {
    pub(crate) node: String,
    pub(crate) feeds: Vec<Option<LaneFeed>>,
    pub(crate) frame: LiveFrame,
    pub(crate) board: Arc<StatusBoard>,
    pub(crate) control: Weak<dyn ArrayControl>,
    pub(crate) config: ControlConfig,
    pub(crate) events: broadcast::Sender<ArrayEvent>,
}

pub(crate) struct ArrayRuntime {
    commands: Arc<CommandQueue>,
    stop: Arc<AtomicBool>,
    aggregator: Option<aggregator::AggregatorThread>,
    worker: Option<Supervised>,
    controller: Option<Supervised>,
    corrector: Option<Supervised>,
    controller_tx: mpsc::Sender<ControlCommand>,
}

/// What a thread of the array does with its own panic: the array stops with what it said.
fn stops(board: &Arc<StatusBoard>) -> impl FnOnce(String) + Send + 'static + use<> {
    let board = board.clone();
    move |fault| board.stopped(fault)
}

impl ArrayRuntime {
    /// Starts the array's threads. One that fails to start ends those before it, which stop
    /// and join as they drop.
    pub(crate) fn start(setup: RuntimeSetup) -> Result<Self, EngineError> {
        let RuntimeSetup {
            node,
            feeds,
            frame,
            board,
            control,
            config,
            events,
        } = setup;
        let serial = NEXT_RUNTIME.fetch_add(1, Ordering::Relaxed);
        let (queue, commands) = CommandQueue::new();
        let queue = Arc::new(queue);
        let stop = Arc::new(AtomicBool::new(false));
        let wiring = aggregator::wire(feeds.len(), frame.sample_rate, stop.clone())?;
        let worker = spawn_worker(
            format!("sdrmm-array-sync-{serial}"),
            wiring.worker,
            stops(&board),
        )?;
        let (controller_tx, controller_rx) = mpsc::channel();
        let controller = spawn_controller(
            format!("sdrmm-array-ctl-{serial}"),
            controller::ControllerIo {
                node,
                control,
                commands: controller_rx,
                queue: queue.clone(),
                events: wiring.events,
                board: board.clone(),
                array_events: events,
                config,
                link: wiring.link,
            },
        )?;
        let aggregator_thread = Arc::new(OnceLock::new());
        let (stage, stage_worker) =
            correction_stage(feeds.len(), stop.clone(), aggregator_thread.clone());
        let corrector = spawn_stage(
            format!("sdrmm-array-correct-{serial}"),
            stage_worker,
            stops(&board),
        )?;
        let aggregator = aggregator::Aggregator::new(
            feeds,
            Box::new(frame),
            board.clone(),
            commands,
            wiring.aggregator,
            worker.thread().cloned(),
            Some(stage),
        );
        let aggregator = aggregator::spawn(
            format!("sdrmm-array-{serial}"),
            aggregator,
            stop.clone(),
            stops(&board),
        )?;
        if let Some(thread) = aggregator.thread() {
            let _ = aggregator_thread.set(thread.clone());
            queue.wake(thread.clone());
        }
        Ok(Self {
            commands: queue,
            stop,
            aggregator: Some(aggregator),
            worker: Some(worker),
            controller: Some(controller),
            corrector: Some(corrector),
            controller_tx,
        })
    }

    #[cfg(test)]
    pub(crate) const fn corrector(&self) -> Option<&Supervised> {
        self.corrector.as_ref()
    }

    pub(crate) fn send(&self, command: Command) -> Result<(), EngineError> {
        self.commands.send(command)
    }

    pub(crate) fn control(&self, command: ControlCommand) -> Result<(), EngineError> {
        self.controller_tx.send(command).map_err(|_| {
            EngineError::Array(ArrayFailure::Stopped {
                message: "array controller stopped".to_owned(),
            })
        })
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.aggregator
            .as_ref()
            .is_none_or(|aggregator| !aggregator.alive())
    }

    pub(crate) fn stop(mut self) -> Option<AggregatorExit> {
        self.halt()
    }

    fn halt(&mut self) -> Option<AggregatorExit> {
        let _ = self.controller_tx.send(ControlCommand::Stop);
        if let Some(mut controller) = self.controller.take() {
            controller.join();
        }
        self.stop.store(true, Ordering::Release);
        let exit = self
            .aggregator
            .take()
            .and_then(aggregator::AggregatorThread::stop);
        drop(self.worker.take());
        drop(self.corrector.take());
        exit
    }
}

impl Drop for ArrayRuntime {
    fn drop(&mut self) {
        drop(self.halt());
    }
}

#[cfg(test)]
mod tests;
