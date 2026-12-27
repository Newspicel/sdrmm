use sdrmm_decoder::registry::Native;
use sdrmm_wire::{AMATEUR_VU, FrameSync, SignalSignature, SyncPulse};
use sdrmm_wire::{KindSpec, SettingField};
mod model;
#[cfg(any(test, feature = "synth"))]
pub mod synth;
pub use model::*;
use sdrmm_wire::FilterSpec;
use std::sync::LazyLock;

use num_complex::Complex;
use sdrmm_dsp::{
    CyclicCode, Viterbi5,
    coding::fec::conv::{ERASURE, Soft},
    crc16_msb,
};
use sdrmm_modem::cpm::CpmDemod;
use sdrmm_wire::{
    CallGate, ChannelDescriptor, ChannelSettings, ClickProfile, DecoderEvent, DecoderFamily,
    DvFrame, DvFrameKind, EventKind,
};

use sdrmm_codec::voice::Codec2Decoder;
use sdrmm_decoder::voice::Speaker;
use sdrmm_decoder::{
    Channel, ChannelCtx, ChannelError, ChannelOutputs, NativeChannel, Tally, check_input_rate,
};
use sdrmm_modem::cpm::c4fm::{DibitWindow, c4fm_demod, c4fm_params};

const INPUT_RATE_HZ: f64 = 48_000.0;

const CHANNEL_TAPS: usize = 129;

pub(crate) const BAUD: f64 = 4_800.0;
pub(crate) const DEVIATION_HZ: f64 = 2_400.0;
pub(crate) const RRC_ALPHA: f64 = 0.5;
pub(crate) const BANDWIDTH_HZ: f64 = 9_000.0;

pub(crate) const SYNC_LSF: u64 = 0x55F7;
pub(crate) const SYNC_STREAM: u64 = 0xFF5D;
pub(crate) const SYNC_PACKET: u64 = 0x75FF;
const SYNC_EOT: u64 = 0x555D;
pub(crate) const SYNC_BITS: u32 = 16;
pub(crate) const SYNC_TOLERANCE: u32 = 2;
/// Both phases of the alternating outer symbols that open a transmission.
const PREAMBLES: [u64; 2] = [0x7777, 0xDDDD];

const PAYLOAD_SYMBOLS: usize = 184;
const FRAME_SYMBOLS: u64 = 192;
/// 480 ms without a frame on the 40 ms grid ends a call whose end marker was lost.
const SILENT_SYMBOLS: u64 = 12 * FRAME_SYMBOLS;
const PAYLOAD_BITS: usize = 368;
const LSF_CODED_BITS: usize = 488;
const LSF_BITS: usize = 240;
const LSF_BYTES: usize = LSF_BITS / 8;
/// The destination and the source that open a link setup frame.
const ADDRESS_BYTES: usize = 12;
const STREAM_CODED_BITS: usize = 296;
const STREAM_BITS: usize = 144;

const PUNCTURE_1: [bool; 61] = {
    let mut pattern = [true; 61];
    let mut i = 2;
    while i < 61 {
        pattern[i] = false;
        i += 4;
    }
    pattern
};

const RANDOMIZER: [u8; 46] = [
    0xD6, 0xB5, 0xE2, 0x30, 0x82, 0xFF, 0x84, 0x62, 0xBA, 0x4E, 0x96, 0x90, 0xD8, 0x98, 0xDD, 0x5D,
    0x0C, 0xC8, 0x52, 0x43, 0x91, 0x1D, 0xF8, 0x6E, 0x68, 0x2F, 0x35, 0xDA, 0x14, 0xEA, 0xCD, 0x76,
    0x19, 0x8D, 0xD5, 0x80, 0xD1, 0x33, 0x87, 0x13, 0x57, 0x18, 0x2D, 0x29, 0x78, 0xC3,
];

const CRC_POLY: u16 = 0x5935;
const CRC_INIT: u16 = 0xFFFF;

fn interleave_index(i: usize) -> usize {
    (45 * i + 92 * i * i) % PAYLOAD_BITS
}

const CALLSIGN_ALPHABET: &[u8; 40] = b" ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-/.";

static DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "m17".to_owned(),
    name: "M17".to_owned(),
    summary: "M17 open amateur digital voice".to_owned(),
    family: DecoderFamily::DIGITAL_VOICE,
    verification: sdrmm_wire::Verification::OwnModulator,
    bandwidth_hz: BANDWIDTH_HZ,
    input_rate_hz: INPUT_RATE_HZ,
    has_audio: true,
    emits: vec![EventKind::DV],
    calls: Some(CallGate::Frames),
    click: ClickProfile::Vocoder,
    ..ChannelDescriptor::default()
});

pub struct M17Channel {
    demod: CpmDemod,
    symbols: Vec<f32>,
    decoder: Decoder,
}

fn dv_frame(kind: DvFrameKind) -> DvFrame {
    DvFrame::new("M17", kind)
}

fn params(settings: &ChannelSettings) -> Result<M17Params, ChannelError> {
    settings
        .params
        .parse()
        .map_err(ChannelError::InvalidSettings)
}

pub(crate) fn occupied_band() -> (f64, f64) {
    (-BANDWIDTH_HZ / 2.0, BANDWIDTH_HZ / 2.0)
}

pub(crate) fn channel_filter() -> FilterSpec {
    FilterSpec::lowpass(CHANNEL_TAPS, BANDWIDTH_HZ / 2.0)
}

impl NativeChannel for M17Channel {
    fn descriptor() -> &'static ChannelDescriptor {
        &DESCRIPTOR
    }
    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        check_input_rate(ctx, &DESCRIPTOR)?;
        params(&settings)?;
        Ok(Self {
            demod: c4fm_demod(&c4fm_params(ctx.input_rate, BAUD, DEVIATION_HZ, RRC_ALPHA))
                .holding(ctx.largest_block),
            symbols: ctx.block(),
            decoder: Decoder::new(),
        })
    }
}

impl Channel for M17Channel {
    fn apply(
        &mut self,
        settings: ChannelSettings,
        _out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        params(&settings)?;
        Ok(())
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        self.symbols.clear();
        self.demod.process(iq, &mut self.symbols);
        out.symbols
            .c4fm(&self.demod, &self.symbols, BAUD, INPUT_RATE_HZ);
        for &symbol in &self.symbols {
            self.decoder.push(symbol, out);
        }
        out.book(&mut self.decoder.lost);
    }
}

#[derive(Clone, Copy, PartialEq)]
enum FrameType {
    LinkSetup,
    Stream,
    Packet,
}

struct Decoder {
    window: DibitWindow,
    viterbi: Viterbi5,
    pending: Option<FrameType>,
    countdown: usize,
    soft: Vec<Soft>,
    coded: Vec<Soft>,
    info: Vec<bool>,
    clock: u64,
    last_sync: u64,
    heard_at: u64,
    in_stream: bool,
    addresses: [u8; ADDRESS_BYTES],
    stream_type: Option<u16>,
    late_lsf: [bool; LSF_BITS],
    late_chunks: u8,
    stream_coded: Vec<Soft>,
    stream_info: Vec<bool>,
    vocoder: Codec2Decoder,
    lost: Tally,
}

impl Decoder {
    fn new() -> Self {
        Self {
            window: DibitWindow::new(PAYLOAD_SYMBOLS),
            viterbi: Viterbi5::new().holding(LSF_CODED_BITS / 2),
            pending: None,
            countdown: 0,
            soft: Vec::with_capacity(PAYLOAD_BITS),
            coded: Vec::with_capacity(LSF_CODED_BITS),
            info: Vec::with_capacity(LSF_BITS + 4),
            clock: 0,
            last_sync: 0,
            heard_at: 0,
            in_stream: false,
            addresses: [0; ADDRESS_BYTES],
            stream_type: None,
            late_lsf: [false; LSF_BITS],
            late_chunks: 0,
            stream_coded: Vec::with_capacity(STREAM_CODED_BITS),
            stream_info: Vec::with_capacity(STREAM_BITS + 4),
            vocoder: Codec2Decoder::new(),
            lost: Tally::default(),
        }
    }

    fn push(&mut self, symbol: f32, out: &mut ChannelOutputs) {
        self.window.push(symbol);
        self.clock += 1;
        if self.in_stream && self.clock - self.heard_at > SILENT_SYMBOLS {
            self.end(out);
        }
        if self.countdown > 0 {
            self.countdown -= 1;
            if self.countdown == 0
                && let Some(kind) = self.pending.take()
                && let Some(frame) = self.payload(kind, out)
            {
                out.events.push(DecoderEvent::of(&frame));
            }
            return;
        }
        if self.pending.is_some() {
            return;
        }
        if self.in_stream && self.window.sync_distance(SYNC_EOT, SYNC_BITS) <= SYNC_TOLERANCE {
            self.window.anchor(SYNC_EOT, SYNC_BITS);
            self.end(out);
            return;
        }
        for (sync, kind) in [
            (SYNC_LSF, FrameType::LinkSetup),
            (SYNC_STREAM, FrameType::Stream),
            (SYNC_PACKET, FrameType::Packet),
        ] {
            if self.synced(sync, kind) {
                self.window.anchor(sync, SYNC_BITS);
                self.pending = Some(kind);
                self.countdown = PAYLOAD_SYMBOLS;
                self.keep_time();
                return;
            }
        }
    }

    /// Noise syncs too, but not a frame length after the last sync, so only that keeps a call.
    fn keep_time(&mut self) {
        if (self.clock - self.last_sync).abs_diff(FRAME_SYMBOLS) <= 1 {
            self.heard_at = self.clock;
        }
        self.last_sync = self.clock;
    }

    fn end(&mut self, out: &mut ChannelOutputs) {
        self.in_stream = false;
        self.stream_type = None;
        self.late_chunks = 0;
        out.events
            .push(DecoderEvent::of(&dv_frame(DvFrameKind::Terminator)));
    }

    /// Takes a link setup that passed its check. True where it opens a call: none was running,
    /// or another station sends.
    fn join(&mut self, lsf: &[u8; LSF_BYTES]) -> bool {
        let addresses: [u8; ADDRESS_BYTES] = std::array::from_fn(|i| lsf[i]);
        let opens = !self.in_stream || self.addresses != addresses;
        self.addresses = addresses;
        self.stream_type = Some(u16::from_be_bytes([lsf[12], lsf[13]]));
        self.late_chunks = 0;
        self.in_stream = true;
        self.heard_at = self.clock;
        opens
    }

    /// A sync counts unless the preamble explains it better: inside the preamble, or a stream or
    /// packet sync straight after it, where only a link setup frame may follow.
    fn synced(&self, sync: u64, kind: FrameType) -> bool {
        let distance = self.window.sync_distance(sync, SYNC_BITS);
        let preamble = |back| {
            PREAMBLES
                .iter()
                .map(|&pattern| self.window.distance_before(pattern, SYNC_BITS, back))
                .min()
                .unwrap_or(u32::MAX)
        };
        let symbols = SYNC_BITS / 2;
        distance <= SYNC_TOLERANCE
            && preamble(0) >= distance
            && (kind == FrameType::LinkSetup || preamble(symbols) > SYNC_TOLERANCE)
    }

    fn payload(&mut self, kind: FrameType, out: &mut ChannelOutputs) -> Option<DvFrame> {
        match kind {
            FrameType::LinkSetup => self.link_setup(),
            FrameType::Stream => self.stream(out),
            FrameType::Packet => self.in_stream.then(|| dv_frame(DvFrameKind::Data)),
        }
    }

    fn reject(&mut self) {
        self.lost.reject(1);
    }

    fn link_setup(&mut self) -> Option<DvFrame> {
        self.window.soft_bits(0, PAYLOAD_SYMBOLS, &mut self.soft);
        for (i, value) in self.soft.iter_mut().enumerate() {
            if RANDOMIZER[i / 8] >> (7 - i % 8) & 1 == 1 {
                *value = -*value;
            }
        }
        let mut deinterleaved = [ERASURE; PAYLOAD_BITS];
        for (i, &value) in self.soft.iter().enumerate() {
            deinterleaved[interleave_index(i)] = value;
        }
        self.coded.clear();
        let mut read = 0;
        for i in 0..LSF_CODED_BITS {
            if PUNCTURE_1[i % PUNCTURE_1.len()] {
                self.coded.push(deinterleaved[read]);
                read += 1;
            } else {
                self.coded.push(ERASURE);
            }
        }
        self.info.clear();
        self.viterbi.decode(&self.coded, &mut self.info);

        let mut lsf = [0u8; LSF_BYTES];
        for (i, byte) in lsf.iter_mut().enumerate() {
            *byte = self.info[i * 8..i * 8 + 8]
                .iter()
                .fold(0u8, |acc, &b| acc << 1 | u8::from(b));
        }
        if crc16_msb(CRC_POLY, CRC_INIT, &lsf) != 0 {
            self.reject();
            return None;
        }

        self.join(&lsf);
        Some(frame_from_lsf(&lsf))
    }

    fn stream(&mut self, out: &mut ChannelOutputs) -> Option<DvFrame> {
        self.window.soft_bits(0, PAYLOAD_SYMBOLS, &mut self.soft);
        for (i, value) in self.soft.iter_mut().enumerate() {
            if RANDOMIZER[i / 8] >> (7 - i % 8) & 1 == 1 {
                *value = -*value;
            }
        }
        let mut deinterleaved = [ERASURE; PAYLOAD_BITS];
        for (i, &value) in self.soft.iter().enumerate() {
            deinterleaved[interleave_index(i)] = value;
        }

        let late = self.late_entry(&deinterleaved[..96]);

        self.stream_coded.clear();
        let mut read = 96;
        for i in 0..STREAM_CODED_BITS {
            if i % 12 == 11 {
                self.stream_coded.push(ERASURE);
            } else {
                self.stream_coded.push(deinterleaved[read]);
                read += 1;
            }
        }
        self.stream_info.clear();
        self.viterbi
            .decode(&self.stream_coded, &mut self.stream_info);
        if self.stream_info.len() < STREAM_BITS {
            return late;
        }
        let mut payload = [0u8; 16];
        for (i, &bit) in self.stream_info[16..STREAM_BITS].iter().enumerate() {
            payload[i / 8] |= u8::from(bit) << (7 - i % 8);
        }
        if let Some(stream_type) = self.stream_type {
            let encrypted = stream_type >> 3 & 0b11 != 0;
            match stream_type >> 1 & 0b11 {
                0b10 => self
                    .vocoder
                    .decode_3200(&payload, encrypted, &mut Speaker(out)),
                0b11 => self
                    .vocoder
                    .decode_1600(&payload, encrypted, &mut Speaker(out)),
                _ => {}
            }
        }
        late
    }

    fn late_entry(&mut self, coded: &[Soft]) -> Option<DvFrame> {
        let mut decoded = [false; 48];
        for block in 0..4 {
            let Some((info, _)) =
                CyclicCode::GOLAY_24_12.decode_soft(&coded[block * 24..(block + 1) * 24])
            else {
                self.reject();
                return None;
            };
            for bit in 0..12 {
                decoded[block * 12 + bit] = info >> (11 - bit) & 1 == 1;
            }
        }
        let chunk = decoded[40..43]
            .iter()
            .fold(0u8, |acc, &bit| acc << 1 | u8::from(bit));
        if chunk >= 6 {
            return None;
        }
        self.late_lsf[usize::from(chunk) * 40..usize::from(chunk + 1) * 40]
            .copy_from_slice(&decoded[..40]);
        self.late_chunks |= 1 << chunk;
        if self.late_chunks != 0x3F {
            return None;
        }
        self.late_chunks = 0;
        let mut lsf = [0u8; LSF_BYTES];
        for (i, &bit) in self.late_lsf.iter().enumerate() {
            lsf[i / 8] |= u8::from(bit) << (7 - i % 8);
        }
        if crc16_msb(CRC_POLY, CRC_INIT, &lsf) != 0 {
            self.reject();
            return None;
        }
        self.join(&lsf).then(|| frame_from_lsf(&lsf))
    }
}

fn frame_from_lsf(lsf: &[u8; LSF_BYTES]) -> DvFrame {
    let mut frame = dv_frame(DvFrameKind::Header);
    frame.destination_call = callsign(u64::from_be_bytes([
        0, 0, lsf[0], lsf[1], lsf[2], lsf[3], lsf[4], lsf[5],
    ]));
    frame.source_call = callsign(u64::from_be_bytes([
        0, 0, lsf[6], lsf[7], lsf[8], lsf[9], lsf[10], lsf[11],
    ]));
    let stream_type = u16::from_be_bytes([lsf[12], lsf[13]]);
    frame.group_call = Some(frame.destination_call.as_deref() == Some("ALL"));
    frame.encrypted = Some(stream_type >> 3 & 0b11 != 0);
    frame.opcode = Some(
        if stream_type & 1 == 1 {
            "stream"
        } else {
            "packet"
        }
        .to_owned(),
    );
    frame
}

fn callsign(address: u64) -> Option<String> {
    if address == 0 {
        return None;
    }
    if address == 0xFFFF_FFFF_FFFF {
        return Some("ALL".to_owned());
    }
    if address >= 40u64.pow(9) {
        return None;
    }
    let mut value = address;
    let mut call = Vec::new();
    while value > 0 {
        call.push(CALLSIGN_ALPHABET[(value % 40) as usize]);
        value /= 40;
    }
    String::from_utf8(call).ok().map(|s| s.trim().to_owned())
}

#[cfg(test)]
fn encode_callsign(call: &str) -> u64 {
    if call == "ALL" {
        return 0xFFFF_FFFF_FFFF;
    }
    call.bytes()
        .rev()
        .filter_map(|c| CALLSIGN_ALPHABET.iter().position(|&a| a == c))
        .fold(0u64, |acc, index| acc * 40 + index as u64)
}

fn m17_signatures() -> Vec<SignalSignature> {
    vec![
        SignalSignature::synced(
            "M17",
            BANDWIDTH_HZ,
            FrameSync {
                symbol_rate_hz: BAUD,
                deviation_hz: DEVIATION_HZ,
                pulse: SyncPulse::C4fm { alpha: RRC_ALPHA },
                bits: SYNC_BITS,
                tolerance: 0,
                patterns: vec![SYNC_LSF, SYNC_STREAM, SYNC_PACKET],
                min_hits: 3,
            },
        )
        .on(AMATEUR_VU),
    ]
}

pub(crate) fn m17_decoder() -> Native<M17Params> {
    let decoder = Native::new::<M17Channel>(|_| occupied_band())
        .filter(|_| Ok(channel_filter()))
        .signatures(m17_signatures)
        .form(m17_form)
        .kinds(m17_kinds);
    cfg_select! {
        any(test, feature = "synth") => decoder.synth(synth::SIGNALS).recipes(synth::RECIPES),
        _ => decoder,
    }
}

pub(crate) fn m17_form() -> Vec<SettingField> {
    Vec::new()
}

fn m17_kinds() -> Vec<KindSpec> {
    vec![]
}

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests {
    use codec2::{Codec2, Codec2Mode};

    use super::*;
    use crate::synth::m17 as tx;
    use sdrmm_decoder_test_support::frames::{assert_tone_audio, decode, decode_with_audio};
    use sdrmm_decoder_test_support::settings;
    use sdrmm_wire::ChannelParams;

    fn channel() -> M17Channel {
        M17Channel::new(
            ChannelCtx::at(INPUT_RATE_HZ),
            settings(ChannelParams::new("m17", &M17Params::default()).expect("m17 settings")),
        )
        .expect("m17 channel")
    }

    #[test]
    fn one_wrong_symbol_in_the_preamble_is_no_sync() {
        let mut decoder = Decoder::new();
        let mut out = ChannelOutputs::default();
        let mut symbols = [3.0, -3.0].repeat(16);
        symbols.extend([3.0, 3.0, 3.0, -3.0, 3.0, -3.0, 3.0, -3.0]);
        for symbol in symbols {
            decoder.push(symbol, &mut out);
        }
        assert_eq!(
            decoder.window.sync_distance(SYNC_LSF, SYNC_BITS),
            SYNC_TOLERANCE
        );
        assert!(decoder.pending.is_none());
    }

    #[test]
    fn decodes_the_callsigns_of_a_link_setup_frame() {
        let iq = tx::transmission("ALL", "DL1ABC", INPUT_RATE_HZ);
        let frames = decode(&mut channel(), &iq);

        let lsf = frames.first().expect("a decoded frame");
        assert_eq!(lsf.mode, "M17");
        assert_eq!(lsf.kind, DvFrameKind::Header);
        assert_eq!(lsf.source_call.as_deref(), Some("DL1ABC"));
        assert_eq!(lsf.destination_call.as_deref(), Some("ALL"));
        assert_eq!(lsf.group_call, Some(true));
        assert_eq!(lsf.encrypted, Some(false));
        assert_eq!(lsf.opcode.as_deref(), Some("stream"));
        assert!(
            frames.iter().any(|f| f.kind == DvFrameKind::Terminator),
            "no end of transmission: {frames:?}"
        );
    }

    #[test]
    fn decodes_codec2_stream_audio() {
        let mut encoder = Codec2::new(Codec2Mode::MODE_3200);
        let mut voice = [[0u8; 16]; 8];
        for (radio_frame, payload) in voice.iter_mut().enumerate() {
            for codec_frame in 0..2 {
                let frame = radio_frame * 2 + codec_frame;
                let pcm: [i16; 160] = std::array::from_fn(|i| {
                    let sample = frame * 160 + i;
                    (12_000.0 * (std::f64::consts::TAU * 440.0 * sample as f64 / 8_000.0).sin())
                        as i16
                });
                encoder.encode(&mut payload[codec_frame * 8..codec_frame * 8 + 8], &pcm);
            }
        }
        let iq = tx::transmission_with_voice("ALL", "DL1ABC", &voice, INPUT_RATE_HZ);
        let (_, audio) = decode_with_audio(&mut channel(), &iq);
        assert_tone_audio(&audio, 12);
    }

    #[test]
    fn decodes_codec2_voice_and_data_audio() {
        let mut encoder = Codec2::new(Codec2Mode::MODE_1600);
        let mut payloads = [[0u8; 16]; 8];
        for (frame, payload) in payloads.iter_mut().enumerate() {
            let pcm: [i16; 320] = std::array::from_fn(|i| {
                let sample = frame * 320 + i;
                (12_000.0 * (std::f64::consts::TAU * 440.0 * sample as f64 / 8_000.0).sin()) as i16
            });
            encoder.encode(&mut payload[..8], &pcm);
            payload[8..].fill(frame as u8);
        }
        let iq = tx::transmission_with_voice_data("ALL", "DL1ABC", &payloads, INPUT_RATE_HZ);
        let (_, audio) = decode_with_audio(&mut channel(), &iq);
        assert_tone_audio(&audio, 16);
    }

    #[test]
    fn joins_a_stream_from_lich_late_entry() {
        let iq = tx::late_entry("ALL", "DL1ABC", INPUT_RATE_HZ);
        let frames = decode(&mut channel(), &iq);
        let header = frames
            .iter()
            .find(|frame| frame.kind == DvFrameKind::Header)
            .expect("late-entry link setup");
        assert_eq!(header.source_call.as_deref(), Some("DL1ABC"));
        assert_eq!(header.destination_call.as_deref(), Some("ALL"));
        assert_eq!(
            frames
                .iter()
                .filter(|frame| frame.kind == DvFrameKind::Header)
                .count(),
            1
        );
    }

    /// A call that stops before its end marker: 200 symbols of filler, the preamble, the link
    /// setup and three voice frames.
    fn cut_call(source: &str) -> Vec<Complex<f32>> {
        const SAMPLES_PER_SYMBOL: usize = 10;
        let mut iq = tx::transmission("ALL", source, INPUT_RATE_HZ);
        iq.truncate((200 + 5 * FRAME_SYMBOLS as usize) * SAMPLES_PER_SYMBOL);
        iq
    }

    #[test]
    fn a_call_that_loses_its_end_marker_still_ends() {
        let mut iq = cut_call("DL1ABC");
        iq.extend(std::iter::repeat_n(Complex::new(0.5, 0.0), 48_000));
        let kinds: Vec<DvFrameKind> = decode(&mut channel(), &iq).iter().map(|f| f.kind).collect();
        assert_eq!(kinds, [DvFrameKind::Header, DvFrameKind::Terminator]);
    }

    #[test]
    fn a_new_caller_shows_though_the_last_call_never_ended() {
        let mut iq = cut_call("DL1ABC");
        iq.extend(tx::late_entry("ALL", "DL9XYZ", INPUT_RATE_HZ));
        let callers: Vec<Option<String>> = decode(&mut channel(), &iq)
            .into_iter()
            .filter(|frame| frame.kind == DvFrameKind::Header)
            .map(|frame| frame.source_call)
            .collect();
        assert_eq!(
            callers,
            [Some("DL1ABC".to_owned()), Some("DL9XYZ".to_owned())]
        );
    }

    #[test]
    fn a_lich_word_decodes_four_weak_errors() {
        let chunk = 0x12_3456_789A_u64 << 8 | 2 << 5;
        let coded: Vec<Soft> = (0..4)
            .flat_map(|block| {
                let word =
                    CyclicCode::GOLAY_24_12.encode((chunk >> (36 - 12 * block) & 0xFFF) as u32);
                (0..24)
                    .rev()
                    .map(move |bit| sdrmm_dsp::soft(word >> bit & 1 == 1))
            })
            .collect();
        for (weak, joined) in [(false, 0), (true, 1 << 2)] {
            let mut damaged = coded.clone();
            for place in [1, 7, 12, 22] {
                damaged[place] = if weak {
                    -damaged[place] / 4
                } else {
                    -damaged[place]
                };
            }
            let mut decoder = Decoder::new();
            assert!(decoder.late_entry(&damaged).is_none());
            assert_eq!(decoder.late_chunks, joined);
            assert_eq!(decoder.lost.rejected(), u32::from(!weak));
        }
    }

    #[test]
    fn decodes_a_call_between_two_stations() {
        let iq = tx::transmission("DL9XYZ", "M0ABC", INPUT_RATE_HZ);
        let frames = decode(&mut channel(), &iq);
        let lsf = frames.first().expect("a decoded frame");
        assert_eq!(lsf.destination_call.as_deref(), Some("DL9XYZ"));
        assert_eq!(lsf.source_call.as_deref(), Some("M0ABC"));
        assert_eq!(lsf.group_call, Some(false));
    }

    #[test]
    fn callsigns_round_trip_through_base_40() {
        for call in ["DL1ABC", "M0ABC", "SP5WWP", "N0CALL", "ALL"] {
            assert_eq!(callsign(encode_callsign(call)).as_deref(), Some(call));
        }
    }

    const SPEC_SYMBOL_FOR_DIBIT: [f32; 4] = [1.0, 3.0, -1.0, -3.0];

    fn spec_symbols(sync: u64) -> [f32; 8] {
        std::array::from_fn(|i| SPEC_SYMBOL_FOR_DIBIT[(sync >> (14 - i * 2)) as usize & 0b11])
    }

    #[test]
    fn the_checksum_matches_the_m17_specification_test_vectors() {
        let every_byte: [u8; 256] = std::array::from_fn(|i| i as u8);
        for (message, expected) in [
            (&b""[..], 0xFFFF),
            (&b"A"[..], 0x206E),
            (&b"123456789"[..], 0x772B),
            (&every_byte[..], 0x1C31),
        ] {
            assert_eq!(crc16_msb(CRC_POLY, CRC_INIT, message), expected);
        }
    }

    #[test]
    fn the_dibit_symbol_map_matches_the_m17_specification_byte_example() {
        assert_eq!(
            sdrmm_modem::cpm::c4fm::dibit_mapping().levels(),
            &SPEC_SYMBOL_FOR_DIBIT[..]
        );
        assert_eq!(
            spec_symbols(0xB400),
            [-1.0, -3.0, 3.0, 1.0, 1.0, 1.0, 1.0, 1.0]
        );
    }

    #[test]
    fn the_sync_bursts_match_the_m17_specification_symbol_table() {
        assert_eq!(
            spec_symbols(SYNC_LSF),
            [3.0, 3.0, 3.0, 3.0, -3.0, -3.0, 3.0, -3.0]
        );
        assert_eq!(
            spec_symbols(SYNC_STREAM),
            [-3.0, -3.0, -3.0, -3.0, 3.0, 3.0, -3.0, 3.0]
        );
        assert_eq!(
            spec_symbols(SYNC_PACKET),
            [3.0, -3.0, 3.0, 3.0, -3.0, -3.0, -3.0, -3.0]
        );
        assert_eq!(
            spec_symbols(SYNC_EOT),
            [3.0, 3.0, 3.0, 3.0, 3.0, 3.0, -3.0, 3.0]
        );
    }

    #[test]
    #[expect(
        clippy::naive_bytecount,
        reason = "short const table, no bytecount crate"
    )]
    fn the_puncture_pattern_matches_the_m17_specification_linearized_p1() {
        const SPEC_P1: [u8; 61] = [
            1, 1, 0, 1, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1, 0, 1, 1,
            1, 0, 1, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1,
            0, 1, 1,
        ];
        assert_eq!(SPEC_P1.iter().filter(|&&kept| kept == 1).count(), 46);
        for (index, &kept) in SPEC_P1.iter().enumerate() {
            assert_eq!(PUNCTURE_1[index], kept == 1, "P1 entry {index}");
        }
    }

    #[test]
    fn the_interleaver_matches_the_m17_specification_qpp_table() {
        const SPEC_QPP: [(usize, usize); 40] = [
            (0, 0),
            (1, 137),
            (2, 90),
            (3, 227),
            (4, 180),
            (5, 317),
            (6, 270),
            (7, 39),
            (8, 360),
            (9, 129),
            (92, 92),
            (93, 229),
            (94, 182),
            (95, 319),
            (96, 272),
            (97, 41),
            (98, 362),
            (99, 131),
            (100, 84),
            (101, 221),
            (184, 184),
            (185, 321),
            (186, 274),
            (187, 43),
            (188, 364),
            (189, 133),
            (190, 86),
            (191, 223),
            (192, 176),
            (193, 313),
            (276, 276),
            (277, 45),
            (278, 366),
            (279, 135),
            (280, 88),
            (281, 225),
            (282, 178),
            (283, 315),
            (284, 268),
            (285, 37),
        ];
        for (input, output) in SPEC_QPP {
            assert_eq!(interleave_index(input), output, "QPP input {input}");
        }
        let mut reached = [false; PAYLOAD_BITS];
        for input in 0..PAYLOAD_BITS {
            assert!(
                !std::mem::replace(&mut reached[interleave_index(input)], true),
                "QPP input {input} collides"
            );
        }
    }

    #[test]
    fn callsign_encoding_matches_the_m17_specification_address_map() {
        const SPEC_AB1CD: u64 = 0x9F_DD51;
        const SPEC_LAST_STANDARD: u64 = 0xEE6B_27FF_FFFF;
        const SPEC_FIRST_EXTENDED: u64 = 0xEE6B_2800_0000;
        const SPEC_BROADCAST: u64 = 0xFFFF_FFFF_FFFF;
        assert_eq!(encode_callsign("AB1CD"), SPEC_AB1CD);
        assert_eq!(callsign(SPEC_AB1CD).as_deref(), Some("AB1CD"));
        assert_eq!(callsign(1).as_deref(), Some("A"));
        assert_eq!(callsign(SPEC_LAST_STANDARD).as_deref(), Some("........."));
        assert_eq!(callsign(SPEC_FIRST_EXTENDED), None);
        assert_eq!(callsign(0), None);
        assert_eq!(callsign(SPEC_BROADCAST).as_deref(), Some("ALL"));
    }

    #[test]
    fn noise_decodes_to_nothing() {
        let noise = sdrmm_decoder_test_support::complex_noise(45, 0.5, 400_000);
        assert!(decode(&mut channel(), &noise).is_empty());
    }
}
