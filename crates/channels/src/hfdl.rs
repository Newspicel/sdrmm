use sdrmm_decoder::registry::Native;
use sdrmm_wire::FilterSpec;
use sdrmm_wire::{Capability, Hue, KindSpec, SettingField, Symbol};
use sdrmm_wire::{HzRange, Modulation, SignalSignature};
mod model;
pub use model::*;
mod ac_cache;
mod demod;
mod fec;
/// Events the bursts of one block may carry without their list growing.
const EVENTS_HELD: usize = 16;

const HFDL_BANDS: &[HzRange] = &[HzRange::khz(2_500.0, 22_000.0)];

fn hfdl_signatures() -> Vec<SignalSignature> {
    vec![
        SignalSignature::new(
            "HFDL",
            &[Modulation::Psk2, Modulation::Psk4, Modulation::Unknown],
            HzRange::new(1_500.0, 3_500.0),
            "1800 baud phase keying in an aeronautical HF channel",
        )
        .symbol_rate(HzRange::about(1_800.0, 0.06))
        .on(HFDL_BANDS),
    ]
}

fn hfdl_trial() -> sdrmm_wire::SignalTrial {
    sdrmm_wire::SignalTrial::proven_by(EventKind::named("hfdl"))
}

pub(crate) fn hfdl_decoder() -> Native<HfdlParams> {
    Native::new::<HfdlChannel>(|_| occupied_band())
        .filter(|_| Ok(channel_filter()))
        .home(10_081_000.0)
        .signatures(hfdl_signatures)
        .trial(hfdl_trial)
        .form(hfdl_form)
        .kinds(hfdl_kinds)
}

pub(crate) fn hfdl_form() -> Vec<SettingField> {
    Vec::new()
}

fn hfdl_kinds() -> Vec<KindSpec> {
    vec![
        KindSpec::tagged::<DataLinkMessage>(
            EventKind::named("hfdl"),
            "HFDL",
            "Aircraft",
            Hue::Teal,
        )
        .caps(&[Capability::Log, Capability::Station, Capability::Geo])
        .symbol(Symbol::PLANE)
        .sighting()
        .build(),
    ]
}

#[cfg(test)]
mod modulate;
mod pdu;
mod systable;

use std::{f64::consts::PI, sync::LazyLock};

use num_complex::Complex;
use sdrmm_dsp::{Decimator, Nco};
use sdrmm_wire::{ChannelDescriptor, ChannelSettings, DecoderEvent, DecoderFamily, EventKind};
use serde::Serialize;
use serde_json::Value;

use demod::{Burst, HfdlDemod};

/// The last burst's symbols, held in room kept from the start until a scope takes them.
struct Shown {
    points: Vec<Complex<f32>>,
    bits_per_symbol: u32,
    freq_skew_hz: f32,
    fresh: bool,
}

impl Shown {
    fn new() -> Self {
        Self {
            points: Vec::with_capacity(HfdlDemod::most_points()),
            bits_per_symbol: 0,
            freq_skew_hz: 0.0,
            fresh: false,
        }
    }

    fn keep(&mut self, burst: &Burst<'_>) {
        self.points.clear();
        self.points.extend_from_slice(burst.points);
        self.bits_per_symbol = burst.bits_per_symbol;
        self.freq_skew_hz = burst.freq_skew_hz;
        self.fresh = true;
    }
}
use pdu::{HfdlEvent, PduParser};
use sdrmm_decoder::link::{self, DataLinkMessage, Fields, Quality};
use sdrmm_decoder::{
    Channel, ChannelCtx, ChannelError, ChannelOutputs, NativeChannel, Tally, check_input_rate,
};

const RATE: f64 = 12_000.0;
const HALF_BANDWIDTH: f64 = 3_000.0;
const SUBCARRIER_OFFSET_HZ: f64 = 1_440.0;
const SELECTIVITY_HZ: f64 = 1_500.0;
const SELECTIVITY_TAPS: usize = 9;

static DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "hfdl".to_owned(),
    name: "High Frequency Data Link".to_owned(),
    summary: "Aircraft datalink on HF".to_owned(),
    family: DecoderFamily::AVIATION,
    verification: sdrmm_wire::Verification::OnAir,
    bandwidth_hz: HALF_BANDWIDTH * 2.0,
    input_rate_hz: RATE,
    has_audio: false,
    emits: vec![EventKind::named("hfdl")],
    ..ChannelDescriptor::default()
});

fn blackman_harris_lowpass(cutoff: f64, taps: usize) -> Vec<f32> {
    const WINDOW: [f64; 4] = [0.35875, 0.48829, 0.14128, 0.01168];
    let center = (taps as f64 - 1.0) / 2.0;
    let raw: Vec<f64> = (0..taps)
        .map(|i| {
            let x = 2.0 * PI * i as f64 / (taps as f64 - 1.0);
            let window = WINDOW[0] - WINDOW[1] * x.cos() + WINDOW[2] * (2.0 * x).cos()
                - WINDOW[3] * (3.0 * x).cos();
            let t = i as f64 - center;
            let sinc = if t.abs() < 1e-12 {
                2.0 * cutoff
            } else {
                (2.0 * PI * cutoff * t).sin() / (PI * t)
            };
            sinc * window
        })
        .collect();
    let sum: f64 = raw.iter().sum();
    raw.into_iter().map(|t| (t / sum) as f32).collect()
}

struct Receiver {
    mixer: Nco,
    mixed: Vec<Complex<f32>>,
    selectivity: Decimator,
    selected: Vec<Complex<f32>>,
    demod: HfdlDemod,
    parser: PduParser,
    shown: Shown,
    rate: f64,
    /// Samples heard, the clock aircraft IDs age by.
    samples: u64,
}

impl Receiver {
    /// Holds room for blocks of up to `block` samples, so the first one grows nothing.
    fn holding(mut self, block: usize) -> Self {
        self.mixed.reserve(block);
        self.selected.reserve(block);
        self.demod.hold(block);
        self
    }

    fn new(rate: f64) -> Result<Self, ChannelError> {
        Ok(Self {
            mixer: Nco::new(-SUBCARRIER_OFFSET_HZ as f32, rate as f32),
            mixed: Vec::new(),
            selectivity: Decimator::new(
                &blackman_harris_lowpass(SELECTIVITY_HZ / rate, SELECTIVITY_TAPS),
                1,
            ),
            selected: Vec::new(),
            demod: HfdlDemod::new(rate)
                .map_err(|error| ChannelError::InvalidSettings(error.to_string()))?,
            parser: PduParser::new(),
            shown: Shown::new(),
            rate,
            samples: 0,
        })
    }

    /// Leaves the subcarrier's band of `iq` in `selected`.
    fn select(&mut self, iq: &[Complex<f32>]) {
        self.mixed.resize(iq.len(), Complex::default());
        self.mixer.mix_into(iq, &mut self.mixed);
        self.selectivity.process(&self.mixed, &mut self.selected);
    }

    fn process(&mut self, iq: &[Complex<f32>], events: &mut Vec<HfdlEvent>, losses: &mut Tally) {
        self.select(iq);
        self.samples += iq.len() as u64;
        let now = self.samples as f64 / self.rate;
        let (parser, shown) = (&mut self.parser, &mut self.shown);
        self.demod.process(&self.selected, |burst| {
            let first = events.len();
            parser.parse(burst.payload, burst.bps, now, events, losses);
            for event in &mut events[first..] {
                event.fec_corrected = Some(burst.fec_corrected);
                event.freq_skew_hz = Some(burst.freq_skew_hz);
                event.snr_db = burst.snr_db;
            }
            shown.keep(&burst);
        });
    }
}

/// Where an HFDL message keeps its envelope: the aircraft, or the ground station it heard.
const LINK: Fields = Fields::station(&["tail", "icao", "gs_name"]);

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Body<'a, C> {
    Acars(&'a C),
    Hfdl { kind: &'a str, details: &'a Value },
}

fn message(event: &HfdlEvent) -> DataLinkMessage {
    let quality = Quality {
        crc_ok: event.acars.as_ref().is_none_or(|block| block.crc_ok),
        fec_corrected: event.fec_corrected,
        snr_db: event.snr_db,
        frequency_error_hz: event.freq_skew_hz,
    };
    let raw = Some(event.raw.as_slice());
    match &event.acars {
        Some(block) => link::message(&Body::Acars(&block.core), &LINK, quality, raw),
        None => link::message(
            &Body::<()>::Hfdl {
                kind: &event.kind,
                details: &event.details,
            },
            &LINK,
            quality,
            raw,
        ),
    }
}

pub struct HfdlChannel {
    receiver: Receiver,
    events: Vec<HfdlEvent>,
}

impl HfdlChannel {
    /// Shows the last burst's equalised data symbols, one burst a block.
    fn tap_symbols(&mut self, out: &mut ChannelOutputs) {
        let shown = &mut self.receiver.shown;
        if !std::mem::take(&mut shown.fresh) {
            return;
        }
        let Some(table) = self.receiver.demod.constellation(shown.bits_per_symbol) else {
            return;
        };
        out.symbols.linear(
            &shown.points,
            table,
            demod::SYMBOL_RATE,
            f64::from(shown.freq_skew_hz),
        );
    }
}

fn params(settings: &ChannelSettings) -> Result<HfdlParams, ChannelError> {
    sdrmm_decoder::settings_of::<HfdlParams>(settings)
}

pub(crate) fn occupied_band() -> (f64, f64) {
    (-HALF_BANDWIDTH, HALF_BANDWIDTH)
}

pub(crate) fn channel_filter() -> FilterSpec {
    FilterSpec::channel(HALF_BANDWIDTH)
}

impl NativeChannel for HfdlChannel {
    fn descriptor() -> &'static ChannelDescriptor {
        &DESCRIPTOR
    }
    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        check_input_rate(ctx, &DESCRIPTOR)?;
        params(&settings)?;
        Ok(Self {
            receiver: Receiver::new(ctx.input_rate)?.holding(ctx.largest_block),
            events: Vec::with_capacity(EVENTS_HELD),
        })
    }
}

impl Channel for HfdlChannel {
    fn apply(
        &mut self,
        settings: ChannelSettings,
        _out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        params(&settings).map(|_| ())
    }

    /// Another frequency is another ground station, whose aircraft IDs mean other aircraft.
    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        self.receiver
            .process(iq, &mut self.events, out.losses_mut());
        if out.symbols.wanted() {
            self.tap_symbols(out);
        }
        out.events.extend(
            self.events
                .drain(..)
                .map(|event| DecoderEvent::tagged(EventKind::named("hfdl"), &message(&event))),
        );
    }
}

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests;
