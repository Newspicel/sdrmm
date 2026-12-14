use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use arc_swap::ArcSwapOption;
use num_complex::Complex;
use rtrb::{Consumer, Producer, RingBuffer};
use sdrmm_decoder::encoder::mask_meter;
use sdrmm_device::{Stop, TxStream};
use sdrmm_dsp::{
    Duc, EmissionMeter,
    array::beamform::{WeightRamp, WeightSet},
    math::linalg::MAX_ORDER,
};
use sdrmm_wire::{
    EmissionMask, MaskReport, TransmitPhase, TransmitSettings, TransmitStatus, UplinkSteer,
};

use super::beam::{Beam, BeamAim, ProbeFeed, Rates};
use crate::{
    doppler::DOPPLER_RAMP_S,
    relay::{Follow, Refeed, Relay, RelayEnded, Spent, relay},
};

type Sample = Complex<f32>;

const TICK: Duration = Duration::from_millis(5);
const BLOCK_S: f64 = 0.02;
const PREFILL_S: f64 = 0.06;
/// The share of an encoder's lead a burst must have in hand before it starts, unless it is
/// already whole. An encoder runs its lead ahead of real time, so this fills at once; without
/// it a start caught between two of its blocks leaves the radio dry until the next arrives.
const HELD_SHARE: f64 = 2.0 / 3.0;
const TAIL_S: f64 = 0.005;
const FEED_RING_S: f64 = 0.5;
/// Room for a message's lead and the blocks made while the transmitter still holds it back.
const ENCODED_RING_S: f64 = 1.0;
const FEED_RING_MIN: usize = 1 << 16;
const HANG: Duration = Duration::from_millis(120);
const WRITE_TIMEOUT: Duration = Duration::from_millis(100);
const STALL: Duration = Duration::from_secs(3);
const SILENT_DB: f32 = -120.0;
const MEASURE_BLOCKS: usize = 16;
/// How far ahead of real time a calibration pilot is kept, so the radio never runs dry.
const PILOT_LEAD_S: f64 = 0.04;

/// Where a stream of samples sits: its centre and its rate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Band {
    pub(crate) center_hz: f64,
    pub(crate) sample_rate: f64,
}

#[expect(
    clippy::large_enum_variant,
    reason = "a boxed aim would be freed on the transmit thread"
)]
pub(crate) enum TxCommand {
    Radio(Band),
    /// The lane or channel that feeds the transmitter moved to this centre.
    Moved(f64),
    Settings(TransmitSettings),
    /// A satellite's uplink to follow, or None to go back to its own frequency.
    Uplink(Option<UplinkSteer>),
    Aim(BeamAim),
    Calibrate(ProbeFeed),
}

/// What the worker reports, read by snapshots without stopping it.
#[derive(Default)]
pub(crate) struct TxShared {
    on_air: AtomicBool,
    samples: AtomicU64,
    bursts: AtomicU64,
    underruns: AtomicU64,
    radio_underflows: AtomicU64,
    peak: AtomicU32,
    occupied: AtomicU64,
    channel: AtomicU64,
    masked: AtomicBool,
    mask_margin: AtomicU64,
    mask_offset: AtomicU64,
    frequency: AtomicU64,
    sample_rate: AtomicU64,
    error: ArcSwapOption<String>,
    stopped: AtomicBool,
}

impl TxShared {
    pub(crate) fn status(&self, node: &str, settings: &TransmitSettings) -> TransmitStatus {
        let peak = f32::from_bits(self.peak.load(Ordering::Relaxed));
        TransmitStatus {
            node: node.to_owned(),
            phase: if self.on_air.load(Ordering::Acquire) {
                TransmitPhase::OnAir
            } else {
                TransmitPhase::Idle
            },
            frequency_hz: f64::from_bits(self.frequency.load(Ordering::Relaxed)),
            sample_rate: f64::from_bits(self.sample_rate.load(Ordering::Relaxed)),
            settings: settings.clone(),
            samples: self.samples.load(Ordering::Relaxed),
            bursts: self.bursts.load(Ordering::Relaxed),
            underruns: self
                .underruns
                .load(Ordering::Relaxed)
                .saturating_add(self.radio_underflows.load(Ordering::Relaxed)),
            peak_db: (peak > 0.0).then(|| (20.0 * peak.log10()).max(SILENT_DB)),
            occupied_hz: width(&self.occupied),
            channel_hz: width(&self.channel),
            mask: self.mask_report(),
            error: self.error.load().as_deref().cloned(),
            array: None,
        }
    }

    fn mask_report(&self) -> Option<MaskReport> {
        self.masked.load(Ordering::Acquire).then(|| MaskReport {
            margin_db: f64::from_bits(self.mask_margin.load(Ordering::Relaxed)),
            offset_hz: f64::from_bits(self.mask_offset.load(Ordering::Relaxed)),
        })
    }

    /// The width the modulator's mode is meant to stay inside.
    pub(crate) fn declare_channel(&self, width_hz: f64) {
        self.channel.store(width_hz.to_bits(), Ordering::Relaxed);
    }

    pub(crate) fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    fn fail(&self, reason: String) {
        self.error.store(Some(Arc::new(reason)));
    }

    /// Records a worker that died without closing: off the air, stopped, and why.
    pub(crate) fn died(&self, reason: String) {
        self.fail(reason);
        self.on_air.store(false, Ordering::Release);
        self.stopped.store(true, Ordering::Release);
    }
}

fn width(bits: &AtomicU64) -> Option<f64> {
    Some(f64::from_bits(bits.load(Ordering::Relaxed))).filter(|hz| *hz > 0.0)
}

/// The lane side of a feed: the DSP thread pushes here and never waits.
pub(crate) struct TxFeedTap {
    samples: Producer<Sample>,
    rate: f64,
    shared: Arc<TxShared>,
    orphaned: Arc<AtomicBool>,
}

impl Drop for TxFeedTap {
    /// A tap a panic drops was not let go: its lane died, and the engine queues the next feed
    /// or ends the transmitter once it hears of it.
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.orphaned.store(true, Ordering::Release);
        }
    }
}

impl TxFeedTap {
    /// Hands over `samples`, taken at `rate`. A feed carries the one rate it was made for, so
    /// samples at any other are lost on the way to the air until the feed for their rate comes.
    /// False once the transmitter is gone, so the lane lets go of the tap.
    #[must_use]
    pub(crate) fn push(&mut self, samples: &[Sample], rate: f64) -> bool {
        if self.samples.is_abandoned() {
            return false;
        }
        if rate != self.rate || self.samples.push_entire_slice(samples).is_err() {
            self.shared.underruns.fetch_add(1, Ordering::Relaxed);
        }
        true
    }

    /// Counts the stretch its source was gone as an underrun.
    pub(crate) fn lapsed(&self) {
        self.shared.underruns.fetch_add(1, Ordering::Relaxed);
    }
}

/// One feed into a transmitter: what a lane or channel writes, at the rate it was made for.
pub(crate) struct TxFeed {
    ring: Consumer<Sample>,
    rate: f64,
    orphaned: Arc<AtomicBool>,
}

impl Spent for TxFeed {
    fn spent(&self) -> bool {
        self.ring.spent()
    }

    fn orphaned(&self) -> bool {
        self.orphaned.load(Ordering::Acquire)
    }
}

fn tx_feed(rate: f64, shared: &Arc<TxShared>) -> (TxFeedTap, TxFeed) {
    let capacity = ((rate * FEED_RING_S) as usize).max(FEED_RING_MIN);
    let (samples, ring) = RingBuffer::new(capacity);
    let orphaned = Arc::new(AtomicBool::new(false));
    let tap = TxFeedTap {
        samples,
        rate,
        shared: shared.clone(),
        orphaned: orphaned.clone(),
    };
    let feed = TxFeed {
        ring,
        rate,
        orphaned,
    };
    (tap, feed)
}

/// Makes the feeds a fed transmitter moves on to: one for each runtime that takes over its
/// source, and one for each rate the source changes to.
pub(crate) struct Feeder {
    refeed: Option<Refeed<TxFeed>>,
    shared: Arc<TxShared>,
}

impl Feeder {
    /// A tap at `rate`, queued for the transmitter to read once the feed it reads now is spent.
    pub(crate) fn tap(&self, rate: f64) -> Result<TxFeedTap, RelayEnded> {
        let refeed = self.refeed.as_ref().ok_or(RelayEnded)?;
        let (tap, feed) = tx_feed(rate, &self.shared);
        refeed.queue(feed)?;
        Ok(tap)
    }

    /// Queues no more feeds, so the transmitter ends with the last one, even one its lane died
    /// on.
    pub(crate) fn close(&mut self) {
        self.refeed = None;
    }
}

pub(crate) fn feed(band: Band, shared: &Arc<TxShared>) -> (TxFeedTap, Source, Feeder) {
    let (tap, first) = tx_feed(band.sample_rate, shared);
    let (relay, refeed) = relay(first);
    let source = Source::Feed {
        relay,
        center_hz: band.center_hz,
    };
    let feeder = Feeder {
        refeed: Some(refeed),
        shared: shared.clone(),
    };
    (tap, source, feeder)
}

/// A feed tap at `sample_rate` and a reader of whether a lane still holds it.
#[cfg(test)]
pub(crate) fn feed_for_tests(
    sample_rate: f64,
    shared: &Arc<TxShared>,
) -> (TxFeedTap, impl Fn() -> bool) {
    let band = Band {
        center_hz: 0.0,
        sample_rate,
    };
    let (tap, source, _) = feed(band, shared);
    let Source::Feed { relay, .. } = source else {
        unreachable!("a feed source");
    };
    (tap, move || !relay.feed().ring.is_abandoned())
}

/// The encoder side of a transmitter: the encoder pushes each keyed stretch here, already
/// paced to real time, and says when its burst is over.
pub(crate) struct AirTap {
    samples: Producer<Sample>,
    keyed: Arc<AtomicBool>,
    lead: Arc<AtomicUsize>,
    shared: Arc<TxShared>,
}

impl AirTap {
    /// Hands over the first `keyed` samples of `block`; fewer than all of them ends the burst.
    /// `lead` is how many samples of each stream the encoder runs this burst ahead of real
    /// time. False once the transmitter is gone.
    #[must_use]
    pub(crate) fn push(&mut self, block: &[Sample], keyed: usize, lead: usize) -> bool {
        if self.samples.is_abandoned() {
            return false;
        }
        if keyed > 0 {
            self.lead.store(lead, Ordering::Relaxed);
            self.keyed.store(true, Ordering::Release);
            if self.samples.push_entire_slice(&block[..keyed]).is_err() {
                self.shared.underruns.fetch_add(1, Ordering::Relaxed);
            }
        }
        if keyed < block.len() {
            self.keyed.store(false, Ordering::Release);
        }
        true
    }
}

/// A transmitter fed by an encoder running at `rate`.
pub(crate) fn encoded(rate: f64, streams: usize, shared: &Arc<TxShared>) -> (AirTap, Source) {
    let streams = streams.max(1);
    let capacity = ((rate * ENCODED_RING_S) as usize).max(FEED_RING_MIN) * streams;
    let (producer, consumer) = RingBuffer::new(capacity);
    let keyed = Arc::new(AtomicBool::new(false));
    let lead = Arc::new(AtomicUsize::new(0));
    let tap = AirTap {
        samples: producer,
        keyed: keyed.clone(),
        lead: lead.clone(),
        shared: shared.clone(),
    };
    (
        tap,
        Source::Encoded {
            ring: consumer,
            rate,
            keyed,
            lead,
            streams,
        },
    )
}

/// An air tap and a reader of what reached it: the samples keyed so far and whether the
/// encoder still keys.
#[cfg(test)]
pub(crate) fn encoded_for_tests(
    rate: f64,
    shared: &Arc<TxShared>,
) -> (AirTap, impl FnMut() -> (usize, bool)) {
    let (tap, source) = encoded(rate, 1, shared);
    let Source::Encoded {
        mut ring, keyed, ..
    } = source
    else {
        unreachable!("an encoded source");
    };
    let mut seen = 0;
    let read = move || {
        seen += ring.slots();
        if let Ok(chunk) = ring.read_chunk(ring.slots()) {
            chunk.commit_all();
        }
        (seen, keyed.load(Ordering::Acquire))
    };
    (tap, read)
}

pub(crate) enum Source {
    Encoded {
        ring: Consumer<Sample>,
        rate: f64,
        keyed: Arc<AtomicBool>,
        /// How far ahead of real time the encoder runs the burst it keys, in samples a stream.
        lead: Arc<AtomicUsize>,
        /// The streams the ring carries, a frame of one sample each at a time.
        streams: usize,
    },
    Feed {
        relay: Relay<TxFeed>,
        center_hz: f64,
    },
}

impl Source {
    fn rate(&self) -> f64 {
        match self {
            Self::Encoded { rate, .. } => *rate,
            Self::Feed { relay, .. } => relay.feed().rate,
        }
    }

    const fn streams(&self) -> usize {
        match self {
            Self::Encoded { streams, .. } => *streams,
            Self::Feed { .. } => 1,
        }
    }

    /// Moves a fed source on to its next feed once the one it reads is spent. An encoder has no
    /// next feed, so it ends once it lets go and everything it sent is out.
    fn follow(&mut self) -> Follow {
        match self {
            Self::Encoded { ring, .. } if ring.spent() => Follow::Ended,
            Self::Encoded { .. } => Follow::Reading,
            Self::Feed { relay, .. } => relay.follow(),
        }
    }

    const fn center_hz(&self) -> Option<f64> {
        match self {
            Self::Encoded { .. } => None,
            Self::Feed { center_hz, .. } => Some(*center_hz),
        }
    }

    /// Whether the burst on the air is over: the encoder unkeyed and everything it sent is out,
    /// or a lane left nothing waiting for the hang time since the radio last took its samples.
    fn over(&self, fed: Instant) -> bool {
        match self {
            Self::Encoded { ring, keyed, .. } => {
                !keyed.load(Ordering::Acquire) && ring.slots() == 0
            }
            Self::Feed { relay, .. } => relay.feed().ring.slots() == 0 && fed.elapsed() > HANG,
        }
    }

    fn fill(&mut self, out: &mut [Sample], on_air: bool) -> usize {
        match self {
            Self::Encoded {
                ring,
                keyed,
                lead,
                streams,
                ..
            } => {
                let held = (lead.load(Ordering::Relaxed) as f64 * HELD_SHARE) as usize * *streams;
                let begun = keyed.load(Ordering::Acquire) && ring.slots() < held;
                if !on_air && begun && !ring.is_abandoned() {
                    return 0;
                }
                let whole = ring.slots().min(out.len()) / *streams * *streams;
                read(ring, &mut out[..whole])
            }
            Self::Feed { relay, .. } => {
                let TxFeed { ring, rate, .. } = relay.feed_mut();
                let prefill = (PREFILL_S * *rate) as usize;
                if !on_air && ring.slots() < prefill && !ring.is_abandoned() {
                    return 0;
                }
                read(ring, out)
            }
        }
    }
}

pub(super) fn read(ring: &mut Consumer<Sample>, out: &mut [Sample]) -> usize {
    let take = ring.slots().min(out.len());
    let Ok(chunk) = ring.read_chunk(take) else {
        return 0;
    };
    let (first, second) = chunk.as_slices();
    out[..first.len()].copy_from_slice(first);
    out[first.len()..take].copy_from_slice(second);
    chunk.commit_all();
    take
}

struct Burst {
    started: Instant,
    /// When the radio had the first of it.
    taken: Option<Instant>,
    produced: u64,
    fed: Instant,
    peak: f32,
}

/// What the source sends on several of the radio's transmit lanes, each with its own weight.
struct Fan {
    ramp: WeightRamp,
    lanes: Vec<Vec<Sample>>,
    /// The source's streams past the first.
    layers: Vec<Layer>,
}

/// One more stream of the source, converted and weighed beside the first.
struct Layer {
    baseband: Vec<Sample>,
    duc: Option<Duc>,
    out: Vec<Sample>,
    ramp: WeightRamp,
    lanes: Vec<Vec<Sample>>,
}

impl Fan {
    /// One stream on every lane alike, or each of several on a lane of its own, until a beam
    /// says otherwise.
    fn over(lanes: usize, streams: usize) -> Self {
        let ramp = |stream: usize| {
            let mut weights = WeightSet::zeros(lanes);
            match weights.as_mut_slice().get_mut(stream) {
                Some(own) if streams > 1 => *own = Sample::new(1.0, 0.0),
                _ => weights.as_mut_slice().fill(Sample::new(1.0, 0.0)),
            }
            let mut ramp = WeightRamp::new(lanes);
            ramp.set_target(&weights, 0);
            ramp
        };
        Self {
            ramp: ramp(0),
            lanes: vec![Vec::new(); lanes],
            layers: (1..streams)
                .map(|stream| Layer {
                    baseband: Vec::new(),
                    duc: None,
                    out: Vec::new(),
                    ramp: ramp(stream),
                    lanes: vec![Vec::new(); lanes],
                })
                .collect(),
        }
    }

    /// The lanes with every stream on them, from what each stream's converter made.
    fn mix(&mut self, first: &[Sample]) -> Result<&[Vec<Sample>], String> {
        let Self {
            ramp,
            lanes,
            layers,
        } = self;
        ramp.spread(first, lanes)
            .map_err(|error| error.to_string())?;
        for layer in layers
            .iter_mut()
            .filter(|layer| layer.out.len() == first.len())
        {
            layer
                .ramp
                .spread(&layer.out, &mut layer.lanes)
                .map_err(|error| error.to_string())?;
            for (lane, more) in lanes.iter_mut().zip(&layer.lanes) {
                for (sample, add) in lane.iter_mut().zip(more) {
                    *sample += add;
                }
            }
        }
        Ok(lanes.as_slice())
    }
}

/// A calibration pilot: how much of it has gone out, and where its tone stands.
struct Pilot {
    started: Instant,
    sent: u64,
    phasor: Complex<f64>,
    turn: Complex<f64>,
}

impl Pilot {
    fn new(tone_hz: f64, rate: f64) -> Self {
        let (sin, cos) = (std::f64::consts::TAU * tone_hz / rate).sin_cos();
        Self {
            started: Instant::now(),
            sent: 0,
            phasor: Complex::new(1.0, 0.0),
            turn: Complex::new(cos, sin),
        }
    }

    fn fill(&mut self, out: &mut [Sample]) {
        for sample in out.iter_mut() {
            *sample = Sample::new(self.phasor.re as f32, self.phasor.im as f32);
            self.phasor *= self.turn;
        }
        self.phasor /= self.phasor.norm();
        self.sent += out.len() as u64;
    }
}

pub(crate) struct Worker {
    stream: Box<dyn TxStream>,
    source: Source,
    radio: Band,
    settings: TransmitSettings,
    shared: Arc<TxShared>,
    duc: Option<Duc>,
    gain: f32,
    frequency: f64,
    burst: Option<Burst>,
    /// Until when the radio still sends what a finished burst handed it.
    airing: Option<Instant>,
    /// How many of the source's samples the radio takes in one piece.
    whole: usize,
    baseband: Vec<Sample>,
    /// What a source of several streams hands over, before it is taken apart.
    frames: Vec<Sample>,
    out: Vec<Sample>,
    meter: EmissionMeter,
    mask: Option<EmissionMask>,
    uplink: Option<UplinkSteer>,
    /// Source samples the uplink still glides at its Doppler rate.
    ramp_left: u64,
    fan: Option<Fan>,
    beam: Option<Beam>,
    pilot: Option<Pilot>,
}

impl Worker {
    pub(crate) fn new(
        stream: Box<dyn TxStream>,
        source: Source,
        radio: Band,
        settings: TransmitSettings,
        shared: Arc<TxShared>,
    ) -> Self {
        let mut worker = Self {
            stream,
            source,
            radio,
            settings,
            shared,
            duc: None,
            gain: 1.0,
            frequency: 0.0,
            burst: None,
            airing: None,
            whole: 0,
            baseband: Vec::new(),
            frames: Vec::new(),
            out: Vec::new(),
            meter: EmissionMeter::new(1.0),
            mask: None,
            uplink: None,
            ramp_left: 0,
            fan: None,
            beam: None,
            pilot: None,
        };
        worker.plan();
        worker
    }

    /// Judges what it sends against `mask`, the encoder's, if it has one.
    #[must_use]
    pub(crate) fn masked(mut self, mask: Option<EmissionMask>) -> Self {
        self.mask = mask;
        self.meter = self.fresh_meter(self.source.rate());
        self
    }

    fn fresh_meter(&self, rate: f64) -> EmissionMeter {
        self.mask
            .as_ref()
            .map_or_else(|| EmissionMeter::new(rate), |mask| mask_meter(rate, mask))
    }

    /// Starts on a satellite's uplink rather than its own frequency.
    pub(crate) fn steered(mut self, uplink: Option<UplinkSteer>) -> Self {
        if uplink.is_some() {
            self.steer(uplink);
        }
        self
    }

    /// Sends on `lanes` of the radio at once: evenly, or as `beam` weighs them.
    pub(crate) fn fanned(mut self, lanes: usize, beam: Option<Beam>) -> Self {
        let lanes = beam.as_ref().map_or(lanes, Beam::elements);
        self.fan = (lanes > 1).then(|| Fan::over(lanes, self.source.streams()));
        self.beam = beam.filter(|_| self.fan.is_some());
        self.plan();
        self
    }

    pub(crate) fn run(mut self, commands: &mpsc::Receiver<TxCommand>, stop: &Stop) {
        while !stop.requested() {
            if !self.drain(commands) {
                break;
            }
            match self.step() {
                Ok(true) => {}
                Ok(false) => std::thread::sleep(TICK),
                Err(reason) => {
                    tracing::warn!(%reason, "transmitter stopped");
                    self.shared.fail(reason);
                    break;
                }
            }
        }
        self.close();
    }

    fn close(&mut self) {
        if self.burst.is_some()
            && let Err(reason) = self.end_burst()
        {
            tracing::debug!(%reason, "the last burst did not end cleanly");
        }
        if let Err(error) = self.stream.stop() {
            tracing::debug!(%error, "transmit stream stop failed");
        }
        self.shared.on_air.store(false, Ordering::Release);
        self.shared.stopped.store(true, Ordering::Release);
    }

    fn drain(&mut self, commands: &mpsc::Receiver<TxCommand>) -> bool {
        loop {
            match commands.try_recv() {
                Ok(command) => self.obey(command),
                Err(mpsc::TryRecvError::Empty) => return true,
                Err(mpsc::TryRecvError::Disconnected) => return false,
            }
        }
    }

    fn obey(&mut self, command: TxCommand) {
        match command {
            TxCommand::Radio(radio) => {
                if radio != self.radio {
                    self.radio = radio;
                    self.replan();
                }
            }
            TxCommand::Moved(moved) => {
                if let Source::Feed { center_hz, .. } = &mut self.source
                    && *center_hz != moved
                {
                    *center_hz = moved;
                    self.replan();
                }
            }
            TxCommand::Settings(settings) => {
                let was = self.frequency();
                self.settings = settings;
                if self.frequency() == was {
                    self.gain = gain_of(&self.settings);
                } else {
                    self.replan();
                }
            }
            TxCommand::Uplink(uplink) => self.steer(uplink),
            TxCommand::Aim(aim) => {
                if let Some(beam) = &mut self.beam {
                    beam.set(aim);
                }
            }
            TxCommand::Calibrate(probe) => self.calibrate(probe),
        }
    }

    fn calibrate(&mut self, probe: ProbeFeed) {
        let (Some(beam), Some(fan)) = (&mut self.beam, &mut self.fan) else {
            return;
        };
        if self.duc.is_none() {
            beam.refuse();
            return;
        }
        let rates = Rates {
            source: self.source.rate(),
            radio: self.radio.sample_rate,
        };
        let dry = self.shared.radio_underflows.load(Ordering::Relaxed);
        beam.calibrate(probe, self.frequency, rates, dry, &mut fan.ramp);
    }

    /// Where it sends: on a satellite's uplink, else its own frequency, else where its source
    /// sits, else the radio's centre.
    fn frequency(&self) -> f64 {
        self.uplink
            .as_ref()
            .map(UplinkSteer::sent_hz)
            .or(self.settings.frequency_hz)
            .or_else(|| self.source.center_hz())
            .unwrap_or(self.radio.center_hz)
    }

    /// Follows a new uplink update. Along a pass it glides without a break in the burst; taking
    /// up or letting go of the uplink is a move like any retune.
    fn steer(&mut self, uplink: Option<UplinkSteer>) {
        let along = self.uplink.is_some() && uplink.is_some();
        self.uplink = uplink;
        self.ramp_left = (DOPPLER_RAMP_S * self.source.rate()) as u64;
        if along {
            self.glide();
        } else {
            self.replan();
        }
    }

    /// Moves the uplink on by the Doppler rate over `samples` just sent.
    fn ramp(&mut self, samples: usize) {
        let rate = self.source.rate();
        let Some(uplink) = &mut self.uplink else {
            return;
        };
        if self.ramp_left == 0 || uplink.doppler.rate_hz_s == 0.0 {
            return;
        }
        let ramped = (samples as u64).min(self.ramp_left);
        self.ramp_left -= ramped;
        uplink.doppler.shift_hz += uplink.doppler.rate_hz_s * ramped as f64 / rate;
        self.glide();
    }

    /// Shifts the running converter to where it sends now, keeping its phase. One that cannot
    /// reach it, or a muted one that now could, is planned again.
    fn glide(&mut self) {
        let frequency = self.frequency();
        let reached = reach(frequency, self.radio, self.source.rate());
        if let (Some(duc), Ok(offset)) = (&mut self.duc, reached) {
            duc.set_offset(offset);
            for layer in self.fan.iter_mut().flat_map(|fan| &mut fan.layers) {
                if let Some(duc) = &mut layer.duc {
                    duc.set_offset(offset);
                }
            }
            self.frequency = frequency;
            self.shared
                .frequency
                .store(frequency.to_bits(), Ordering::Relaxed);
            return;
        }
        self.replan();
    }

    fn replan(&mut self) {
        if self.burst.is_some()
            && let Err(reason) = self.end_burst()
        {
            self.shared.fail(reason);
        }
        self.pilot = None;
        if let Some(beam) = &mut self.beam {
            beam.interrupt();
        }
        self.plan();
    }

    /// Places the source in the radio's band, or leaves the transmitter mute with the reason
    /// when it does not fit.
    fn plan(&mut self) {
        let source_rate = self.source.rate();
        let frequency = self.frequency();
        self.gain = gain_of(&self.settings);
        self.frequency = frequency;
        self.shared
            .frequency
            .store(frequency.to_bits(), Ordering::Relaxed);
        self.shared
            .sample_rate
            .store(self.radio.sample_rate.to_bits(), Ordering::Relaxed);
        self.duc = None;
        self.meter = self.fresh_meter(source_rate);
        self.whole = (self.stream.whole().as_secs_f64() * source_rate) as usize;
        self.baseband
            .reserve(self.whole.saturating_sub(self.baseband.len()));
        let (streams, lanes) = (
            self.source.streams(),
            self.fan.as_ref().map_or(1, |fan| fan.lanes.len()),
        );
        if streams > lanes {
            self.shared
                .fail(format!("{streams} streams need as many transmit lanes"));
            return;
        }
        let offset = match reach(frequency, self.radio, source_rate) {
            Ok(offset) => offset,
            Err(reason) => {
                self.shared.fail(reason);
                return;
            }
        };
        match Duc::new(source_rate, self.radio.sample_rate, offset) {
            Ok(duc) => {
                for layer in self.fan.iter_mut().flat_map(|fan| &mut fan.layers) {
                    layer.duc = Some(duc.clone());
                }
                self.duc = Some(duc);
                self.shared.error.store(None);
            }
            Err(error) => self.shared.fail(error.to_string()),
        }
    }

    #[expect(
        clippy::large_stack_arrays,
        reason = "stack scratch keeps the TX loop allocation free"
    )]
    fn step(&mut self) -> Result<bool, String> {
        let rate = self.source.rate();
        match self.source.follow() {
            Follow::Reading | Follow::Waiting => {}
            Follow::Moved => {
                if self.source.rate() != rate {
                    self.replan();
                }
            }
            Follow::Ended => {
                if self.burst.is_some() {
                    self.end_burst()?;
                }
                return Err("its source stopped".to_owned());
            }
        }
        if self.duc.is_none() {
            let mut scrap = [Sample::new(0.0, 0.0); 4_096];
            return Ok(self.source.fill(&mut scrap, true) > 0);
        }
        if let (Some(beam), Some(fan)) = (&mut self.beam, &mut self.fan)
            && beam.point(self.frequency, self.radio.sample_rate, &mut fan.ramp)
        {
            for (layer, index) in fan.layers.iter_mut().zip(1..) {
                beam.lay(
                    self.frequency,
                    self.radio.sample_rate,
                    index,
                    &mut layer.ramp,
                );
            }
        }
        if self.airing() {
            return Ok(false);
        }
        if self.beam.as_ref().is_some_and(Beam::calibrating) {
            return self.pilot();
        }
        let block = ((BLOCK_S * self.source.rate()) as usize).max(1);
        let want = if self.burst.is_some() {
            4 * block
        } else {
            block.max(self.whole)
        };
        let got = self.fill(want);
        if got > 0 {
            let last = self.source.over(Instant::now());
            self.send(got, true, last)?;
            self.ramp(got);
            if last {
                return Ok(true);
            }
        }
        let Some(fed) = self.burst.as_ref().map(|burst| burst.fed) else {
            return Ok(false);
        };
        if self.source.over(fed) {
            self.end_burst()?;
            return Ok(true);
        }
        self.keep_time()?;
        Ok(got > 0)
    }

    /// Reads up to `want` samples of every stream: the first into the baseband, the others
    /// into their layers.
    fn fill(&mut self, want: usize) -> usize {
        let on_air = self.burst.is_some();
        let streams = self.source.streams();
        if streams == 1 {
            self.baseband.resize(want, Sample::new(0.0, 0.0));
            return self.source.fill(&mut self.baseband, on_air);
        }
        self.frames.resize(want * streams, Sample::new(0.0, 0.0));
        let got = self.source.fill(&mut self.frames, on_air) / streams;
        let frames = &self.frames[..got * streams];
        self.baseband.clear();
        self.baseband
            .extend(frames.chunks_exact(streams).map(|frame| frame[0]));
        for (layer, stream) in self.fan.iter_mut().flat_map(|fan| &mut fan.layers).zip(1..) {
            layer.baseband.clear();
            layer
                .baseband
                .extend(frames.chunks_exact(streams).map(|frame| frame[stream]));
        }
        got
    }

    /// True while the radio still sends what a finished burst handed it. A burst in hand goes
    /// to the radio faster than the radio sends it.
    fn airing(&mut self) -> bool {
        let Some(until) = self.airing else {
            return false;
        };
        if Instant::now() < until {
            return true;
        }
        self.airing = None;
        self.shared.on_air.store(false, Ordering::Release);
        false
    }

    /// Lets go of the burst the radio has all of: off the air once the radio has sent it.
    fn hand_over(&mut self) {
        let rate = self.source.rate().max(1.0);
        let until = self.burst.take().and_then(|burst| {
            let length = Duration::from_secs_f64(burst.produced as f64 / rate + TAIL_S);
            burst.taken.map(|taken| taken + length)
        });
        self.airing = until.filter(|until| *until > Instant::now());
        if self.airing.is_none() {
            self.shared.on_air.store(false, Ordering::Release);
        }
    }

    /// Ends a burst that outlasted the timeout, and the transmitter with it.
    fn keep_time(&mut self) -> Result<(), String> {
        let limit = Duration::from_secs(u64::from(self.settings.timeout_s));
        if self
            .burst
            .as_ref()
            .is_some_and(|burst| burst.started.elapsed() > limit)
        {
            self.end_burst()?;
            return Err(format!(
                "on the air for {} s; disarmed",
                self.settings.timeout_s
            ));
        }
        Ok(())
    }

    /// One stretch of a calibration: a bare tone at the set level, paced by the clock, while
    /// the beam turns the antennas and listens. What the source sends meanwhile is left out.
    fn pilot(&mut self) -> Result<bool, String> {
        let mut scrap = [Sample::new(0.0, 0.0); 1_024];
        while self.source.fill(&mut scrap, true) > 0 {}
        let (Some(beam), Some(fan)) = (&mut self.beam, &mut self.fan) else {
            return Ok(false);
        };
        if !beam.survey(self.radio.sample_rate, &mut fan.ramp) {
            self.pilot = None;
            if self.burst.is_some() {
                self.end_burst()?;
            }
            let dry = self.shared.radio_underflows.load(Ordering::Relaxed);
            if let (Some(beam), Some(fan)) = (&mut self.beam, &mut self.fan) {
                beam.conclude(self.frequency, self.radio.sample_rate, dry, &mut fan.ramp);
            }
            return Ok(true);
        }
        let rate = self.source.rate();
        let tone_hz = beam.tone_hz().unwrap_or(0.0);
        let pilot = self.pilot.get_or_insert_with(|| Pilot::new(tone_hz, rate));
        let due = ((pilot.started.elapsed().as_secs_f64() + PILOT_LEAD_S) * rate) as u64;
        let block = ((BLOCK_S * rate) as u64).max(1);
        let owed = due.saturating_sub(pilot.sent).min(4 * block) as usize;
        if (owed as u64) < block / 2 {
            return Ok(false);
        }
        self.baseband.resize(owed, Sample::new(0.0, 0.0));
        pilot.fill(&mut self.baseband);
        self.send(owed, false, false)?;
        self.keep_time()?;
        Ok(true)
    }

    /// Sends the first `got` samples of the baseband, and with `layered` of every layer too.
    /// With `last` they end the burst, and the converter's tail goes out in the same piece.
    fn send(&mut self, got: usize, layered: bool, last: bool) -> Result<(), String> {
        let now = Instant::now();
        let span = got + if last { self.tail() } else { 0 };
        let burst = self.burst.get_or_insert_with(|| {
            self.shared.on_air.store(true, Ordering::Release);
            self.shared.bursts.fetch_add(1, Ordering::Relaxed);
            Burst {
                started: now,
                taken: None,
                produced: 0,
                fed: now,
                peak: 0.0,
            }
        });
        burst.produced += got as u64;
        for sample in &mut self.baseband[..got] {
            *sample *= self.gain;
            burst.peak = burst.peak.max(sample.norm());
        }
        for layer in self.fan.iter_mut().flat_map(|fan| &mut fan.layers) {
            layer.out.clear();
            let (Some(duc), true) = (&mut layer.duc, layered) else {
                continue;
            };
            for sample in &mut layer.baseband[..got] {
                *sample *= self.gain;
                burst.peak = burst.peak.max(sample.norm());
            }
            layer.baseband.truncate(got);
            layer.baseband.resize(span, Sample::new(0.0, 0.0));
            duc.process(&layer.baseband, &mut layer.out);
            if last {
                duc.reset();
            }
        }
        self.shared
            .peak
            .store(burst.peak.to_bits(), Ordering::Relaxed);
        self.meter.push(&self.baseband[..got]);
        if last || self.meter.blocks() >= MEASURE_BLOCKS {
            self.measure();
        }
        self.baseband.truncate(got);
        self.baseband.resize(span, Sample::new(0.0, 0.0));
        if let Some(duc) = &mut self.duc {
            duc.process(&self.baseband, &mut self.out);
            if last {
                duc.reset();
            }
        }
        let written = self.put(last);
        let taken = Instant::now();
        if let Some(burst) = &mut self.burst {
            burst.fed = taken;
            burst.taken.get_or_insert(taken);
        }
        if last {
            self.hand_over();
        }
        written
    }

    /// How many samples of silence run the converter's tail out.
    fn tail(&self) -> usize {
        (TAIL_S * self.source.rate()) as usize
    }

    /// Hands the radio what the converter made: as it is, or weighed onto every lane.
    fn put(&mut self, end_burst: bool) -> Result<(), String> {
        let lanes = match &mut self.fan {
            None => std::slice::from_ref(&self.out),
            Some(fan) => fan.mix(&self.out)?,
        };
        write_all(self.stream.as_mut(), &self.shared, lanes, end_burst)
    }

    /// Publishes how wide the signal has been since the last measurement, and how near its
    /// mask it came.
    fn measure(&mut self) {
        if let Some(occupied) = self.meter.occupied_hz() {
            self.shared
                .occupied
                .store(occupied.to_bits(), Ordering::Relaxed);
        }
        if let Some(judged) = self.meter.mask_margin() {
            self.shared
                .mask_margin
                .store(judged.margin_db.to_bits(), Ordering::Relaxed);
            self.shared
                .mask_offset
                .store(judged.offset_hz.to_bits(), Ordering::Relaxed);
            self.shared.masked.store(true, Ordering::Release);
        }
        self.meter.reset();
    }

    /// Runs the converter's tail out so the key-down ramp reaches the air, then tells the radio
    /// the burst is over.
    fn end_burst(&mut self) -> Result<(), String> {
        self.measure();
        let tail = self.tail();
        self.baseband.clear();
        self.baseband.resize(tail, Sample::new(0.0, 0.0));
        self.out.clear();
        if let Some(duc) = &mut self.duc {
            duc.process(&self.baseband, &mut self.out);
            duc.reset();
        }
        for layer in self.fan.iter_mut().flat_map(|fan| &mut fan.layers) {
            layer.out.clear();
            if let Some(duc) = &mut layer.duc {
                duc.process(&self.baseband, &mut layer.out);
                duc.reset();
            }
        }
        let written = self.put(true);
        self.hand_over();
        written
    }
}

/// The offset from the radio's centre that puts a source at `rate` on `frequency`, or why the
/// radio cannot reach it.
fn reach(frequency: f64, radio: Band, rate: f64) -> Result<f64, String> {
    let offset = frequency - radio.center_hz;
    let room = (radio.sample_rate - rate).max(0.0) / 2.0;
    if offset.abs() > room + 1.0 {
        return Err(format!(
            "{frequency} Hz is {offset:+.0} Hz from the radio's centre; it reaches {room:.0} Hz"
        ));
    }
    Ok(offset)
}

fn gain_of(settings: &TransmitSettings) -> f32 {
    10f64.powf(settings.level_db / 20.0) as f32
}

/// Writes every lane out whole. The lanes are one signal's copies, all of one length.
fn write_all(
    stream: &mut dyn TxStream,
    shared: &TxShared,
    lanes: &[Vec<Sample>],
    end_burst: bool,
) -> Result<(), String> {
    let count = lanes.len().min(MAX_ORDER);
    let len = lanes.first().map_or(0, Vec::len);
    let mut sent = 0;
    let mut waited = Instant::now();
    loop {
        let mut rest: [&[Sample]; MAX_ORDER] = [&[]; MAX_ORDER];
        for (slot, lane) in rest.iter_mut().zip(lanes) {
            *slot = &lane[sent..];
        }
        let accepted = stream
            .write_channels(&rest[..count], WRITE_TIMEOUT, end_burst)
            .map_err(|error| error.to_string())?;
        sent += accepted;
        shared.samples.fetch_add(accepted as u64, Ordering::Relaxed);
        shared
            .radio_underflows
            .store(stream.underflows(), Ordering::Relaxed);
        if sent == len {
            return Ok(());
        }
        if accepted > 0 {
            waited = Instant::now();
        } else if waited.elapsed() > STALL {
            return Err("the radio stopped taking samples".to_owned());
        }
    }
}

#[cfg(test)]
mod tests;
