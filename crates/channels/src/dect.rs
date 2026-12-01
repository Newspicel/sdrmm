use sdrmm_decoder::registry::Native;
use sdrmm_wire::FilterSpec;
use sdrmm_wire::{ANY_MODULATION, HzRange, SignalSignature};
use sdrmm_wire::{Control, KindSpec, SettingField};
mod model;
#[cfg(any(test, feature = "synth"))]
pub mod synth;
pub use model::*;
pub(crate) mod bfield;
pub(crate) mod burst;
mod capabilities;
mod identity;
pub(crate) mod mac;
mod station;
mod voice;
pub(crate) mod wideband;

use std::sync::LazyLock;

use burst::{BIT_RATE_HZ, Burst, Detector, INPUT_RATE_HZ, OCCUPIED_BANDWIDTH_HZ};
use mac::a_field_crc_ok;
use num_complex::Complex;
use sdrmm_modem::cpm::Mapping;
use sdrmm_wire::{
    CallGate, ChannelDescriptor, ChannelSettings, DecoderEvent, DecoderFamily, EventKind,
};
use wideband::Wideband;

use sdrmm_decoder::{Channel, ChannelCtx, ChannelError, ChannelOutputs, NativeChannel, check_rate};

const CHANNEL_TAPS: usize = 63;

static DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "dect".to_owned(),
    name: "DECT".to_owned(),
    summary: "DECT cordless phone survey and voice".to_owned(),
    family: DecoderFamily::UTILITY,
    verification: sdrmm_wire::Verification::OwnModulator,
    bandwidth_hz: OCCUPIED_BANDWIDTH_HZ,
    input_rate_hz: INPUT_RATE_HZ,
    has_audio: true,
    emits: vec![EventKind::named("dect")],
    calls: Some(CallGate::Squelch),
    ..ChannelDescriptor::default()
});

enum Front {
    Carrier(Box<Detector>),
    Band(Box<Wideband>),
}

impl Front {
    /// Holds room for blocks of up to `block` samples, so the first one grows nothing.
    fn holding(mut self, block: usize) -> Self {
        match &mut self {
            Self::Carrier(detector) => detector.hold(block),
            Self::Band(wideband) => wideband.hold(block),
        }
        self
    }

    fn most_bursts(&self, block: usize) -> usize {
        match self {
            Self::Carrier(_) => Detector::most_bursts(block),
            Self::Band(wideband) => wideband.most_bursts(block),
        }
    }

    fn new(params: DectParams, frequency_hz: f64) -> Result<Self, ChannelError> {
        let (rfp, pp) = (params.sides.accepts_rfp(), params.sides.accepts_pp());
        Ok(match params.span {
            DectSpan::Carrier => Self::Carrier(Box::new(Detector::new(
                rfp,
                pp,
                params.band.carrier_at(frequency_hz),
            ))),
            DectSpan::Band => {
                Self::Band(Box::new(Wideband::new(params.band, frequency_hz, rfp, pp)?))
            }
        })
    }

    fn set_sides(&mut self, rfp: bool, pp: bool) {
        match self {
            Self::Carrier(detector) => detector.set_sides(rfp, pp),
            Self::Band(wideband) => wideband.set_sides(rfp, pp),
        }
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut Vec<Burst>) {
        match self {
            Self::Carrier(detector) => detector.process(iq, out),
            Self::Band(wideband) => wideband.process(iq, out),
        }
    }
}

pub struct DectChannel {
    front: Front,
    tracker: station::Tracker,
    playout: voice::Playout,
    bursts: Vec<Burst>,
    block: usize,
    params: DectParams,
    frequency_hz: f64,
    mapping: Mapping,
}

impl DectChannel {
    /// Shows the A field of the first burst whose checksum holds, enough to read the GFSK
    /// without a point for every one of a busy carrier's bursts.
    fn tap(&self, out: &mut ChannelOutputs) {
        if !out.symbols.wanted() {
            return;
        }
        let Some(burst) = self
            .bursts
            .iter()
            .find(|burst| a_field_crc_ok(burst.a_field))
        else {
            return;
        };
        out.symbols.levels(
            &burst.levels,
            &[],
            &self.mapping,
            BIT_RATE_HZ,
            f64::from(burst.offset_hz),
        );
    }
}

fn params(settings: &ChannelSettings) -> Result<DectParams, ChannelError> {
    settings
        .params
        .parse()
        .map_err(ChannelError::InvalidSettings)
}

pub(crate) fn input_rate(params: DectParams) -> f64 {
    match params.span {
        DectSpan::Carrier => INPUT_RATE_HZ,
        DectSpan::Band => wideband::input_rate(params.band),
    }
}

pub(crate) fn occupied_band(params: DectParams) -> (f64, f64) {
    let half = match params.span {
        DectSpan::Carrier => OCCUPIED_BANDWIDTH_HZ / 2.0,
        DectSpan::Band => wideband::half_span(params.band),
    };
    (-half, half)
}

pub(crate) fn channel_filter(params: DectParams) -> FilterSpec {
    match params.span {
        DectSpan::Carrier => FilterSpec::lowpass(CHANNEL_TAPS, OCCUPIED_BANDWIDTH_HZ / 2.0),
        DectSpan::Band => FilterSpec::Passthrough,
    }
}

impl NativeChannel for DectChannel {
    fn descriptor() -> &'static ChannelDescriptor {
        &DESCRIPTOR
    }
    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        let params = params(&settings)?;
        let rate = input_rate(params);
        check_rate(ctx, &DESCRIPTOR, rate)?;
        let front = Front::new(params, settings.frequency_hz)?.holding(ctx.largest_block);
        Ok(Self {
            bursts: Vec::with_capacity(front.most_bursts(ctx.largest_block)),
            front,
            tracker: station::Tracker::new(params.band),
            playout: voice::Playout::new(rate),
            block: ctx.largest_block,
            params,
            frequency_hz: settings.frequency_hz,
            mapping: Mapping::natural(2),
        })
    }
}

impl Channel for DectChannel {
    fn apply(
        &mut self,
        settings: ChannelSettings,
        _out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        let params = params(&settings)?;
        let rebuilt = params.span != self.params.span
            || params.band != self.params.band
            || settings.frequency_hz != self.frequency_hz;
        if rebuilt {
            if input_rate(params) != input_rate(self.params) {
                return Err(ChannelError::InvalidSettings(
                    "DECT span changes the input rate; rebuild the channel".to_owned(),
                ));
            }
            self.front = Front::new(params, settings.frequency_hz)?.holding(self.block);
            self.bursts.clear();
            self.bursts.reserve(self.front.most_bursts(self.block));
            self.tracker.clear();
            self.playout.reset();
        } else if params.sides != self.params.sides {
            self.front
                .set_sides(params.sides.accepts_rfp(), params.sides.accepts_pp());
            self.tracker.clear();
        }
        self.tracker.set_band(params.band);
        self.params = params;
        self.frequency_hz = settings.frequency_hz;
        Ok(())
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        self.bursts.clear();
        self.front.process(iq, &mut self.bursts);
        self.tap(out);
        for burst in &self.bursts {
            if let Some(frame) = self.tracker.apply(burst, &mut self.playout) {
                out.events.push(DecoderEvent::of(&frame));
            }
        }
        self.playout.advance(iq.len(), out);
        out.book(&mut self.tracker.lost);
    }
}

const DECT_BANDS: &[HzRange] = &[
    HzRange::mhz(1_880.0, 1_900.0),
    HzRange::mhz(1_920.0, 1_930.0),
];

fn dect_signatures() -> Vec<SignalSignature> {
    vec![
        SignalSignature::new(
            "DECT",
            ANY_MODULATION,
            HzRange::new(100_000.0, 2_000_000.0),
            "417 µs slots every 10 ms in the DECT band",
        )
        .bursts(HzRange::new(0.3, 0.5))
        .on(DECT_BANDS),
    ]
}

pub(crate) fn dect_decoder() -> Native<DectParams> {
    let decoder = Native::new::<DectChannel>(|p| occupied_band(*p))
        .filter(|p| Ok(channel_filter(*p)))
        .input_rate(|p| input_rate(*p))
        .home(1_897_344_000.0)
        .signatures(dect_signatures)
        .form(dect_form)
        .kinds(dect_kinds);
    cfg_select! {
        any(test, feature = "synth") => decoder.synth(synth::SIGNALS).recipes(synth::RECIPES),
        _ => decoder,
    }
}

pub(crate) fn dect_form() -> Vec<SettingField> {
    vec![
        SettingField::new("band", "Band", Control::choice::<DectBand>()).title("DECT band"),
        SettingField::new("span", "Span", Control::choice::<DectSpan>()).title("DECT span"),
        SettingField::new("sides", "Side", Control::choice::<DectSides>()).title("DECT side"),
    ]
}

fn dect_kinds() -> Vec<KindSpec> {
    vec![crate::dect::dect_kind()]
}

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests;
