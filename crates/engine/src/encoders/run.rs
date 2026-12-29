//! One encoder's clock: it turns queued audio and messages into baseband at its own rate, paced to
//! real time, and hands every block to the sinks on its output.

use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use num_complex::Complex;
use sdrmm_decoder::{
    AUDIO_RATE,
    encoder::{EncoderError, Modulator, TxPayload},
};
use tokio::sync::watch;

use crate::{
    encoders::EncodedBand, network_export::NetworkExportTap, recording::RecorderTap,
    transmit::AirTap,
};

type Sample = Complex<f32>;

const TICK: Duration = Duration::from_millis(5);
const BLOCK_S: f64 = 0.02;
/// How far live audio runs ahead of real time: its latency, so kept short.
pub(crate) const LEAD_S: f64 = 0.06;
/// A message is known whole up front, so it runs this far ahead. A transmitter holds back a
/// burst this short until it is whole, and a radio that takes it in one piece sends it without
/// a hole.
pub(crate) const MESSAGE_LEAD_S: f64 = 0.5;
/// Audio held until this much has gathered, so arrival jitter leaves no hole.
pub(crate) const PREFILL_S: f64 = 0.06;
/// How long late audio is bridged with silence before the burst ends.
pub(crate) const HANG: Duration = Duration::from_millis(120);
const MAX_HELD_AUDIO_S: f64 = 5.0;
/// A stall longer than this is skipped rather than caught up, and counted.
const MAX_BEHIND_S: f64 = 1.0;
pub(super) const ONE_STREAM_ONLY: &str = "An encoder of several streams feeds a transmitter only";

pub(crate) enum Command {
    Payload(TxPayload),
    /// A message whose sender waits for `answer`. Past `by` it has given up, so the message is
    /// dropped rather than sent unasked.
    Message {
        payload: TxPayload,
        by: Instant,
        answer: mpsc::SyncSender<Result<(), EncoderError>>,
    },
    DropUnsent,
    Retune(Box<dyn Modulator>),
    Attach(Sink),
    Detach(SinkKind),
}

/// Where an encoder's baseband goes. A transmitter takes only the keyed stretches; a recorder
/// and a network export take the stream whole, silence between bursts included.
pub(crate) enum Sink {
    Air(AirTap),
    Record { tap: RecorderTap, at: u64 },
    Export(NetworkExportTap),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SinkKind {
    Record,
    Export,
}

impl Sink {
    const fn kind(&self) -> Option<SinkKind> {
        match self {
            Self::Air(_) => None,
            Self::Record { .. } => Some(SinkKind::Record),
            Self::Export(_) => Some(SinkKind::Export),
        }
    }

    /// False once the sink is gone for good.
    fn push(&mut self, block: &[Sample], keyed: usize, lead: usize) -> bool {
        match self {
            Self::Air(tap) => tap.push(block, keyed, lead),
            Self::Record { tap, at } => {
                let pushed = tap.push(block, *at, 0.0);
                *at += block.len() as u64;
                pushed || tap.healthy()
            }
            Self::Export(tap) => {
                let _shown_in_status = tap.push(block);
                true
            }
        }
    }
}

/// What a snapshot reads without stopping the encoder.
#[derive(Default)]
pub(crate) struct EncoderShared {
    pub(crate) produced: AtomicU64,
    pub(crate) skipped: AtomicU64,
    /// What of `skipped` belongs to earlier bursts and takes, and is no fault of this one.
    forgiven: AtomicU64,
    pub(crate) error: arc_swap::ArcSwapOption<String>,
    /// Ticks when what [`Self::fault`] says may have changed.
    told: watch::Sender<u64>,
}

impl EncoderShared {
    pub(crate) fn new(told: watch::Sender<u64>) -> Self {
        Self {
            told,
            ..Self::default()
        }
    }

    /// The last refusal, until something is taken again, else how much this burst or take lost.
    pub(crate) fn fault(&self) -> Option<String> {
        if let Some(error) = self.error.load_full() {
            return Some(String::clone(&error));
        }
        let forgiven = self.forgiven.load(Ordering::Relaxed);
        let skipped = self
            .skipped
            .load(Ordering::Relaxed)
            .saturating_sub(forgiven);
        (skipped > 0).then(|| format!("{skipped} samples skipped"))
    }

    fn outcome(&self, error: Option<String>) {
        if self.error.load_full().as_deref() == error.as_ref() {
            return;
        }
        self.error.store(error.map(Arc::new));
        self.tell();
    }

    fn skip(&self, samples: u64) {
        self.skipped.fetch_add(samples, Ordering::Relaxed);
        self.tell();
    }

    /// Lets go of the first `total` skipped samples.
    fn forgive(&self, total: u64) {
        if self.forgiven.swap(total, Ordering::Relaxed) != total {
            self.tell();
        }
    }

    fn tell(&self) {
        self.told
            .send_modify(|count| *count = count.wrapping_add(1));
    }
}

pub(crate) struct Run {
    tx: Box<dyn Modulator>,
    rate: f64,
    streams: usize,
    sinks: Vec<Sink>,
    shared: Arc<EncoderShared>,
    started: Instant,
    produced: u64,
    block: Vec<Sample>,
    /// The last block ended keyed, so the burst runs a lead ahead of real time.
    on_air: bool,
    held_audio: Vec<f32>,
    flowing: bool,
    /// Baseband samples the audio handed over still has to come out as.
    voiced: f64,
    heard: Instant,
}

impl Run {
    pub(crate) fn new(
        tx: Box<dyn Modulator>,
        band: &EncodedBand,
        shared: Arc<EncoderShared>,
    ) -> Self {
        Self {
            tx,
            rate: band.rate,
            streams: band.streams.max(1),
            sinks: Vec::new(),
            shared,
            started: Instant::now(),
            produced: 0,
            block: Vec::new(),
            on_air: false,
            held_audio: Vec::new(),
            flowing: false,
            voiced: 0.0,
            heard: Instant::now(),
        }
    }

    pub(crate) fn run(mut self, commands: &mpsc::Receiver<Command>, stop: &sdrmm_device::Stop) {
        while !stop.requested() {
            loop {
                match commands.try_recv() {
                    Ok(command) => self.obey(command, Instant::now()),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => return,
                }
            }
            if !self.step(Instant::now()) {
                std::thread::sleep(TICK);
            }
        }
    }

    fn obey(&mut self, command: Command, now: Instant) {
        match command {
            Command::Payload(TxPayload::Audio(pcm)) => self.hold_audio(&pcm, now),
            Command::Payload(frame) => {
                let _shown_as_fault = self.submit(frame);
            }
            Command::Message {
                payload,
                by,
                answer,
            } => {
                if now <= by {
                    let _sender_gone = answer.send(self.submit(payload));
                }
            }
            Command::DropUnsent => self.drop_unsent(),
            Command::Retune(tx) => {
                self.drop_unsent();
                self.tx = tx;
            }
            Command::Attach(sink) => {
                let kind = sink.kind();
                if self.streams > 1 && kind.is_some() {
                    self.shared.outcome(Some(ONE_STREAM_ONLY.to_owned()));
                    return;
                }
                self.sinks
                    .retain(|held| kind.is_none() || held.kind() != kind);
                self.sinks.push(sink);
                if kind.is_some() {
                    self.shared
                        .forgive(self.shared.skipped.load(Ordering::Relaxed));
                }
            }
            Command::Detach(kind) => self.sinks.retain(|held| held.kind() != Some(kind)),
        }
    }

    fn submit(&mut self, payload: TxPayload) -> Result<(), EncoderError> {
        let taken = self.tx.submit(payload);
        self.shared
            .outcome(taken.as_ref().err().map(ToString::to_string));
        taken
    }

    fn drop_unsent(&mut self) {
        let dropped = self.tx.drop_unsent();
        if dropped > 0 {
            self.shared
                .outcome(Some(format!("Unsent messages dropped: {dropped}")));
        }
    }

    fn hold_audio(&mut self, pcm: &[f32], now: Instant) {
        let limit = (MAX_HELD_AUDIO_S * f64::from(AUDIO_RATE)) as usize;
        if self.held_audio.len() + pcm.len() > limit {
            self.shared.skip(pcm.len() as u64);
            return;
        }
        self.held_audio.extend_from_slice(pcm);
        self.heard = now;
    }

    /// True once the speaker has been quiet for longer than the hang time.
    fn hung(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.heard) > HANG
    }

    /// Baseband samples for each sample of audio.
    fn raise(&self) -> f64 {
        self.rate / f64::from(AUDIO_RATE)
    }

    /// Hands held audio to the modulator once enough has gathered to ride out arrival jitter, or
    /// the speaker has already stopped.
    fn release_audio(&mut self, now: Instant) {
        if self.held_audio.is_empty() {
            return;
        }
        let prefill = (PREFILL_S * f64::from(AUDIO_RATE)) as usize;
        if self.flowing || self.held_audio.len() >= prefill || self.hung(now) {
            self.flowing = true;
            let pcm = std::mem::take(&mut self.held_audio);
            self.voiced += pcm.len() as f64 * self.raise();
            let _shown_as_fault = self.submit(TxPayload::Audio(pcm));
        }
    }

    /// Covers audio that is late by less than the hang time with silence, so a speaker's
    /// jitter leaves a short quiet patch instead of ending the burst.
    fn bridge(&mut self, want: usize, now: Instant) {
        if !self.flowing || self.hung(now) {
            return;
        }
        let short = ((want as f64 - self.voiced) / self.raise()).ceil();
        if short > 0.0 {
            self.voiced += short * self.raise();
            let _shown_as_fault = self.submit(TxPayload::Audio(vec![0.0; short as usize]));
        }
    }

    /// How far a burst of what is being sent runs ahead of real time.
    const fn lead_s(&self) -> f64 {
        if self.flowing { LEAD_S } else { MESSAGE_LEAD_S }
    }

    /// Whether a hole in the stream loses anything: it is on the air, recorded or exported.
    fn heeded(&self) -> bool {
        self.on_air || self.sinks.iter().any(|sink| sink.kind().is_some())
    }

    /// How many samples are due at `now`, skipping past a stall too long to catch up. Silence
    /// runs at real time; a burst runs its lead ahead, so it starts with that much in hand.
    fn due(&mut self, now: Instant) -> usize {
        let lead = if self.on_air { self.lead_s() } else { 0.0 };
        let elapsed = now.saturating_duration_since(self.started).as_secs_f64();
        let due = ((elapsed + lead) * self.rate) as u64;
        let behind = due.saturating_sub(self.produced);
        if behind as f64 > MAX_BEHIND_S * self.rate {
            let skipped = behind - (lead * self.rate) as u64;
            self.produced += skipped;
            if self.heeded() {
                self.shared.skip(skipped);
            }
        }
        let block = ((BLOCK_S * self.rate) as usize).max(1);
        (due.saturating_sub(self.produced) as usize).min(4 * block)
    }

    /// Makes what is due at `now` and hands it on. True while it is still catching up.
    fn step(&mut self, now: Instant) -> bool {
        self.release_audio(now);
        let skipped_before = self.shared.skipped.load(Ordering::Relaxed);
        let want = self.due(now);
        if want == 0 {
            return false;
        }
        self.bridge(want, now);
        let streams = self.streams;
        self.block.resize(want * streams, Sample::new(0.0, 0.0));
        let keyed = self.tx.generate(&mut self.block) / streams;
        self.block[keyed * streams..].fill(Sample::new(0.0, 0.0));
        let lead = (self.lead_s() * self.rate) as usize;
        if self.flowing {
            self.voiced = (self.voiced - keyed as f64).max(0.0);
        }
        if keyed < want {
            self.flowing = false;
            self.voiced = 0.0;
        }
        if keyed > 0 && !self.on_air {
            self.shared.forgive(skipped_before);
        }
        let keying = keyed == want && !self.on_air;
        self.on_air = keyed == want;
        let block = &self.block;
        self.sinks
            .retain_mut(|sink| sink.push(block, keyed * streams, lead));
        self.produced += want as u64;
        self.shared.produced.store(self.produced, Ordering::Relaxed);
        let full = ((BLOCK_S * self.rate) as usize).max(1) * 4;
        want == full || keying
    }
}

#[cfg(test)]
mod tests;
