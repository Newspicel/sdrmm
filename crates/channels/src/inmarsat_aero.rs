use sdrmm_decoder::registry::Native;
use sdrmm_wire::FilterSpec;
use sdrmm_wire::{Capability, Control, Hue, KindSpec, SettingField, Symbol};
use sdrmm_wire::{HzRange, Modulation, SignalSignature};
mod model;
pub use model::*;
mod acquisition;
mod burst;
mod cchannel;
mod coherent;
mod decoder;
mod demod;
mod frame;
mod framer;
mod msk;
mod oqpsk;
mod receiver;
mod satellite;
mod state;
mod su;

const INMARSAT_BAND: &[HzRange] = &[HzRange::mhz(1_525.0, 1_559.0)];

fn inmarsat_aero_signatures() -> Vec<SignalSignature> {
    vec![
        SignalSignature::new(
            "Inmarsat Aero",
            &[Modulation::Psk2, Modulation::Psk4, Modulation::Unknown],
            HzRange::new(2_000.0, 20_000.0),
            "phase keying at an aeronautical satellite rate",
        )
        .symbol_rate(HzRange::new(500.0, 11_000.0))
        .on(INMARSAT_BAND),
    ]
}

fn inmarsat_aero_trial() -> sdrmm_wire::SignalTrial {
    sdrmm_wire::SignalTrial::proven_by(EventKind::named("inmarsat_aero"))
}

pub(crate) fn inmarsat_aero_decoder() -> Native<InmarsatAeroParams> {
    Native::new::<InmarsatAeroChannel>(|_| occupied_band())
        .filter(|_| Ok(channel_filter()))
        .home(1_541_450_000.0)
        .signatures(inmarsat_aero_signatures)
        .trial(inmarsat_aero_trial)
        .form(inmarsat_aero_form)
        .kinds(inmarsat_aero_kinds)
}

pub(crate) fn inmarsat_aero_form() -> Vec<SettingField> {
    vec![
        SettingField::new("channel", "Channel", Control::choice::<AeroChannel>())
            .title("Aero channel"),
    ]
}

fn inmarsat_aero_kinds() -> Vec<KindSpec> {
    vec![
        KindSpec::tagged::<DataLinkMessage>(
            EventKind::named("inmarsat_aero"),
            "Inmarsat Aero",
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
pub(crate) mod fixture;
#[cfg(test)]
mod modulate;
#[cfg(test)]
mod tests;

use std::sync::LazyLock;

use self::{
    burst::BurstEvent,
    decoder::{AeroChannelDecoder, AeroEvent, INPUT_RATE},
    receiver::{BurstReceiver, CircuitEvent, CircuitReceiver, burst_tag},
};
use num_complex::Complex;
use sdrmm_aviation::acars::block as acars_block;
use sdrmm_decoder::link::{self, DataLinkMessage, Fields, Quality};
use sdrmm_decoder::{
    Channel, ChannelCtx, ChannelError, ChannelOutputs, NativeChannel, check_input_rate,
};
use sdrmm_modem::{
    constellation::{Constellation, tables},
    cpm::Mapping,
};
use sdrmm_wire::{ChannelDescriptor, ChannelSettings, DecoderEvent, DecoderFamily, EventKind};
use serde::Serialize;
use serde_json::{Value, json};

const FILTER_ROLL_OFF_HZ: f64 = 750.0;
const P_CHANNEL: &str = "p-channel";
const C_CHANNEL_VOICE: &str = "c-channel-voice";

static DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "inmarsat_aero".to_owned(),
    name: "Inmarsat Classic Aero".to_owned(),
    summary: "Aircraft datalink over Inmarsat".to_owned(),
    family: DecoderFamily::AVIATION,
    verification: sdrmm_wire::Verification::OnAir,
    bandwidth_hz: half_bandwidth() * 2.0,
    input_rate_hz: INPUT_RATE,
    has_audio: false,
    emits: vec![EventKind::named("inmarsat_aero")],
    ..ChannelDescriptor::default()
});

/// Room for the events one block decodes, held from the start.
const EVENTS_ROOM: usize = 32;

enum Receiver {
    Forward(Box<AeroChannelDecoder>, Vec<AeroEvent>),
    Burst(Box<BurstReceiver>),
    Circuit(Box<CircuitReceiver>, Vec<CircuitEvent>),
}

/// The references the scope measures Aero symbols against.
struct Scope {
    qpsk: Constellation,
    binary: Mapping,
}

impl Scope {
    fn new() -> Result<Self, ChannelError> {
        Ok(Self {
            qpsk: tables::psk_rotated(4, std::f64::consts::FRAC_PI_4)
                .map_err(|error| ChannelError::InvalidSettings(error.to_string()))?,
            binary: Mapping::natural(2),
        })
    }
}

impl Receiver {
    /// Holds room for blocks of up to `block` samples, so the first one grows nothing.
    fn holding(self, block: usize) -> Self {
        match self {
            Self::Forward(decoder, events) => {
                Self::Forward(Box::new(decoder.holding(block)), events)
            }
            Self::Burst(mut receiver) => {
                receiver.hold(block);
                Self::Burst(receiver)
            }
            Self::Circuit(mut receiver, events) => {
                receiver.hold(block);
                Self::Circuit(receiver, events)
            }
        }
    }

    fn new(channel: AeroChannel) -> Self {
        match channel {
            AeroChannel::P => Self::Forward(
                Box::new(AeroChannelDecoder::new()),
                Vec::with_capacity(EVENTS_ROOM),
            ),
            AeroChannel::Burst => Self::Burst(Box::new(BurstReceiver::new())),
            AeroChannel::C => Self::Circuit(
                Box::new(CircuitReceiver::new()),
                Vec::with_capacity(EVENTS_ROOM),
            ),
        }
    }

    /// Hands out what a frame waiting for its successor holds, as when the stream ends here.
    fn finish(&mut self, out: &mut ChannelOutputs) {
        if let Self::Forward(decoder, events) = self {
            decoder.finish(events, out.losses_mut());
            publish(events.drain(..).map(|event| to_message(&event)), out);
        }
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        let messages: Vec<DataLinkMessage> = match self {
            Self::Forward(decoder, events) => {
                decoder.process(iq, events, out.losses_mut());
                events.drain(..).map(|event| to_message(&event)).collect()
            }
            Self::Burst(receiver) => receiver
                .process(iq, out.losses_mut())
                .iter()
                .map(burst_message)
                .collect(),
            Self::Circuit(receiver, events) => {
                receiver.process(iq, events);
                events.drain(..).map(circuit_message).collect()
            }
        };
        publish(messages, out);
    }

    fn tap(&self, out: &mut ChannelOutputs, scope: &Scope) {
        if !out.symbols.wanted() {
            return;
        }
        match self {
            Self::Forward(decoder, _) => decoder.tap(&mut out.symbols, scope),
            Self::Burst(receiver) => receiver.tap(&mut out.symbols, scope),
            Self::Circuit(receiver, _) => receiver.tap(&mut out.symbols, scope),
        }
    }
}

pub struct InmarsatAeroChannel {
    channel: AeroChannel,
    receiver: Receiver,
    scope: Scope,
}

fn params(settings: &ChannelSettings) -> Result<InmarsatAeroParams, ChannelError> {
    sdrmm_decoder::settings_of::<InmarsatAeroParams>(settings)
}

/// The 10.5 kbit/s carrier's half width at the acquisition's pull-in, plus the filter roll-off.
fn half_bandwidth() -> f64 {
    f64::from(oqpsk::BIT_RATE) / 2.0 + acquisition::PULL_IN_HZ + FILTER_ROLL_OFF_HZ
}

pub(crate) fn occupied_band() -> (f64, f64) {
    (-half_bandwidth(), half_bandwidth())
}

pub(crate) fn channel_filter() -> FilterSpec {
    FilterSpec::channel(half_bandwidth())
}

/// Where an Aero message keeps its envelope: the aircraft an ACARS block names.
pub(crate) const LINK: Fields = Fields::station(&["tail", "icao"]);

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum AcarsBody<'a, C> {
    Acars(&'a C),
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum AeroBody {
    Aero { kind: String, details: Value },
    Undecoded,
}

fn enrich(details: &mut Value, event: &AeroEvent) {
    let Value::Object(map) = details else {
        return;
    };
    if let Some(Value::Object(satellite)) = &event.satellite {
        for (key, value) in satellite {
            map.entry(key.clone()).or_insert_with(|| value.clone());
        }
    }
    if let Some(header) = event.frame_header {
        map.entry("frame_header")
            .or_insert_with(|| header.to_json());
    }
    if let Some(lock) = &event.lock {
        map.entry("superframe_lock").or_insert_with(|| lock.clone());
    }
}

fn aero_body(kind: &str, event: &AeroEvent) -> AeroBody {
    let mut details = json!({});
    enrich(&mut details, event);
    AeroBody::Aero {
        kind: kind.to_owned(),
        details,
    }
}

fn su_body(su_event: &Value, event: &AeroEvent) -> AeroBody {
    let mut details = su_event.clone();
    if let Value::Object(map) = &mut details {
        map.insert("channel".to_owned(), json!(P_CHANNEL));
        map.insert("line_bit_rate".to_owned(), json!(event.bit_rate));
    }
    enrich(&mut details, event);
    AeroBody::Aero {
        kind: su::p_su_kind(su_event),
        details,
    }
}

fn to_message(event: &AeroEvent) -> DataLinkMessage {
    let quality = |crc_ok| Quality {
        crc_ok,
        fec_corrected: event.fec_corrected,
        snr_db: None,
        frequency_error_hz: None,
    };
    let raw = Some(event.user.data.as_slice());
    if let Some(block) = &event.acars {
        return link::message(
            &AcarsBody::Acars(&block.core),
            &LINK,
            quality(block.crc_ok),
            raw,
        );
    }
    let body = match &event.su_event {
        Some(su_event) => su_body(su_event, event),
        None if event.lock.is_some() => aero_body("p-channel-status", event),
        None if event.satellite.is_some() || event.frame_header.is_some() => {
            aero_body("aero-frame", event)
        }
        None => AeroBody::Undecoded,
    };
    link::message(&body, &LINK, quality(true), raw)
}

fn burst_message(event: &BurstEvent) -> DataLinkMessage {
    let quality = |crc_ok| Quality {
        crc_ok,
        fec_corrected: Some(event.fec_corrected),
        snr_db: None,
        frequency_error_hz: None,
    };
    if let Some(user) = &event.user {
        let raw = Some(user.data.as_slice());
        return match su::parse_acars(&user.data) {
            Some(block) => link::message(
                &AcarsBody::Acars(&block.core),
                &LINK,
                quality(block.crc_ok),
                raw,
            ),
            None => link::message(&AeroBody::Undecoded, &LINK, quality(true), raw),
        };
    }
    let mut details = event.su_event.clone().unwrap_or_else(|| json!({}));
    let kind = su::p_su_kind(&details);
    if let Value::Object(map) = &mut details {
        map.insert("channel".to_owned(), json!(burst_tag(event.channel)));
        map.insert("line_bit_rate".to_owned(), json!(event.bit_rate));
    }
    link::message(
        &AeroBody::Aero { kind, details },
        &LINK,
        quality(true),
        None,
    )
}

fn circuit_message(event: CircuitEvent) -> DataLinkMessage {
    let body = match event {
        CircuitEvent::SignalUnit { kind, details } => AeroBody::Aero {
            kind: kind.to_owned(),
            details,
        },
        CircuitEvent::VoiceStarted => AeroBody::Aero {
            kind: C_CHANNEL_VOICE.to_owned(),
            details: json!({ "channel": "c-channel" }),
        },
    };
    link::message(
        &body,
        &LINK,
        Quality {
            crc_ok: true,
            ..Quality::default()
        },
        None,
    )
}

fn publish(messages: impl IntoIterator<Item = DataLinkMessage>, out: &mut ChannelOutputs) {
    out.events.extend(
        messages
            .into_iter()
            .map(|message| DecoderEvent::tagged(EventKind::named("inmarsat_aero"), &message)),
    );
}

impl NativeChannel for InmarsatAeroChannel {
    fn descriptor() -> &'static ChannelDescriptor {
        &DESCRIPTOR
    }
    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        check_input_rate(ctx, &DESCRIPTOR)?;
        let channel = params(&settings)?.channel;
        Ok(Self {
            channel,
            receiver: Receiver::new(channel).holding(ctx.largest_block),
            scope: Scope::new()?,
        })
    }
}

impl Channel for InmarsatAeroChannel {
    fn apply(
        &mut self,
        settings: ChannelSettings,
        out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        let channel = params(&settings)?.channel;
        if channel != self.channel {
            self.receiver.finish(out);
            self.channel = channel;
            self.receiver = Receiver::new(channel);
        }
        Ok(())
    }

    fn retuned(&mut self, out: &mut ChannelOutputs) {
        self.receiver.finish(out);
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        self.receiver.process(iq, out);
        self.receiver.tap(out, &self.scope);
    }
}
