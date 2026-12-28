use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    thread,
};

use num_complex::Complex;
use rtrb::{Consumer, Producer, RingBuffer};
use sdrmm_device::{Latency, Stop, Supervised};

use super::{Cadence, CpuSpectrum, SpectrumFrame, Tuning};
use crate::{
    gpu::{Context, spectrum::Stream},
    supervise,
};

/// How long someone watches before the GPU stream is built.
const SETTLE_SECONDS: f64 = 0.1;
/// How long the stream outlives its last watcher, so a short look away does not rebuild it.
const LINGER_SECONDS: f64 = 10.0;

type Built = Result<Box<Stream>, String>;

/// Transforms on the GPU while someone watches. The stream takes tens of megabytes, so a helper
/// thread builds it once it is wanted and drops it once it is not; the CPU bridges both.
pub(crate) struct Offload {
    stream: Option<Box<Stream>>,
    budget: f64,
    fallback: CpuSpectrum,
    supply: Option<Supply>,
    demand: Demand,
}

struct Supply {
    /// Bits of the sample rate a stream is wanted for, zero while none is.
    wanted: Arc<AtomicU64>,
    built: Consumer<Built>,
    spent: Producer<Box<Stream>>,
    asked: bool,
    builder: Supervised,
}

/// How long the lane has been watched, or not, in seconds of samples.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Demand {
    watched: f64,
    unwatched: f64,
}

impl Demand {
    fn follow(&mut self, watched: bool, seconds: f64) {
        if watched {
            self.watched += seconds;
            self.unwatched = 0.0;
        } else {
            self.unwatched += seconds;
            self.watched = 0.0;
        }
    }
}

impl Supply {
    fn new(build: impl Fn(f64) -> Built + Send + 'static) -> Result<Self, String> {
        let wanted = Arc::new(AtomicU64::new(0));
        let (built_tx, built) = RingBuffer::new(1);
        let (spent, spent_rx) = RingBuffer::new(1);
        let orders = wanted.clone();
        let builder = supervise::helper("sdrmm-gpu-build", Latency::Ordinary, move |stop| {
            serve(&stop, &orders, built_tx, spent_rx, build);
        })
        .map_err(|error| format!("start GPU spectrum builder: {error}"))?;
        Ok(Self {
            wanted,
            built,
            spent,
            asked: false,
            builder,
        })
    }

    fn ask(&mut self, rate: f64) {
        self.wanted.store(rate.to_bits(), Ordering::Release);
        self.asked = true;
        self.wake();
    }

    fn wake(&self) {
        if let Some(builder) = self.builder.thread() {
            builder.unpark();
        }
    }
}

fn serve(
    stop: &Stop,
    wanted: &AtomicU64,
    mut built: Producer<Built>,
    mut spent: Consumer<Box<Stream>>,
    build: impl Fn(f64) -> Built,
) {
    while !stop.requested() {
        while let Ok(stream) = spent.pop() {
            drop(stream);
        }
        match wanted.swap(0, Ordering::AcqRel) {
            0 => thread::park(),
            rate => {
                if built.push(build(f64::from_bits(rate))).is_err() {
                    tracing::error!("a GPU spectrum was built that nobody had room for");
                }
            }
        }
    }
}

impl Offload {
    pub(crate) fn new(context: Arc<Context>, budget: f64, fallback: CpuSpectrum) -> Self {
        let size = fallback.size();
        let supply =
            Supply::new(move |rate| Stream::new(context.clone(), size, rate).map(Box::new))
                .inspect_err(|error| tracing::warn!(%error, "GPU spectrum unavailable; using CPU"))
                .ok();
        Self {
            stream: None,
            budget,
            fallback,
            supply,
            demand: Demand::default(),
        }
    }

    /// Transformed samples per second its automatic and its fullest overlap may take.
    pub(crate) const fn budgets(&self) -> (f64, f64) {
        if self.stream.is_some() {
            (self.budget, self.budget)
        } else {
            (self.fallback.budget(), super::CPU_BUDGET)
        }
    }

    pub(crate) const fn on_cpu(&self) -> bool {
        self.stream.is_none()
    }

    /// Asks for the stream, takes it in or lets it go, `samples` after the last look.
    pub(crate) fn follow(
        &mut self,
        watched: bool,
        samples: usize,
        rate: f64,
        publish: &mut impl FnMut(SpectrumFrame, &[f32]),
    ) {
        self.demand.follow(watched, samples as f64 / rate.max(1.0));
        let Some(supply) = &mut self.supply else {
            return;
        };
        if let Ok(built) = supply.built.pop() {
            match built {
                Ok(stream) => {
                    supply.asked = false;
                    self.fallback.restart(publish);
                    self.stream = Some(stream);
                }
                Err(error) => {
                    tracing::warn!(%error, "could not start the GPU spectrum; using CPU");
                }
            }
        }
        if self.stream.is_none() {
            if !supply.asked && self.demand.watched >= SETTLE_SECONDS {
                supply.ask(rate);
            }
        } else if self.demand.unwatched >= LINGER_SECONDS {
            self.retire();
        }
    }

    /// Hands the stream to the builder, which joins its worker off this thread.
    fn retire(&mut self) {
        let (Some(stream), Some(supply)) = (self.stream.take(), &mut self.supply) else {
            return;
        };
        if let Err(rtrb::PushError::Full(stream)) = supply.spent.push(stream) {
            self.stream = Some(stream);
        }
        supply.wake();
    }

    fn fail(&mut self, error: &str) {
        tracing::error!(%error, "GPU spectrum failed; switching to CPU");
        self.retire();
        self.stream = None;
        if let Some(supply) = &mut self.supply {
            supply.asked = true;
        }
    }

    pub(crate) fn push(
        &mut self,
        samples: &[Complex<f32>],
        index: u64,
        tuning: Tuning,
        cadence: Cadence,
        publish: &mut impl FnMut(SpectrumFrame, &[f32]),
    ) {
        if let Some(stream) = &mut self.stream {
            let Err(error) = stream.push(samples, index, tuning, cadence, publish) else {
                return;
            };
            self.fail(&error);
        }
        self.fallback.push(samples, index, tuning, cadence, publish);
    }

    pub(crate) fn restart(&mut self, publish: &mut impl FnMut(SpectrumFrame, &[f32])) {
        match &mut self.stream {
            Some(stream) => stream.restart(),
            None => self.fallback.restart(publish),
        }
    }

    pub(crate) fn idle(
        &mut self,
        cadence: Cadence,
        publish: &mut impl FnMut(SpectrumFrame, &[f32]),
    ) {
        match &mut self.stream {
            Some(stream) => {
                if let Err(error) = stream.idle(publish) {
                    self.fail(&error);
                }
            }
            None => self.fallback.idle(cadence, publish),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::atomic::AtomicUsize,
        time::{Duration, Instant},
    };

    use sdrmm_test_support::assert_no_alloc;

    use super::*;

    const SIZE: usize = 1_024;
    const RATE: f64 = 2_400_000.0;
    const TUNING: Tuning = Tuning {
        center_hz: 100e6,
        span_hz: RATE as f32,
    };
    const CADENCE: Cadence = Cadence {
        hop: SIZE / 2,
        averages: 2,
    };

    fn offload(build: impl Fn(f64) -> Built + Send + 'static) -> Offload {
        Offload {
            stream: None,
            budget: 1e9,
            fallback: CpuSpectrum::new(SIZE, super::super::CPU_BUDGET),
            supply: Some(Supply::new(build).expect("a builder")),
            demand: Demand::default(),
        }
    }

    fn counted() -> (Offload, Arc<AtomicUsize>) {
        let builds = Arc::new(AtomicUsize::new(0));
        let count = builds.clone();
        let offload = offload(move |rate| {
            assert_eq!(rate, RATE);
            count.fetch_add(1, Ordering::Relaxed);
            Stream::on_cpu_for_tests(SIZE, 3).map(Box::new)
        });
        (offload, builds)
    }

    fn until(offload: &mut Offload, watched: bool, done: impl Fn(&Offload) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(offload) {
            assert!(Instant::now() < deadline, "the stream did not follow");
            offload.follow(watched, 0, RATE, &mut |_, _| {});
            thread::yield_now();
        }
    }

    #[test]
    fn nothing_is_built_before_someone_watches() {
        let (mut offload, builds) = counted();
        offload.follow(false, RATE as usize, RATE, &mut |_, _| {});
        offload.follow(true, 1, RATE, &mut |_, _| {});
        thread::sleep(Duration::from_millis(20));
        assert_eq!(builds.load(Ordering::Relaxed), 0);
        assert!(offload.on_cpu());
    }

    #[test]
    fn a_watcher_gets_the_stream_and_the_last_one_leaves_it_a_while() {
        let (mut offload, builds) = counted();
        offload.follow(true, RATE as usize, RATE, &mut |_, _| {});
        until(&mut offload, true, |offload| !offload.on_cpu());
        let away = (RATE * LINGER_SECONDS / 2.0) as usize;
        for watched in [false, true, false] {
            offload.follow(watched, away, RATE, &mut |_, _| {});
            assert!(!offload.on_cpu(), "a short look away let the stream go");
        }
        assert_no_alloc("letting a GPU stream go", || {
            offload.follow(false, away, RATE, &mut |_, _| {});
        });
        assert!(offload.on_cpu());
        offload.follow(true, RATE as usize, RATE, &mut |_, _| {});
        until(&mut offload, true, |offload| !offload.on_cpu());
        assert_eq!(builds.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn the_cpu_shows_frames_until_the_stream_is_there() {
        let (mut offload, _) = counted();
        let samples = vec![Complex::new(0.5, 0.0); SIZE * 4];
        let mut frames = 0;
        offload.push(&samples, 0, TUNING, CADENCE, &mut |_, _| frames += 1);
        assert!(frames > 0);
    }

    #[test]
    fn a_stream_that_cannot_be_built_is_asked_for_once() {
        let tries = Arc::new(AtomicUsize::new(0));
        let count = tries.clone();
        let mut offload = offload(move |_| {
            count.fetch_add(1, Ordering::Relaxed);
            Err("no adapter".to_owned())
        });
        for _ in 0..50 {
            offload.follow(true, RATE as usize, RATE, &mut |_, _| {});
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(tries.load(Ordering::Relaxed), 1);
        assert!(offload.on_cpu());
    }

    #[test]
    fn a_stream_whose_worker_panics_hands_over_to_the_cpu() {
        let (mut offload, builds) = counted();
        offload.follow(true, RATE as usize, RATE, &mut |_, _| {});
        until(&mut offload, true, |offload| !offload.on_cpu());
        let stream = offload.stream.as_ref().expect("a stream");
        stream.thread().inject_panic();
        let deadline = Instant::now() + Duration::from_secs(10);
        while stream.thread().alive() {
            assert!(Instant::now() < deadline, "the worker lived on");
            thread::yield_now();
        }
        let samples = vec![Complex::new(0.5, 0.0); SIZE * 4];
        let mut frames = 0;
        offload.push(&samples, 0, TUNING, CADENCE, &mut |_, _| frames += 1);
        assert!(offload.on_cpu(), "the dead stream is still asked");
        assert!(frames > 0, "the samples that found it dead were lost");
        offload.follow(true, RATE as usize, RATE, &mut |_, _| {});
        assert_eq!(builds.load(Ordering::Relaxed), 1, "it was built again");
    }
}
