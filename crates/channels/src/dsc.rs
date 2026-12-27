use sdrmm_decoder::registry::Native;
use sdrmm_wire::FilterSpec;
use sdrmm_wire::{Capability, Hue, KindSpec, SettingField, Symbol};
use sdrmm_wire::{HzRange, Modulation, SignalSignature};
mod model;
pub use model::*;
use std::sync::LazyLock;

use num_complex::Complex;
use sdrmm_modem::cpm::Mapping;
use sdrmm_wire::{ChannelDescriptor, ChannelSettings, DecoderEvent, DecoderFamily, EventKind};
use serde::Serialize;

use sdrmm_decoder::link::{self, DataLinkMessage, Fields, Quality};
use sdrmm_decoder::{
    Channel, ChannelCtx, ChannelError, ChannelOutputs, NativeChannel, Tally, check_input_rate,
};

mod demod;
mod frame;
mod message;
mod symbol;

const DSC_HF: &[HzRange] = &[
    HzRange::spot_khz(2_187.5, 1.0),
    HzRange::spot_khz(4_207.5, 1.0),
    HzRange::spot_khz(6_312.0, 1.0),
    HzRange::spot_khz(8_414.5, 1.0),
    HzRange::spot_khz(12_577.0, 1.0),
    HzRange::spot_khz(16_804.5, 1.0),
];

fn dsc_signatures() -> Vec<SignalSignature> {
    vec![
        SignalSignature::new(
            "DSC (HF)",
            &[Modulation::Fsk2],
            HzRange::new(100.0, 1_000.0),
            "100 baud at a 170 Hz shift on a distress and calling frequency",
        )
        .symbol_rate(HzRange::about(100.0, 0.08))
        .deviation(HzRange::new(50.0, 200.0))
        .on(DSC_HF),
    ]
}

fn dsc_trial() -> sdrmm_wire::SignalTrial {
    sdrmm_wire::SignalTrial::proven_by(EventKind::named("dsc"))
}

pub(crate) fn dsc_decoder() -> Native<DscParams> {
    Native::new::<DscChannel>(|_| occupied_band())
        .filter(|_| Ok(channel_filter()))
        .home(2_187_500.0)
        .signatures(dsc_signatures)
        .trial(dsc_trial)
        .form(dsc_form)
        .kinds(dsc_kinds)
}

pub(crate) fn dsc_form() -> Vec<SettingField> {
    Vec::new()
}

fn dsc_kinds() -> Vec<KindSpec> {
    vec![
        KindSpec::tagged::<DataLinkMessage>(EventKind::named("dsc"), "DSC", "Vessels", Hue::Amber)
            .caps(&[Capability::Log, Capability::Station, Capability::Geo])
            .symbol(Symbol::SHIP)
            .sighting()
            .build(),
    ]
}

#[cfg(test)]
mod equivalence;
#[cfg(test)]
mod modulate;
#[cfg(test)]
mod sensitivity;

use demod::{BAUD, FskDemod, RATE, find_phasing};
use frame::{Call, Received, decode_at, frame_bits};
use message::{DscMessage, Format};
use symbol::{LEADING_DX_PHASING, RX_DELAY, SYMBOL_BITS};

const HALF_BANDWIDTH: f64 = 250.0;
const CHAR_PAIR_BITS: usize = 2 * SYMBOL_BITS;
const MAX_BITS_WINDOW: usize = 4_096;
const HISTORY_BITS: usize = CHAR_PAIR_BITS * LEADING_DX_PHASING;
const MIN_FRAME_BITS: usize = 460;
const MAX_FRAME_BITS: usize = CHAR_PAIR_BITS * (LEADING_DX_PHASING + 25 + RX_DELAY + 1);

static DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "dsc".to_owned(),
    name: "Digital Selective Calling".to_owned(),
    summary: "Maritime distress and calling alerts".to_owned(),
    family: DecoderFamily::MARINE,
    verification: sdrmm_wire::Verification::OnAir,
    bandwidth_hz: HALF_BANDWIDTH * 2.0,
    input_rate_hz: RATE,
    has_audio: false,
    emits: vec![EventKind::named("dsc")],
    ..ChannelDescriptor::default()
});

/// Where a DSC call keeps its envelope: the calling station and the nature of distress.
const LINK: Fields = Fields::station(&["from"]).text(&["text", "message", "nature_description"]);

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Body<'a> {
    Dsc {
        kind: &'static str,
        details: &'a DscMessage,
    },
}

enum Outcome {
    Emit(Box<DscMessage>, usize),
    Skip,
    Wait,
}

pub struct DscDecoder {
    demod: FskDemod,
    soft: Vec<f32>,
    hard: Vec<u8>,
    scanned: usize,
    waiting: Option<(usize, usize)>,
    /// The calls handed out with a failed ECC, until the channel books them.
    lost: Tally,
}

impl DscDecoder {
    pub fn new() -> Self {
        Self {
            demod: FskDemod::new(),
            soft: Vec::with_capacity(2 * MAX_BITS_WINDOW),
            hard: Vec::with_capacity(2 * MAX_BITS_WINDOW),
            scanned: 0,
            waiting: None,
            lost: Tally::default(),
        }
    }

    #[cfg(test)]
    pub fn process(&mut self, iq: &[Complex<f32>], out: &mut Vec<DscMessage>) {
        self.demodulate(iq);
        self.scan(|message| out.push(message));
    }

    /// Demodulates `iq` onto the bit buffers and returns where its soft bits start.
    fn demodulate(&mut self, iq: &[Complex<f32>]) -> usize {
        let before = self.soft.len();
        self.demod.process(iq, &mut self.soft);
        self.hard.extend(
            self.soft[before..]
                .iter()
                .map(|&soft| u8::from(soft >= 0.0)),
        );
        before
    }

    /// Hands every call the bits hold to `read`, counting each one whose ECC fails as lost.
    fn scan(&mut self, mut read: impl FnMut(DscMessage)) {
        loop {
            let Some(offset) = self.hard.get(self.scanned..).and_then(find_phasing) else {
                self.scanned = self.scanned.max(self.phasing_search_end());
                break;
            };
            let found = self.scanned + offset;
            match self.outcome(found) {
                Outcome::Wait => break,
                Outcome::Skip => self.scanned = found + SYMBOL_BITS,
                Outcome::Emit(message, end) => {
                    if !message.ecc_ok() {
                        self.lost.reject(1);
                    }
                    read(*message);
                    self.scanned = end.max(found + SYMBOL_BITS);
                }
            }
            if self.scanned >= self.hard.len() {
                break;
            }
        }
        self.trim();
    }

    fn phasing_search_end(&self) -> usize {
        self.hard.len().saturating_sub(SYMBOL_BITS - 1)
    }

    fn outcome(&mut self, found: usize) -> Outcome {
        let available = self.hard.len() - found;
        let unchanged = self
            .waiting
            .is_some_and(|(at, length)| at == found && self.hard.len() < length + SYMBOL_BITS);
        if available < MIN_FRAME_BITS || unchanged {
            return Outcome::Wait;
        }
        let received = Received {
            hard: &self.hard,
            soft: &self.soft,
        };
        if let Some((start, call)) = best_valid(&received, found) {
            self.waiting = None;
            let end = start + frame_bits(&call);
            return Outcome::Emit(Box::new(received.message(start, &call)), end);
        }
        let primary = decode_at(&received, found);
        if primary.check.format == Format::Unknown {
            return Outcome::Skip;
        }
        let settled = primary.check.is_complete()
            && available >= frame_bits(&primary) + CHAR_PAIR_BITS * RX_DELAY;
        if !settled && available < MAX_FRAME_BITS {
            self.waiting = Some((found, self.hard.len()));
            return Outcome::Wait;
        }
        self.waiting = None;
        let end = found + frame_bits(&primary);
        Outcome::Emit(Box::new(received.message(found, &primary)), end)
    }

    fn trim(&mut self) {
        if self.hard.len() <= MAX_BITS_WINDOW {
            return;
        }
        let overflow = self.hard.len() - MAX_BITS_WINDOW;
        let drop = self
            .scanned
            .saturating_sub(HISTORY_BITS)
            .max(overflow)
            .min(self.hard.len());
        self.hard.drain(..drop);
        self.soft.drain(..drop);
        self.scanned = self.scanned.saturating_sub(drop);
        self.waiting = None;
    }
}

fn best_valid(received: &Received, found: usize) -> Option<(usize, Call)> {
    let mut best: Option<(usize, usize, Call)> = None;
    for start in (0..LEADING_DX_PHASING).filter_map(|back| found.checked_sub(back * CHAR_PAIR_BITS))
    {
        let call = decode_at(received, start);
        let check = call.check;
        if check.format == Format::Unknown || !check.is_complete() || !check.ecc_ok() {
            continue;
        }
        let score = received.phasing_score(start);
        if best
            .as_ref()
            .is_none_or(|(best_score, _, _)| score > *best_score)
        {
            best = Some((score, start, call));
        }
    }
    best.map(|(_, start, call)| (start, call))
}

pub fn to_datalink(message: &DscMessage) -> DataLinkMessage {
    let raw: Vec<u8> = message
        .symbols
        .iter()
        .map(|&symbol| symbol.clamp(0, 255) as u8)
        .collect();
    link::message(
        &Body::Dsc {
            kind: message.format.kind(),
            details: message,
        },
        &LINK,
        Quality {
            crc_ok: message.ecc_ok(),
            ..Quality::default()
        },
        Some(&raw),
    )
}

pub struct DscChannel {
    decoder: DscDecoder,
    rail: Mapping,
}

fn params(settings: &ChannelSettings) -> Result<DscParams, ChannelError> {
    sdrmm_decoder::settings_of::<DscParams>(settings)
}

pub(crate) fn occupied_band() -> (f64, f64) {
    (-HALF_BANDWIDTH, HALF_BANDWIDTH)
}

pub(crate) fn channel_filter() -> FilterSpec {
    FilterSpec::channel(HALF_BANDWIDTH)
}

impl NativeChannel for DscChannel {
    fn descriptor() -> &'static ChannelDescriptor {
        &DESCRIPTOR
    }
    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        check_input_rate(ctx, &DESCRIPTOR)?;
        params(&settings)?;
        Ok(Self {
            decoder: DscDecoder::new(),
            rail: Mapping::natural(2),
        })
    }
}

impl Channel for DscChannel {
    fn apply(
        &mut self,
        settings: ChannelSettings,
        _out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        params(&settings).map(|_| ())
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        let fresh = self.decoder.demodulate(iq);
        out.symbols.levels(
            &self.decoder.soft[fresh..],
            &[],
            &self.rail,
            BAUD,
            self.decoder.demod.frequency_error_hz(),
        );
        self.decoder.scan(|message| {
            out.events.push(DecoderEvent::tagged(
                EventKind::named("dsc"),
                &to_datalink(&message),
            ));
        });
        out.book(&mut self.decoder.lost);
    }
}

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests {
    use super::*;
    use sdrmm_decoder_test_support::{cf32_le, run_events, settings};
    use sdrmm_wire::ChannelParams;

    const DISTRESS: &[i32] = &[
        112, 112, 25, 58, 5, 99, 70, 107, 4, 52, 60, 13, 7, 12, 52, 109, 127, 52, 127, 127,
    ];
    const INDIVIDUAL: &[i32] = &[
        120, 120, 32, 51, 42, 0, 0, 108, 0, 23, 71, 0, 0, 118, 126, 4, 10, 10, 4, 39, 30, 122, 54,
        122, 122,
    ];
    const GROUP: &[i32] = &[
        114, 114, 2, 11, 23, 45, 60, 100, 23, 82, 30, 0, 0, 100, 126, 126, 126, 126, 126, 126, 126,
        117, 45, 117, 117,
    ];

    fn padded(symbols: &[i32]) -> Vec<Complex<f32>> {
        let mut iq = vec![Complex::new(0.0, 0.0); 400];
        iq.extend(modulate::call_iq(symbols, RATE, 0.0, 0.6));
        iq.extend(vec![Complex::new(0.0, 0.0); 400]);
        iq
    }

    fn decode_all(iq: &[Complex<f32>]) -> Vec<DscMessage> {
        let mut decoder = DscDecoder::new();
        let mut out = Vec::new();
        for chunk in iq.chunks(512) {
            decoder.process(chunk, &mut out);
        }
        out
    }

    #[test]
    fn decodes_a_distress_alert_fixture() {
        let symbols = [
            112, 112, 12, 34, 56, 78, 90, 100, 12, 34, 45, 67, 89, 12, 12, 34, 117, 88,
        ];
        let iq = modulate::call_iq(&symbols, RATE, 0.0, 0.8);
        let mut channel = DscChannel::new(
            ChannelCtx::at(RATE),
            settings(ChannelParams::new("dsc", &DscParams::default()).expect("dsc settings")),
        )
        .expect("channel");
        let events = run_events(&mut channel, &iq);
        let message = events
            .iter()
            .find_map(|event| link::read(event, "dsc"))
            .expect("DSC message");
        assert!(message.crc_ok);
        assert_eq!(message.message_type, "distress_alert");
        assert_eq!(message.station.as_deref(), Some("123456789"));
    }

    fn scope_after(iq: &[Complex<f32>]) -> sdrmm_decoder::SymbolTap {
        let mut channel = DscChannel::new(
            ChannelCtx::at(RATE),
            settings(ChannelParams::new("dsc", &DscParams::default()).expect("dsc settings")),
        )
        .expect("channel");
        let mut out = ChannelOutputs::default();
        out.symbols.set_wanted(true);
        for chunk in iq.chunks(512) {
            channel.process(chunk, &mut out);
        }
        out.symbols
    }

    #[test]
    fn the_scope_sees_two_clean_levels_at_100_baud() {
        let tap = scope_after(&modulate::call_iq(DISTRESS, RATE, 0.0, 0.6));
        assert_eq!(tap.plane, Some(sdrmm_wire::SymbolPlane::Level));
        assert_eq!(tap.reference.len(), 2);
        assert!(tap.symbols.len() > 300, "{} symbols", tap.symbols.len());
        assert_eq!(tap.symbol_rate, 100.0);
        assert!(tap.evm < 0.2, "EVM {}", tap.evm);
        let detuned = scope_after(&modulate::call_iq(DISTRESS, RATE, 10.0, 0.6));
        let moved = detuned.freq_error_hz - tap.freq_error_hz;
        assert!(
            (moved - 10.0).abs() < 2.0,
            "a 10 Hz detune read as {moved} Hz"
        );
    }

    #[test]
    fn distress_alert_from_iq() {
        let out = decode_all(&padded(DISTRESS));
        let m = out
            .iter()
            .find(|m| m.format == Format::DistressAlert)
            .expect("distress alert");
        assert_eq!(m.from.as_deref(), Some("255805997"));
        assert_eq!(m.position.as_deref(), Some("45 26N 013 07E"));
        assert_eq!(m.time.as_deref(), Some("12:52"));
        assert_eq!(m.ecc, 52);
        assert!(m.ecc_ok());
    }

    #[test]
    fn individual_station_call_from_iq() {
        let out = decode_all(&padded(INDIVIDUAL));
        let m = out
            .iter()
            .find(|m| m.format == Format::IndividualStationCall)
            .expect("individual call");
        assert_eq!(m.to.as_deref(), Some("325142000"));
        assert_eq!(m.from.as_deref(), Some("002371000"));
        assert_eq!(m.frequency.as_deref(), Some("04101.0/04393.0"));
        assert!(m.ecc_ok());
    }

    #[test]
    fn group_call_from_iq_names_the_caller() {
        let out = decode_all(&padded(GROUP));
        let m = out
            .iter()
            .find(|m| m.format == Format::GroupCall)
            .expect("group call");
        assert!(m.ecc_ok());
        let message = to_datalink(m);
        assert!(message.crc_ok);
        assert_eq!(message.station.as_deref(), Some("238230000"));
    }

    #[test]
    fn datalink_shape() {
        let out = decode_all(&padded(DISTRESS));
        let m = out
            .iter()
            .find(|m| m.format == Format::DistressAlert)
            .expect("distress alert");
        let message = to_datalink(m);
        assert_eq!(message.message_type, "distress_alert");
        assert!(message.crc_ok);
        assert_eq!(message.station.as_deref(), Some("255805997"));
        assert_eq!(message.details["type"], "dsc");
        assert_eq!(message.details["details"]["position"], "45 26N 013 07E");
        assert_eq!(message.lat, Some(45.0 + 26.0 / 60.0));
        assert_eq!(message.lon, Some(13.0 + 7.0 / 60.0));
        assert!(message.raw.is_some());
    }

    #[test]
    fn a_frame_that_never_completes_does_not_stall_the_decoder() {
        let mut symbols = DISTRESS.to_vec();
        symbols.truncate(16);
        symbols.extend([5; 10]);
        let mut iq = padded(&symbols);
        iq.extend(padded(DISTRESS));
        let out = decode_all(&iq);
        assert!(
            out.iter()
                .any(|m| m.format == Format::DistressAlert && !m.ecc_ok())
        );
        assert!(
            out.iter()
                .any(|m| m.format == Format::DistressAlert && m.ecc_ok())
        );
    }

    #[test]
    fn a_call_whose_ecc_fails_is_booked_as_rejected() {
        let mut broken = DISTRESS.to_vec();
        broken.truncate(16);
        broken.extend([5; 10]);
        let mut then_good = padded(&broken);
        then_good.extend(padded(DISTRESS));
        for (iq, calls, rejected) in [(then_good, 2, 1), (padded(DISTRESS), 1, 0)] {
            let mut channel = sdrmm_decoder_test_support::Tallied::new(
                DscChannel::new(
                    ChannelCtx::at(RATE),
                    settings(ChannelParams::new("dsc", &DscParams::default()).expect("dsc")),
                )
                .expect("channel"),
            );
            assert_eq!(run_events(&mut channel, &iq).len(), calls);
            assert_eq!(channel.losses().rejected(), rejected);
        }
    }

    #[test]
    fn a_closed_squelch_never_grows_the_bit_buffers() {
        let mut decoder = DscDecoder::new();
        let mut out = Vec::new();
        let silence = vec![Complex::new(0.0, 0.0); 4_096];
        for _ in 0..120 {
            decoder.process(&silence, &mut out);
        }
        assert!(out.is_empty());
        assert!(
            decoder.hard.len() <= MAX_BITS_WINDOW,
            "{}",
            decoder.hard.len()
        );
        assert_eq!(decoder.soft.len(), decoder.hard.len());
    }

    #[test]
    fn a_closed_squelch_still_decodes_a_following_call() {
        let mut decoder = DscDecoder::new();
        let mut out = Vec::new();
        let silence = vec![Complex::new(0.0, 0.0); 4_096];
        for _ in 0..120 {
            decoder.process(&silence, &mut out);
        }
        for chunk in padded(DISTRESS).chunks(512) {
            decoder.process(chunk, &mut out);
        }
        assert!(
            out.iter()
                .any(|m| m.format == Format::DistressAlert && m.ecc_ok()),
            "{out:?}"
        );
    }

    #[test]
    fn decodes_a_coast_station_off_air() {
        let iq = cf32_le(include_bytes!("../../../fixtures/dsc_offair_8k.sigmf-data"));
        let mut filtered = Vec::new();
        sdrmm_decoder_test_support::built_filter(channel_filter(), DESCRIPTOR.input_rate_hz)
            .process(&iq, &mut filtered);
        let out = decode_all(&filtered);
        assert_eq!(out.len(), 1, "{out:?}");
        let m = &out[0];
        assert_eq!(m.format, Format::IndividualStationCall);
        assert_eq!(m.from.as_deref(), Some("002191000"));
        assert_eq!(m.to.as_deref(), Some("231700000"));
        assert_eq!(m.eos, message::EndOfSequence::AcknowledgeBq);
        assert!(m.ecc_ok());
    }
}
