use sdrmm_decoder::registry::Native;
use sdrmm_wire::FilterSpec;
use sdrmm_wire::{HzRange, Modulation, SignalSignature};
use sdrmm_wire::{KindSpec, SettingField};
mod model;
#[cfg(any(test, feature = "synth"))]
pub mod synth;
pub use model::*;
const ACARS_VHF: &[HzRange] = &[HzRange::mhz(129.0, 137.0)];

fn acars_signatures() -> Vec<SignalSignature> {
    vec![
        SignalSignature::new(
            "ACARS",
            &[Modulation::Am, Modulation::Ook],
            HzRange::new(2_400.0, 9_000.0),
            "2400 baud minimum-shift keying carried on an AM carrier",
        )
        .symbol_rate(HzRange::about(2_400.0, 0.06))
        .on(ACARS_VHF),
    ]
}

fn acars_trial() -> sdrmm_wire::SignalTrial {
    sdrmm_wire::SignalTrial::proven_by(EventKind::named("acars"))
}

pub(crate) fn acars_decoder() -> Native<AcarsParams> {
    let decoder = Native::new::<AcarsChannel>(occupied_band)
        .filter(|p| Ok(channel_filter(p)))
        .home(131_550_000.0)
        .signatures(acars_signatures)
        .trial(acars_trial)
        .form(acars_form)
        .kinds(acars_kinds);
    cfg_select! {
        any(test, feature = "synth") => decoder.synth(synth::SIGNALS).recipes(synth::RECIPES),
        _ => decoder,
    }
}

pub(crate) fn acars_form() -> Vec<SettingField> {
    vec![SettingField::bandwidth(&[8_000.0, 12_500.0, 20_000.0])]
}

fn acars_kinds() -> Vec<KindSpec> {
    vec![crate::acars::acars_kind()]
}

use sdrmm_aviation::acars::{AcarsApp, AppDecode, block, decode, miam, reasm};

use std::sync::LazyLock;

use num_complex::Complex;
use sdrmm_dsp::{DcBlocker, crc_repair, crc16_ccitt};
use sdrmm_modem::cpm::{Mapping, MskDetector};
use sdrmm_wire::{ChannelDescriptor, ChannelSettings, DecoderEvent, DecoderFamily, EventKind};

use sdrmm_decoder::{
    Channel, ChannelCtx, ChannelError, ChannelOutputs, NativeChannel, check_input_rate,
};

use block::{AcarsBlock, Framed};
use miam::FileReassembler;
use reasm::{Reasm, Reassembler};

const CHANNEL_TAPS: usize = 65;

const BAUD: f64 = 2_400.0;
const CENTRE_HZ: f64 = 1_800.0;

const SYN: u8 = 0x16;
const SOH: u8 = 0x01;
const ETX: u8 = 0x83;
const ETB: u8 = 0x97;

const MAX_BLOCK_OCTETS: usize = 1 + 240;
/// The most octets a frame keeps: the text may run one past the block before its end mark
/// shows, then come two of CRC.
const FRAME_OCTETS: usize = MAX_BLOCK_OCTETS + 3;
const REASSEMBLY_TIMEOUT_SECS: f64 = 120.0;
const MIAM_LABEL: &str = "MA";

static DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "acars".to_owned(),
    name: "ACARS".to_owned(),
    summary: "Aircraft text messages on VHF".to_owned(),
    family: DecoderFamily::AVIATION,
    verification: sdrmm_wire::Verification::OnAir,
    bandwidth_hz: 12_500.0,
    input_rate_hz: 24_000.0,
    has_audio: false,
    emits: vec![EventKind::named("acars")],
    ..ChannelDescriptor::default()
});

pub struct AcarsChannel {
    envelope: Vec<f32>,
    bits: Vec<bool>,
    soft: Vec<f32>,
    mapping: Mapping,
    dc: DcBlocker,
    detector: MskDetector,
    framer: Framer,
}

fn params(settings: &ChannelSettings) -> Result<AcarsParams, ChannelError> {
    sdrmm_decoder::settings_within(settings, acars_form)
}

pub(crate) fn occupied_band(p: &AcarsParams) -> (f64, f64) {
    let half = p.bandwidth_hz / 2.0;
    (-half, half)
}

pub(crate) fn channel_filter(p: &AcarsParams) -> FilterSpec {
    let (_, half) = occupied_band(p);
    FilterSpec::lowpass(CHANNEL_TAPS, half)
}

impl NativeChannel for AcarsChannel {
    fn descriptor() -> &'static ChannelDescriptor {
        &DESCRIPTOR
    }
    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        check_input_rate(ctx, &DESCRIPTOR)?;
        params(&settings)?;
        Ok(Self {
            envelope: ctx.block(),
            bits: ctx.block(),
            soft: ctx.block(),
            mapping: Mapping::natural(2),
            dc: DcBlocker::new(),
            detector: MskDetector::new(ctx.input_rate, CENTRE_HZ, BAUD),
            framer: Framer::new(),
        })
    }
}

impl Channel for AcarsChannel {
    fn apply(
        &mut self,
        settings: ChannelSettings,
        _out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        params(&settings).map(drop)
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        self.envelope.clear();
        self.envelope.extend(iq.iter().map(|s| s.norm_sqr().sqrt()));
        self.dc.process(&mut self.envelope);
        self.bits.clear();
        self.soft.clear();
        self.detector
            .process_soft(&self.envelope, &mut self.bits, &mut self.soft);
        if out.symbols.wanted() {
            out.symbols.levels(
                &self.soft,
                &[],
                &self.mapping,
                BAUD,
                self.detector.offset_hz(),
            );
        }
        for &value in &self.soft {
            self.framer.push(value, out);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Hunt,
    Sync2,
    Soh,
    Text,
    Crc,
}

struct Framer {
    reg: u8,
    /// How sure each bit in `reg` is, in the same order.
    reg_reliability: [f32; 8],
    inverted: bool,
    state: State,
    bits_to_byte: u32,
    bits_seen: u64,
    octets: Vec<u8>,
    /// How sure each bit of `octets` is, LSB first as sent.
    reliability: Vec<f32>,
    crc_len: usize,
    blocks: Reassembler,
    files: FileReassembler,
}

impl Framer {
    fn new() -> Self {
        Self {
            reg: 0,
            reg_reliability: [0.0; 8],
            inverted: false,
            state: State::Hunt,
            bits_to_byte: 1,
            bits_seen: 0,
            octets: Vec::with_capacity(FRAME_OCTETS),
            reliability: Vec::with_capacity(8 * FRAME_OCTETS),
            crc_len: 0,
            blocks: Reassembler::new(REASSEMBLY_TIMEOUT_SECS),
            files: FileReassembler::new(),
        }
    }

    fn restart(&mut self) {
        self.state = State::Hunt;
        self.bits_to_byte = 1;
        self.octets.clear();
        self.reliability.clear();
        self.crc_len = 0;
    }

    fn elapsed_secs(&self) -> f64 {
        self.bits_seen as f64 / BAUD
    }

    /// Takes one soft bit, positive is one.
    fn push(&mut self, value: f32, out: &mut ChannelOutputs) {
        self.bits_seen += 1;
        let bit = (value > 0.0) != self.inverted;
        self.reg = (self.reg >> 1) | (u8::from(bit) << 7);
        self.reg_reliability.copy_within(1.., 0);
        self.reg_reliability[7] = value.abs();
        self.bits_to_byte -= 1;
        if self.bits_to_byte > 0 {
            return;
        }
        self.bits_to_byte = 8;
        let byte = self.reg;

        match self.state {
            State::Hunt | State::Sync2 => self.sync(byte),
            State::Soh => {
                if byte == SOH {
                    self.state = State::Text;
                    self.octets.clear();
                    self.reliability.clear();
                    self.keep(SOH);
                } else {
                    self.restart();
                }
            }
            State::Text => {
                self.keep(byte);
                if byte == ETX || byte == ETB {
                    self.state = State::Crc;
                    self.crc_len = 0;
                } else if self.octets.len() > MAX_BLOCK_OCTETS {
                    out.reject(1);
                    self.restart();
                }
            }
            State::Crc => {
                self.keep(byte);
                self.crc_len += 1;
                if self.crc_len == 2 {
                    match self.decode() {
                        Some(message) => out.events.push(DecoderEvent::of(&message)),
                        None => out.reject(1),
                    }
                    out.reject(self.blocks.take_dropped() + self.files.take_dropped());
                    self.restart();
                }
            }
        }
    }

    fn keep(&mut self, byte: u8) {
        self.octets.push(byte);
        self.reliability.extend_from_slice(&self.reg_reliability);
    }

    fn sync(&mut self, byte: u8) {
        if byte == !SYN {
            self.inverted = !self.inverted;
            self.state = match self.state {
                State::Hunt => State::Sync2,
                _ => self.state,
            };
            self.bits_to_byte = 8;
            return;
        }
        if byte != SYN {
            if self.state == State::Hunt {
                self.bits_to_byte = 1;
            } else {
                self.restart();
            }
            return;
        }
        self.state = match self.state {
            State::Hunt => State::Sync2,
            _ => State::Soh,
        };
    }

    /// The block with its CRC and parity checked, or its weakest bits mended to them. A block
    /// that stays damaged, or names no block, is turned away before it is read.
    fn checked(&mut self) -> Option<AcarsBlock> {
        let read = |framed: Framed<'_>| framed.block_id().map(|_| framed.read());
        let framed = Framed::of(&self.octets)?;
        if framed.whole() {
            return read(framed);
        }
        let crc = |octets: &[u8]| u32::from(crc16_ccitt(octets.get(1..).unwrap_or_default()));
        if !crc_repair(&mut self.octets, &self.reliability, crc) {
            return None;
        }
        Framed::of(&self.octets)
            .filter(Framed::whole)
            .and_then(read)
    }

    fn decode(&mut self) -> Option<AcarsMessage> {
        let parsed = self.checked()?;
        let now = self.elapsed_secs();
        let status = self.blocks.push(&parsed.core, now);
        let text = match &status {
            Reasm::Complete(joined) => joined.clone(),
            _ => parsed.core.text.clone(),
        };
        let tail = parsed.core.tail.as_deref().unwrap_or_default();
        let file = (parsed.core.label == MIAM_LABEL)
            .then(|| self.files.push(tail, &text, now))
            .flatten();
        let mut decoded = decode(&parsed.core.label, &text, parsed.downlink);
        if let Some(pdu) = file {
            decoded.app = Some(AcarsApp::miam(
                miam::MiamFrame::SingleTransfer(pdu),
                parsed.downlink,
            ));
        }
        message(&parsed, text, &status, &decoded)
    }
}

fn message(
    parsed: &AcarsBlock,
    text: String,
    status: &Reasm,
    decoded: &AppDecode,
) -> Option<AcarsMessage> {
    let (lat, lon) = match decoded.position {
        Some(at) => (Some(at.latitude), Some(at.longitude)),
        None => (None, None),
    };
    Some(AcarsMessage {
        mode: parsed.core.mode,
        registration: parsed.core.tail.clone().unwrap_or_default(),
        ack: parsed.core.ack,
        label: parsed.core.label.clone(),
        block_id: parsed.core.block_id?,
        downlink: parsed.downlink,
        seq_no: parsed.core.msg_num.clone(),
        flight: parsed.core.flight.clone(),
        text,
        more: parsed.core.more_to_come,
        sublabel: decoded.sublabel.clone(),
        mfi: decoded.mfi.clone(),
        assstat: (!matches!(status, Reasm::Skipped)).then(|| status.assstat().to_owned()),
        lat,
        lon,
        decoded: (!decoded.is_empty())
            .then(|| serde_json::to_value(decoded).ok())
            .flatten(),
    })
}

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests {
    use sdrmm_decoder::Tally;
    use sdrmm_wire::ChannelParams;

    use super::*;
    use crate::synth::{
        self,
        acars::{Block, transmission},
    };
    use sdrmm_decoder_test_support::{complex_noise, settings};

    const RATE: f64 = 24_000.0;
    const BLOCKS: [usize; 7] = [997, 1, 4_096, 65, 2_048, 7, 1_024];

    fn channel() -> AcarsChannel {
        let mut chan = AcarsChannel::new(
            ChannelCtx::at(RATE),
            settings(ChannelParams::new("acars", &AcarsParams::default()).expect("acars settings")),
        )
        .unwrap();
        let mut out = ChannelOutputs::default();
        chan.process(&complex_noise(0x0b5e_11e5, 0.01, RATE as usize), &mut out);
        assert!(out.events.is_empty(), "the dead channel decoded something");
        chan
    }

    fn decode_blocks(
        chan: &mut AcarsChannel,
        iq: &[Complex<f32>],
        lens: &[usize],
    ) -> Vec<AcarsMessage> {
        let mut out = ChannelOutputs::default();
        let mut messages = Vec::new();
        let mut pos = 0;
        for len in lens.iter().cycle() {
            if pos >= iq.len() {
                break;
            }
            let end = (pos + len).min(iq.len());
            out.reset();
            chan.process(&iq[pos..end], &mut out);
            assert!(out.audio_pcm.is_empty(), "acars must not produce audio");
            for ev in &out.events {
                messages.push(
                    ev.read::<AcarsMessage>()
                        .unwrap_or_else(|| panic!("unexpected event {ev:?}")),
                );
            }
            pos = end;
        }
        messages
    }

    fn decode(iq: &[Complex<f32>]) -> Vec<AcarsMessage> {
        decode_blocks(&mut channel(), iq, &BLOCKS)
    }

    fn filtered(iq: &[Complex<f32>]) -> Vec<Complex<f32>> {
        let mut narrow = Vec::new();
        sdrmm_decoder_test_support::built_filter(
            channel_filter(&AcarsParams::default()),
            DESCRIPTOR.input_rate_hz,
        )
        .process(iq, &mut narrow);
        narrow
    }

    fn downlink() -> Block<'static> {
        Block {
            mode: '2',
            registration: ".D-AIBC",
            ack: '\x15',
            label: "H1",
            block_id: '3',
            seq_no: Some("M01A"),
            flight: Some("LH0400"),
            text: "REPORT ENGINE 1 OK",
            more: false,
        }
    }

    fn uplink() -> Block<'static> {
        Block {
            mode: '2',
            registration: ".N123AB",
            ack: 'C',
            label: "5Z",
            block_id: 'K',
            seq_no: None,
            flight: None,
            text: "CLEARANCE DELIVERED",
            more: false,
        }
    }

    #[test]
    fn the_scope_reads_the_msk_bits_as_two_tight_levels() {
        let iq = transmission(&downlink(), RATE);
        let mut chan = channel();
        let mut out = ChannelOutputs::default();
        out.symbols.set_wanted(true);
        let mut cleanest = f32::INFINITY;
        for block in iq.chunks(2_400) {
            out.reset();
            chan.process(block, &mut out);
            let tap = &out.symbols;
            assert_eq!(tap.plane, Some(sdrmm_wire::SymbolPlane::Level));
            assert_eq!(tap.reference.len(), 2);
            assert!(!tap.symbols.is_empty());
            assert_eq!(tap.symbol_rate, BAUD);
            cleanest = cleanest.min(tap.evm);
        }
        assert!(cleanest < 0.15, "EVM {cleanest}");
    }

    #[test]
    fn decodes_a_downlink_block() {
        let messages = decode(&transmission(&downlink(), RATE));
        assert_eq!(messages.len(), 1, "{messages:?}");
        let m = &messages[0];
        assert_eq!(m.mode, '2');
        assert_eq!(m.registration, "D-AIBC");
        assert_eq!(m.ack, None, "0x15 is a NAK, not an acknowledged block");
        assert_eq!(m.label, "H1");
        assert_eq!(m.block_id, '3');
        assert!(m.downlink);
        assert_eq!(m.seq_no.as_deref(), Some("M01A"));
        assert_eq!(m.flight.as_deref(), Some("LH0400"));
        assert_eq!(m.text, "REPORT ENGINE 1 OK");
        assert!(!m.more);
    }

    #[test]
    fn decodes_an_uplink_block_without_the_downlink_prefix() {
        let messages = decode(&transmission(&uplink(), RATE));
        assert_eq!(messages.len(), 1, "{messages:?}");
        let m = &messages[0];
        assert_eq!(m.registration, "N123AB");
        assert_eq!(m.ack, Some('C'));
        assert_eq!(m.block_id, 'K');
        assert!(!m.downlink);
        assert_eq!(m.seq_no, None);
        assert_eq!(m.flight, None);
        assert_eq!(m.text, "CLEARANCE DELIVERED");
    }

    #[test]
    fn reports_a_block_that_ends_with_etb_as_continued() {
        let block = Block {
            more: true,
            ..downlink()
        };
        let messages = decode(&transmission(&block, RATE));
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert!(messages[0].more);
    }

    #[test]
    fn spells_the_general_response_label_with_a_d() {
        let block = Block {
            label: "_\x7f",
            ..uplink()
        };
        let messages = decode(&transmission(&block, RATE));
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert_eq!(messages[0].label, "_d");
    }

    #[test]
    fn a_mirrored_spectrum_decodes_the_same() {
        let normal = transmission(&downlink(), RATE);
        let mirrored: Vec<Complex<f32>> = normal.iter().map(Complex::conj).collect();
        assert_eq!(decode(&mirrored), decode(&normal));
    }

    #[test]
    fn decodes_through_additive_noise() {
        let mut iq = transmission(&downlink(), RATE);
        sdrmm_modem::synth::add_noise(&mut iq, 0xabad_1dea, 0.15);
        let messages = decode(&filtered(&iq));
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert_eq!(messages[0].text, "REPORT ENGINE 1 OK");
    }

    #[test]
    fn decodes_back_to_back_blocks() {
        let mut iq = transmission(&downlink(), RATE);
        iq.extend(std::iter::repeat_n(
            Complex::new(0.0, 0.0),
            (RATE * 0.05) as usize,
        ));
        iq.extend(transmission(&uplink(), RATE));
        let messages = decode(&iq);
        assert_eq!(messages.len(), 2, "{messages:?}");
        assert_eq!(messages[0].registration, "D-AIBC");
        assert_eq!(messages[1].registration, "N123AB");
    }

    #[test]
    fn decodes_the_committed_recording() {
        const FIXTURE: &[u8] = include_bytes!("../../../fixtures/acars_offair_48k.sigmf-data");
        let iq: Vec<Complex<f32>> = FIXTURE
            .as_chunks::<8>()
            .0
            .iter()
            .map(|s| {
                Complex::new(
                    f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
                    f32::from_le_bytes([s[4], s[5], s[6], s[7]]),
                )
            })
            .collect();
        let mut tuned = Vec::new();
        sdrmm_dsp::Ddc::new(48_000.0, RATE, 0.0)
            .unwrap()
            .process(&iq, &mut tuned);
        let messages = decode(&filtered(&tuned));
        assert_eq!(messages.len(), 2, "{messages:?}");

        let report = &messages[0];
        assert_eq!(report.mode, 'G');
        assert_eq!(report.registration, "F-GTAE");
        assert_eq!(report.ack, None);
        assert_eq!(report.label, "H1");
        assert_eq!(report.block_id, '3');
        assert!(report.downlink);
        assert_eq!(report.seq_no.as_deref(), Some("D65C"));
        assert_eq!(report.flight.as_deref(), Some("AF7728"));
        assert!(
            report
                .text
                .starts_with("#DFB00000/V206,05,124,183,02,00,00000/V3XX"),
            "{}",
            report.text
        );
        assert!(
            report.text.ends_with("/V8042,083,00061,22222222222111/"),
            "{}",
            report.text
        );
        assert!(!report.more);

        let response = &messages[1];
        assert_eq!(response.mode, 'x');
        assert_eq!(response.registration, "LN-DYY");
        assert_eq!(response.ack, Some('5'));
        assert_eq!(response.label, "_d");
        assert_eq!(response.block_id, 'A');
        assert!(!response.downlink);
        assert_eq!(response.text, "");
    }

    #[test]
    fn the_shared_block_parser_reads_vhf_framing() {
        for block in [downlink(), uplink()] {
            let heard = decode(&transmission(&block, RATE));
            assert_eq!(heard.len(), 1, "{heard:?}");
            let m = &heard[0];
            let bytes = synth::acars::block_bytes(&block);
            let parsed = block::parse(&bytes[2..]).expect("vhf block parses");
            assert!(parsed.crc_ok);
            assert_eq!(parsed.parity_errors, 0);
            assert_eq!(parsed.downlink, m.downlink);
            let core = parsed.core;
            assert_eq!(core.mode, m.mode);
            assert_eq!(core.tail.as_deref(), Some(m.registration.as_str()));
            assert_eq!(core.ack, m.ack);
            assert_eq!(core.label, m.label);
            assert_eq!(core.block_id, Some(m.block_id));
            assert_eq!(core.msg_num, m.seq_no);
            assert_eq!(core.flight, m.flight);
            assert_eq!(core.text, m.text);
            assert_eq!(core.more_to_come, m.more);
        }
    }

    fn framed(blocks: &[Block<'_>]) -> (Tally, Vec<AcarsMessage>) {
        let mut framer = Framer::new();
        let mut out = ChannelOutputs::default();
        for block in blocks {
            feed_bytes(&mut framer, &synth::acars::block_bytes(block), &mut out);
        }
        let messages = out
            .events
            .iter()
            .map(|event| {
                event
                    .read::<AcarsMessage>()
                    .unwrap_or_else(|| panic!("unexpected event {event:?}"))
            })
            .collect();
        (out.losses(), messages)
    }

    #[test]
    fn the_vhf_path_decodes_the_same_application_layer_as_vdl2() {
        let adsc = Block {
            label: "B6",
            seq_no: Some("M11A"),
            flight: Some("AI0142"),
            text: "/BOMASAI.ADS.VT-ANB072501A070A988CA73248F0E5DC10200000F5EE1ABC000102B885E0A19F5",
            ..downlink()
        };
        let (_, messages) = framed(&[adsc]);
        assert_eq!(messages.len(), 1, "{messages:?}");
        let decoded = messages[0].decoded.as_ref().expect("application layer");
        assert_eq!(decoded["app"]["app"], "adsc");
        assert_eq!(decoded["app"]["crc_ok"], true);

        let octets = synth::acars::block_bytes(&adsc);
        let shared = block::parse(&octets[2..]).expect("shared parser");
        assert_eq!(decoded["app"], shared.core.app.expect("shared app"));
    }

    #[test]
    fn a_label_20_position_downlink_reaches_the_map() {
        let report = Block {
            label: "20",
            text: "POSN38160W077075,,211733,360,OTT,212041,,N42,19689,40,544",
            ..downlink()
        };
        let (_, messages) = framed(&[report]);
        assert_eq!(messages.len(), 1, "{messages:?}");
        let message = &messages[0];
        let (lat, lon) = (message.lat.expect("lat"), message.lon.expect("lon"));
        assert!((lat - 38.16).abs() < 0.001, "{lat}");
        assert!((lon + 77.075).abs() < 0.001, "{lon}");
    }

    #[test]
    fn an_h1_position_report_behind_a_sublabel_reaches_the_map() {
        let report = Block {
            label: "H1",
            text: "#M1BPOSN43312W123174,EASON,215754,370,EBINY,220601,ELENN,M48,02216,185",
            ..downlink()
        };
        let (_, messages) = framed(&[report]);
        assert_eq!(messages.len(), 1, "{messages:?}");
        let message = &messages[0];
        let (lat, lon) = (message.lat.expect("lat"), message.lon.expect("lon"));
        assert!((lat - 43.52).abs() < 0.001, "{lat}");
        assert!((lon + 123.29).abs() < 0.001, "{lon}");
    }

    #[test]
    fn an_adsc_basic_report_reaches_the_map() {
        let report = Block {
            label: "B6",
            seq_no: Some("M11A"),
            flight: Some("AI0142"),
            text: "/BOMASAI.ADS.VT-ANB072501A070A988CA73248F0E5DC10200000F5EE1ABC000102B885E0A19F5",
            ..downlink()
        };
        let (_, messages) = framed(&[report]);
        assert_eq!(messages.len(), 1, "{messages:?}");
        let message = &messages[0];
        let (lat, lon) = (message.lat.expect("lat"), message.lon.expect("lon"));
        assert!((lat - 52.040_176).abs() < 1e-5, "{lat}");
        assert!((lon - 19.803_886).abs() < 1e-5, "{lon}");
    }

    #[test]
    fn two_blocks_reassemble_into_one_payload() {
        let first = Block {
            block_id: '2',
            seq_no: Some("M01A"),
            text: "FIRST-",
            more: true,
            ..downlink()
        };
        let second = Block {
            block_id: '3',
            seq_no: Some("M01B"),
            text: "SECOND",
            more: false,
            ..downlink()
        };
        let (_, messages) = framed(&[first, second]);
        assert_eq!(messages.len(), 2, "{messages:?}");
        assert_eq!(messages[0].assstat.as_deref(), Some("in progress"));
        assert_eq!(messages[1].text, "FIRST-SECOND");
        assert_eq!(messages[1].assstat.as_deref(), Some("complete"));
    }

    #[test]
    fn a_miam_file_transfer_reassembles_into_a_core_pdu() {
        let core = miam::testing::plain_data_pdu("HELLO FILE WORLD");
        let (head, tail) = core.split_at(core.len() / 2);
        let request = format!("F007{:06}", core.len());
        let first = format!("S007001{head}");
        let second = format!("S007002{tail}");
        let blocks: Vec<Block<'_>> = [request.as_str(), first.as_str(), second.as_str()]
            .iter()
            .enumerate()
            .map(|(index, text)| Block {
                label: "MA",
                block_id: char::from(b'A' + index as u8),
                seq_no: None,
                flight: None,
                text,
                ..uplink()
            })
            .collect();
        let (_, messages) = framed(&blocks);
        assert_eq!(messages.len(), 3, "{messages:?}");
        let decoded = messages[2].decoded.as_ref().expect("application layer");
        assert_eq!(decoded["app"]["app"], "miam");
        assert_eq!(decoded["app"]["frame"], "single_transfer");
        assert_eq!(decoded["app"]["text"], "HELLO FILE WORLD");
    }

    #[test]
    fn a_single_block_reports_no_reassembly() {
        let (_, messages) = framed(&[downlink()]);
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert_eq!(messages[0].assstat, None);
    }

    #[test]
    fn rejected_blocks_are_counted() {
        let good = synth::acars::block_bytes(&downlink());
        let (losses, messages) = framed(&[downlink()]);
        assert_eq!(messages.len(), 1);
        assert_eq!(losses.rejected(), 0);

        for corrupt_at in [4usize, 12, 20, good.len() - 3] {
            let mut broken = good.clone();
            broken[corrupt_at] ^= 0x03;
            let mut framer = Framer::new();
            let mut out = ChannelOutputs::default();
            feed_bytes(&mut framer, &broken, &mut out);
            assert!(out.events.is_empty(), "corrupted at {corrupt_at}");
            assert_eq!(out.losses().rejected(), 1, "corrupted at {corrupt_at}");
        }

        let mut chan = channel();
        let mut iq = transmission(&downlink(), RATE);
        for sample in iq.iter_mut().skip(4_000).take(200) {
            *sample = Complex::new(0.0, 0.0);
        }
        let mut out = ChannelOutputs::default();
        chan.process(&iq, &mut out);
        assert!(out.events.is_empty());
        assert_eq!(out.losses().rejected(), 1, "the damaged block");
    }

    #[test]
    fn a_block_that_never_ends_is_counted() {
        let mut bytes = vec![SYN, SYN, SOH];
        bytes.extend([0xC1; 250]);
        let mut framer = Framer::new();
        let mut out = ChannelOutputs::default();
        feed_bytes(&mut framer, &bytes, &mut out);
        assert!(out.events.is_empty());
        assert_eq!(out.losses().rejected(), 1);
        assert_eq!(framer.state, State::Hunt);
    }

    #[test]
    fn a_block_turned_away_allocates_nothing() {
        let mut damaged = synth::acars::block_bytes(&downlink());
        damaged[20] ^= 0x03;
        let unnamed = synth::acars::block_bytes(&Block {
            block_id: '\0',
            ..downlink()
        });
        for (bytes, what) in [
            (damaged, "a damaged block"),
            (unnamed, "a block of no name"),
        ] {
            let mut framer = Framer::new();
            let mut out = ChannelOutputs::default();
            sdrmm_test_support::assert_no_alloc(what, || feed_bytes(&mut framer, &bytes, &mut out));
            assert!(out.events.is_empty(), "{what}");
            assert_eq!(out.losses().rejected(), 1, "{what}");
        }
    }

    #[test]
    fn blocks_that_wait_for_the_rest_grow_nothing() {
        let texts: Vec<String> = (0..80)
            .map(|n| format!("PART {n:03} {}", "x".repeat(200)))
            .collect();
        let tails: Vec<String> = (0..80).map(|n| format!(".N{n:05}")).collect();
        let firsts: Vec<Vec<u8>> = (0..80)
            .flat_map(|n| {
                ["M01A", "M01B", "M01C", "M01D"].map(|seq_no| {
                    synth::acars::block_bytes(&Block {
                        registration: &tails[n],
                        seq_no: Some(seq_no),
                        text: &texts[n],
                        more: true,
                        ..downlink()
                    })
                })
            })
            .collect();
        let mut framer = Framer::new();
        let mut out = ChannelOutputs::default();
        out.events.reserve(1);
        let grown = sdrmm_test_support::measure_growth(|| {
            for block in &firsts {
                feed_bytes(&mut framer, block, &mut out);
                assert_eq!(out.events.len(), 1);
                out.events.clear();
            }
        });
        assert_eq!(grown, 0);
        assert!(
            out.losses().rejected() > 0,
            "the table and the room both filled"
        );
    }

    #[test]
    fn pure_noise_decodes_to_nothing() {
        for seed in [0x1234_5678, 0xdead_beef, 0x0f0f_0f0f] {
            let noise = complex_noise(seed, 0.2, 480_000);
            assert_eq!(decode(&noise), Vec::new(), "seed {seed:#x}");
        }
    }

    #[test]
    fn a_corrupted_block_is_dropped_rather_than_guessed() {
        let mut framer = Framer::new();
        let good = synth::acars::block_bytes(&downlink());
        let mut out = ChannelOutputs::default();
        feed_bytes(&mut framer, &good, &mut out);
        assert_eq!(out.events.len(), 1, "the intact block must decode");

        for corrupt_at in [4usize, 12, 20, good.len() - 3] {
            let mut broken = good.clone();
            broken[corrupt_at] ^= 0x03;
            let mut framer = Framer::new();
            let mut out = ChannelOutputs::default();
            feed_bytes(&mut framer, &broken, &mut out);
            assert!(
                out.events.is_empty(),
                "a block corrupted at {corrupt_at} was accepted"
            );
        }
    }

    fn feed_bytes(framer: &mut Framer, bytes: &[u8], out: &mut ChannelOutputs) {
        feed_soft(framer, bytes, &[], out);
    }

    /// Feeds `bytes` at full confidence, but the bits at `weak` wrong and barely so.
    fn feed_soft(framer: &mut Framer, bytes: &[u8], weak: &[usize], out: &mut ChannelOutputs) {
        for (index, &byte) in bytes.iter().enumerate() {
            for i in 0..8 {
                let level = if (byte >> i) & 1 == 1 { 1.0 } else { -1.0 };
                let bit = index * 8 + i;
                framer.push(
                    if weak.contains(&bit) {
                        -0.1 * level
                    } else {
                        level
                    },
                    out,
                );
            }
        }
    }

    /// The MSK detector's soft bits for `iq`, as the channel reads them.
    fn soft_bits(iq: &[Complex<f32>]) -> Vec<f32> {
        let mut chan = channel();
        let mut envelope: Vec<f32> = iq.iter().map(|s| s.norm_sqr().sqrt()).collect();
        chan.dc.process(&mut envelope);
        let (mut bits, mut soft) = (Vec::new(), Vec::new());
        chan.detector.process_soft(&envelope, &mut bits, &mut soft);
        soft
    }

    /// Blocks heard over `runs` noisy transmissions, from hard bits and from soft bits; every
    /// one must read right.
    fn heard_through_noise(amplitude: f32, runs: u32) -> (usize, usize) {
        let (mut hard, mut soft) = (0, 0);
        let read_right = |out: &ChannelOutputs| {
            out.events.iter().all(|event| {
                event
                    .read::<AcarsMessage>()
                    .is_some_and(|m| m.text == "REPORT ENGINE 1 OK")
            })
        };
        for seed in 0..runs {
            let mut iq = transmission(&downlink(), RATE);
            sdrmm_modem::synth::add_noise(&mut iq, 0x5eed_0000 + seed, amplitude);
            let values = soft_bits(&filtered(&iq));
            let (mut sliced, mut weighed) = (Framer::new(), Framer::new());
            let (mut sliced_out, mut weighed_out) =
                (ChannelOutputs::default(), ChannelOutputs::default());
            for &value in &values {
                sliced.push(value.signum(), &mut sliced_out);
                weighed.push(value, &mut weighed_out);
            }
            assert!(
                read_right(&sliced_out) && read_right(&weighed_out),
                "seed {seed}"
            );
            hard += sliced_out.events.len();
            soft += weighed_out.events.len();
        }
        (hard, soft)
    }

    #[test]
    fn soft_bits_hear_blocks_through_noise_hard_bits_lose() {
        let (hard, soft) = heard_through_noise(1.0, 30);
        assert!(
            soft >= 3 * hard && soft >= 18,
            "hard {hard}, soft {soft} of 30"
        );
    }

    #[test]
    fn weak_wrong_bits_are_mended_against_the_crc() {
        let good = synth::acars::block_bytes(&downlink());
        let soh = good.iter().position(|&byte| byte == SOH).expect("soh");
        for weak in [
            vec![(soh + 4) * 8 + 2],
            vec![(soh + 9) * 8, (soh + 20) * 8 + 5, (soh + 21) * 8 + 5],
        ] {
            let mut framer = Framer::new();
            let mut out = ChannelOutputs::default();
            feed_soft(&mut framer, &good, &weak, &mut out);
            assert_eq!(out.events.len(), 1, "{weak:?}");
            assert_eq!(out.losses().rejected(), 0);
            let message: AcarsMessage = out.events[0].read().expect("acars");
            assert_eq!(message.text, "REPORT ENGINE 1 OK");
        }
    }

    #[test]
    fn ragged_block_splits_decode_identically() {
        let iq = transmission(&downlink(), RATE);
        let whole = decode_blocks(&mut channel(), &iq, &[iq.len()]);
        let ragged = decode_blocks(&mut channel(), &iq, &BLOCKS);
        let single = decode_blocks(&mut channel(), &iq, &[1]);
        assert_eq!(whole.len(), 1);
        assert_eq!(ragged, whole);
        assert_eq!(single, whole);
    }

    #[test]
    fn out_of_range_bandwidth_is_rejected() {
        for bandwidth_hz in [0.0, 3_000.0, f64::NAN, 60_000.0] {
            let p = AcarsParams { bandwidth_hz };
            assert!(
                matches!(
                    sdrmm_decoder::Decoder::filter(
                        &acars_decoder(),
                        &ChannelParams::of(&p).expect("settings")
                    ),
                    Err(ChannelError::InvalidSettings(_))
                ),
                "{bandwidth_hz} must be rejected"
            );
            assert!(matches!(
                AcarsChannel::new(
                    ChannelCtx::at(RATE),
                    settings(ChannelParams::of(&p).expect("settings")),
                ),
                Err(ChannelError::InvalidSettings(_))
            ));
        }
    }

    #[test]
    fn mismatched_params_variant_is_rejected() {
        let mut chan = channel();
        let err = chan.apply(
            settings(ChannelParams::bare("nfm")),
            &mut ChannelOutputs::default(),
        );
        assert!(matches!(err, Err(ChannelError::InvalidSettings(_))));
    }

    #[test]
    fn wrong_input_rate_is_rejected() {
        let built = AcarsChannel::new(
            ChannelCtx::at(8_000.0),
            settings(ChannelParams::new("acars", &AcarsParams::default()).expect("acars settings")),
        );
        assert!(matches!(built, Err(ChannelError::InvalidSettings(_))));
    }
}
