use std::{
    cell::RefCell,
    ops::Deref,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use sdrmm_device::{
    CaptureRadio, CaptureStream, DeviceError, Loss, Next, Sample, SampleConverter, StopHandle,
    StreamFailure, lock,
};

use crate::{link::Link, model::Chunk};

/// The most pairs one read asks for. A read holds the library's lock until it is full.
pub const BLOCK_PAIRS: usize = 131_072;
const MIN_BLOCK_PAIRS: usize = 256;
const BLOCKS_PER_SECOND: f64 = 50.0;
const BYTES_PER_SAMPLE: usize = 2 * size_of::<f32>();
const SPARE_FRAMES: usize = 4;

/// A fiftieth of a second of samples, within what one read may ask for.
#[must_use]
pub fn block_pairs(rate: f64) -> usize {
    ((rate / BLOCKS_PER_SECOND) as usize).clamp(MIN_BLOCK_PAIRS, BLOCK_PAIRS)
}

/// What the capture thread and the control side share without a lock: the scale that puts the
/// reference level at full scale, the rate the stream runs at, and whether the last block
/// overdrove the ADC.
#[derive(Debug, Default)]
pub struct Gauge {
    scale: AtomicU32,
    rate: AtomicU64,
    overdriven: AtomicBool,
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

    #[must_use]
    pub fn overdriven(&self) -> bool {
        self.overdriven.load(Ordering::Acquire)
    }

    /// Returns whether the input was fine until now.
    fn note_overdrive(&self, overdriven: bool) -> bool {
        !self.overdriven.swap(overdriven, Ordering::AcqRel)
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
        let rate = self.link.start()?;
        self.gauge.set(self.gauge.scale(), rate);
        Ok(RxStream::new(self.link.clone(), self.gauge.clone()))
    }

    fn disarm(&self) {
        self.link.halt();
        self.gauge.note_overdrive(false);
    }

    fn streaming_rate(&self) -> Option<f64> {
        Some(self.gauge.rate())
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
    link: Arc<Link>,
    gauge: Arc<Gauge>,
    stop: RxStop,
    spares: Spares,
    failure: RefCell<Option<StreamFailure>>,
}

impl RxStream {
    fn new(link: Arc<Link>, gauge: Arc<Gauge>) -> Self {
        Self {
            link,
            gauge,
            stop: RxStop::default(),
            spares: Spares::default(),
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

    fn note_overdrive(&self, overdriven: bool) {
        if self.gauge.note_overdrive(overdriven) && overdriven {
            tracing::warn!("the analyser input is overdriven; lower the gain");
        }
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
        while !self.stop.0.load(Ordering::Acquire) && Instant::now() < deadline {
            let mut samples = self.spare();
            let wanted = block_pairs(self.gauge.rate()) * 2;
            match self.link.read(&mut samples[..wanted]) {
                Ok(Some(chunk)) => {
                    self.note_overdrive(chunk.overdriven);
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

    /// The APIs flag a loss without sizing it, and a restart leaves a gap of its own.
    fn loss(&self, block: &Frame, _bytes_per_sample: u64) -> Loss {
        let resumed = self.link.take_resumed();
        if block.chunk.lost || resumed {
            Loss::Unsized
        } else {
            Loss::None
        }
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

    #[test]
    fn a_block_is_a_fiftieth_of_a_second_within_what_a_read_takes() {
        assert_eq!(block_pairs(1.25e6), 25_000);
        assert_eq!(block_pairs(40e6), BLOCK_PAIRS);
        assert_eq!(block_pairs(4882.8125), MIN_BLOCK_PAIRS);
        assert_eq!(block_pairs(0.0), MIN_BLOCK_PAIRS);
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
    fn an_overdrive_is_news_only_when_it_starts() {
        let gauge = Gauge::default();
        assert!(gauge.note_overdrive(true));
        assert!(!gauge.note_overdrive(true));
        assert!(gauge.overdriven());
        gauge.note_overdrive(false);
        assert!(!gauge.overdriven());
    }

    #[test]
    fn a_frame_shows_only_the_pairs_its_block_filled() {
        let frame = Frame {
            samples: vec![1.0; 16],
            chunk: Chunk {
                pairs: 3,
                lost: false,
                overdriven: false,
            },
            spares: Spares::default(),
        };
        assert_eq!(frame.len(), 3 * BYTES_PER_SAMPLE);
        let spares = frame.spares.clone();
        drop(frame);
        assert_eq!(lock(&spares).len(), 1);
    }
}
