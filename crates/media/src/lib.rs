//! Plays a broadcast decoder's audio and video off the DSP thread: elementary streams through
//! `FFmpeg` or pure-Rust MP2, framed AAC and USAC through FDK, paced by presentation time.
//! [`TsEncoder`] turns pictures and sound back into a transport stream other programs play.
//! A decoder hands it units and the codec they are in; nothing here knows which decoder.
//! Native only, as it links `FFmpeg`.

use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};

use ffmpeg_the_third::codec::Id;
use rtrb::{Consumer, Producer, PushError, RingBuffer};
use sdrmm_codec::aac::SpecificConfig;
use sdrmm_decoder::{
    AUDIO_RATE, ChannelError, ChannelOutputs, IDLE_PARK, VideoPicture, Waker, trim::Trim,
};
use sdrmm_modem::mpegts::StreamKind;

mod clock;
mod decoder;
mod program;
mod resampler;
mod stream;
mod viewing;

pub use program::ProgramPlayer;
pub use stream::{CLOCK_HZ, TsEncoder};

#[cfg(test)]
mod tests;

const CHUNK_BYTES: usize = 8192;
const INPUT_SLOTS: usize = 256;
const OUTPUT_SLOTS: usize = 32;
const OUTPUT_BYTES: usize = 64 * 1024 * 1024;
/// Audio buffers on their way back to the worker: more than can be out at once, in the output
/// ring and held for their time, so a returned one always has room.
const SPARE_SLOTS: usize = 2 * OUTPUT_SLOTS + 2;
/// Picture buffers on their way back to the worker. More are freed, as each holds megabytes.
const PICTURE_SLOTS: usize = 4;
/// Coded picture chunks held back until they near their decode time: a DVB-T2 HD service sent
/// 650 ms ahead of its sound peaks at 70.
const PARKED_SLOTS: usize = 192;
/// How long before its decode time a picture goes to the worker, on the 90 kHz clock: enough
/// to decode it and for the three pictures frame threading holds, short enough that few decoded
/// pictures wait.
const DECODE_LEAD: f64 = 16_200.0;

/// The codec a unit is in. It holds no heap, so naming one to the worker allocates nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    Mp2,
    Eac3,
    Aac,
    Latm,
    Ac3,
    Mpeg2,
    H264,
    H265,
    /// Raw AAC or USAC access units, decoded by FDK under the config the decoder supplies.
    Fdk(FdkConfig),
}

/// The `AudioSpecificConfig` raw access units decode under, the codec name their errors
/// carry and the output frames each unit fills.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FdkConfig {
    config: SpecificConfig,
    name: Option<&'static str>,
    unit_frames: usize,
}

const UNSUPPORTED_CONFIG: &str = "Unsupported AAC configuration";

impl Codec {
    /// Raw access units under `config`, their decode errors led by `name`. Refuses a config
    /// that does not say how long a unit plays, so every lost unit keeps its time. A station
    /// may send a new config at any time, so neither a codec nor a refusal allocates.
    pub fn fdk(config: &[u8], name: Option<&'static str>) -> Result<Self, &'static str> {
        let unit_frames = sdrmm_codec::aac::unit_length(config)
            .map(|length| frames_at_audio_rate(u64::from(length.samples), length.rate_hz.into()))
            .filter(|&frames| frames > 0)
            .ok_or(UNSUPPORTED_CONFIG)?;
        Ok(Self::Fdk(FdkConfig {
            config: SpecificConfig::of(config).ok_or(UNSUPPORTED_CONFIG)?,
            name,
            unit_frames,
        }))
    }

    /// Output frames at [`AUDIO_RATE`] one unit fills. Only raw access units have one; a
    /// stream's units are bytes that hold no fixed time.
    #[must_use]
    pub const fn unit_frames(&self) -> Option<usize> {
        match self {
            Self::Fdk(fdk) => Some(fdk.unit_frames),
            _ => None,
        }
    }

    fn id(&self) -> Id {
        match self {
            Self::Eac3 => Id::EAC3,
            Self::Mp2 => Id::None,
            Self::Aac | Self::Fdk(_) => Id::AAC,
            Self::Latm => Id::AAC_LATM,
            Self::Ac3 => Id::AC3,
            Self::Mpeg2 => Id::MPEG2VIDEO,
            Self::H264 => Id::H264,
            Self::H265 => Id::HEVC,
        }
    }

    fn video(&self) -> bool {
        matches!(self, Self::Mpeg2 | Self::H264 | Self::H265)
    }

    /// The codec of an MPEG-TS elementary stream, `None` for one nothing plays.
    #[must_use]
    pub const fn of_stream(kind: StreamKind) -> Option<Self> {
        match kind {
            StreamKind::Mpeg1Audio | StreamKind::Mpeg2Audio => Some(Self::Mp2),
            StreamKind::Eac3Audio => Some(Self::Eac3),
            StreamKind::AacAudio => Some(Self::Aac),
            StreamKind::LatmAudio => Some(Self::Latm),
            StreamKind::Ac3Audio => Some(Self::Ac3),
            StreamKind::Mpeg2Video => Some(Self::Mpeg2),
            StreamKind::H264Video => Some(Self::H264),
            StreamKind::H265Video => Some(Self::H265),
            StreamKind::Other(_) => None,
        }
    }

    fn error(&self, message: String) -> String {
        match self {
            Self::Fdk(fdk) => named(fdk.name, message),
            _ => message,
        }
    }
}

fn named(name: Option<&str>, message: String) -> String {
    match name {
        Some(name) => format!("{name}: {message}"),
        None => message,
    }
}

/// The codec a decoder's raw units decode under, built from its config key when the key
/// changes and kept while it holds, or why the config was refused.
pub struct CodecCache<K> {
    build: fn(K) -> Result<Codec, &'static str>,
    current: Option<(K, Result<Codec, &'static str>)>,
}

impl<K: PartialEq + Copy> CodecCache<K> {
    #[must_use]
    pub const fn new(build: fn(K) -> Result<Codec, &'static str>) -> Self {
        Self {
            build,
            current: None,
        }
    }

    /// The codec under `key`, or why its config was refused.
    pub fn codec(&mut self, key: K) -> Result<&Codec, &'static str> {
        let entry = match self.current.take() {
            Some(entry) if entry.0 == key => entry,
            _ => (key, (self.build)(key)),
        };
        let (_, codec) = self.current.insert(entry);
        codec.as_ref().map_err(|reason| *reason)
    }

    /// Counts `units` under `key` lost for `reason`, keeping their time when the config
    /// gives one.
    pub fn lose(&mut self, media: &mut Media, key: K, units: u32, reason: &str) {
        match self.codec(key) {
            Ok(codec) => media.lose(codec, units, reason),
            Err(_) => media.lose_unplaced(units, reason),
        }
    }
}

/// `samples` at `rate_hz` as output frames at [`AUDIO_RATE`], to the nearest.
fn frames_at_audio_rate(samples: u64, rate_hz: u64) -> usize {
    if rate_hz == 0 {
        return 0;
    }
    ((samples * u64::from(AUDIO_RATE) + rate_hz / 2) / rate_hz) as usize
}

#[cfg(feature = "fuzzing")]
const FUZZED: [Codec; 8] = [
    Codec::Mp2,
    Codec::Aac,
    Codec::Latm,
    Codec::Ac3,
    Codec::Eac3,
    Codec::Mpeg2,
    Codec::H264,
    Codec::H265,
];

/// Decodes `bytes` as the codec `selector` picks, checking that what comes out is finite.
#[cfg(feature = "fuzzing")]
pub fn decode_bitstream(selector: u8, bytes: &[u8]) {
    let codec = &FUZZED[usize::from(selector) % FUZZED.len()];
    let Ok(mut decoder) = decoder::Decoder::new(codec) else {
        return;
    };
    let mut decoded = Vec::new();
    if decoder.push(bytes, None, &mut decoded).is_err() {
        let _ = decoder.recover();
    }
    for (_, payload) in &decoded {
        if let Payload::Audio(pcm) = payload {
            assert!(
                pcm.iter().all(|sample| sample.is_finite()),
                "{codec:?} produced a non-finite sample"
            );
        }
    }
}

/// Decodes `units` of `codec` straight through, flushing at the end: the PCM of each audio
/// frame.
#[cfg(any(test, feature = "testing"))]
pub fn decode_audio<'a>(
    codec: &Codec,
    units: impl IntoIterator<Item = &'a [u8]>,
) -> Result<Vec<Vec<f32>>, String> {
    let mut decoder = decoder::Decoder::new(codec)?;
    let mut out = Vec::new();
    for unit in units {
        decoder.push(unit, None, &mut out)?;
    }
    decoder.finish(&mut out)?;
    Ok(out
        .into_iter()
        .filter_map(|(_, payload)| match payload {
            Payload::Audio(pcm) => Some(pcm),
            _ => None,
        })
        .collect())
}

/// The units of a fixture that frames each with a 16-bit big-endian length.
#[cfg(any(test, feature = "testing"))]
#[must_use]
pub fn length_prefixed(mut bytes: &[u8]) -> Vec<&[u8]> {
    let mut units = Vec::new();
    while let [high, low, rest @ ..] = bytes {
        let size = usize::from(u16::from_be_bytes([*high, *low]));
        let Some(unit) = rest.get(..size) else {
            break;
        };
        units.push(unit);
        bytes = &rest[size..];
    }
    units
}

/// A chunk of a unit in `codec`, or `None` for silence standing in for lost audio.
struct Input {
    epoch: u64,
    codec: Option<Codec>,
    pts: Option<i64>,
    /// When a held picture goes to the worker; `None` for one that follows the chunk before.
    decode: Option<i64>,
    length: usize,
    frames: usize,
    bytes: [u8; CHUNK_BYTES],
}

impl Input {
    fn new(epoch: u64, codec: Option<Codec>) -> Self {
        Self {
            epoch,
            codec,
            pts: None,
            decode: None,
            length: 0,
            frames: 0,
            bytes: [0; CHUNK_BYTES],
        }
    }
}

enum Payload {
    Audio(Vec<f32>),
    Silence(usize),
    Video(VideoPicture),
    /// A picture nobody watches, counted and not drawn.
    Unseen,
    Error {
        video: bool,
        message: String,
    },
}

struct Output {
    epoch: u64,
    pts: Option<i64>,
    payload: Payload,
}

impl Output {
    fn bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + match &self.payload {
                Payload::Audio(pcm) => pcm.capacity() * 4,
                Payload::Silence(_) | Payload::Unseen => 0,
                Payload::Video(picture) => picture.rgb.capacity() + picture.luma.capacity(),
                Payload::Error { message, .. } => message.capacity(),
            }
    }
}

fn publish(output: &mut Producer<Output>, resident: &AtomicUsize, mut value: Output) -> bool {
    let bytes = value.bytes();
    while resident.load(Ordering::Acquire) + bytes > OUTPUT_BYTES {
        if output.is_abandoned() {
            return false;
        }
        thread::sleep(Duration::from_millis(1));
    }
    resident.fetch_add(bytes, Ordering::AcqRel);
    while let Err(PushError::Full(held)) = output.push(value) {
        if output.is_abandoned() {
            return false;
        }
        value = held;
        thread::sleep(Duration::from_millis(1));
    }
    true
}

/// The decoders a worker keeps open, one for audio and one for video, each with its codec.
#[derive(Default)]
struct Open {
    audio: Option<(Codec, decoder::Decoder)>,
    video: Option<(Codec, decoder::Decoder)>,
}

impl Open {
    fn decode(
        &mut self,
        codec: &Codec,
        bytes: &[u8],
        pts: Option<i64>,
        viewer: &mut Viewer,
        frames: &mut Vec<(Option<i64>, Payload)>,
    ) -> Result<(), String> {
        let state = if codec.video() {
            &mut self.video
        } else {
            &mut self.audio
        };
        if state.as_ref().is_none_or(|(current, _)| current != codec) {
            *state = Some((*codec, decoder::Decoder::new(codec)?));
        }
        let Some((_, decoder)) = state else {
            return Err("Broadcast decoder missing".to_owned());
        };
        if codec.video() {
            decoder.watch(viewer.wanted.load(Ordering::Relaxed));
            while let Ok(rgb) = viewer.pictures.pop() {
                decoder.lend(rgb);
            }
        }
        let result = decoder.push(bytes, pts, frames);
        if let Err(mut message) = result {
            if let Err(error) = decoder.recover() {
                message.push_str(&format!("; {error}"));
                *state = None;
            }
            return Err(message);
        }
        Ok(())
    }
}

/// What the DSP thread tells and gives back to the worker for its pictures.
struct Viewer {
    wanted: Arc<AtomicBool>,
    pictures: Consumer<Vec<u8>>,
}

/// `payload` with its PCM moved into a buffer the DSP thread gave back, so that thread only
/// ever hands buffers on and never frees one the worker allocated.
fn recycled(payload: Payload, spares: &mut Consumer<Vec<f32>>) -> Payload {
    match payload {
        Payload::Audio(pcm) => {
            let Ok(mut spare) = spares.pop() else {
                return Payload::Audio(pcm);
            };
            spare.clear();
            spare.extend_from_slice(&pcm);
            Payload::Audio(spare)
        }
        other => other,
    }
}

const fn silence(epoch: u64, frames: usize) -> Output {
    Output {
        epoch,
        pts: None,
        payload: Payload::Silence(frames),
    }
}

/// Decodes what comes in and hands back what played. A framed unit that fails to decode
/// leaves silence of its length, so the audio keeps its place in time.
fn run(
    mut input: Consumer<Input>,
    mut output: Producer<Output>,
    mut spares: Consumer<Vec<f32>>,
    mut viewer: Viewer,
    resident: &AtomicUsize,
) {
    let mut epoch = 0;
    let mut open = Open::default();
    let mut frames = Vec::new();
    loop {
        if output.is_abandoned() {
            return;
        }
        let item = match input.pop() {
            Ok(item) => item,
            Err(_) if input.is_abandoned() => return,
            Err(_) => {
                thread::park_timeout(IDLE_PARK);
                continue;
            }
        };
        if epoch != item.epoch {
            open = Open::default();
            epoch = item.epoch;
        }
        let Some(codec) = &item.codec else {
            if !publish(&mut output, resident, silence(epoch, item.frames)) {
                return;
            }
            continue;
        };
        let result = open
            .decode(
                codec,
                &item.bytes[..item.length],
                item.pts,
                &mut viewer,
                &mut frames,
            )
            .map_err(|message| codec.error(message));
        for (pts, payload) in frames.drain(..) {
            if !publish(
                &mut output,
                resident,
                Output {
                    epoch,
                    pts,
                    payload: recycled(payload, &mut spares),
                },
            ) {
                return;
            }
        }
        if let Err(message) = result {
            if let Some(frames) = codec.unit_frames()
                && !publish(&mut output, resident, silence(epoch, frames))
            {
                return;
            }
            let failure = Output {
                epoch,
                pts: item.pts,
                payload: Payload::Error {
                    video: codec.video(),
                    message,
                },
            };
            if !publish(&mut output, resident, failure) {
                return;
            }
        }
    }
}

/// A broadcast decoder's media worker and what came back from it: the frames played and the
/// errors met, for the decoder's status.
pub struct Media {
    input: Producer<Input>,
    resident: Arc<AtomicUsize>,
    output: Consumer<Output>,
    spares: Producer<Vec<f32>>,
    pictures: Producer<Vec<u8>>,
    watched: Arc<AtomicBool>,
    epoch: u64,
    clock: Option<clock::Clock>,
    /// Plays clocked sound at the speed of the clock.
    trim: Option<Trim>,
    pending: VecDeque<Output>,
    parked: VecDeque<Input>,
    pub audio_frames: u32,
    pub video_frames: u32,
    pub audio_errors: u32,
    pub video_errors: u32,
    pub audio_error: Option<String>,
    pub video_error: Option<String>,
    /// Room for the next audio and video error text, so naming one allocates nothing.
    error_room: [String; 2],
    /// Last, so the worker wakes to an abandoned input.
    worker: Waker,
}

/// The longest error text this side writes itself.
const ERROR_ROOM: usize = 64;

/// Writes `error` over `named` in the room it has, or in `room` when nothing was named yet.
fn name_error(named: &mut Option<String>, room: &mut String, error: &str) {
    let mut text = named.take().unwrap_or_else(|| std::mem::take(room));
    text.clear();
    text.push_str(error);
    *named = Some(text);
}

/// Forgets the error `named` and keeps its room for the next.
fn forget_error(named: &mut Option<String>, room: &mut String) {
    if let Some(text) = named.take() {
        *room = text;
    }
}

impl Media {
    pub fn new() -> Result<Self, ChannelError> {
        let (input, incoming) = RingBuffer::new(INPUT_SLOTS);
        let (outgoing, output) = RingBuffer::new(OUTPUT_SLOTS);
        let (spares, returned) = RingBuffer::new(SPARE_SLOTS);
        let (pictures, drawable) = RingBuffer::new(PICTURE_SLOTS);
        let watched = Arc::new(AtomicBool::new(true));
        let viewer = Viewer {
            wanted: watched.clone(),
            pictures: drawable,
        };
        let resident = Arc::new(AtomicUsize::new(0));
        let worker_resident = resident.clone();
        let worker = thread::Builder::new()
            .name("broadcast-media".to_owned())
            .spawn(move || run(incoming, outgoing, returned, viewer, &worker_resident))
            .map_err(|error| ChannelError::InvalidSettings(format!("Media worker: {error}")))?;
        Ok(Self {
            input,
            resident,
            output,
            spares,
            pictures,
            watched,
            epoch: 0,
            clock: None,
            trim: None,
            pending: VecDeque::with_capacity(OUTPUT_SLOTS),
            parked: VecDeque::new(),
            audio_frames: 0,
            video_frames: 0,
            audio_errors: 0,
            video_errors: 0,
            audio_error: None,
            video_error: None,
            error_room: [
                String::with_capacity(ERROR_ROOM),
                String::with_capacity(ERROR_ROOM),
            ],
            worker: Waker::new(worker.thread().clone()),
        })
    }

    /// Holds each frame back until the samples played reach its presentation time.
    pub fn enable_clock(&mut self) {
        self.clock = Some(clock::Clock::default());
        self.trim = Some(Trim::new());
        self.parked.reserve_exact(PARKED_SLOTS);
    }

    pub fn advance(&mut self, samples: usize, rate: f64) {
        if let Some(clock) = &mut self.clock {
            clock.advance(samples, rate);
        }
    }

    /// Drops whatever is queued and starts the counts over, as for a new stream.
    pub fn reset(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.restart_clock();
        while let Some(item) = self.pending.pop_front() {
            self.discard(item);
        }
        self.audio_frames = 0;
        self.video_frames = 0;
        self.audio_errors = 0;
        self.video_errors = 0;
        let [audio_room, video_room] = &mut self.error_room;
        forget_error(&mut self.audio_error, audio_room);
        forget_error(&mut self.video_error, video_room);
    }

    /// Drops the pictures held and anchors the clock on what comes next.
    fn restart_clock(&mut self) {
        if let Some(clock) = &mut self.clock {
            *clock = clock::Clock::default();
        }
        if let Some(trim) = &mut self.trim {
            trim.reset();
        }
        self.parked.clear();
    }

    /// Drops everything queued, as a queue ran over. The clock starts over too: playout that
    /// fell so far behind would fill the queue again.
    fn overflow(&mut self, video: bool) {
        self.failed(video, "Broadcast media input overflow");
        self.epoch = self.epoch.wrapping_add(1);
        self.restart_clock();
    }

    /// Whether the worker has taken every unit queued.
    #[must_use]
    pub fn input_idle(&self) -> bool {
        self.input.slots() == INPUT_SLOTS && self.parked.is_empty()
    }

    /// Counts `units` of `codec` lost for `reason` and fills the time they held with
    /// silence. A stream codec has no unit time and keeps its own clock, so only the count moves.
    pub fn lose(&mut self, codec: &Codec, units: u32, reason: &str) {
        self.count_lost(units, reason);
        if let Some(frames) = codec.unit_frames() {
            self.conceal(frames.saturating_mul(units as usize));
        }
    }

    /// Counts `count` losses for `reason` over `time` of the broadcast's own framing, such
    /// as a transmission frame, and fills it with silence.
    pub fn lose_time(&mut self, time: Duration, count: u32, reason: &str) {
        self.count_lost(count, reason);
        let nanos = u64::try_from(time.as_nanos()).unwrap_or(u64::MAX);
        self.conceal(frames_at_audio_rate(nanos, 1_000_000_000));
    }

    /// Counts `count` losses for `reason` that hold no known time, as audio with no codec.
    pub fn lose_unplaced(&mut self, count: u32, reason: &str) {
        self.count_lost(count, reason);
    }

    fn count_lost(&mut self, count: u32, reason: &str) {
        self.audio_errors = self.audio_errors.saturating_add(count);
        name_error(&mut self.audio_error, &mut self.error_room[0], reason);
    }

    fn conceal(&mut self, frames: usize) {
        if frames == 0 {
            return;
        }
        let item = Input {
            frames,
            ..Input::new(self.epoch, None)
        };
        if self.input.slots() == 0 || self.input.push(item).is_err() {
            self.failed(false, "Broadcast media input overflow");
        }
        self.worker.wake();
    }

    fn failed(&mut self, video: bool, error: &str) {
        let [audio_room, video_room] = &mut self.error_room;
        if video {
            self.video_errors = self.video_errors.saturating_add(1);
            name_error(&mut self.video_error, video_room, error);
        } else {
            self.audio_errors = self.audio_errors.saturating_add(1);
            name_error(&mut self.audio_error, audio_room, error);
        }
    }

    /// Queues one unit of `codec`, `pts` its presentation time on the 90 kHz clock. An
    /// access unit for FDK must fit one chunk; a stream may run over several.
    pub fn push(&mut self, codec: &Codec, bytes: &[u8], pts: Option<u64>) {
        let framed = matches!(codec, Codec::Fdk(_));
        if self.input.slots() < bytes.len().div_ceil(CHUNK_BYTES)
            || (framed && bytes.len() > CHUNK_BYTES)
        {
            self.overflow(codec.video());
            return;
        }
        for (index, chunk) in bytes.chunks(CHUNK_BYTES).enumerate() {
            let mut item = Input {
                pts: pts.filter(|_| index == 0).map(|v| v as i64),
                length: chunk.len(),
                ..Input::new(self.epoch, Some(*codec))
            };
            item.bytes[..chunk.len()].copy_from_slice(chunk);
            if self.input.push(item).is_err() {
                self.failed(codec.video(), "Broadcast media worker stopped");
                return;
            }
        }
        self.worker.wake();
    }

    /// Queues one unit as [`Self::push`] does, `dts` when it decodes if not at `pts`. Under
    /// a clock a picture waits, still coded, until its decode time nears, so a stream sent
    /// well ahead of its sound keeps no decoded pictures waiting.
    pub fn push_at(&mut self, codec: &Codec, bytes: &[u8], pts: Option<u64>, dts: Option<u64>) {
        if !codec.video() || self.clock.is_none() {
            self.push(codec, bytes, pts);
            return;
        }
        let chunks = bytes.len().div_ceil(CHUNK_BYTES);
        if PARKED_SLOTS - self.parked.len() < chunks {
            self.overflow(true);
            return;
        }
        if let (Some(clock), Some(at)) = (&mut self.clock, dts.or(pts)) {
            clock.expect_picture(at as i64);
        }
        for (index, chunk) in bytes.chunks(CHUNK_BYTES).enumerate() {
            let first = index == 0;
            let mut item = Input {
                pts: pts.filter(|_| first).map(|v| v as i64),
                decode: dts.or(pts).filter(|_| first).map(|v| v as i64),
                length: chunk.len(),
                ..Input::new(self.epoch, Some(*codec))
            };
            item.bytes[..chunk.len()].copy_from_slice(chunk);
            self.parked.push_back(item);
        }
    }

    /// Hands the worker the held pictures whose decode time is near.
    fn release(&mut self) {
        let held = self.parked.len();
        self.release_due();
        if self.parked.len() < held {
            self.worker.wake();
        }
    }

    fn release_due(&mut self) {
        while let Some(front) = self.parked.front() {
            if let (Some(clock), Some(at)) = (&mut self.clock, front.decode)
                && !clock.ready(at, DECODE_LEAD)
            {
                return;
            }
            if self.input.slots() == 0 {
                return;
            }
            let Some(item) = self.parked.pop_front() else {
                return;
            };
            if self.input.push(item).is_err() {
                self.failed(true, "Broadcast media worker stopped");
                return;
            }
        }
    }

    /// Moves what the worker played, once due, into `out`.
    pub fn drain(&mut self, out: &mut ChannelOutputs) {
        self.watched.store(out.video_wanted(), Ordering::Relaxed);
        if self.video_frames > 0 {
            while !self.pictures.is_full()
                && let Some(picture) = out.take_spare()
            {
                self.give_back(picture);
            }
        }
        self.release();
        while self.pending.len() < OUTPUT_SLOTS {
            let Ok(item) = self.output.pop() else { break };
            if item.epoch != self.epoch {
                self.discard(item);
                continue;
            }
            if let (Some(clock), Some(pts), Payload::Audio(_)) =
                (&mut self.clock, item.pts, &item.payload)
            {
                clock.arrive(pts);
            }
            self.pending.push_back(item);
        }
        for _ in 0..self.pending.len() {
            let Some(item) = self.pending.pop_front() else {
                break;
            };
            if item.epoch != self.epoch {
                self.discard(item);
                continue;
            }
            if let (Some(clock), Some(pts)) = (&mut self.clock, item.pts)
                && !clock.due(pts)
            {
                self.pending.push_back(item);
                continue;
            }
            self.resident.fetch_sub(item.bytes(), Ordering::AcqRel);
            self.deliver(item.payload, out);
        }
    }

    fn discard(&mut self, item: Output) {
        self.resident.fetch_sub(item.bytes(), Ordering::AcqRel);
        match item.payload {
            Payload::Audio(pcm) => self.recycle(pcm),
            Payload::Video(picture) => self.give_back(picture),
            Payload::Silence(_) | Payload::Unseen | Payload::Error { .. } => {}
        }
    }

    fn give_back(&mut self, picture: VideoPicture) {
        let _ = self.pictures.push(picture.rgb);
    }

    /// Hands `pcm` back to the worker to refill. The ring has room for every buffer in play, so
    /// none is freed here.
    fn recycle(&mut self, pcm: Vec<f32>) {
        let _ = self.spares.push(pcm);
    }

    /// Appends `pcm` to `out`, at the speed of the clock if there is one.
    fn play(&mut self, pcm: &[f32], out: &mut Vec<f32>) {
        let (Some(clock), Some(trim)) = (&self.clock, &mut self.trim) else {
            out.extend_from_slice(pcm);
            return;
        };
        if trim.play(pcm, clock.speed(), out).is_err() {
            out.extend_from_slice(pcm);
            self.failed(false, "Broadcast sound speed refused");
        }
    }

    fn deliver(&mut self, payload: Payload, out: &mut ChannelOutputs) {
        match payload {
            Payload::Audio(pcm) => {
                out.audio_rate = AUDIO_RATE;
                self.play(&pcm, &mut out.audio_pcm);
                self.audio_frames = self.audio_frames.saturating_add(1);
                self.recycle(pcm);
            }
            Payload::Silence(frames) => {
                out.audio_rate = AUDIO_RATE;
                out.audio_pcm.resize(out.audio_pcm.len() + frames * 2, 0.0);
            }
            Payload::Video(picture) => {
                if out.video_wanted() {
                    out.frame(picture);
                } else {
                    self.give_back(picture);
                }
                self.video_frames = self.video_frames.saturating_add(1);
            }
            Payload::Unseen => self.video_frames = self.video_frames.saturating_add(1),
            Payload::Error { video, message } => self.failed(video, &message),
        }
    }
}
