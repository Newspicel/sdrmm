use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use num_complex::Complex;
use sdrmm_dsp::{
    DbWindowSmoother, PowerAverage, SpanFloor, SpectrumAnalyzer, adaptive_db_window,
    decimate_signal, quantize_db,
};
use sdrmm_engine::{IqBlock, PcmBlock, PcmPayload};
use sdrmm_wire::SPECTRUM_SIGNAL_MARGIN_DB;
use tokio::sync::{broadcast, mpsc};

use super::{
    FrameThrottle,
    spectrum::{Line, Outlet, Publisher},
};
use crate::supervise;

pub(super) const IQ_FFT: usize = 2048;
pub(super) const AUDIO_FFT: usize = 1024;

/// Blocks waiting for the reducer thread. More than this and the newest are dropped and counted.
const FEED_HELD: usize = 32;

const AUDIO_RATE: f32 = sdrmm_decoder::AUDIO_RATE as f32;

struct Ring {
    buf: Vec<Complex<f32>>,
    write: usize,
    filled: usize,
}

impl Ring {
    fn new(size: usize) -> Self {
        Self {
            buf: vec![Complex::new(0.0, 0.0); size.max(1)],
            write: 0,
            filled: 0,
        }
    }

    fn push(&mut self, sample: Complex<f32>) {
        self.buf[self.write] = sample;
        self.write = (self.write + 1) % self.buf.len();
        self.filled = (self.filled + 1).min(self.buf.len());
    }

    fn ready(&self) -> bool {
        self.filled == self.buf.len()
    }

    fn oldest_first(&self, out: &mut [Complex<f32>]) {
        let size = self.buf.len();
        let (tail, head) = self.buf.split_at(self.write);
        out[..head.len()].copy_from_slice(head);
        out[size - self.write..].copy_from_slice(tail);
    }
}

struct Rows {
    analyzer: SpectrumAnalyzer,
    input: Vec<Complex<f32>>,
    db: Vec<f32>,
    average: PowerAverage,
    held: Vec<f32>,
    dec: Vec<f32>,
    quant: Vec<u8>,
    window: Vec<f32>,
    smoother: DbWindowSmoother,
    span_floor: SpanFloor,
}

impl Rows {
    fn new(size: usize, bins: usize, positive_only: bool) -> Self {
        let lanes = if positive_only { size / 2 } else { size };
        Self {
            analyzer: SpectrumAnalyzer::new(size),
            input: vec![Complex::new(0.0, 0.0); size],
            db: vec![f32::NEG_INFINITY; size],
            average: PowerAverage::new(lanes),
            held: vec![f32::NEG_INFINITY; lanes],
            dec: vec![0.0; bins],
            quant: vec![0; bins],
            window: Vec::with_capacity(bins),
            smoother: DbWindowSmoother::default(),
            span_floor: SpanFloor::default(),
        }
    }

    fn accumulate(&mut self, ring: &Ring) {
        ring.oldest_first(&mut self.input);
        self.analyzer.power_db(&self.input, &mut self.db);
        let lanes = self.held.len();
        self.average.add(&self.db[self.db.len() - lanes..]);
    }

    fn ready(&self) -> bool {
        self.average.count() > 0
    }

    fn take(&mut self) -> (f32, f32, f32, &[u8]) {
        self.average.take_db(&mut self.held);
        let floor_db = self
            .span_floor
            .read(&self.held)
            .unwrap_or(f32::NEG_INFINITY);
        decimate_signal(
            &self.held,
            floor_db + SPECTRUM_SIGNAL_MARGIN_DB,
            &mut self.dec,
        );
        let (db_min, db_max) = self
            .smoother
            .follow(adaptive_db_window(&self.dec, &mut self.window));
        quantize_db(&self.dec, db_min, db_max, &mut self.quant);
        (db_min, db_max, floor_db, &self.quant)
    }
}

/// Where a block sits and what band its spectrum spans.
struct Stamp {
    seq: u32,
    timestamp: u64,
    center_hz: f64,
    span_hz: f32,
    rate: f32,
}

/// Half-overlapped transforms over a signal, averaged into one row per admitted frame.
struct Window {
    ring: Ring,
    rows: Rows,
    throttle: FrameThrottle,
    hop: usize,
    since: usize,
}

impl Window {
    fn new(size: usize, one_sided: bool, bins: usize, fps: u16) -> Self {
        Self {
            ring: Ring::new(size),
            rows: Rows::new(size, bins, one_sided),
            throttle: FrameThrottle::new(fps),
            hop: size / 2,
            since: 0,
        }
    }

    fn push(&mut self, sample: Complex<f32>) {
        self.ring.push(sample);
        self.since += 1;
        if self.since >= self.hop && self.ring.ready() {
            self.since = 0;
            self.rows.accumulate(&self.ring);
        }
    }

    fn line(&mut self, stamp: &Stamp) -> Option<Line> {
        if !self.rows.ready() || !self.throttle.admit(stamp.timestamp, stamp.rate) {
            return None;
        }
        let (db_min, db_max, floor_db, quant) = self.rows.take();
        Some(Line {
            seq: stamp.seq,
            timestamp: stamp.timestamp,
            center_hz: stamp.center_hz,
            span_hz: stamp.span_hz,
            db_min,
            db_max,
            floor_db,
            bins: quant.to_vec(),
            skipped: 0,
        })
    }
}

/// A block of signal a spectrum can be derived from.
trait Block: Clone + Send + 'static {
    const NAME: &'static str;
    const SIZE: usize;
    const ONE_SIDED: bool;

    fn feed(&self, window: &mut Window);

    /// The stamp of the `count`th block since the reduction began, counting from one.
    fn stamp(&self, count: u32) -> Stamp;
}

impl Block for IqBlock {
    const NAME: &'static str = "baseband spectrum";
    const SIZE: usize = IQ_FFT;
    const ONE_SIDED: bool = false;

    fn feed(&self, window: &mut Window) {
        for &sample in self.samples.iter() {
            window.push(sample);
        }
    }

    fn stamp(&self, _count: u32) -> Stamp {
        Stamp {
            seq: self.seq,
            timestamp: self.timestamp,
            center_hz: self.center_hz,
            span_hz: self.sample_rate,
            rate: self.sample_rate,
        }
    }
}

impl Block for PcmBlock {
    const NAME: &'static str = "audio spectrum";
    const SIZE: usize = AUDIO_FFT;
    const ONE_SIDED: bool = true;

    fn feed(&self, window: &mut Window) {
        match &self.payload {
            PcmPayload::Samples(samples) => {
                let lanes = usize::from(self.channels).max(1);
                for frame in samples.chunks(lanes) {
                    let sum: f32 = frame.iter().sum();
                    window.push(Complex::new(sum / lanes as f32, 0.0));
                }
            }
            PcmPayload::Silence(frames) => {
                for _ in 0..*frames {
                    window.push(Complex::new(0.0, 0.0));
                }
            }
        }
    }

    fn stamp(&self, count: u32) -> Stamp {
        Stamp {
            seq: count,
            timestamp: self.start_frame,
            center_hz: f64::from(AUDIO_RATE) / 4.0,
            span_hz: AUDIO_RATE / 2.0,
            rate: AUDIO_RATE,
        }
    }
}

/// Starts the spectrum `publisher` owns over a channel's baseband.
pub(super) fn start_baseband(
    publisher: Publisher,
    source: broadcast::Receiver<IqBlock>,
) -> std::io::Result<()> {
    start(publisher, source)
}

/// Starts the spectrum `publisher` owns over an audio route.
pub(super) fn start_audio(
    publisher: Publisher,
    source: broadcast::Receiver<PcmBlock>,
) -> std::io::Result<()> {
    start(publisher, source)
}

/// Starts the reduction `publisher` owns over `source`. The transforms run on a thread of their
/// own; a task only hands blocks over and ends the reduction when its last client leaves.
fn start<B: Block>(publisher: Publisher, source: broadcast::Receiver<B>) -> std::io::Result<()> {
    let (feed, blocks) = mpsc::channel(FEED_HELD);
    let skipped = Arc::new(AtomicU64::new(0));
    let reduction = publisher.reduction();
    let window = Window::new(B::SIZE, B::ONE_SIDED, reduction.bins(), reduction.fps());
    let (outlet, counted) = (publisher.outlet(), skipped.clone());
    drop(supervise::thread(B::NAME, move || {
        transform(blocks, window, &outlet, &counted);
    })?);
    supervise::detach("spectrum feed", hand_over(publisher, source, feed, skipped));
    Ok(())
}

fn transform<B: Block>(
    mut blocks: mpsc::Receiver<B>,
    mut window: Window,
    outlet: &Outlet,
    skipped: &AtomicU64,
) {
    let mut count: u32 = 0;
    while let Some(block) = blocks.blocking_recv() {
        block.feed(&mut window);
        count = count.wrapping_add(1);
        if let Some(mut line) = window.line(&block.stamp(count)) {
            line.skipped = skipped.swap(0, Ordering::Relaxed);
            outlet.send(line);
        }
    }
}

async fn hand_over<B: Block>(
    publisher: Publisher,
    mut source: broadcast::Receiver<B>,
    feed: mpsc::Sender<B>,
    skipped: Arc<AtomicU64>,
) {
    loop {
        let received = tokio::select! {
            () = publisher.abandoned() => return,
            received = source.recv() => received,
        };
        let lost = match received {
            Ok(block) => match feed.try_send(block) {
                Ok(()) => 0,
                Err(mpsc::error::TrySendError::Full(_)) => 1,
                Err(mpsc::error::TrySendError::Closed(_)) => return,
            },
            Err(broadcast::error::RecvError::Lagged(count)) => count,
            Err(broadcast::error::RecvError::Closed) => return,
        };
        if lost > 0 {
            skipped.fetch_add(lost, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests;
