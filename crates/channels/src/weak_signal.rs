use sdrmm_decoder::registry::Native;
use sdrmm_wire::FilterSpec;
use sdrmm_wire::{HzRange, Modulation, SignalSignature};
use sdrmm_wire::{KindSpec, NumberSpec, SettingField};
mod model;
#[cfg(any(test, feature = "synth"))]
pub mod synth;
pub use model::*;
mod fst4;
mod ftx;
mod js8;
mod jt65;
mod jt72;
mod jt9;
mod minute;
mod msk144;
mod q65;
mod sync_tone;
mod wspr;

#[cfg(any(test, feature = "synth"))]
pub(crate) use fst4::waveform as fst4_waveform;
#[cfg(any(test, feature = "synth"))]
pub(crate) use ftx::{FT4, FT8, pack as pack_ftx, waveform as ftx_waveform};
#[cfg(any(test, feature = "synth"))]
pub(crate) use msk144::waveform as msk144_waveform;
#[cfg(any(test, feature = "synth"))]
pub(crate) use q65::waveform as q65_waveform;
#[cfg(any(test, feature = "synth"))]
pub(crate) use wspr::waveform as wspr_waveform;

use fst4::{Fst4Decoder, Fst4Setup, Narrow};
pub use fst4::{Fst4Message, Fst4Params, Fst4Period, Fst4wParams, Fst4wPeriod, Fst4wSpot};
pub(crate) use fst4::{fst4_decoder, fst4w_decoder};
use ftx::FtxDecoder;
pub use ftx::{FtxEncoderSettings, FtxSlot};
pub(crate) use ftx::{ft4_encoder, ft8_encoder};
pub use js8::Js8Message;
pub(crate) use js8::js8_decoder;
use js8::{JS8_DESCRIPTOR, Js8Decoder};
use jt9::JT9_DESCRIPTOR;
pub(crate) use jt9::jt9_decoder;
use jt65::JT65_DESCRIPTOR;
pub(crate) use jt65::jt65_decoder;
use msk144::Msk144Decoder;
pub use msk144::Msk144Params;
pub(crate) use msk144::msk144_decoder;
pub(crate) use q65::q65_decoder;
use q65::{Q65Decoder, Q65Setup};
pub use q65::{Q65Params, Q65Period, Q65Submode};
use wspr::WsprDecoder;

use std::{
    sync::LazyLock,
    thread,
    time::{Duration, SystemTime},
};

use num_complex::Complex;
use rtrb::{Consumer, Producer, PushError, RingBuffer};
use sdrmm_wire::{
    ChannelDescriptor, ChannelParams, ChannelSettings, DecoderEvent, DecoderFamily, EventKind,
    Verification,
};

use sdrmm_decoder::{
    Channel, ChannelCtx, ChannelError, ChannelOutputs, NativeChannel, Tally, check_input_rate,
};

const INPUT_RATE_HZ: f64 = 12_000.0;
const FILTER_TAPS: usize = 257;
const MIN_AUDIO_HZ: f32 = 50.0;
const MAX_AUDIO_HZ: f32 = 5_500.0;
/// The narrowest search: one FT8 signal's width.
const MIN_SPAN_HZ: f32 = 50.0;
/// Where WSJT-X reads an FT8 or FT4 DT of 0: the first symbol, after any ramp, 0.5 s into the
/// period (`xdt` in `ft8_decode.f90` and `ft4_decode.f90`, GPL-3).
const FTX_ON_TIME_S: f64 = 0.5;
const QUEUED_SLOTS: usize = 2;
const SPARE_SLOTS: usize = 3;
const WORKER_IDLE: Duration = Duration::from_millis(2);
/// Longest a worker waits for a job before it looks whether its channel is gone.
const WORKER_PARK: Duration = Duration::from_millis(200);
const WSPR_POWER_DBM: [i32; 19] = [
    0, 3, 7, 10, 13, 17, 20, 23, 27, 30, 33, 37, 40, 43, 47, 50, 53, 57, 60,
];

static FT8_DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| {
    descriptor(
        "ft8",
        "FT8",
        "FT8 weak signal contacts",
        EventKind::named("ft8"),
        Verification::OnAir,
    )
});
static FT4_DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| {
    descriptor(
        "ft4",
        "FT4",
        "FT4 fast weak signal contacts",
        EventKind::named("ft4"),
        Verification::OnAir,
    )
});
static WSPR_DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| {
    descriptor(
        "wspr",
        "WSPR",
        "WSPR propagation beacons",
        EventKind::named("wspr"),
        Verification::OnAir,
    )
});

fn descriptor(
    type_id: &str,
    name: &str,
    summary: &str,
    kind: EventKind,
    verification: Verification,
) -> ChannelDescriptor {
    ChannelDescriptor {
        type_id: type_id.to_owned(),
        name: name.to_owned(),
        summary: summary.to_owned(),
        family: DecoderFamily::AMATEUR,
        verification,
        bandwidth_hz: 3_200.0,
        input_rate_hz: INPUT_RATE_HZ,
        has_audio: false,
        emits: vec![kind],
        ..ChannelDescriptor::default()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Ft8,
    Ft4,
    Wspr,
    Msk144,
    Q65(Q65Setup),
    Jt65,
    Jt9,
    Js8,
    Fst4(Fst4Setup),
}

impl Mode {
    fn kind(self) -> EventKind {
        EventKind::named(self.type_id())
    }

    fn slot_samples(self) -> usize {
        match self {
            Self::Ft8 | Self::Js8 => 180_000,
            Self::Ft4 => 90_000,
            Self::Wspr => 1_440_000,
            Self::Msk144 => msk144::BLOCK,
            Self::Q65(setup) => setup.period_s as usize * INPUT_RATE_HZ as usize,
            Self::Jt65 | Self::Jt9 => sync_tone::SLOT_SAMPLES,
            Self::Fst4(setup) => setup.slot_samples(),
        }
    }

    fn hop_samples(self) -> usize {
        match self {
            Self::Ft8 | Self::Ft4 | Self::Js8 => 24_000,
            Self::Wspr => 60_000,
            Self::Msk144 => msk144::BLOCK_STEP,
            Self::Q65(setup) => setup.hop_samples(),
            Self::Jt65 | Self::Jt9 => 120_000,
            Self::Fst4(setup) => setup.hop_samples(),
        }
    }

    fn type_id(self) -> &'static str {
        match self {
            Self::Ft8 => "ft8",
            Self::Ft4 => "ft4",
            Self::Wspr => "wspr",
            Self::Msk144 => "msk144",
            Self::Q65(_) => "q65",
            Self::Jt65 => "jt65",
            Self::Jt9 => "jt9",
            Self::Js8 => "js8",
            Self::Fst4(setup) if setup.wspr => "fst4w",
            Self::Fst4(_) => "fst4",
        }
    }

    /// Where a burst starts, ramp included, that reads as on time.
    fn nominal_start_s(self) -> f64 {
        match self {
            Self::Ft8 => FTX_ON_TIME_S - ftx::FT8.lead_s(),
            Self::Ft4 => FTX_ON_TIME_S - ftx::FT4.lead_s(),
            Self::Js8 => 0.5,
            Self::Wspr | Self::Jt65 | Self::Jt9 => 1.0,
            Self::Msk144 => 0.0,
            Self::Q65(setup) => f64::from(setup.nominal_start_s()),
            Self::Fst4(setup) => f64::from(fst4::nominal_start_s(setup)),
        }
    }

    /// The UTC period transmissions start on.
    fn period_s(self) -> f64 {
        match self {
            Self::Ft8 | Self::Js8 => 15.0,
            Self::Ft4 => 7.5,
            Self::Wspr => 120.0,
            Self::Msk144 => 15.0,
            Self::Q65(setup) => f64::from(setup.period_s),
            Self::Jt65 | Self::Jt9 => 60.0,
            Self::Fst4(setup) => f64::from(setup.period_s),
        }
    }

    /// Samples per second of the stream a window holds.
    fn rate(self) -> f64 {
        match self {
            Self::Fst4(setup) => setup.stream_rate(),
            _ => INPUT_RATE_HZ,
        }
    }

    /// The form the mode's decoder publishes.
    fn form(self) -> Vec<SettingField> {
        match self {
            Self::Msk144 => msk144::form(),
            Self::Q65(_) => q65::form(),
            Self::Fst4(setup) => fst4::form(setup),
            _ => wsjt_form(),
        }
    }

    /// The mode a channel's settings select, for modes whose timing is a setting.
    fn with(self, params: &ChannelParams) -> Result<Self, ChannelError> {
        Ok(match self {
            Self::Q65(_) => Self::Q65(
                params
                    .parse::<Q65Params>()
                    .map_err(ChannelError::InvalidSettings)?
                    .setup(),
            ),
            Self::Fst4(setup) => Self::Fst4(fst4::setup(params, setup.wspr)?),
            other => other,
        })
    }

    /// Whether a message may start anywhere in its period rather than at its start.
    fn anywhere_in_period(self) -> bool {
        matches!(self, Self::Msk144)
    }

    /// How far back, in stream samples, decodes are remembered for the duplicate check: a
    /// message sent all through its period repeats in every block of it.
    fn recall_samples(self) -> u64 {
        if self.anywhere_in_period() {
            (2.0 * self.period_s() * self.rate()) as u64
        } else {
            2 * self.slot_samples() as u64
        }
    }

    fn timing(self, window: Option<SystemTime>, start_s: f32) -> (f32, Option<String>) {
        Grid {
            nominal_s: self.nominal_start_s(),
            period_s: self.period_s(),
            anywhere: self.anywhere_in_period(),
        }
        .timing(window, start_s)
    }
}

/// A UTC grid of `period_s` periods whose transmissions start `nominal_s` into a period, or
/// anywhere in it when `anywhere` holds.
#[derive(Clone, Copy)]
struct Grid {
    nominal_s: f64,
    period_s: f64,
    anywhere: bool,
}

impl Grid {
    /// Where a transmission that started `start_s` into a window captured at `window` sits on
    /// the grid: its offset from the nominal start of its period, and that period.
    fn place(self, window: SystemTime, start_s: f32) -> Option<(f32, String)> {
        let window = window
            .duration_since(SystemTime::UNIX_EPOCH)
            .ok()?
            .as_secs_f64();
        let since_nominal = window + f64::from(start_s) - self.nominal_s;
        let periods = since_nominal / self.period_s;
        let period = if self.anywhere {
            periods.floor()
        } else {
            periods.round()
        } * self.period_s;
        let start = jiff::Timestamp::from_millisecond((period * 1_000.0).round() as i64).ok()?;
        Some((
            (since_nominal - period) as f32,
            start.strftime("%Y-%m-%dT%H:%M:%SZ").to_string(),
        ))
    }

    /// The offset a decode reports: from the grid when the window's capture time is known, else
    /// from the window's own nominal start.
    fn timing(self, window: Option<SystemTime>, start_s: f32) -> (f32, Option<String>) {
        match window.and_then(|window| self.place(window, start_s)) {
            Some((offset, period)) => (offset, Some(period)),
            None => (start_s - self.nominal_s as f32, None),
        }
    }
}

/// [`Grid::timing`] for transmissions that start `nominal_s` into `period_s` periods.
fn grid_timing(
    window: Option<SystemTime>,
    start_s: f32,
    nominal_s: f64,
    period_s: f64,
) -> (f32, Option<String>) {
    Grid {
        nominal_s,
        period_s,
        anywhere: false,
    }
    .timing(window, start_s)
}

/// Decodes the duplicate check remembers at most, in room held from the start; a busier band
/// forgets its oldest first.
const MOST_RECENT: usize = 512;

#[derive(Clone)]
struct Recent {
    text: String,
    audio_hz: f32,
    start_sample: i64,
    period: i64,
}

struct Job {
    epoch: u64,
    window_start: u64,
    window_time: Option<SystemTime>,
    audio_low_hz: f32,
    audio_high_hz: f32,
    max_candidates: usize,
    /// The audio frequency at the stream's 0 Hz: zero unless the mode narrows its audio.
    shift_hz: f32,
    samples: Vec<f32>,
}

/// A decode with the measurements the duplicate check reads, kept beside the event so the DSP
/// thread never parses an event payload back.
struct Decoded {
    text: String,
    audio_hz: f32,
    window_offset_s: f32,
    event: DecoderEvent,
}

struct Done {
    epoch: u64,
    window_start: u64,
    events: Vec<Decoded>,
    samples: Vec<f32>,
}

struct WeakSignal {
    mode: Mode,
    audio_low_hz: f32,
    audio_high_hz: f32,
    max_candidates: usize,
    audio: Vec<f32>,
    read: usize,
    window_start: u64,
    epoch: u64,
    queued: usize,
    clock: Option<(u64, SystemTime)>,
    recent: Vec<Recent>,
    jobs: Producer<Job>,
    done: Consumer<Done>,
    worker: thread::Thread,
    spare: Vec<Vec<f32>>,
    narrow: Option<Narrow>,
    shift_hz: f32,
    staged: Vec<Complex<f32>>,
}

impl WeakSignal {
    fn new(mode: Mode, settings: &ChannelSettings) -> Result<Self, ChannelError> {
        let mode = mode.with(&settings.params)?;
        let (low, high, candidates) = configured(mode, &settings.params)?;
        let (narrow, shift_hz) = front_end(mode, low, high).unzip();
        let (jobs, incoming) = RingBuffer::new(QUEUED_SLOTS);
        let (outgoing, done) = RingBuffer::new(QUEUED_SLOTS);
        let epoch = 0;
        let worker = thread::Builder::new()
            .name(format!("{}-decode", mode.type_id()))
            .spawn(move || run(Tuned::new(mode, epoch), incoming, outgoing))
            .map_err(|error| ChannelError::InvalidSettings(format!("Weak-signal worker: {error}")))?
            .thread()
            .clone();
        Ok(Self {
            mode,
            audio_low_hz: low,
            audio_high_hz: high,
            max_candidates: candidates,
            audio: Vec::with_capacity(2 * mode.slot_samples()),
            read: 0,
            window_start: 0,
            epoch,
            queued: 0,
            clock: None,
            recent: Vec::with_capacity(MOST_RECENT),
            jobs,
            done,
            worker,
            spare: (0..SPARE_SLOTS)
                .map(|_| Vec::with_capacity(mode.slot_samples()))
                .collect(),
            narrow,
            shift_hz: shift_hz.unwrap_or_default(),
            staged: Vec::new(),
        })
    }

    /// Holds room for blocks of up to `block` samples where the audio is narrowed, so the
    /// first one grows nothing.
    fn holding(mut self, block: usize) -> Self {
        if let Some(narrow) = self.narrow.as_mut() {
            narrow.hold(block);
            self.staged.reserve(block);
        }
        self
    }

    fn apply(&mut self, settings: &ChannelSettings) -> Result<(), ChannelError> {
        if self.mode.with(&settings.params)? != self.mode {
            return Err(ChannelError::InvalidSettings(
                "a new period or submode needs a new channel".to_owned(),
            ));
        }
        let (low, high, candidates) = configured(self.mode, &settings.params)?;
        self.audio_low_hz = low;
        self.audio_high_hz = high;
        self.max_candidates = candidates;
        let (narrow, shift_hz) = front_end(self.mode, low, high).unzip();
        if shift_hz.unwrap_or_default() != self.shift_hz {
            self.narrow = narrow;
            self.shift_hz = shift_hz.unwrap_or_default();
            self.reset();
        }
        Ok(())
    }

    fn reset(&mut self) {
        if let Some(narrow) = self.narrow.as_mut() {
            narrow.reset();
        }
        self.audio.clear();
        self.read = 0;
        self.window_start = 0;
        self.epoch = self.epoch.wrapping_add(1);
        self.clock = None;
        self.recent.clear();
    }

    fn captured_at(&mut self, time: SystemTime) {
        let next = self.window_start + (self.audio.len() - self.read) as u64;
        let delay = Duration::from_secs_f64(self.narrow.as_ref().map_or(0.0, Narrow::delay_s));
        self.clock = time.checked_sub(delay).map(|time| (next, time));
    }

    fn window_time(&self) -> Option<SystemTime> {
        let (index, time) = self.clock?;
        let rate = self.mode.rate();
        let seconds = |samples: u64| Duration::try_from_secs_f64(samples as f64 / rate).ok();
        if self.window_start >= index {
            time.checked_add(seconds(self.window_start - index)?)
        } else {
            time.checked_sub(seconds(index - self.window_start)?)
        }
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        self.compact((iq.len() as f64 * self.mode.rate() / INPUT_RATE_HZ).ceil() as usize + 1);
        let audio = iq.iter().map(|sample| {
            if sample.re.is_finite() {
                sample.re.clamp(-1.0, 1.0)
            } else {
                0.0
            }
        });
        match self.narrow.as_mut() {
            Some(narrow) => {
                self.staged.clear();
                self.staged
                    .extend(audio.map(|value| Complex::new(value, 0.0)));
                narrow.process(&self.staged, &mut self.audio);
            }
            None => self.audio.extend(audio),
        }

        let slot = self.mode.slot_samples();
        let hop = self.mode.hop_samples();
        while self.audio.len() - self.read >= slot {
            self.submit(slot, out.losses_mut());
            self.read += hop;
            self.window_start += hop as u64;
            let oldest = self.window_start.saturating_sub(self.mode.recall_samples()) as i64;
            self.recent.retain(|item| item.start_sample >= oldest);
        }
        self.collect(out);
    }

    fn compact(&mut self, incoming: usize) {
        if self.audio.len() + incoming > self.audio.capacity() {
            self.audio.drain(..self.read);
            self.read = 0;
        }
    }

    /// Hands the window to the worker, booking it in `losses` as skipped when the worker is full.
    fn submit(&mut self, slot: usize, losses: &mut Tally) {
        let Some(mut samples) = self.spare.pop() else {
            losses.skip(1);
            return;
        };
        samples.clear();
        samples.extend_from_slice(&self.audio[self.read..self.read + slot]);
        let job = Job {
            epoch: self.epoch,
            window_start: self.window_start,
            window_time: self.window_time(),
            audio_low_hz: self.audio_low_hz,
            audio_high_hz: self.audio_high_hz,
            max_candidates: self.max_candidates,
            shift_hz: self.shift_hz,
            samples,
        };
        match self.jobs.push(job) {
            Ok(()) => {
                self.queued += 1;
                self.worker.unpark();
            }
            Err(PushError::Full(job)) => {
                losses.skip(1);
                self.spare.push(job.samples);
            }
        }
    }

    fn collect(&mut self, out: &mut ChannelOutputs) {
        while let Ok(done) = self.done.pop() {
            self.queued = self.queued.saturating_sub(1);
            if done.epoch == self.epoch {
                for event in done.events {
                    self.keep(done.window_start, event, out);
                }
            }
            self.spare.push(done.samples);
        }
    }

    fn keep(&mut self, window_start: u64, decoded: Decoded, out: &mut ChannelOutputs) {
        let start = window_start as i64
            + ((self.mode.nominal_start_s() + f64::from(decoded.window_offset_s))
                * self.mode.rate())
            .round() as i64;
        if self.is_duplicate(decoded.text, decoded.audio_hz, start) {
            return;
        }
        out.events.push(decoded.event);
    }

    #[cfg(test)]
    fn settle(&mut self, out: &mut ChannelOutputs) {
        while self.queued > 0 {
            self.collect(out);
            thread::sleep(WORKER_IDLE);
        }
    }

    /// Whether a decode repeats one already reported: the same text near the same frequency,
    /// within a second, or within the same period for modes sent all through their period.
    fn is_duplicate(&mut self, text: String, audio_hz: f32, start_sample: i64) -> bool {
        let period = self.period_index(start_sample);
        let anywhere = self.mode.anywhere_in_period();
        let second = self.mode.rate() as u64;
        let duplicate = self.recent.iter().any(|item| {
            let same_time = if anywhere {
                item.period == period
            } else {
                (item.start_sample - start_sample).unsigned_abs() < second
            };
            same_time && item.text == text && (item.audio_hz - audio_hz).abs() < 3.0
        });
        if !duplicate {
            if self.recent.len() == MOST_RECENT {
                self.recent.remove(0);
            }
            self.recent.push(Recent {
                text,
                audio_hz,
                start_sample,
                period,
            });
        }
        duplicate
    }

    /// The period a stream sample falls in: on the UTC grid when the clock is known, else
    /// counted from the start of the stream.
    fn period_index(&self, start_sample: i64) -> i64 {
        let rate = self.mode.rate();
        let stream_epoch_s = self.clock.and_then(|(index, time)| {
            let at = time.duration_since(SystemTime::UNIX_EPOCH).ok()?;
            Some(at.as_secs_f64() - index as f64 / rate)
        });
        let seconds = stream_epoch_s.unwrap_or_default() + start_sample as f64 / rate;
        ((seconds - self.mode.nominal_start_s()) / self.mode.period_s()).floor() as i64
    }
}

enum Worker {
    Ftx(Box<FtxDecoder>),
    Wspr(Box<WsprDecoder>),
    Msk144(Box<Msk144Decoder>),
    Q65(Box<Q65Decoder>),
    Minute(Box<dyn minute::MinuteDecoder>, EventKind),
    Js8(Box<Js8Decoder>),
    Fst4(Box<Fst4Decoder>),
}

impl Worker {
    fn new(mode: Mode) -> Self {
        match mode {
            Mode::Ft8 => Self::Ftx(Box::new(FtxDecoder::new(&ftx::FT8))),
            Mode::Ft4 => Self::Ftx(Box::new(FtxDecoder::new(&ftx::FT4))),
            Mode::Wspr => Self::Wspr(Box::new(WsprDecoder::new())),
            Mode::Msk144 => Self::Msk144(Box::new(Msk144Decoder::new())),
            Mode::Q65(setup) => Self::Q65(Box::new(Q65Decoder::new(setup))),
            Mode::Jt65 => Self::Minute(Box::new(jt65::Jt65Decoder::new()), mode.kind()),
            Mode::Jt9 => Self::Minute(Box::new(jt9::Jt9Decoder::new()), mode.kind()),
            Mode::Js8 => Self::Js8(Box::new(Js8Decoder::new())),
            Mode::Fst4(setup) => Self::Fst4(Box::new(Fst4Decoder::new(setup))),
        }
    }

    fn decode(&mut self, job: &Job, mode: Mode) -> Vec<Decoded> {
        match self {
            Self::Ftx(decoder) => decoder
                .decode(
                    &job.samples,
                    job.window_start,
                    job.audio_low_hz,
                    job.audio_high_hz,
                    job.max_candidates,
                )
                .into_iter()
                .map(|found| {
                    let unclocked = found.start_s - mode.nominal_start_s() as f32;
                    wsjt_decoded(job, mode, found, unclocked)
                })
                .collect(),
            Self::Wspr(decoder) => decode_wspr(job, decoder, mode),
            Self::Msk144(decoder) => msk144::decoded(decoder, job, mode),
            Self::Q65(decoder) => q65::decoded(decoder, job, mode),
            Self::Minute(decoder, kind) => minute::decode(job, decoder.as_mut(), kind, mode),
            Self::Js8(decoder) => decoder.decode(job),
            Self::Fst4(decoder) => fst4::decoded(decoder, job, mode),
        }
    }
}

/// The event for a WSJT message, timed on the UTC grid when the clock is known and by
/// `unclocked` otherwise.
fn wsjt_decoded(job: &Job, mode: Mode, found: ftx::Found, unclocked: f32) -> Decoded {
    let (time_offset_s, slot) = match mode.timing(job.window_time, found.start_s) {
        (_, None) => (unclocked, None),
        timed => timed,
    };
    let message = WsjtMessage {
        text: found.text,
        snr_db: found.snr_db,
        audio_hz: found.frequency_hz,
        time_offset_s,
        hard_errors: found.hard_errors,
        slot,
    };
    Decoded {
        event: DecoderEvent::tagged(mode.kind(), &message),
        text: message.text,
        audio_hz: message.audio_hz,
        window_offset_s: found.start_s - mode.nominal_start_s() as f32,
    }
}

/// The decoder of one tuning. A retune starts a fresh one, so nothing heard before it, such as
/// the stations FT8 looks for again, carries over to the new frequency.
struct Tuned {
    mode: Mode,
    epoch: u64,
    worker: Worker,
}

impl Tuned {
    fn new(mode: Mode, epoch: u64) -> Self {
        Self {
            mode,
            epoch,
            worker: Worker::new(mode),
        }
    }

    fn decode(&mut self, job: &Job) -> Vec<Decoded> {
        if job.epoch != self.epoch {
            *self = Self::new(self.mode, job.epoch);
        }
        self.worker.decode(job, self.mode)
    }
}

fn run(mut tuned: Tuned, mut input: Consumer<Job>, mut output: Producer<Done>) {
    loop {
        if output.is_abandoned() {
            return;
        }
        let Ok(job) = input.pop() else {
            if input.is_abandoned() {
                return;
            }
            thread::park_timeout(WORKER_PARK);
            continue;
        };
        let events = tuned.decode(&job);
        let mut done = Done {
            epoch: job.epoch,
            window_start: job.window_start,
            events,
            samples: job.samples,
        };
        while let Err(PushError::Full(held)) = output.push(done) {
            if output.is_abandoned() {
                return;
            }
            done = held;
            thread::sleep(WORKER_IDLE);
        }
    }
}

fn reported_by_a_transmitter(grid: Option<&str>, power_dbm: i32) -> bool {
    if !WSPR_POWER_DBM.contains(&power_dbm) {
        return false;
    }
    let Some(grid) = grid else {
        return true;
    };
    let locator = grid.as_bytes();
    if !matches!(locator.len(), 4 | 6) {
        return false;
    }
    let field = |byte: u8| (b'A'..=b'R').contains(&byte);
    let subsquare = |byte: u8| (b'A'..=b'X').contains(&byte);
    field(locator[0])
        && field(locator[1])
        && locator[2].is_ascii_digit()
        && locator[3].is_ascii_digit()
        && (locator.len() == 4 || (subsquare(locator[4]) && subsquare(locator[5])))
}

fn decode_wspr(job: &Job, decoder: &mut WsprDecoder, mode: Mode) -> Vec<Decoded> {
    decoder
        .decode(
            &job.samples,
            job.audio_low_hz,
            job.audio_high_hz,
            job.max_candidates,
        )
        .into_iter()
        .filter(|spot| {
            reported_by_a_transmitter(spot.message.grid.as_deref(), spot.message.power_dbm)
        })
        .map(|spot| {
            let (time_offset_s, slot) = mode.timing(job.window_time, spot.start_s);
            let window_offset_s = spot.start_s - mode.nominal_start_s() as f32;
            let spot = WsprSpot {
                text: spot.message.text,
                callsign: spot.message.callsign,
                grid: spot.message.grid,
                power_dbm: spot.message.power_dbm,
                snr_db: spot.snr_db,
                audio_hz: spot.frequency_hz,
                time_offset_s,
                drift_hz: spot.drift_hz,
                slot,
            };
            Decoded {
                event: DecoderEvent::of(&spot),
                text: spot.text,
                audio_hz: spot.audio_hz,
                window_offset_s,
            }
        })
        .collect()
}

/// The search `params` ask for, once they pass the mode's form.
fn configured(mode: Mode, params: &ChannelParams) -> Result<Search, ChannelError> {
    if params.type_id() != mode.type_id() {
        return Err(ChannelError::InvalidSettings(format!(
            "weak-signal channel got {} params",
            params.type_id()
        )));
    }
    params
        .check_form(&mode.form())
        .map_err(ChannelError::InvalidSettings)?;
    Ok(match mode {
        Mode::Ft8 | Mode::Ft4 | Mode::Jt65 | Mode::Jt9 | Mode::Js8 => {
            wsjt_config(&params.parse().map_err(ChannelError::InvalidSettings)?)
        }
        Mode::Wspr => wspr_config(&params.parse().map_err(ChannelError::InvalidSettings)?),
        Mode::Msk144 => msk144::search(params.parse().map_err(ChannelError::InvalidSettings)?),
        Mode::Q65(_) => q65::search(&params.parse().map_err(ChannelError::InvalidSettings)?),
        Mode::Fst4(setup) => fst4::search(params, setup)?,
    })
}

/// The narrowing front end a mode needs for a search from `low_hz` to `high_hz`, and the audio
/// frequency it moves to the stream's 0 Hz.
fn front_end(mode: Mode, low_hz: f32, high_hz: f32) -> Option<(Narrow, f32)> {
    let Mode::Fst4(setup) = mode else {
        return None;
    };
    let by = fst4::narrowing(setup.period_s);
    (by > 1).then(|| {
        (
            Narrow::new(INPUT_RATE_HZ, by, f64::from(f32::midpoint(low_hz, high_hz))),
            fst4::shift_hz(setup, low_hz, high_hz),
        )
    })
}

/// The lowest and highest audio frequency searched, and the most candidates tried.
type Search = (f32, f32, usize);

/// The band a From and a To search. A To closer than [`MIN_SPAN_HZ`] to its From moves up to
/// make room, and the From gives way only at the top of the range.
fn spanned(low_hz: f32, high_hz: f32) -> (f32, f32) {
    let high_hz = high_hz.max(low_hz + MIN_SPAN_HZ).min(MAX_AUDIO_HZ);
    (low_hz.min(high_hz - MIN_SPAN_HZ), high_hz)
}

/// The search a From, a To and a candidate cap ask for.
fn search_of(low_hz: f32, high_hz: f32, max_candidates: u16) -> Search {
    let (low_hz, high_hz) = spanned(low_hz, high_hz);
    (low_hz, high_hz, usize::from(max_candidates))
}

fn wsjt_config(params: &WsjtParams) -> Search {
    search_of(
        params.audio_low_hz,
        params.audio_high_hz,
        params.max_candidates,
    )
}

/// Moves the From and the To onto the band they search, so the form shows what is read.
fn wsjt_settle(params: &mut WsjtParams) {
    (params.audio_low_hz, params.audio_high_hz, _) = wsjt_config(params);
}

fn wspr_config(params: &WsprParams) -> Search {
    search_of(
        params.audio_low_hz,
        params.audio_high_hz,
        params.max_candidates,
    )
}

fn wspr_settle(params: &mut WsprParams) {
    (params.audio_low_hz, params.audio_high_hz, _) = wspr_config(params);
}

fn search_band((low, high, _): Search) -> (f64, f64) {
    (f64::from(low), f64::from(high))
}

fn search_filter(search: Search) -> FilterSpec {
    let (low, high) = search_band(search);
    FilterSpec::band(FILTER_TAPS, low, high)
}

/// A channel whose decodes finish on another thread, waited on so a test reads them all.
#[cfg(test)]
pub(crate) trait Settles {
    fn settle(&mut self, out: &mut ChannelOutputs);
}

macro_rules! channel {
    ($name:ident, $mode:expr, $descriptor:path) => {
        pub struct $name(WeakSignal);

        impl NativeChannel for $name {
            fn descriptor() -> &'static ChannelDescriptor {
                &$descriptor
            }
            fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
                check_input_rate(ctx, &$descriptor)?;
                Ok(Self(
                    WeakSignal::new($mode, &settings)?.holding(ctx.largest_block),
                ))
            }
        }

        impl Channel for $name {
            fn apply(
                &mut self,
                settings: ChannelSettings,
                _out: &mut ChannelOutputs,
            ) -> Result<(), ChannelError> {
                self.0.apply(&settings)
            }

            fn retuned(&mut self, _out: &mut ChannelOutputs) {
                self.0.reset();
            }

            fn captured_at(&mut self, time: SystemTime) {
                self.0.captured_at(time);
            }

            fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
                self.0.process(iq, out);
            }
        }

        impl $name {
            #[cfg(test)]
            pub(crate) fn settle(&mut self, out: &mut ChannelOutputs) {
                self.0.settle(out);
            }
        }

        #[cfg(test)]
        impl Settles for $name {
            fn settle(&mut self, out: &mut ChannelOutputs) {
                $name::settle(self, out);
            }
        }
    };
}

channel!(Ft8Channel, Mode::Ft8, FT8_DESCRIPTOR);
channel!(Ft4Channel, Mode::Ft4, FT4_DESCRIPTOR);
channel!(WsprChannel, Mode::Wspr, WSPR_DESCRIPTOR);
channel!(Msk144Channel, Mode::Msk144, msk144::DESCRIPTOR);
channel!(
    Q65Channel,
    Mode::Q65(Q65Params::default().setup()),
    q65::DESCRIPTOR
);
channel!(Jt65Channel, Mode::Jt65, JT65_DESCRIPTOR);
channel!(Jt9Channel, Mode::Jt9, JT9_DESCRIPTOR);
channel!(Js8Channel, Mode::Js8, JS8_DESCRIPTOR);
channel!(
    Fst4Channel,
    Mode::Fst4(Fst4Params::default().setup()),
    fst4::DESCRIPTOR
);
channel!(
    Fst4wChannel,
    Mode::Fst4(Fst4wParams::default().setup()),
    fst4::FST4W_DESCRIPTOR
);

const FT8_SPOTS: &[HzRange] = &[
    HzRange::spot_khz(1_840.0, 2.0),
    HzRange::spot_khz(3_573.0, 2.0),
    HzRange::spot_khz(7_074.0, 2.0),
    HzRange::spot_khz(10_136.0, 2.0),
    HzRange::spot_khz(14_074.0, 2.0),
    HzRange::spot_khz(18_100.0, 2.0),
    HzRange::spot_khz(21_074.0, 2.0),
    HzRange::spot_khz(24_915.0, 2.0),
    HzRange::spot_khz(28_074.0, 2.0),
    HzRange::spot_khz(50_313.0, 2.0),
];

fn ft8_signatures() -> Vec<SignalSignature> {
    vec![
        SignalSignature::new(
            "FT8",
            &[Modulation::Fsk8],
            HzRange::new(30.0, 90.0),
            "eight tones at 6.25 baud in a 50 Hz slot",
        )
        .symbol_rate(HzRange::about(6.25, 0.15))
        .on(FT8_SPOTS),
    ]
}

/// Why a weak-signal channel keeps itself over a retune: one decode thread per channel, where a
/// fresh channel would start another beside the one still finishing a slot.
pub(crate) const KEEPS_WORKER: &str = "it decodes on one worker thread of its own";

pub(crate) fn ft8_decoder() -> Native<WsjtParams> {
    let decoder = Native::new::<Ft8Channel>(|params| search_band(wsjt_config(params)))
        .keeps_state_on_retune(KEEPS_WORKER)
        .settle(wsjt_settle)
        .filter(|params| Ok(search_filter(wsjt_config(params))))
        .home(14_074_000.0)
        .signatures(ft8_signatures)
        .form(wsjt_form)
        .kinds(ft8_kinds);
    cfg_select! {
        any(test, feature = "synth") => decoder.synth(synth::FT8_SIGNALS),
        _ => decoder,
    }
}

pub(crate) fn wsjt_form() -> Vec<SettingField> {
    let (lowest, highest) = (f64::from(MIN_AUDIO_HZ), f64::from(MAX_AUDIO_HZ));
    let span = f64::from(MIN_SPAN_HZ);
    vec![
        SettingField::new(
            "audio_low_hz",
            "From",
            NumberSpec::hz(lowest, highest - span, 10.0),
        )
        .title("Lowest USB audio frequency searched")
        .at_most("audio_high_hz"),
        SettingField::new(
            "audio_high_hz",
            "To",
            NumberSpec::hz(lowest + span, highest, 10.0),
        )
        .title("Highest USB audio frequency searched"),
        SettingField::new(
            "max_candidates",
            "Candidates",
            NumberSpec::new(1.0, 1_000.0, 1.0),
        )
        .title("Maximum synchronized signals tried per decode pass"),
    ]
}

fn ft8_kinds() -> Vec<KindSpec> {
    vec![ft8_kind()]
}

const FT4_SPOTS: &[HzRange] = &[
    HzRange::spot_khz(3_575.0, 2.0),
    HzRange::spot_khz(7_047.5, 2.0),
    HzRange::spot_khz(10_140.0, 2.0),
    HzRange::spot_khz(14_080.0, 2.0),
    HzRange::spot_khz(18_104.0, 2.0),
    HzRange::spot_khz(21_140.0, 2.0),
    HzRange::spot_khz(24_919.0, 2.0),
    HzRange::spot_khz(28_180.0, 2.0),
];

fn ft4_signatures() -> Vec<SignalSignature> {
    vec![
        SignalSignature::new(
            "FT4",
            &[Modulation::Fsk4],
            HzRange::new(60.0, 130.0),
            "four tones at 20.8 baud in a 90 Hz slot",
        )
        .symbol_rate(HzRange::about(20.83, 0.15))
        .on(FT4_SPOTS),
    ]
}

pub(crate) fn ft4_decoder() -> Native<WsjtParams> {
    let decoder = Native::new::<Ft4Channel>(|params| search_band(wsjt_config(params)))
        .keeps_state_on_retune(KEEPS_WORKER)
        .settle(wsjt_settle)
        .filter(|params| Ok(search_filter(wsjt_config(params))))
        .home(14_080_000.0)
        .signatures(ft4_signatures)
        .form(wsjt_form)
        .kinds(ft4_kinds);
    cfg_select! {
        any(test, feature = "synth") => decoder.synth(synth::FT4_SIGNALS),
        _ => decoder,
    }
}

fn ft4_kinds() -> Vec<KindSpec> {
    vec![ft4_kind()]
}

const WSPR_SPOTS: &[HzRange] = &[
    HzRange::spot_khz(1_836.6, 1.0),
    HzRange::spot_khz(3_568.6, 1.0),
    HzRange::spot_khz(7_038.6, 1.0),
    HzRange::spot_khz(10_138.7, 1.0),
    HzRange::spot_khz(14_095.6, 1.0),
    HzRange::spot_khz(18_104.6, 1.0),
    HzRange::spot_khz(21_094.6, 1.0),
    HzRange::spot_khz(24_924.6, 1.0),
    HzRange::spot_khz(28_124.6, 1.0),
];

fn wspr_signatures() -> Vec<SignalSignature> {
    vec![
        SignalSignature::new(
            "WSPR",
            &[Modulation::Fsk4, Modulation::Carrier],
            HzRange::new(0.0, 20.0),
            "a 6 Hz wide four-tone beacon on a WSPR dial frequency",
        )
        .on(WSPR_SPOTS),
    ]
}

pub(crate) fn wspr_decoder() -> Native<WsprParams> {
    let decoder = Native::new::<WsprChannel>(|params| search_band(wspr_config(params)))
        .keeps_state_on_retune(KEEPS_WORKER)
        .settle(wspr_settle)
        .filter(|params| Ok(search_filter(wspr_config(params))))
        .home(14_095_600.0)
        .signatures(wspr_signatures)
        .form(wsjt_form)
        .kinds(wspr_kinds);
    cfg_select! {
        any(test, feature = "synth") => decoder.synth(synth::WSPR_SIGNALS),
        _ => decoder,
    }
}

fn wspr_kinds() -> Vec<KindSpec> {
    vec![wspr_kind()]
}

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::synth;
    use sdrmm_decoder_test_support::{realtime_budget, settings};

    fn wsjt(event: &DecoderEvent, kind: &str) -> Option<WsjtMessage> {
        if event.kind == kind {
            event.payload()
        } else {
            None
        }
    }

    macro_rules! decode {
        ($channel:expr, $iq:expr) => {{
            let mut channel = $channel;
            let mut out = ChannelOutputs::default();
            channel.process($iq, &mut out);
            channel.settle(&mut out);
            out.events
        }};
    }

    /// Every decoder whose form searches from a From to a To.
    fn searchers() -> Vec<Box<dyn sdrmm_decoder::Decoder>> {
        vec![
            Box::new(ft8_decoder()),
            Box::new(ft4_decoder()),
            Box::new(wspr_decoder()),
            Box::new(jt65_decoder()),
            Box::new(jt9_decoder()),
            Box::new(js8_decoder()),
            Box::new(q65_decoder()),
            Box::new(fst4_decoder()),
            Box::new(fst4w_decoder()),
        ]
    }

    /// The From and To `decoder` hands back for a search asked from `low_hz` to `high_hz`.
    fn shown(decoder: &dyn sdrmm_decoder::Decoder, low_hz: f64, high_hz: f64) -> (f64, f64) {
        let mut params = ChannelParams::bare(&decoder.descriptor().type_id);
        params.settings["audio_low_hz"] = low_hz.into();
        params.settings["audio_high_hz"] = high_hz.into();
        let shaped = decoder.normalize(&params).expect("the form offers it");
        let read = |key: &str| shaped.settings[key].as_f64().expect("a frequency");
        (read("audio_low_hz"), read("audio_high_hz"))
    }

    #[test]
    fn a_to_too_close_to_its_from_reads_back_moved_up() {
        for decoder in searchers() {
            let type_id = &decoder.descriptor().type_id;
            for (asked, read) in [
                ((1_000.0, 1_000.0), (1_000.0, 1_050.0)),
                ((1_000.0, 1_020.0), (1_000.0, 1_050.0)),
                ((5_450.0, 5_450.0), (5_450.0, 5_500.0)),
                ((1_000.0, 1_600.0), (1_000.0, 1_600.0)),
            ] {
                let back = shown(decoder.as_ref(), asked.0, asked.1);
                assert_eq!(back, read, "{type_id} asked {asked:?}");
            }
        }
    }

    #[test]
    fn ft8_fixture_decodes_to_its_message_and_measurements() {
        let events = decode!(
            Ft8Channel::new(
                ChannelCtx::at(INPUT_RATE_HZ),
                settings(ChannelParams::new("ft8", &WsjtParams::default()).expect("ft8 settings")),
            )
            .unwrap(),
            &synth::weak_signal::ft8_slot("W1AW", "FN42", 1_500.0).expect("a synthetic signal")
        );
        let message = events
            .iter()
            .filter_map(|event| wsjt(event, "ft8"))
            .find(|message| message.text.contains("W1AW"));
        let message = message.expect("FT8 fixture decode");
        assert!((message.audio_hz - 1_500.0).abs() < 10.0);
        assert!(message.time_offset_s.abs() < 0.2);
    }

    #[test]
    fn ft4_fixture_decodes_to_its_message_and_measurements() {
        let events = decode!(
            Ft4Channel::new(
                ChannelCtx::at(INPUT_RATE_HZ),
                settings(ChannelParams::new("ft4", &WsjtParams::default()).expect("ft4 settings")),
            )
            .unwrap(),
            &synth::weak_signal::ft4_slot("JA1ABC", "PM95", 1_000.0).expect("a synthetic signal")
        );
        let message = events
            .iter()
            .filter_map(|event| wsjt(event, "ft4"))
            .find(|message| message.text.contains("JA1ABC"));
        let message = message.expect("FT4 fixture decode");
        assert!((message.audio_hz - 1_000.0).abs() < 20.0);
        assert!(message.time_offset_s.abs() < 0.02, "{message:?}");
    }

    /// The DT of an FT4 burst keyed `start_s` into its period, ramp included.
    fn ft4_dt(start_s: f64) -> f32 {
        let payload = pack_ftx("CQ JA1ABC PM95").expect("packs");
        let mut iq = vec![Complex::new(0.0, 0.0); FT4.slot_samples];
        let begin = (start_s * INPUT_RATE_HZ).round() as usize;
        for (target, sample) in iq[begin..]
            .iter_mut()
            .zip(ftx_waveform(&FT4, payload, 1_000.0))
        {
            target.re = 0.6 * sample;
        }
        let events = decode!(
            Ft4Channel::new(
                ChannelCtx::at(INPUT_RATE_HZ),
                settings(ChannelParams::new("ft4", &WsjtParams::default()).expect("ft4 settings")),
            )
            .unwrap(),
            &iq
        );
        events
            .iter()
            .find_map(|event| wsjt(event, "ft4"))
            .expect("FT4 decode")
            .time_offset_s
    }

    /// WSJT-X reads DT 0 where `ft4sim` puts it and keys its own FT4 0.3 s in, ramp first.
    #[test]
    fn ft4_reads_the_dt_wsjtx_reads() {
        assert!(ft4_dt(FTX_ON_TIME_S - FT4.lead_s()).abs() < 0.01);
        let own = ft4_dt(0.3);
        assert!((own + 0.152).abs() < 0.01, "{own}");
    }

    #[test]
    fn wspr_fixture_decodes_to_a_spot() {
        let events = decode!(
            WsprChannel::new(
                ChannelCtx::at(INPUT_RATE_HZ),
                settings(ChannelParams::of(&WsprParams::default()).expect("wspr settings")),
            )
            .unwrap(),
            &synth::weak_signal::wspr_slot("K1ABC", "FN42", 37, 1_500.0)
                .expect("a synthetic signal")
        );
        let spot = events
            .iter()
            .filter_map(sdrmm_wire::DecoderEvent::read::<WsprSpot>)
            .find(|spot| spot.callsign == "K1ABC");
        let spot = spot.expect("WSPR fixture decode");
        assert_eq!(spot.grid.as_deref(), Some("FN42"));
        assert_eq!(spot.power_dbm, 37);
        assert!((spot.audio_hz - 1_500.0).abs() < 3.0);
    }

    #[test]
    fn windows_stay_aligned_after_the_audio_buffer_compacts() {
        let hop = Mode::Ft8.hop_samples();
        let mut iq = vec![Complex::new(0.0, 0.0); 9 * hop];
        iq.extend(
            synth::weak_signal::ft8_slot("W1AW", "FN42", 1_500.0).expect("a synthetic signal"),
        );
        let mut channel = Ft8Channel::new(
            ChannelCtx::at(INPUT_RATE_HZ),
            settings(ChannelParams::new("ft8", &WsjtParams::default()).expect("ft8 settings")),
        )
        .unwrap();
        let capacity = channel.0.audio.capacity();
        let mut out = ChannelOutputs::default();
        for block in iq.chunks(hop) {
            channel.process(block, &mut out);
            channel.settle(&mut out);
        }
        assert_eq!(channel.0.audio.capacity(), capacity);
        assert_eq!(out.losses().skipped(), 0);
        let one_hop_late = (hop as f64 / INPUT_RATE_HZ) as f32;
        assert!(
            out.events
                .iter()
                .filter_map(|event| wsjt(event, "ft8"))
                .any(|message| {
                    message.text.contains("W1AW")
                        && (message.time_offset_s - one_hop_late).abs() < 0.2
                })
        );
    }

    #[test]
    fn windows_the_worker_cannot_take_are_counted_as_skipped() {
        let hop = Mode::Ft8.hop_samples();
        let mut iq = vec![Complex::new(0.0, 0.0); Mode::Ft8.slot_samples() + 20 * hop];
        sdrmm_modem::synth::add_noise(&mut iq, 7, 0.1);
        let mut channel = Ft8Channel::new(
            ChannelCtx::at(INPUT_RATE_HZ),
            settings(ChannelParams::new("ft8", &WsjtParams::default()).expect("ft8 settings")),
        )
        .unwrap();
        let mut out = ChannelOutputs::default();
        channel.process(&iq, &mut out);
        assert!(out.losses().skipped() >= 21 - SPARE_SLOTS as u32);
    }

    #[test]
    fn a_retune_forgets_the_stations_heard_before_it() {
        let slot = Mode::Ft8.slot_samples();
        let job = |epoch: u64, samples: Vec<f32>| Job {
            epoch,
            window_start: 0,
            window_time: None,
            audio_low_hz: 200.0,
            audio_high_hz: 3_000.0,
            max_candidates: 200,
            shift_hz: 0.0,
            samples,
        };
        let heard: Vec<f32> = synth::weak_signal::ft8_slot("W1AW", "FN42", 1_500.0)
            .expect("a synthetic signal")
            .iter()
            .map(|sample| sample.re)
            .collect();
        let expecting = |tuned: &Tuned| match &tuned.worker {
            Worker::Ftx(decoder) => decoder.expecting(2 * slot as u64),
            _ => panic!("FT8 decodes with the FTX worker"),
        };
        let mut tuned = Tuned::new(Mode::Ft8, 0);
        assert!(!tuned.decode(&job(0, heard)).is_empty());
        assert!(expecting(&tuned) > 0);
        tuned.decode(&job(1, vec![0.0; slot]));
        assert_eq!(expecting(&tuned), 0);
    }

    #[test]
    fn a_slot_decode_keeps_the_sample_path_ahead_of_realtime() {
        let iq = synth::weak_signal::ft8_slot("W1AW", "FN42", 1_500.0).expect("a synthetic signal");
        let mut channel = Ft8Channel::new(
            ChannelCtx::at(INPUT_RATE_HZ),
            settings(ChannelParams::new("ft8", &WsjtParams::default()).expect("ft8 settings")),
        )
        .unwrap();
        let mut out = ChannelOutputs::default();
        let started = Instant::now();
        for block in iq.chunks(4_096) {
            channel.process(block, &mut out);
        }
        let spent = started.elapsed().as_secs_f64();
        let slot_seconds = iq.len() as f64 / INPUT_RATE_HZ;
        assert!(
            spent < realtime_budget(slot_seconds / 10.0),
            "feeding {slot_seconds:.1} s of audio held the sample path for {spent:.3} s"
        );
        channel.settle(&mut out);
        assert!(
            out.events
                .iter()
                .filter_map(|event| wsjt(event, "ft8"))
                .any(|message| message.text.contains("W1AW")),
            "{:?}",
            out.events
        );
    }

    #[test]
    fn a_spot_no_transmitter_could_have_sent_is_not_reported() {
        for (grid, power_dbm) in [
            (Some("A000AA"), 63),
            (Some("BWB9H "), 15),
            (Some("JN46"), 15),
            (Some("JN46!"), 30),
            (Some("SN46"), 30),
        ] {
            assert!(
                !reported_by_a_transmitter(grid, power_dbm),
                "{grid:?} at {power_dbm} dBm passed"
            );
        }
        for (grid, power_dbm) in [(Some("JN46"), 30), (Some("JN49GR"), 23), (None, 37)] {
            assert!(
                reported_by_a_transmitter(grid, power_dbm),
                "{grid:?} at {power_dbm} dBm was refused"
            );
        }
    }

    fn busy_slot_with_quiet_tail() -> Vec<Complex<f32>> {
        const FIXTURE: &[u8] = include_bytes!("../../../fixtures/ft8_20m_busy_12k.sigmf-data");
        let mut iq: Vec<Complex<f32>> = FIXTURE
            .as_chunks::<8>()
            .0
            .iter()
            .map(|sample| {
                Complex::new(
                    f32::from_le_bytes([sample[0], sample[1], sample[2], sample[3]]),
                    f32::from_le_bytes([sample[4], sample[5], sample[6], sample[7]]),
                )
            })
            .collect();
        iq.resize(iq.len() + 4 * INPUT_RATE_HZ as usize, Complex::default());
        iq
    }

    fn decode_ft8(iq: &[Complex<f32>]) -> Vec<String> {
        let mut channel = Ft8Channel::new(
            ChannelCtx::at(INPUT_RATE_HZ),
            settings(ChannelParams::new("ft8", &WsjtParams::default()).expect("ft8 settings")),
        )
        .unwrap();
        let mut out = ChannelOutputs::default();
        for block in iq.chunks(4_096) {
            channel.process(block, &mut out);
        }
        channel.settle(&mut out);
        out.events
            .into_iter()
            .filter_map(|event| wsjt(&event, "ft8").map(|message| message.text))
            .collect()
    }

    fn with_noise(iq: &[Complex<f32>], snr_db: f32, seed: u64) -> Vec<Complex<f32>> {
        let power = iq.iter().map(|s| s.re * s.re).sum::<f32>() / iq.len() as f32;
        let sigma = (power / 10f32.powf(snr_db / 10.0)).sqrt();
        iq.iter()
            .zip(fixture::white(iq.len(), sigma, seed))
            .map(|(s, noise)| Complex::new(s.re + noise, 0.0))
            .collect()
    }

    #[test]
    fn noise_on_a_busy_band_invents_no_messages() {
        let heard: Vec<&str> = PUBLISHED
            .iter()
            .copied()
            .chain(["OT4B <...> -19", "WB2QJ ES3AT KO18"])
            .collect();
        let slot = busy_slot_with_quiet_tail();
        for (snr_db, seed) in [(0.0, 1), (0.0, 2), (-5.0, 3), (-5.0, 4)] {
            let texts = decode_ft8(&with_noise(&slot, snr_db, seed));
            let invented: Vec<&String> = texts
                .iter()
                .filter(|text| !heard.contains(&text.as_str()))
                .collect();
            assert!(
                invented.is_empty(),
                "{snr_db} dB, seed {seed}: {invented:?}"
            );
        }
    }

    const PUBLISHED: [&str; 20] = [
        "VK4BLE OH8JK R-17",
        "RK6AH JH1AJT -05",
        "PA3EPP SP8NFO KN09",
        "RV6K RU3XL -13",
        "SQ8OHR UA9LL MO27",
        "ET3RFG/R IN3ADG -23",
        "CQ F4FSY JN25",
        "JR5MJS OH8NW 73",
        "SV1GN RK6AUV LN05",
        "PB5DX EI3CTB IO63",
        "CQ IZ1ANK JN33",
        "NT6Q OH8GDU -17",
        "CQ DL1UDO JO31",
        "VK4BLE OH1EDK -20",
        "CQ JA OH1LWZ KP11",
        "<...> ON7EE JO10",
        "CQ DG0OFT JO50",
        "CQ UB3AQS KO85",
        "G1XJM HA7JIV JN97",
        "SP7XIF JA2GQT -15",
    ];

    #[test]
    fn a_recorded_slot_reads_the_band_the_reference_decoder_published() {
        let mut channel = Ft8Channel::new(
            ChannelCtx::at(INPUT_RATE_HZ),
            settings(ChannelParams::new("ft8", &WsjtParams::default()).expect("ft8 settings")),
        )
        .unwrap();
        let mut out = ChannelOutputs::default();
        let mut texts = Vec::new();
        let take = |out: &mut ChannelOutputs, texts: &mut Vec<String>| {
            for event in out.events.drain(..) {
                let Some(message) = wsjt(&event, "ft8") else {
                    panic!("the FT8 channel emitted something else")
                };
                texts.push(message.text);
            }
        };
        for block in busy_slot_with_quiet_tail().chunks(4_096) {
            out.reset();
            channel.process(block, &mut out);
            take(&mut out, &mut texts);
        }
        channel.settle(&mut out);
        take(&mut out, &mut texts);

        let missing: Vec<&str> = PUBLISHED
            .iter()
            .filter(|wanted| !texts.iter().any(|text| text == *wanted))
            .copied()
            .collect();
        assert_eq!(
            missing,
            ["CQ UB3AQS KO85"],
            "the recording's published decodes changed, read {texts:?}"
        );
        assert!(
            texts.iter().all(|text| text.is_ascii() && !text.is_empty()),
            "{texts:?}"
        );
    }

    /// A station sending `text` at 1 234 Hz in every other FT8 slot, at each period's SNR (none
    /// when it is silent), in white noise.
    fn fading_station(text: &str, snrs: &[Option<f32>]) -> Vec<Complex<f32>> {
        const RATE: usize = 12_000;
        const SIGMA: f32 = 0.05;
        let lead = RATE;
        let mut audio = fixture::white(lead + snrs.len() * 30 * RATE + 15 * RATE, SIGMA, 0x5eed);
        let wave = ftx_waveform(&FT8, pack_ftx(text).expect("packs"), 1_234.0);
        for (period, snr) in snrs.iter().enumerate() {
            let Some(snr) = snr else { continue };
            let amplitude = SIGMA * (2.0 * 10f32.powf(snr / 10.0) * 2_500.0 / 6_000.0).sqrt();
            let start = lead + period * 30 * RATE + 8 * RATE / 10;
            for (sample, value) in audio[start..].iter_mut().zip(&wave) {
                *sample += amplitude * value;
            }
        }
        audio
            .into_iter()
            .map(|sample| Complex::new(sample, 0.0))
            .collect()
    }

    fn messages(iq: &[Complex<f32>], captured: Option<SystemTime>) -> Vec<WsjtMessage> {
        let mut channel = Ft8Channel::new(
            ChannelCtx::at(INPUT_RATE_HZ),
            settings(ChannelParams::new("ft8", &WsjtParams::default()).expect("ft8 settings")),
        )
        .unwrap();
        if let Some(time) = captured {
            channel.captured_at(time);
        }
        let mut out = ChannelOutputs::default();
        for block in iq.chunks(Mode::Ft8.hop_samples()) {
            channel.process(block, &mut out);
            channel.settle(&mut out);
        }
        out.events
            .iter()
            .filter_map(|event| wsjt(event, "ft8"))
            .collect()
    }

    fn heard(iq: &[Complex<f32>], text: &str) -> usize {
        let texts: Vec<String> = messages(iq, None)
            .into_iter()
            .map(|message| message.text)
            .collect();
        assert!(texts.iter().all(|heard| heard == text), "{texts:?}");
        texts.len()
    }

    #[test]
    fn a_known_capture_time_puts_decodes_on_the_utc_grid() {
        let first_slot: jiff::Timestamp = "2026-11-07T14:59:45Z".parse().unwrap();
        let captured = SystemTime::try_from(first_slot).expect("in range") - Duration::from_secs(1);
        let iq = fading_station("CQ K1ABC FN42", &[Some(-10.0), Some(-10.0)]);
        let timed = messages(&iq, Some(captured));
        let slots: Vec<&str> = timed.iter().filter_map(|m| m.slot.as_deref()).collect();
        assert_eq!(slots, ["2026-11-07T14:59:45Z", "2026-11-07T15:00:15Z"]);
        assert!(
            timed.iter().all(|m| (m.time_offset_s - 0.3).abs() < 0.05),
            "{timed:?}"
        );
        assert!(messages(&iq, None).iter().all(|m| m.slot.is_none()));
    }

    #[test]
    fn a_station_that_fades_is_still_heard_where_it_was() {
        let text = "CQ K1ABC FN42";
        assert_eq!(
            heard(
                &fading_station(text, &[None, Some(-23.0), Some(-23.0)]),
                text
            ),
            0
        );
        assert_eq!(
            heard(
                &fading_station(text, &[Some(-14.0), Some(-23.0), Some(-23.0)]),
                text
            ),
            3
        );
    }

    #[test]
    fn noise_where_a_station_was_invents_nothing() {
        let text = "K1ABC W9XYZ R-07";
        assert_eq!(
            heard(
                &fading_station(text, &[Some(-14.0), None, None, None]),
                text
            ),
            1
        );
    }

    #[test]
    fn an_off_air_ft4_period_reads_its_contest_exchanges() {
        let mut audio = fixture::recording("ft4_ru_12k");
        audio.resize(audio.len() + 2 * INPUT_RATE_HZ as usize, 0.0);
        let iq: Vec<Complex<f32>> = audio.iter().map(|&s| Complex::new(s, 0.0)).collect();
        let events = decode!(
            Ft4Channel::new(
                ChannelCtx::at(INPUT_RATE_HZ),
                settings(ChannelParams::new("ft4", &WsjtParams::default()).expect("ft4 settings")),
            )
            .unwrap(),
            &iq
        );
        let heard: Vec<String> = events
            .iter()
            .filter_map(|event| wsjt(event, "ft4"))
            .map(|message| message.text)
            .collect();
        for text in [
            "KB0VHA KA1YQC R 539 MA",
            "VE3LON K7RL R 549 WA",
            "K4SQC VE3RX RR73",
            "CQ RU WS4WW FM17",
            "K1JT WB4HXE 559 GA",
        ] {
            assert!(
                heard.iter().any(|h| h == text),
                "{text} missing from {heard:?}"
            );
        }
        assert!(heard.len() >= 15, "{heard:?}");
    }

    #[test]
    fn an_off_air_wspr_period_reads_its_five_spots() {
        const CENTRE_HZ: f64 = 1_500.0;
        let narrow = sdrmm_decoder_test_support::cf32_le(include_bytes!(
            "../../../fixtures/wspr_20m_750.sigmf-data"
        ));
        let mut iq = Vec::new();
        sdrmm_dsp::Ddc::new(750.0, INPUT_RATE_HZ, -CENTRE_HZ)
            .unwrap()
            .process(&narrow, &mut iq);
        iq.resize(iq.len() + 10 * INPUT_RATE_HZ as usize, Complex::default());
        let mut filtered = Vec::new();
        sdrmm_decoder_test_support::built_filter(
            search_filter(wspr_config(&WsprParams::default())),
            INPUT_RATE_HZ,
        )
        .process(&iq, &mut filtered);
        let events = decode!(
            WsprChannel::new(
                ChannelCtx::at(INPUT_RATE_HZ),
                settings(ChannelParams::of(&WsprParams::default()).expect("wspr settings")),
            )
            .unwrap(),
            &filtered
        );
        let mut heard: Vec<String> = events
            .iter()
            .filter_map(sdrmm_wire::DecoderEvent::read::<WsprSpot>)
            .map(|spot| spot.text)
            .collect();
        heard.sort();
        assert_eq!(
            heard,
            [
                "KI7CI DM09 37",
                "ND6P DM04 30",
                "W3HH EL89 30",
                "W5BIT EL09 17",
                "WD4LHT EL89 30",
            ]
        );
    }
}
