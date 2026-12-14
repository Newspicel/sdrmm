mod code;
mod model;
mod varicode;

use std::sync::LazyLock;

use sdrmm_decoder::registry::Native;
use sdrmm_wire::{
    ChannelDescriptor, DecoderEvent, EventKind, HzRange, KindSpec, Modulation, SignalSignature,
    Verification,
};

use super::ftx::{Engine, Found, Protocol, Search};
use super::{
    Decoded, INPUT_RATE_HZ, Job, Js8Channel, WsjtParams, descriptor, grid_timing, search_band,
    search_filter, wsjt_config, wsjt_form,
};
pub use model::Js8Message;
use varicode::Frame;

#[cfg(test)]
pub(crate) use varicode::pack;

const PASSES: usize = 3;
/// Normal windows start every hop; a Slow window is searched every this many hops.
const SLOW_EVERY: u64 = 2;
const HOP_SAMPLES: u64 = 24_000;

pub(crate) static JS8_DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| {
    descriptor(
        "js8",
        "JS8",
        "JS8Call keyboard chat",
        EventKind::named("js8"),
        Verification::OnAir,
    )
});

/// A JS8 submode. Periods and start delays are `JS8Call`'s `commons.h`.
#[derive(Clone, Copy)]
enum Speed {
    Normal,
    Fast,
    Turbo,
    Slow,
}

impl Speed {
    /// In discriminant order, so a speed indexes its engine.
    const ALL: [Self; 4] = [Self::Normal, Self::Fast, Self::Turbo, Self::Slow];
    /// The speeds searched in the newest part of every window.
    const IN_WINDOW: [Self; 3] = [Self::Normal, Self::Fast, Self::Turbo];

    fn label(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Fast => "Fast",
            Self::Turbo => "Turbo",
            Self::Slow => "Slow",
        }
    }

    fn protocol(self) -> &'static Protocol {
        match self {
            Self::Normal => &code::NORMAL,
            Self::Fast => &code::FAST,
            Self::Turbo => &code::TURBO,
            Self::Slow => &code::SLOW,
        }
    }

    fn period_s(self) -> f64 {
        self.protocol().slot_samples as f64 / INPUT_RATE_HZ
    }

    /// How far into its period a transmission starts.
    fn start_delay_s(self) -> f64 {
        match self {
            Self::Normal | Self::Slow => 0.5,
            Self::Fast => 0.2,
            Self::Turbo => 0.1,
        }
    }
}

/// Where the channel expects a frame to start in its window, the Normal start delay.
const NOMINAL_START_S: f64 = 0.5;

/// Decodes JS8 Normal, Fast and Turbo from the newest 15, 10 and 6 seconds of each window, and
/// JS8 Slow from the last 30 seconds, which it keeps by stitching the windows together.
pub(crate) struct Js8Decoder {
    engines: [Engine; 4],
    /// Per speed, the stream sample earlier windows looked for frame starts up to.
    searched_to: [Option<u64>; 4],
    history: Vec<f32>,
    history_end: Option<u64>,
}

impl Js8Decoder {
    pub(crate) fn new() -> Self {
        Self {
            engines: Speed::ALL.map(|speed| Engine::new(speed.protocol())),
            searched_to: [None; 4],
            history: Vec::with_capacity(code::SLOW.slot_samples + code::NORMAL.slot_samples),
            history_end: None,
        }
    }

    pub(crate) fn decode(&mut self, job: &Job) -> Vec<Decoded> {
        let search = Search {
            low_hz: job.audio_low_hz,
            high_hz: job.audio_high_hz,
            max_candidates: job.max_candidates,
            passes: PASSES,
            osd_order: 0,
        };
        let mut decoded = Vec::new();
        for speed in Speed::IN_WINDOW {
            decoded.extend(self.search_window(speed, job, &search));
        }
        self.remember(job);
        let end = job.window_start + job.samples.len() as u64;
        if self.history.len() == code::SLOW.slot_samples
            && (end / HOP_SAMPLES).is_multiple_of(SLOW_EVERY)
        {
            let engine = &mut self.engines[Speed::Slow as usize];
            let shift_s =
                (job.samples.len() as f32 - self.history.len() as f32) / INPUT_RATE_HZ as f32;
            decoded.extend(search_speed(
                engine,
                Speed::Slow,
                &self.history,
                shift_s,
                job,
                &search,
            ));
        }
        decoded
    }

    /// The frames of `speed` in the parts of the job's window that earlier windows left unsearched.
    fn search_window(&mut self, speed: Speed, job: &Job, search: &Search) -> Vec<Decoded> {
        let len = job.samples.len();
        let end = job.window_start + len as u64;
        let searched = self.searched_to[speed as usize]
            .filter(|to| (job.window_start..=end).contains(to))
            .map(|to| to - job.window_start);
        let offsets = search_offsets(speed, len, searched);
        let slot = speed.protocol().slot_samples;
        let engine = &mut self.engines[speed as usize];
        let decoded = offsets
            .iter()
            .flat_map(|&offset| {
                let audio = &job.samples[offset..(offset + slot).min(len)];
                let shift_s = offset as f32 / INPUT_RATE_HZ as f32;
                search_speed(engine, speed, audio, shift_s, job, search)
            })
            .collect();
        self.searched_to[speed as usize] = offsets
            .last()
            .map(|&newest| job.window_start + (newest + latest_start(speed)) as u64);
        decoded
    }

    fn remember(&mut self, job: &Job) {
        let end = job.window_start + job.samples.len() as u64;
        match self.history_end {
            Some(known) if (job.window_start..=end).contains(&known) => {
                let fresh = (known - job.window_start) as usize;
                self.history.extend_from_slice(&job.samples[fresh..]);
            }
            _ => {
                self.history.clear();
                self.history.extend_from_slice(&job.samples);
            }
        }
        self.history_end = Some(end);
        let excess = self.history.len().saturating_sub(code::SLOW.slot_samples);
        self.history.drain(..excess);
    }
}

/// Samples from the start of a search to the latest frame start it looks for.
fn latest_start(speed: Speed) -> usize {
    (speed.protocol().latest_start_s * INPUT_RATE_HZ as f32) as usize
}

/// Where in a window of `len` samples `speed` is searched, oldest first: its newest part and,
/// a hop apart as windows before it would have been, earlier parts back to `searched`, the
/// sample earlier windows looked to, or to the window's start. A fresh stream thus hears a Fast
/// or Turbo frame sent before its first window, whole where it was sent whole.
fn search_offsets(speed: Speed, len: usize, searched: Option<u64>) -> Vec<usize> {
    let hop = HOP_SAMPLES as usize;
    let earliest = (speed.protocol().earliest_start_s * INPUT_RATE_HZ as f32) as i64;
    let floor = searched.map_or(0, |to| to as i64);
    let mut offset = len.saturating_sub(speed.protocol().slot_samples);
    let mut offsets = vec![offset];
    while offset > 0 && offset as i64 + earliest >= floor {
        offset = offset.saturating_sub(hop);
        offsets.push(offset);
    }
    offsets.reverse();
    offsets
}

/// The frames of `speed` in `audio`, which starts `shift_s` seconds into the job's window.
fn search_speed(
    engine: &mut Engine,
    speed: Speed,
    audio: &[f32],
    shift_s: f32,
    job: &Job,
    search: &Search,
) -> Vec<Decoded> {
    let mut accept = |payload: u128, _osd: bool| Some(Frame::read(payload).raw);
    engine
        .decode(audio, search, &[], &mut accept)
        .iter()
        .map(|found| event(job, speed, found, shift_s))
        .collect()
}

/// The event for a frame found in a window that starts `shift_s` seconds off the job's.
fn event(job: &Job, speed: Speed, found: &Found, shift_s: f32) -> Decoded {
    let frame = Frame::read(found.payload);
    let start_s = found.start_s + shift_s;
    let window = job.window_time.and_then(|time| {
        let shift = std::time::Duration::from_secs_f32(shift_s.abs());
        if shift_s < 0.0 {
            time.checked_sub(shift)
        } else {
            time.checked_add(shift)
        }
    });
    let (time_offset_s, slot) = grid_timing(
        window,
        found.start_s,
        speed.start_delay_s(),
        speed.period_s(),
    );
    let message = Js8Message {
        text: frame.text.clone().unwrap_or_else(|| frame.raw.clone()),
        frame_type: frame
            .kind
            .map_or("Unknown", varicode::FrameType::label)
            .to_owned(),
        first: frame.first,
        last: frame.last,
        speed: speed.label().to_owned(),
        callsign: frame.callsign,
        to: frame.to,
        grid: frame.grid,
        snr_db: found.snr_db,
        audio_hz: found.frequency_hz,
        time_offset_s,
        hard_errors: found.hard_errors,
        slot,
        frame: frame.raw,
    };
    Decoded {
        event: DecoderEvent::of(&message),
        text: message.frame,
        audio_hz: message.audio_hz,
        window_offset_s: start_s - NOMINAL_START_S as f32,
    }
}

const JS8_SPOTS: &[HzRange] = &[
    HzRange::spot_khz(1_842.0, 3.0),
    HzRange::spot_khz(3_578.0, 3.0),
    HzRange::spot_khz(7_078.0, 3.0),
    HzRange::spot_khz(10_130.0, 3.0),
    HzRange::spot_khz(14_078.0, 3.0),
    HzRange::spot_khz(18_104.0, 3.0),
    HzRange::spot_khz(21_078.0, 3.0),
    HzRange::spot_khz(24_922.0, 3.0),
    HzRange::spot_khz(28_078.0, 3.0),
    HzRange::spot_khz(50_318.0, 3.0),
];

fn js8_signatures() -> Vec<SignalSignature> {
    vec![
        SignalSignature::new(
            "JS8",
            &[Modulation::Fsk8],
            HzRange::new(20.0, 170.0),
            "eight tones at 3.125 to 20 baud on a JS8 calling frequency",
        )
        .on(JS8_SPOTS),
    ]
}

fn js8_kinds() -> Vec<KindSpec> {
    vec![model::js8_kind()]
}

pub(crate) fn js8_decoder() -> Native<WsjtParams> {
    Native::new::<Js8Channel>(|params| search_band(wsjt_config(params)))
        .keeps_state_on_retune(super::KEEPS_WORKER)
        .settle(super::wsjt_settle)
        .filter(|params| Ok(search_filter(wsjt_config(params))))
        .home(14_078_000.0)
        .signatures(js8_signatures)
        .form(wsjt_form)
        .kinds(js8_kinds)
}

/// A 15-second window holding one JS8 Normal frame at `audio_hz`, starting half a second in.
#[cfg(test)]
pub(crate) fn normal_slot(payload: u128, audio_hz: f64) -> Vec<num_complex::Complex<f32>> {
    let rate = INPUT_RATE_HZ as usize;
    let wave = super::ftx::waveform(&code::NORMAL, payload, audio_hz);
    let mut iq = vec![num_complex::Complex::new(0.0, 0.0); code::NORMAL.slot_samples];
    for (target, sample) in iq[rate / 2..].iter_mut().zip(wave) {
        target.re = 0.6 * sample;
    }
    iq
}

#[cfg(test)]
mod tests;
