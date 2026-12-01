use sdrmm_decoder::registry::Native;
use sdrmm_wire::FilterSpec;
use sdrmm_wire::{Capability, Hue, KindSpec, SettingField, Symbol};
use sdrmm_wire::{HzRange, Modulation, SignalSignature};
mod model;
pub use model::*;
use std::{ops::RangeInclusive, sync::LazyLock};

use num_complex::Complex;
use sdrmm_wire::{ChannelDescriptor, ChannelSettings, DecoderEvent, DecoderFamily, EventKind};
use serde::Serialize;
use serde_json::Value;

use sdrmm_decoder::link::{self, DataLinkMessage, Fields, Quality};
use sdrmm_decoder::{
    Channel, ChannelCtx, ChannelError, ChannelOutputs, NativeChannel, check_input_rate,
};

mod demod;
mod fields;
mod frame;
mod packet;

const INMARSAT_BAND: &[HzRange] = &[HzRange::mhz(1_525.0, 1_559.0)];

fn inmarsat_stdc_signatures() -> Vec<SignalSignature> {
    vec![
        SignalSignature::new(
            "Inmarsat STD-C",
            &[Modulation::Psk2, Modulation::Unknown],
            HzRange::new(2_000.0, 6_000.0),
            "1200 baud BPSK from a geostationary satellite",
        )
        .symbol_rate(HzRange::about(1_200.0, 0.06))
        .on(INMARSAT_BAND),
    ]
}

fn inmarsat_stdc_trial() -> sdrmm_wire::SignalTrial {
    sdrmm_wire::SignalTrial::proven_by(EventKind::named("inmarsat_stdc"))
}

pub(crate) fn inmarsat_stdc_decoder() -> Native<InmarsatStdcParams> {
    Native::new::<InmarsatStdcChannel>(|_| occupied_band())
        .filter(|_| Ok(channel_filter()))
        .home(1_541_450_000.0)
        .signatures(inmarsat_stdc_signatures)
        .trial(inmarsat_stdc_trial)
        .form(inmarsat_stdc_form)
        .kinds(inmarsat_stdc_kinds)
}

pub(crate) fn inmarsat_stdc_form() -> Vec<SettingField> {
    Vec::new()
}

fn inmarsat_stdc_kinds() -> Vec<KindSpec> {
    vec![
        KindSpec::tagged::<StdcMessage>(
            EventKind::named("inmarsat_stdc"),
            "Inmarsat STD-C",
            "Vessels",
            Hue::Amber,
        )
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

use demod::{BpskDemod, RATE, SYMBOL_RATE};
use frame::{
    CODED_SYMBOLS, FRAME_SYMBOLS, FrameDecoder, UW_ACQUIRE_MATCH, UW_TRACK_MATCH, uw_ber_ppt,
    uw_score,
};
use packet::{PacketParser, StdcPacket, details_with_uw_ber};
use sdrmm_modem::constellation::{Constellation, tables};

const HALF_BANDWIDTH: f64 = 2_000.0;
const MID_FRAME_FLIP_MIN_GAIN: u32 = 24;
const RELOCK_AFTER_SYMBOLS: u32 = 2 * FRAME_SYMBOLS as u32;
const LOOKAHEAD: usize = 2;
const MAX_FEC_CORRECTED: u32 = CODED_SYMBOLS as u32 * 3 / 10;

static DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "inmarsat_stdc".to_owned(),
    name: "Inmarsat STD-C / EGC".to_owned(),
    summary: "Maritime text and safety messages over Inmarsat".to_owned(),
    family: DecoderFamily::MARINE,
    verification: sdrmm_wire::Verification::OnAir,
    bandwidth_hz: HALF_BANDWIDTH * 2.0,
    input_rate_hz: RATE,
    has_audio: false,
    emits: vec![EventKind::named("inmarsat_stdc")],
    ..ChannelDescriptor::default()
});

/// Where an STD-C packet keeps its envelope: the mobile earth station that sent it.
const LINK: Fields = Fields::station(&["mes_id"]);

/// An STD-C message, addressed to the sea area an EGC call names.
pub type StdcMessage = DataLinkMessage<SeaArea>;

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Body<'a> {
    StdC {
        name: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        text: Option<&'a str>,
        details: &'a Value,
    },
}

#[derive(Clone, Copy)]
struct Alignment {
    start: usize,
    invert: bool,
    matches: u32,
}

fn alignment_at(symbols: &[f32], start: usize) -> Alignment {
    let (normal, inverted) = uw_score(&symbols[start..start + FRAME_SYMBOLS]);
    Alignment {
        start,
        invert: inverted > normal,
        matches: normal.max(inverted),
    }
}

fn best_alignment(symbols: &[f32], starts: RangeInclusive<usize>) -> Alignment {
    starts
        .map(|start| alignment_at(symbols, start))
        .reduce(|best, candidate| {
            if candidate.matches > best.matches {
                candidate
            } else {
                best
            }
        })
        .unwrap_or_else(|| alignment_at(symbols, 0))
}

pub struct StdcDecoder {
    demod: BpskDemod,
    frames: FrameDecoder,
    parser: PacketParser,
    symbols: Vec<f32>,
    flipped: Vec<f32>,
    start: usize,
    expected: Option<usize>,
    since_lock: u32,
}

impl StdcDecoder {
    /// Holds room for blocks of up to `block` samples, so the first one grows nothing.
    #[must_use]
    pub fn holding(mut self, block: usize) -> Self {
        self.demod = self.demod.holding(block);
        self
    }

    pub fn new() -> Self {
        Self {
            demod: BpskDemod::new(RATE),
            frames: FrameDecoder::new(),
            parser: PacketParser::new(),
            symbols: Vec::with_capacity(3 * FRAME_SYMBOLS),
            flipped: vec![0.0; FRAME_SYMBOLS],
            start: 0,
            expected: None,
            since_lock: 0,
        }
    }

    pub fn process(&mut self, iq: &[Complex<f32>], out: &mut Vec<StdcPacket>) {
        self.demod.process(iq, &mut self.symbols);
        while self.symbols.len() >= self.start + FRAME_SYMBOLS + LOOKAHEAD {
            if self.try_frame(out) {
                self.expected = Some(self.start);
                self.demod.locked = true;
                self.since_lock = 0;
            } else {
                self.start += 1;
                self.since_lock += 1;
                if self.since_lock > RELOCK_AFTER_SYMBOLS {
                    self.demod.locked = false;
                }
            }
        }
        let consumed = self.start.saturating_sub(LOOKAHEAD);
        self.symbols.drain(..consumed);
        self.start -= consumed;
        self.expected = self.expected.and_then(|at| at.checked_sub(consumed));
    }

    fn locate(&mut self) -> Option<Alignment> {
        let start = self.start;
        if self.expected == Some(start) {
            let tracked = best_alignment(
                &self.symbols,
                start.saturating_sub(LOOKAHEAD)..=start + LOOKAHEAD,
            );
            if tracked.matches >= UW_TRACK_MATCH {
                return Some(tracked);
            }
            self.parser.lost.reject(1);
            self.expected = None;
        }
        if alignment_at(&self.symbols, start).matches < UW_ACQUIRE_MATCH {
            return None;
        }
        Some(best_alignment(&self.symbols, start..=start + LOOKAHEAD))
    }

    fn try_frame(&mut self, out: &mut Vec<StdcPacket>) -> bool {
        if let Some(alignment) = self.locate() {
            let soft = &self.symbols[alignment.start..alignment.start + FRAME_SYMBOLS];
            let (bytes, stats) = self.frames.decode(soft, alignment.invert);
            self.emit(
                &bytes,
                stats.fec_corrected,
                uw_ber_ppt(alignment.matches),
                out,
            );
            self.start = alignment.start + FRAME_SYMBOLS;
            return true;
        }
        let soft = &self.symbols[self.start..self.start + FRAME_SYMBOLS];
        let Some(flip) = frame::detect_polarity_flip(soft, MID_FRAME_FLIP_MIN_GAIN)
            .filter(|flip| flip.uw_score >= UW_ACQUIRE_MATCH)
        else {
            return false;
        };
        self.flipped.copy_from_slice(soft);
        frame::apply_polarity_flip(&mut self.flipped, &flip);
        let (bytes, stats) = self.frames.decode(&self.flipped, false);
        self.emit(&bytes, stats.fec_corrected, uw_ber_ppt(flip.uw_score), out);
        self.start += FRAME_SYMBOLS;
        true
    }

    fn emit(
        &mut self,
        bytes: &[u8],
        fec_corrected: u32,
        uw_ber_ppt: u32,
        out: &mut Vec<StdcPacket>,
    ) {
        let first = out.len();
        let rejected = if fec_corrected > MAX_FEC_CORRECTED {
            self.parser.skip_frame(out);
            None
        } else {
            Some(self.parser.parse_frame(bytes, out))
        };
        if rejected != Some(0) {
            out.push(StdcPacket::damaged_frame(rejected));
        }
        for packet in &mut out[first..] {
            packet.fec_corrected = Some(fec_corrected);
            packet.uw_ber_ppt = Some(uw_ber_ppt);
            details_with_uw_ber(&mut packet.details, uw_ber_ppt);
        }
    }
}

pub fn to_datalink(packet: &StdcPacket) -> StdcMessage {
    link::message(
        &Body::StdC {
            name: packet.name,
            text: packet.text.as_deref(),
            details: &packet.details,
        },
        &LINK,
        Quality {
            crc_ok: packet.checksum_ok,
            fec_corrected: packet.fec_corrected,
            ..Quality::default()
        },
        Some(&packet.raw),
    )
    .in_area(packet.area.clone())
}

pub struct InmarsatStdcChannel {
    decoder: StdcDecoder,
    packets: Vec<StdcPacket>,
    bpsk: Constellation,
}

/// The most packets a block of up to `block` samples hands out.
fn most_packets(block: usize) -> usize {
    let frame = (FRAME_SYMBOLS as f64 * RATE / SYMBOL_RATE) as usize;
    (1 + block / frame) * packet::MOST_PACKETS
}

fn params(settings: &ChannelSettings) -> Result<InmarsatStdcParams, ChannelError> {
    sdrmm_decoder::settings_of::<InmarsatStdcParams>(settings)
}

pub(crate) fn occupied_band() -> (f64, f64) {
    (-HALF_BANDWIDTH, HALF_BANDWIDTH)
}

pub(crate) fn channel_filter() -> FilterSpec {
    FilterSpec::channel(HALF_BANDWIDTH)
}

impl NativeChannel for InmarsatStdcChannel {
    fn descriptor() -> &'static ChannelDescriptor {
        &DESCRIPTOR
    }
    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        check_input_rate(ctx, &DESCRIPTOR)?;
        params(&settings)?;
        Ok(Self {
            decoder: StdcDecoder::new().holding(ctx.largest_block),
            packets: Vec::with_capacity(most_packets(ctx.largest_block)),
            bpsk: tables::bpsk(),
        })
    }
}

impl Channel for InmarsatStdcChannel {
    fn apply(
        &mut self,
        settings: ChannelSettings,
        _out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        params(&settings).map(|_| ())
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        self.decoder.process(iq, &mut self.packets);
        out.book(&mut self.decoder.parser.lost);
        if out.symbols.wanted() {
            out.symbols.linear(
                self.decoder.demod.points(),
                &self.bpsk,
                SYMBOL_RATE,
                self.decoder.demod.frequency_error_hz(),
            );
        }
        out.events.extend(self.packets.drain(..).map(|packet| {
            DecoderEvent::tagged(EventKind::named("inmarsat_stdc"), &to_datalink(&packet))
        }));
    }
}

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests {
    use sdrmm_dsp::Ddc;
    use sdrmm_wire::ChannelParams;

    use super::*;
    use sdrmm_decoder_test_support::{run_events, settings};

    pub(super) fn bulletin_board_frame() -> Vec<u8> {
        let mut payload = packet::build_packet(&[0x7D, 1, 0x03, 0xE8, 0, 0, 1, 0x10, 0, 0, 0, 0]);
        payload.resize(639, 0);
        frame::encode_frame(&payload)
    }

    pub(super) fn offair_channel_iq() -> Vec<Complex<f32>> {
        const FIXTURE: &[u8] = include_bytes!("../../../fixtures/inmarsat_stdc_egc_24k.sigmf-data");
        let capture: Vec<Complex<f32>> = FIXTURE
            .as_chunks::<4>()
            .0
            .iter()
            .map(|s| {
                Complex::new(
                    f32::from(i16::from_le_bytes([s[0], s[1]])) / 32_768.0,
                    f32::from(i16::from_le_bytes([s[2], s[3]])) / 32_768.0,
                )
            })
            .collect();
        let mut ddc = Ddc::new(24_000.0, RATE, 216.0).expect("ddc");
        let mut iq = Vec::new();
        ddc.process(&capture, &mut iq);
        iq
    }

    pub(crate) fn fixture() -> crate::builtin::fixtures::Fixture {
        let symbols = bulletin_board_frame();
        let mut bits: Vec<u8> = (0..4_000).map(|index| (index % 2) as u8).collect();
        bits.extend(&symbols);
        bits.extend(&symbols);
        crate::builtin::fixtures::Fixture::new(
            ChannelParams::new("inmarsat_stdc", &InmarsatStdcParams::default())
                .expect("inmarsat_stdc settings"),
            modulate::modulate(&bits, 1_200.0, RATE, 0.0, 0.5),
        )
    }

    #[test]
    fn decodes_a_bulletin_board_frame() {
        let symbols = bulletin_board_frame();
        let mut bits: Vec<u8> = (0..4_000).map(|index| (index % 2) as u8).collect();
        bits.extend(&symbols);
        bits.extend(&symbols);
        let iq = modulate::modulate(&bits, 1_200.0, RATE, 0.0, 0.5);
        let mut channel = InmarsatStdcChannel::new(
            ChannelCtx::at(RATE),
            settings(
                ChannelParams::new("inmarsat_stdc", &InmarsatStdcParams::default())
                    .expect("inmarsat_stdc settings"),
            ),
        )
        .expect("channel");
        let events = run_events(&mut channel, &iq);
        let message = events
            .iter()
            .filter_map(|event| {
                (event.kind == EventKind::named("inmarsat_stdc"))
                    .then(|| event.payload::<StdcMessage>())
                    .flatten()
            })
            .find(|message| message.crc_ok)
            .expect("bulletin board");
        assert_eq!(message.message_type, "bulletin-board");
        assert_eq!(message.details["type"], "std_c");
        assert_eq!(message.details["details"]["frame_number"], 1000);
        assert!(message.details["details"]["uw_ber_ppt"].is_number());
        assert_eq!(message.fec_corrected, Some(0));
    }

    #[test]
    fn the_scope_sees_two_tight_bpsk_clusters() {
        let symbols = bulletin_board_frame();
        let mut bits: Vec<u8> = (0..4_000).map(|index| (index % 2) as u8).collect();
        bits.extend(&symbols);
        let iq = modulate::modulate(&bits, 1_200.0, RATE, 0.0, 0.5);
        let mut channel = InmarsatStdcChannel::new(
            ChannelCtx::at(RATE),
            settings(
                ChannelParams::new("inmarsat_stdc", &InmarsatStdcParams::default())
                    .expect("inmarsat_stdc settings"),
            ),
        )
        .expect("channel");
        let mut out = ChannelOutputs::default();
        out.symbols.set_wanted(true);
        for block in iq.chunks(4_096) {
            channel.process(block, &mut out);
        }
        let tap = &out.symbols;
        assert_eq!(tap.plane, Some(sdrmm_wire::SymbolPlane::Complex));
        assert_eq!(tap.reference.len(), 4);
        assert!(
            tap.symbols.len() >= 2 * 4_000,
            "{} values",
            tap.symbols.len()
        );
        assert_eq!(tap.symbol_rate, SYMBOL_RATE);
        assert!(tap.evm < 0.05, "EVM {}", tap.evm);
    }

    #[test]
    fn a_packet_with_a_bad_checksum_surfaces() {
        let mut payload = packet::build_packet(&[0x7D, 1, 0x03, 0xE8, 0, 0, 1, 0x10, 0, 0, 0, 0]);
        let last = payload.len() - 1;
        payload[last] ^= 0x5A;
        payload.resize(639, 0);
        let frame = frame::encode_frame(&payload);
        let mut bits: Vec<u8> = (0..4_000).map(|index| (index % 2) as u8).collect();
        bits.extend(&frame);
        bits.extend(&frame);
        let iq = modulate::modulate(&bits, 1_200.0, RATE, 0.0, 0.5);
        let mut decoder = StdcDecoder::new();
        let mut packets = Vec::new();
        decoder.process(&iq, &mut packets);
        let damaged = packets.first().expect("damaged frame");
        assert_eq!(damaged.name, "damaged-frame");
        assert!(!damaged.checksum_ok);
        assert_eq!(damaged.details["rejected_packets"], 1);
        assert!(packets.iter().all(|packet| !packet.checksum_ok));
        assert!(
            decoder.parser.lost.rejected() >= 1,
            "the damaged packet was dropped in silence"
        );
    }

    #[test]
    fn a_retune_drops_the_old_carrier_lock() {
        let symbols = bulletin_board_frame();
        let mut bits: Vec<u8> = (0..4_000).map(|index| (index % 2) as u8).collect();
        bits.extend(&symbols);
        bits.extend(&symbols);
        let iq = modulate::modulate(&bits, 1_200.0, RATE, 0.0, 0.5);
        let open = || {
            InmarsatStdcChannel::new(
                ChannelCtx::at(RATE),
                settings(
                    ChannelParams::new("inmarsat_stdc", &InmarsatStdcParams::default())
                        .expect("inmarsat_stdc settings"),
                ),
            )
            .expect("channel")
        };
        let mut channel = open();
        let mut out = ChannelOutputs::default();
        channel.process(&iq, &mut out);
        assert!(channel.decoder.demod.locked);
        sdrmm_decoder_test_support::retune(&mut channel, &mut ChannelOutputs::default(), open);
        assert!(!channel.decoder.demod.locked);
    }

    #[test]
    fn decodes_the_offair_recording() {
        let iq = offair_channel_iq();
        let mut decoder = StdcDecoder::new();
        let mut packets = Vec::new();
        for chunk in iq.chunks(4_096) {
            decoder.process(chunk, &mut packets);
        }
        assert!(packets.len() >= 5, "{}", packets.len());
        let board = packets
            .iter()
            .find(|p| p.name == "bulletin-board")
            .expect("bulletin board");
        assert_eq!(board.details["frame_number"], 5987);
        assert_eq!(board.details["utc_time"], "14:22:07");
        assert_eq!(board.details["channel_type_name"], "NCS");
        assert_eq!(board.details["sat_les"]["les"], 144);
        assert_eq!(board.details["status"]["operational"], true);
        let announcement = packets
            .iter()
            .find(|p| p.name == "announcement")
            .expect("announcement");
        assert_eq!(
            announcement.details["sat_les"]["les_name"],
            "Vizada-Telenor, Norway"
        );
        let signalling = packets
            .iter()
            .find(|p| p.name == "signalling-channel")
            .expect("signalling channel");
        assert_eq!(signalling.details["uplink_mhz"], 1636.64);
        assert_eq!(
            signalling.details["tdm_slots"].as_array().map(Vec::len),
            Some(28)
        );
    }

    #[test]
    fn the_scope_sees_two_tight_bpsk_clusters_off_air() {
        let mut channel = InmarsatStdcChannel::new(
            ChannelCtx::at(RATE),
            settings(
                ChannelParams::new("inmarsat_stdc", &InmarsatStdcParams::default())
                    .expect("inmarsat_stdc settings"),
            ),
        )
        .expect("channel");
        let mut out = ChannelOutputs::default();
        out.symbols.set_wanted(true);
        for block in offair_channel_iq().chunks(4_096) {
            out.symbols.clear();
            channel.process(block, &mut out);
        }
        assert!(out.symbols.evm < 0.15, "EVM {}", out.symbols.evm);
    }
}
