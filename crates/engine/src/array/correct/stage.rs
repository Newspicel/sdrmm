use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread::Thread,
    time::Duration,
};

use num_complex::Complex;
use rtrb::{Consumer, Producer, RingBuffer};
use sdrmm_array::MAX_LANES;
use sdrmm_device::{Latency, Stop, Supervised};

use super::{CORR_FFT, CorrectionSet, Corrector};
use crate::{
    EngineError,
    array::{align::ALIGN_BLOCK, capture::CalQuality},
};

pub(crate) const STAGE_JOBS: usize = 4;
const IDLE: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Label {
    pub(crate) generation: u32,
    pub(crate) gap_before: bool,
    pub(crate) phase_ready: bool,
    pub(crate) gain_ready: bool,
    pub(crate) quality: CalQuality,
    pub(crate) shifts: [f64; MAX_LANES],
}

pub(crate) struct StageJob {
    raw: Vec<Vec<Complex<f32>>>,
    count: usize,
    index: u64,
    reset: bool,
    load: bool,
    spectra: Box<CorrectionSet>,
    out: Vec<Vec<Complex<f32>>>,
    lead: usize,
    ready: usize,
    first_index: u64,
    transient: usize,
    label: Label,
}

impl StageJob {
    pub(super) fn new(lanes: usize) -> Self {
        Self {
            raw: (0..lanes)
                .map(|_| Vec::with_capacity(ALIGN_BLOCK))
                .collect(),
            count: 0,
            index: 0,
            reset: false,
            load: false,
            spectra: Box::new(CorrectionSet::identity(lanes)),
            out: (0..lanes)
                .map(|_| Vec::with_capacity(ALIGN_BLOCK + CORR_FFT))
                .collect(),
            lead: 0,
            ready: 0,
            first_index: 0,
            transient: 0,
            label: Label::default(),
        }
    }

    pub(crate) const fn label(&self) -> Label {
        self.label
    }

    pub(crate) const fn first_index(&self) -> u64 {
        self.first_index
    }

    pub(crate) const fn transient(&self) -> usize {
        self.transient
    }

    pub(crate) const fn ready(&self) -> usize {
        self.ready
    }

    pub(crate) fn with_lanes<R>(&self, f: impl FnOnce(&[&[Complex<f32>]]) -> R) -> R {
        let mut view: [&[Complex<f32>]; MAX_LANES] = [&[]; MAX_LANES];
        for (slot, lane) in view.iter_mut().zip(&self.out) {
            *slot = &lane[self.lead..self.lead + self.ready];
        }
        f(&view[..self.out.len()])
    }

    pub(super) fn fill(&mut self, raw: &[&[Complex<f32>]], index: u64, label: Label) {
        self.count = raw.first().map_or(0, |lane| lane.len());
        for (target, lane) in self.raw.iter_mut().zip(raw) {
            target.clear();
            target.extend_from_slice(lane);
        }
        self.index = index;
        self.label = label;
    }

    pub(super) fn correct(&mut self, corrector: &mut Corrector) {
        if self.reset {
            corrector.reset();
        }
        if self.load && !corrector.load(&self.spectra) {
            tracing::error!("the array correction stage kept its previous response");
        }
        let mut view: [&[Complex<f32>]; MAX_LANES] = [&[]; MAX_LANES];
        for (slot, lane) in view.iter_mut().zip(&self.raw) {
            *slot = &lane[..self.count.min(lane.len())];
        }
        corrector.push(&view[..self.raw.len()], self.index);
        self.first_index = corrector.first_index();
        self.transient = corrector.transient();
        self.lead = corrector.lead();
        self.ready = corrector.ready() - self.lead;
        corrector.hand_over(&mut self.out);
    }
}

pub(crate) struct CorrectionStage {
    to_worker: Producer<Box<StageJob>>,
    from_worker: Consumer<Box<StageJob>>,
    idle: [Option<Box<StageJob>>; STAGE_JOBS],
    reset: bool,
    load: bool,
    worker: Arc<OnceLock<Thread>>,
}

impl CorrectionStage {
    pub(crate) fn reset(&mut self) {
        self.reset = true;
    }

    pub(crate) fn load(&mut self) {
        self.load = true;
    }

    pub(crate) fn submit(
        &mut self,
        raw: &[&[Complex<f32>]],
        index: u64,
        label: Label,
        active: &CorrectionSet,
    ) -> bool {
        let Some(mut job) = self.idle.iter_mut().find_map(Option::take) else {
            return false;
        };
        job.fill(raw, index, label);
        job.reset = std::mem::take(&mut self.reset);
        job.load = std::mem::take(&mut self.load);
        if job.load {
            job.spectra.copy_from(active);
        }
        match self.to_worker.push(job) {
            Ok(()) => {
                if let Some(worker) = self.worker.get() {
                    worker.unpark();
                }
                true
            }
            Err(rtrb::PushError::Full(job)) => {
                self.reset |= job.reset;
                self.load |= job.load;
                self.keep(job);
                false
            }
        }
    }

    pub(crate) fn room(&self) -> bool {
        self.idle.iter().any(Option::is_some)
    }

    /// Samples the next finished job holds, when there is one.
    pub(crate) fn next_ready(&self) -> Option<usize> {
        self.from_worker.peek().ok().map(|job| job.ready())
    }

    pub(crate) fn finished(&mut self) -> Option<Box<StageJob>> {
        self.from_worker.pop().ok()
    }

    pub(crate) fn keep(&mut self, job: Box<StageJob>) {
        if let Some(slot) = self.idle.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(job);
        }
    }
}

pub(crate) struct StageWorker {
    jobs: Consumer<Box<StageJob>>,
    done: Producer<Box<StageJob>>,
    corrector: Corrector,
    stop: Arc<AtomicBool>,
    aggregator: Arc<OnceLock<Thread>>,
    worker: Arc<OnceLock<Thread>>,
}

impl StageWorker {
    fn run(mut self, stop: &Stop) {
        let _ = self.worker.set(std::thread::current());
        while !(self.stop.load(Ordering::Acquire) || stop.requested()) {
            let Ok(mut job) = self.jobs.pop() else {
                std::thread::park_timeout(IDLE);
                continue;
            };
            job.correct(&mut self.corrector);
            if self.done.push(job).is_err() {
                tracing::error!("the array correction stage lost a block");
            }
            if let Some(aggregator) = self.aggregator.get() {
                aggregator.unpark();
            }
        }
    }
}

pub(crate) fn correction_stage(
    lanes: usize,
    stop: Arc<AtomicBool>,
    aggregator: Arc<OnceLock<Thread>>,
) -> (CorrectionStage, StageWorker) {
    let (to_worker, jobs) = RingBuffer::new(STAGE_JOBS);
    let (done, from_worker) = RingBuffer::new(STAGE_JOBS);
    let worker = Arc::new(OnceLock::new());
    let stage = CorrectionStage {
        to_worker,
        from_worker,
        idle: std::array::from_fn(|_| Some(Box::new(StageJob::new(lanes)))),
        reset: true,
        load: true,
        worker: worker.clone(),
    };
    let runner = StageWorker {
        jobs,
        done,
        corrector: Corrector::new(lanes),
        stop,
        aggregator,
        worker,
    };
    (stage, runner)
}

/// Starts the correction stage. If it panics, `failed` hears what it said.
pub(crate) fn spawn_stage(
    name: String,
    worker: StageWorker,
    failed: impl FnOnce(String) + Send + 'static,
) -> Result<Supervised, EngineError> {
    Supervised::spawn(name, Latency::Ordinary, failed, move |stop| {
        worker.run(&stop);
    })
    .map_err(|error| EngineError::Processor(format!("start array correction: {error}")))
}
