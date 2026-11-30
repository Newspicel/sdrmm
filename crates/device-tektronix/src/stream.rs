use std::{
    cell::{Cell, RefCell},
    ops::Deref,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use sdrmm_device::{
    CaptureRadio, CaptureStream, DeviceError, Loss, Next, Sample, SampleConverter, StopHandle,
    StreamFailure, TimestampGap, lock,
};

use crate::{api::Rsa, ffi, link::Link, model::Chunk};

/// The largest block the API hands out at its default block size.
pub const BLOCK_PAIRS: usize = 131_072;
const WAIT_SLICE: Duration = Duration::from_millis(20);
const BYTES_PER_SAMPLE: usize = 2 * size_of::<f32>();
const SPARE_FRAMES: usize = 4;

/// What the capture thread reads from the control side without a lock: the scale that puts the
/// reference level at full scale, and the rate the stream runs at.
#[derive(Debug, Default)]
pub struct Gauge {
    scale: AtomicU32,
    rate: AtomicU64,
}

impl Gauge {
    pub fn set(&self, scale: f32, rate: f64) {
        self.scale.store(scale.to_bits(), Ordering::Release);
        self.rate.store(rate.to_bits(), Ordering::Release);
    }

    #[must_use]
    pub fn scale(&self) -> f32 {
        f32::from_bits(self.scale.load(Ordering::Acquire))
    }

    #[must_use]
    pub fn rate(&self) -> f64 {
        f64::from_bits(self.rate.load(Ordering::Acquire))
    }
}

pub struct RxRadio {
    link: Arc<Link>,
    gauge: Arc<Gauge>,
}

impl RxRadio {
    #[must_use]
    pub fn new(link: Arc<Link>, gauge: Arc<Gauge>) -> Self {
        Self { link, gauge }
    }
}

impl CaptureRadio for RxRadio {
    type Stream = RxStream;

    fn arm(&self) -> Result<RxStream, DeviceError> {
        let api = &self.link.api;
        let ticks_per_second = api.timestamp_rate()? as f64;
        self.link.start()?;
        Ok(RxStream::new(
            api.clone(),
            self.gauge.clone(),
            ticks_per_second,
        ))
    }

    fn disarm(&self) {
        self.link.halt();
    }
}

#[derive(Clone, Debug, Default)]
pub struct RxStop(Arc<AtomicBool>);

impl StopHandle for RxStop {
    fn stop(&self) {
        self.0.store(true, Ordering::Release);
    }
}

type Spares = Arc<Mutex<Vec<Vec<f32>>>>;

pub struct RxStream {
    api: Arc<dyn Rsa>,
    gauge: Arc<Gauge>,
    ticks_per_second: f64,
    stop: RxStop,
    spares: Spares,
    stamps: Cell<TimestampGap>,
    overdriven: Cell<bool>,
    failure: RefCell<Option<StreamFailure>>,
}

impl RxStream {
    fn new(api: Arc<dyn Rsa>, gauge: Arc<Gauge>, ticks_per_second: f64) -> Self {
        Self {
            api,
            gauge,
            ticks_per_second,
            stop: RxStop::default(),
            spares: Spares::default(),
            stamps: Cell::new(TimestampGap::default()),
            overdriven: Cell::new(false),
            failure: RefCell::new(None),
        }
    }

    fn fail(&self, error: &DeviceError) -> Next<Frame> {
        *self.failure.borrow_mut() = Some(StreamFailure {
            reason: error.to_string(),
            gone: matches!(error, DeviceError::Disconnected(_)),
        });
        Next::Ended
    }

    fn spare(&self) -> Vec<f32> {
        lock(&self.spares)
            .pop()
            .unwrap_or_else(|| vec![0.0; BLOCK_PAIRS * 2])
    }

    fn note_overdrive(&self, status: u32) {
        let overdriven = status & ffi::STATUS_OVERRANGE != 0;
        if overdriven && !self.overdriven.get() {
            tracing::warn!("the analyser input is overdriven; lower the gain");
        }
        self.overdriven.set(overdriven);
    }

    fn ticks_per_sample(&self) -> f64 {
        self.ticks_per_second / self.gauge.rate()
    }
}

impl CaptureStream for RxStream {
    type Block = Frame;
    type Stop = RxStop;

    fn stop_handle(&self) -> RxStop {
        self.stop.clone()
    }

    fn next_block(&self, timeout: Duration) -> Next<Frame> {
        let deadline = Instant::now() + timeout;
        while !self.stop.0.load(Ordering::Acquire) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            match self.api.wait(left.min(WAIT_SLICE)) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(error) => return self.fail(&error),
            }
            let mut samples = self.spare();
            match self.api.read(&mut samples) {
                Ok(Some(chunk)) => {
                    self.note_overdrive(chunk.status);
                    return Next::Block(Frame {
                        samples,
                        chunk,
                        spares: self.spares.clone(),
                    });
                }
                Ok(None) => lock(&self.spares).push(samples),
                Err(error) => return self.fail(&error),
            }
        }
        Next::Idle
    }

    fn loss(&self, block: &Frame, _bytes_per_sample: u64) -> Loss {
        let chunk = block.chunk;
        let mut stamps = self.stamps.get();
        let loss = stamps.place(
            chunk.timestamp as f64,
            chunk.pairs as u64,
            self.ticks_per_sample(),
            chunk.status & ffi::STATUS_LOSS != 0,
        );
        self.stamps.set(stamps);
        loss
    }

    fn failure(&self) -> StreamFailure {
        self.failure.borrow().clone().unwrap_or(StreamFailure {
            reason: "the analyser stream ended".to_string(),
            gone: false,
        })
    }
}

/// One block's IQ pairs in a buffer that goes back to its stream when the block is dropped.
pub struct Frame {
    samples: Vec<f32>,
    chunk: Chunk,
    spares: Spares,
}

impl Deref for Frame {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        let floats = &self.samples[..(self.chunk.pairs * 2).min(self.samples.len())];
        unsafe { std::slice::from_raw_parts(floats.as_ptr().cast::<u8>(), size_of_val(floats)) }
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        let mut spares = lock(&self.spares);
        if spares.len() < SPARE_FRAMES {
            spares.push(std::mem::take(&mut self.samples));
        }
    }
}

pub struct FloatConverter {
    gauge: Arc<Gauge>,
    out: Vec<Sample>,
}

impl FloatConverter {
    #[must_use]
    pub fn new(gauge: Arc<Gauge>) -> Self {
        Self {
            gauge,
            out: Vec::with_capacity(BLOCK_PAIRS),
        }
    }
}

impl SampleConverter for FloatConverter {
    fn convert(&mut self, bytes: &[u8]) -> &[Sample] {
        let scale = self.gauge.scale();
        self.out.clear();
        let (pairs, _) = bytes.as_chunks::<BYTES_PER_SAMPLE>();
        self.out.extend(pairs.iter().map(|pair| {
            let [i0, i1, i2, i3, q0, q1, q2, q3] = *pair;
            Sample::new(
                f32::from_ne_bytes([i0, i1, i2, i3]) * scale,
                f32::from_ne_bytes([q0, q1, q2, q3]) * scale,
            )
        }));
        &self.out
    }

    fn reset(&mut self) {}

    fn bytes_per_sample(&self) -> u64 {
        BYTES_PER_SAMPLE as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{FakeApi, TIMESTAMP_RATE};

    const RATE: f64 = 3.5e6;
    const TICKS: f64 = TIMESTAMP_RATE as f64 / RATE;

    fn stream(rate: f64) -> RxStream {
        let gauge = Arc::new(Gauge::default());
        gauge.set(1.0, rate);
        RxStream::new(Arc::new(FakeApi::rsa306()), gauge, TIMESTAMP_RATE as f64)
    }

    fn frame(timestamp: u64, pairs: usize, status: u32) -> Frame {
        Frame {
            samples: vec![0.0; pairs * 2],
            chunk: Chunk {
                pairs,
                timestamp,
                status,
            },
            spares: Spares::default(),
        }
    }

    #[test]
    fn back_to_back_blocks_have_no_gap() {
        let stream = stream(RATE);
        assert_eq!(stream.loss(&frame(5_000, 2_000, 0), 8), Loss::None);
        let next = 5_000 + (2_000.0 * TICKS) as u64;
        assert_eq!(stream.loss(&frame(next, 2_000, 0), 8), Loss::None);
    }

    #[test]
    fn a_hole_in_the_timestamps_counts_the_samples_it_lost() {
        let stream = stream(RATE);
        assert_eq!(stream.loss(&frame(0, 2_000, 0), 8), Loss::None);
        let resumed = (2_000.0 * TICKS + 13_213.0 * TICKS) as u64;
        assert_eq!(
            stream.loss(&frame(resumed, 2_000, 0), 8),
            Loss::estimated(13_213)
        );
    }

    #[test]
    fn a_rate_that_is_not_known_yet_books_nothing() {
        let stream = stream(0.0);
        assert_eq!(stream.loss(&frame(0, 2_000, 0), 8), Loss::None);
        assert_eq!(stream.loss(&frame(1_000_000, 2_000, 0), 8), Loss::None);
    }

    #[test]
    fn a_loss_the_analyser_flags_but_its_timestamps_do_not_show_is_unsized() {
        let stream = stream(RATE);
        assert_eq!(stream.loss(&frame(0, 2_000, 0), 8), Loss::None);
        let next = (2_000.0 * TICKS) as u64;
        assert_eq!(
            stream.loss(&frame(next, 2_000, ffi::STATUS_INPUT_OVERFLOW), 8),
            Loss::Unsized
        );
    }

    #[test]
    fn floats_are_scaled_by_the_current_gauge() {
        let gauge = Arc::new(Gauge::default());
        gauge.set(2.0, 1e6);
        let mut converter = FloatConverter::new(gauge.clone());
        let bytes: Vec<u8> = [0.25f32, -0.5]
            .iter()
            .flat_map(|value| value.to_ne_bytes())
            .collect();
        assert_eq!(converter.convert(&bytes), &[Sample::new(0.5, -1.0)]);
        gauge.set(4.0, 1e6);
        assert_eq!(converter.convert(&bytes), &[Sample::new(1.0, -2.0)]);
    }

    #[test]
    fn a_frame_shows_only_the_pairs_its_block_filled() {
        let frame = Frame {
            samples: vec![1.0; 16],
            chunk: Chunk {
                pairs: 3,
                timestamp: 0,
                status: 0,
            },
            spares: Spares::default(),
        };
        assert_eq!(frame.len(), 3 * BYTES_PER_SAMPLE);
        let spares = frame.spares.clone();
        drop(frame);
        assert_eq!(lock(&spares).len(), 1);
    }
}
