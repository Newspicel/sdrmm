//! The waveform encoder: a signal generator to air. A tone, two tones, a linear sweep or
//! band-limited noise, keyed for a set time or looped until stopped, ramped in and out.
//!
//! An IQ recording needs no encoder: a Device node playing it, wired to a Transmitter, sends
//! it resampled to the radio's rate.

use std::f64::consts::TAU;

use num_complex::Complex;
use sdrmm_decoder::encoder::{
    EncoderBase, EncoderError, Modulator, NativeEncoder, NativeModulator, TxPayload, generic_mask,
    settings_within,
};
use sdrmm_dsp::{FastFir, design_lowpass, math::rng::Rng};
use sdrmm_modem::keying::Burst;
use sdrmm_wire::{Control, EmissionMask, NumberSpec, SettingField, labelled};
use serde::{Deserialize, Serialize};

const TYPE_ID: &str = "waveform";
const RATE: f64 = 1_000_000.0;
/// How far from the centre any part of the signal may reach, short of the band edge.
const REACH_HZ: f64 = 0.45 * RATE;
/// What a single tone occupies as the transmitter measures it.
const TONE_WIDTH_HZ: f64 = 5_000.0;
const MIN_LEVEL_DB: f64 = -60.0;
const MIN_SWEEP_S: f64 = 1e-4;
const MAX_SWEEP_S: f64 = 100.0;
const MAX_DURATION_S: f64 = 3_600.0;
/// The share of the noise band its filter's skirts take.
const NOISE_SKIRT: f64 = 0.2;
/// Taps per cycle-per-sample of skirt a Blackman low-pass needs.
const BLACKMAN_SKIRT_TAPS: f64 = 5.5;
const MIN_NOISE_TAPS: usize = 63;
const MAX_NOISE_TAPS: usize = 4_095;
const MIN_NOISE_HZ: f64 = 10_000.0;
/// Noise runs this far below full scale, so its peaks rarely need the clamp.
const NOISE_RMS: f64 = 0.3;
const NOISE_SEED: u64 = 0x5eed;
const PLAY: u8 = 1;
const STOP: u8 = 0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    #[default]
    Tone,
    TwoTone,
    Sweep,
    Noise,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Repeat {
    #[default]
    Once,
    Loop,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    #[default]
    Play,
    Stop,
}

labelled! {
    Shape {
        Tone => "Tone",
        TwoTone => "Two tones",
        Sweep => "Sweep": "Linear chirp across the span, then again",
        Noise => "Noise": "White noise in the band",
    }
    Repeat { Once => "Once", Loop => "Loop": "Until Stop is sent" }
    Action { Play => "Play", Stop => "Stop" }
}

/// What a waveform encoder sends, its offsets from the transmit frequency.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WaveformSettings {
    pub shape: Shape,
    pub offset_hz: f64,
    pub second_hz: f64,
    /// Where a sweep starts, or one edge of the noise.
    pub start_hz: f64,
    /// Where a sweep ends, or the other edge of the noise.
    pub stop_hz: f64,
    /// How long one sweep from start to stop takes.
    pub sweep_s: f64,
    /// The peak, below full scale.
    pub level_db: f64,
    pub repeat: Repeat,
    pub duration_s: f64,
}

impl Default for WaveformSettings {
    fn default() -> Self {
        Self {
            shape: Shape::Tone,
            offset_hz: 10_000.0,
            second_hz: 20_000.0,
            start_hz: -100_000.0,
            stop_hz: 100_000.0,
            sweep_s: 0.01,
            level_db: -6.0,
            repeat: Repeat::Once,
            duration_s: 1.0,
        }
    }
}

/// Where the signal reaches, lowest and highest, from the centre.
fn edges(s: &WaveformSettings) -> (f64, f64) {
    match s.shape {
        Shape::Tone => (s.offset_hz, s.offset_hz),
        Shape::TwoTone => (s.offset_hz.min(s.second_hz), s.offset_hz.max(s.second_hz)),
        Shape::Sweep | Shape::Noise => (s.start_hz.min(s.stop_hz), s.start_hz.max(s.stop_hz)),
    }
}

fn width_hz(s: &WaveformSettings) -> f64 {
    let (low, high) = edges(s);
    high - low + TONE_WIDTH_HZ
}

/// The generic mask, centred where the signal sits rather than on the carrier.
fn mask_of(s: &WaveformSettings) -> EmissionMask {
    let (low, high) = edges(s);
    EmissionMask {
        center_hz: f64::midpoint(low, high),
        ..generic_mask(width_hz(s))
    }
}

fn radians(hz: f64) -> f64 {
    TAU * hz / RATE
}

/// Band-limited noise: white noise through a low-pass whose skirts fall inside a fifth of the
/// band, made a block at a time and scaled to its RMS.
struct Noise {
    rng: Rng,
    fir: FastFir,
    white: Vec<Complex<f32>>,
    shaped: Vec<Complex<f32>>,
    at: usize,
    gain: f32,
}

impl Noise {
    fn new(width_hz: f64) -> Self {
        let skirt = NOISE_SKIRT * width_hz;
        let count = ((BLACKMAN_SKIRT_TAPS * RATE / skirt) as usize)
            .clamp(MIN_NOISE_TAPS, MAX_NOISE_TAPS)
            | 1;
        let taps = design_lowpass(count, (width_hz - skirt / 2.0) / 2.0 / RATE);
        let energy: f64 = taps.iter().map(|&tap| f64::from(tap).powi(2)).sum();
        let fir = FastFir::real(&taps);
        let block = fir.fft_len();
        Self {
            rng: Rng::mixed(NOISE_SEED),
            fir,
            white: vec![Complex::new(0.0, 0.0); block],
            shaped: Vec::with_capacity(block),
            at: 0,
            gain: (NOISE_RMS / (2.0 * energy).sqrt()) as f32,
        }
    }

    fn next(&mut self) -> Complex<f32> {
        if self.at == self.shaped.len() {
            for sample in &mut self.white {
                *sample = self.rng.normal_pair(1.0);
            }
            self.fir.process(&self.white, &mut self.shaped);
            self.at = 0;
        }
        let sample = self.shaped[self.at] * self.gain;
        self.at += 1;
        sample.unscale(sample.norm().max(1.0))
    }
}

pub struct WaveformModulator {
    shape: Shape,
    amplitude: f32,
    phase: [f64; 2],
    /// The tone, or the first of two, and the centre of the noise.
    step: [f64; 2],
    second: f64,
    sweep_start: f64,
    sweep_step: f64,
    sweep_len: u64,
    swept: u64,
    noise: Option<Noise>,
    repeat: Repeat,
    total: u64,
    left: u64,
    playing: bool,
    burst: Burst,
}

impl NativeModulator for WaveformModulator {
    type Settings = WaveformSettings;

    fn rate_hz() -> f64 {
        RATE
    }

    fn new(s: &WaveformSettings) -> Result<Self, EncoderError> {
        settings_within(TYPE_ID, s, waveform_form)?;
        let (low, high) = edges(s);
        if s.shape == Shape::Noise && high - low < MIN_NOISE_HZ {
            return Err(EncoderError::settings(
                TYPE_ID,
                format!("noise is at least {MIN_NOISE_HZ:.0} Hz wide"),
            ));
        }
        let sweep_len = ((s.sweep_s * RATE) as u64).max(1);
        Ok(Self {
            shape: s.shape,
            amplitude: 10f64.powf(s.level_db / 20.0) as f32,
            phase: [0.0; 2],
            second: radians(s.second_hz),
            step: [radians(s.offset_hz), radians(f64::midpoint(low, high))],
            sweep_start: radians(s.start_hz),
            sweep_step: radians(s.stop_hz - s.start_hz) / sweep_len as f64,
            sweep_len,
            swept: 0,
            noise: (s.shape == Shape::Noise).then(|| Noise::new(high - low)),
            repeat: s.repeat,
            total: (s.duration_s * RATE) as u64,
            left: 0,
            playing: false,
            burst: Burst::new(RATE),
        })
    }
}

fn turn(phase: &mut f64, step: f64) -> Complex<f32> {
    let sample = Complex::from_polar(1.0, *phase as f32);
    *phase = (*phase + step) % TAU;
    sample
}

impl WaveformModulator {
    fn more(&self) -> bool {
        self.playing && (self.repeat == Repeat::Loop || self.left > 0)
    }

    fn wave(&mut self) -> Complex<f32> {
        match self.shape {
            Shape::Tone => turn(&mut self.phase[0], self.step[0]),
            Shape::TwoTone => {
                let first = turn(&mut self.phase[0], self.step[0]);
                (first + turn(&mut self.phase[1], self.second)) * 0.5
            }
            Shape::Sweep => {
                let step = self.sweep_start + self.sweep_step * self.swept as f64;
                self.swept = (self.swept + 1) % self.sweep_len;
                turn(&mut self.phase[0], step)
            }
            Shape::Noise => {
                let carrier = turn(&mut self.phase[1], self.step[1]);
                self.noise
                    .as_mut()
                    .map_or(carrier, |noise| noise.next() * carrier)
            }
        }
    }
}

impl Modulator for WaveformModulator {
    fn submit(&mut self, payload: TxPayload) -> Result<(), EncoderError> {
        match payload.frame(TYPE_ID)?.as_slice() {
            [PLAY] => {
                self.playing = true;
                self.left = self.total;
            }
            [STOP] => self.playing = false,
            _ => return Err(EncoderError::message(TYPE_ID, "send play or stop")),
        }
        Ok(())
    }

    fn generate(&mut self, out: &mut [Complex<f32>]) -> usize {
        let mut written = 0;
        for slot in out {
            let Some(envelope) = self.burst.next(self.more()) else {
                self.playing = false;
                break;
            };
            *slot = self.wave() * (envelope * self.amplitude);
            self.left = self.left.saturating_sub(1);
            written += 1;
        }
        written
    }
}

#[derive(Deserialize)]
#[serde(default)]
struct WaveformMessage {
    action: Action,
}

impl Default for WaveformMessage {
    fn default() -> Self {
        Self {
            action: Action::Play,
        }
    }
}

fn compose(message: &serde_json::Value) -> Result<TxPayload, EncoderError> {
    let message = WaveformMessage::deserialize(message)
        .map_err(|error| EncoderError::message(TYPE_ID, error.to_string()))?;
    Ok(TxPayload::Frame(vec![match message.action {
        Action::Play => PLAY,
        Action::Stop => STOP,
    }]))
}

fn message_form() -> Vec<SettingField> {
    vec![SettingField::new(
        "action",
        "Do",
        Control::choice::<Action>(),
    )]
}

pub(crate) fn waveform_encoder() -> NativeEncoder<WaveformSettings> {
    NativeEncoder::new::<WaveformModulator>(
        EncoderBase {
            type_id: TYPE_ID,
            name: "Waveform",
            summary: "Tones, sweeps and noise",
        },
        width_hz,
    )
    .masked(mask_of)
    .form(waveform_form)
    .messages(message_form, compose)
}

fn offset() -> NumberSpec {
    NumberSpec::hz(-REACH_HZ, REACH_HZ, 100.0).scaled(1e3, "kHz")
}

fn waveform_form() -> Vec<SettingField> {
    vec![
        SettingField::new("shape", "Shape", Control::choice::<Shape>()),
        SettingField::new("offset_hz", "Offset", offset())
            .title("Tone offset from the transmit frequency")
            .when("shape", [Shape::Tone, Shape::TwoTone]),
        SettingField::new("second_hz", "Second", offset()).when("shape", [Shape::TwoTone]),
        SettingField::new("start_hz", "Start", offset())
            .title("Where a sweep starts, or the noise's lower edge")
            .when("shape", [Shape::Sweep, Shape::Noise]),
        SettingField::new("stop_hz", "Stop", offset())
            .title("Where a sweep ends, or the noise's upper edge")
            .when("shape", [Shape::Sweep, Shape::Noise]),
        SettingField::new(
            "sweep_s",
            "Sweep time",
            NumberSpec::new(MIN_SWEEP_S, MAX_SWEEP_S, 0.001).unit("s"),
        )
        .when("shape", [Shape::Sweep]),
        SettingField::new(
            "level_db",
            "Level",
            NumberSpec::new(MIN_LEVEL_DB, 0.0, 1.0).unit("dBFS"),
        ),
        SettingField::new("repeat", "Repeat", Control::choice::<Repeat>()),
        SettingField::new(
            "duration_s",
            "Time",
            NumberSpec::new(0.001, MAX_DURATION_S, 0.1).unit("s"),
        )
        .when("repeat", [Repeat::Once]),
    ]
}

#[cfg(test)]
mod tests;
