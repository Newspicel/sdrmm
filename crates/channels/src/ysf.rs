use sdrmm_decoder::voice::with_vocoder;
use sdrmm_wire::{AMATEUR_VU, FrameSync, SignalSignature, SyncPulse};
mod model;
#[cfg(any(test, feature = "synth"))]
pub mod synth;
pub use model::*;
use sdrmm_decoder::registry::Native;
use sdrmm_wire::FilterSpec;
use sdrmm_wire::{KindSpec, SettingField};
use std::sync::LazyLock;

use num_complex::Complex;
use sdrmm_dsp::{CyclicCode, Soft, Viterbi5, crc16_msb, word_msb};
use sdrmm_modem::cpm::CpmDemod;
use sdrmm_wire::{
    CallGate, ChannelDescriptor, ChannelSettings, ClickProfile, DecoderEvent, DecoderFamily,
    DvFrame, DvFrameKind, EventKind,
};

use blip25_vocoder::fullrate::{self, frame::decode_frame_soft};
use sdrmm_codec::voice::chip::ChipRate;
use sdrmm_codec::voice::{FullRateFrame, HALF_RATE_SOFT_BITS, MbeDecoder, half_soft_frame};
use sdrmm_decoder::voice::{Speaker, open_chip};
use sdrmm_decoder::{
    Channel, ChannelCtx, ChannelError, ChannelOutputs, NativeChannel, Tally, check_input_rate,
};
use sdrmm_modem::cpm::c4fm::{DibitWindow, c4fm_demod, c4fm_params};

const INPUT_RATE_HZ: f64 = 48_000.0;

const CHANNEL_TAPS: usize = 129;

pub(crate) const BAUD: f64 = 4_800.0;
pub(crate) const DEVIATION_HZ: f64 = 1_944.0;
pub(crate) const RRC_ALPHA: f64 = 0.2;
pub(crate) const BANDWIDTH_HZ: f64 = 12_500.0;

pub(crate) const SYNC: u64 = 0x00D4_71C9_634D;
pub(crate) const SYNC_BITS: u32 = 40;
pub(crate) const SYNC_TOLERANCE: u32 = 6;

const FICH_SYMBOLS: usize = 100;
const FICH_BYTES: usize = 6;
const PAYLOAD_SYMBOLS: usize = 360;
const FRAME_AFTER_SYNC_SYMBOLS: usize = FICH_SYMBOLS + PAYLOAD_SYMBOLS;
const CALLSIGN_LEN: usize = 10;
const DCH_LARGE_DATA_BYTES: usize = 20;
const DCH_SMALL_DATA_BYTES: usize = 10;
const WHITENING: [u8; DCH_LARGE_DATA_BYTES] = [
    0x93, 0xD7, 0x51, 0x21, 0x9C, 0x2F, 0x6C, 0xD0, 0xEF, 0x0F, 0xF8, 0x3D, 0xF1, 0x73, 0x20, 0x94,
    0xED, 0x1E, 0x7C, 0xD8,
];

const VFR_INTERLEAVE: [usize; 144] = [
    0, 24, 48, 72, 96, 120, 25, 1, 73, 49, 121, 97, 2, 26, 50, 74, 98, 122, 27, 3, 75, 51, 123, 99,
    4, 28, 52, 76, 100, 124, 29, 5, 77, 53, 125, 101, 6, 30, 54, 78, 102, 126, 31, 7, 79, 55, 127,
    103, 8, 32, 56, 80, 104, 128, 33, 9, 81, 57, 129, 105, 10, 34, 58, 82, 106, 130, 35, 11, 83,
    59, 131, 107, 12, 36, 60, 84, 108, 132, 37, 13, 85, 61, 133, 109, 14, 38, 62, 86, 110, 134, 39,
    15, 87, 63, 135, 111, 16, 40, 64, 88, 112, 136, 41, 17, 89, 65, 137, 113, 18, 42, 66, 90, 114,
    138, 43, 19, 91, 67, 139, 115, 20, 44, 68, 92, 116, 140, 45, 21, 93, 69, 141, 117, 22, 46, 70,
    94, 118, 142, 47, 23, 95, 71, 143, 119,
];

const VFR_CODE_WIDTHS: [usize; 8] = [23, 23, 23, 23, 15, 15, 15, 7];
const VFR_BITS: usize = 144;

/// Where each transmitted Voice FR bit sits in the Annex H order the IMBE soft decoder reads.
static VFR_ANNEX_H: LazyLock<[usize; VFR_BITS]> = LazyLock::new(|| {
    std::array::from_fn(|sent| {
        let mut offset = VFR_INTERLEAVE[sent];
        let mut code = [0u32; 8];
        for (word, width) in code.iter_mut().zip(VFR_CODE_WIDTHS) {
            if offset < width {
                *word = 1 << (width - 1 - offset);
                break;
            }
            offset -= width;
        }
        let dibits = fullrate::fec::interleave(&code);
        let symbol = dibits
            .iter()
            .position(|&dibit| dibit != 0)
            .unwrap_or_default();
        2 * symbol + usize::from(dibits[symbol] == 1)
    })
});

const VD2_BITS: usize = 104;
const VD2_REPEATED: usize = 27;
const VD2_INFO_BITS: usize = 49;
const VD2_WHITENING: [bool; VD2_BITS] = vd2_whitening();

const fn vd2_whitening() -> [bool; VD2_BITS] {
    let mut pn = [false; VD2_BITS];
    let mut register = 0x1C9u16;
    let mut bit = 0;
    while bit < VD2_BITS {
        pn[bit] = register & 1 != 0;
        let feedback = (register ^ (register >> 4)) & 1;
        register = register >> 1 | feedback << 8;
        bit += 1;
    }
    pn
}

static DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "ysf".to_owned(),
    name: "System Fusion".to_owned(),
    summary: "Yaesu System Fusion voice".to_owned(),
    family: DecoderFamily::DIGITAL_VOICE,
    verification: sdrmm_wire::Verification::OnAir,
    bandwidth_hz: BANDWIDTH_HZ,
    input_rate_hz: INPUT_RATE_HZ,
    has_audio: true,
    emits: vec![EventKind::DV],
    calls: Some(CallGate::Frames),
    click: ClickProfile::Vocoder,
    ..ChannelDescriptor::default()
});

pub struct YsfChannel {
    demod: CpmDemod,
    symbols: Vec<f32>,
    decoder: Decoder,
}

fn dv_frame(kind: DvFrameKind) -> DvFrame {
    DvFrame::new("YSF", kind)
}

fn params(settings: &ChannelSettings) -> Result<YsfParams, ChannelError> {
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

impl NativeChannel for YsfChannel {
    fn descriptor() -> &'static ChannelDescriptor {
        &DESCRIPTOR
    }
    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        check_input_rate(ctx, &DESCRIPTOR)?;
        let port = params(&settings)?.vocoder;
        let mut decoder = Decoder::new();
        decoder.half_vocoder =
            MbeDecoder::half_rate().with_chip(open_chip(port.as_deref(), ChipRate::Half)?);
        decoder.full_vocoder =
            MbeDecoder::full_rate().with_chip(open_chip(port.as_deref(), ChipRate::Full)?);
        Ok(Self {
            demod: c4fm_demod(&c4fm_params(ctx.input_rate, BAUD, DEVIATION_HZ, RRC_ALPHA))
                .holding(ctx.largest_block),
            symbols: ctx.block(),
            decoder,
        })
    }
}

impl Channel for YsfChannel {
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
        self.decoder.half_vocoder.drain(&mut Speaker(out));
        self.decoder.full_vocoder.drain(&mut Speaker(out));
    }
}

struct Decoder {
    window: DibitWindow,
    viterbi: Viterbi5,
    countdown: usize,
    hunting: bool,
    soft: Vec<i16>,
    coded: Vec<i16>,
    reliable: Vec<Soft>,
    info: Vec<bool>,
    last_kind: Option<DvFrameKind>,
    callsigns: Callsigns,
    reported_callsigns: Callsigns,
    voice: Vec<i8>,
    half_vocoder: MbeDecoder,
    full_vocoder: MbeDecoder,
    lost: Tally,
}

impl Decoder {
    fn new() -> Self {
        Self {
            window: DibitWindow::new(FRAME_AFTER_SYNC_SYMBOLS),
            viterbi: Viterbi5::new()
                .holding(PAYLOAD_SYMBOLS / 2)
                .holding_soft_output(FICH_SYMBOLS),
            countdown: 0,
            hunting: true,
            soft: Vec::with_capacity(PAYLOAD_SYMBOLS * 2),
            coded: Vec::with_capacity(PAYLOAD_SYMBOLS),
            reliable: Vec::with_capacity(FICH_SYMBOLS),
            info: Vec::with_capacity(PAYLOAD_SYMBOLS / 2),
            last_kind: None,
            callsigns: Callsigns::default(),
            reported_callsigns: Callsigns::default(),
            voice: Vec::with_capacity(PAYLOAD_SYMBOLS * 2),
            half_vocoder: MbeDecoder::half_rate(),
            full_vocoder: MbeDecoder::full_rate(),
            lost: Tally::default(),
        }
    }

    fn reject(&mut self) {
        self.lost.reject(1);
    }

    fn push(&mut self, symbol: f32, out: &mut ChannelOutputs) {
        self.window.push(symbol);
        if self.countdown > 0 {
            self.countdown -= 1;
            if self.countdown == 0 {
                self.hunting = true;
                if let Some(mut info) = self.fich() {
                    if info.frame.kind == DvFrameKind::Header {
                        self.callsigns = Callsigns::default();
                    }
                    self.signalling(&info);
                    self.voice(&info, out);
                    if info.frame.kind != DvFrameKind::Voice
                        || self.last_kind != Some(DvFrameKind::Voice)
                        || self.callsigns != self.reported_callsigns
                    {
                        self.callsigns.apply(&mut info.frame);
                        out.events.push(DecoderEvent::of(&info.frame.clone()));
                        self.reported_callsigns = self.callsigns.clone();
                    }
                    if info.frame.kind == DvFrameKind::Terminator {
                        self.callsigns = Callsigns::default();
                        self.reported_callsigns = Callsigns::default();
                    }
                    self.last_kind = Some(info.frame.kind);
                }
            }
            return;
        }
        if self.hunting && self.window.sync_distance(SYNC, SYNC_BITS) <= SYNC_TOLERANCE {
            self.window.anchor(SYNC, SYNC_BITS);
            self.hunting = false;
            self.countdown = FRAME_AFTER_SYNC_SYMBOLS;
        }
    }

    fn fich(&mut self) -> Option<FrameInfo> {
        self.window
            .soft_bits(PAYLOAD_SYMBOLS, FICH_SYMBOLS, &mut self.soft);
        fich_order(&self.soft, &mut self.coded);
        let Some((fich, errors)) = fich_bytes(&mut self.viterbi, &self.coded, &mut self.reliable)
        else {
            self.reject();
            return None;
        };

        let frame_type = fich[0] >> 6 & 0x03;
        let kind = match frame_type {
            0 => DvFrameKind::Header,
            2 => DvFrameKind::Terminator,
            _ => DvFrameKind::Voice,
        };
        let mut frame = dv_frame(kind);
        frame.errors_corrected = errors;
        frame.group_call = Some(fich[0] >> 2 & 0x03 != 0x03);
        let data_mode = fich[2] & 0x03;
        frame.opcode = Some(data_mode_name(data_mode).to_owned());
        let dg_id = fich[3] & 0x7F;
        if dg_id != 0 {
            frame.destination = Some(u32::from(dg_id));
        }
        Some(FrameInfo {
            frame,
            callsign_type: fich[0] >> 4 & 0x03,
            frame_number: fich[1] >> 3 & 0x07,
            frame_total: fich[1] & 0x07,
            data_mode,
        })
    }

    fn signalling(&mut self, info: &FrameInfo) {
        if info.callsign_type != 2 {
            return;
        }
        match info.frame.kind {
            DvFrameKind::Header | DvFrameKind::Terminator => {
                if let Some(data) = self.large_data_unit(0) {
                    self.callsigns.learn_pair(&data);
                }
                if let Some(data) = self.large_data_unit(1) {
                    self.callsigns.learn_path(&data);
                }
            }
            DvFrameKind::Voice => match (info.data_mode, info.frame_number) {
                (0 | 1, 0) => {
                    if let Some(data) = self.large_data_unit(0) {
                        self.callsigns.learn_pair(&data);
                    }
                    if info.data_mode == 1
                        && let Some(data) = self.large_data_unit(1)
                    {
                        self.callsigns.learn_path(&data);
                    }
                }
                (0, 1) => {
                    if let Some(data) = self.large_data_unit(0) {
                        self.callsigns.learn_path(&data);
                    }
                }
                (2, 0) => {
                    if let Some(data) = self.small_data_unit() {
                        remember(&mut self.callsigns.destination, &data);
                    }
                }
                (2, 1) => {
                    if let Some(data) = self.small_data_unit() {
                        remember(&mut self.callsigns.source, &data);
                    }
                }
                (2, 2) => {
                    if let Some(data) = self.small_data_unit() {
                        remember(&mut self.callsigns.downlink, &data);
                    }
                }
                (2, 3) => {
                    if let Some(data) = self.small_data_unit() {
                        remember(&mut self.callsigns.uplink, &data);
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    fn large_data_unit(&mut self, lane: usize) -> Option<[u8; DCH_LARGE_DATA_BYTES]> {
        self.window.soft_bits(0, PAYLOAD_SYMBOLS, &mut self.soft);
        self.coded.clear();
        for i in 0..180 {
            let n = 2 * (i / 9) + 40 * (i % 9);
            for bit in n..n + 2 {
                let block = bit / 72;
                let source = block * 144 + lane * 72 + bit % 72;
                self.coded.push(self.soft[source]);
            }
        }
        self.info.clear();
        self.viterbi.decode(&self.coded, &mut self.info);
        let encoded = pack::<22>(&self.info)?;
        let expected = !crc16_msb(0x1021, 0, &encoded[..20]);
        if expected != u16::from_be_bytes([encoded[20], encoded[21]]) {
            self.reject();
            return None;
        }
        Some(std::array::from_fn(|i| encoded[i] ^ WHITENING[i]))
    }

    fn small_data_unit(&mut self) -> Option<[u8; DCH_SMALL_DATA_BYTES]> {
        self.window.soft_bits(0, PAYLOAD_SYMBOLS, &mut self.soft);
        self.coded.clear();
        for i in 0..100 {
            let n = 2 * (i / 5) + 40 * (i % 5);
            for bit in n..n + 2 {
                let block = bit / 40;
                let source = block * 144 + bit % 40;
                self.coded.push(self.soft[source]);
            }
        }
        self.info.clear();
        self.viterbi.decode(&self.coded, &mut self.info);
        let encoded = pack::<12>(&self.info)?;
        let expected = !crc16_msb(0x1021, 0, &encoded[..10]);
        if expected != u16::from_be_bytes([encoded[10], encoded[11]]) {
            self.reject();
            return None;
        }
        Some(std::array::from_fn(|i| encoded[i] ^ WHITENING[i]))
    }

    fn voice(&mut self, info: &FrameInfo, out: &mut ChannelOutputs) {
        let kind = info.frame.kind;
        self.window
            .vocoder_soft_bits(0, PAYLOAD_SYMBOLS, &mut self.voice);
        match info.data_mode {
            0 => {
                if kind != DvFrameKind::Voice {
                    return;
                }
                for block in 0..5 {
                    let start = (block * 72 + 36) * 2;
                    let frame: Option<&[i8; HALF_RATE_SOFT_BITS]> = self
                        .voice
                        .get(start..start + HALF_RATE_SOFT_BITS)
                        .and_then(|frame| frame.try_into().ok());
                    if let Some(frame) = frame {
                        self.half_vocoder
                            .play_half(&half_soft_frame(frame), &mut Speaker(out));
                    }
                }
            }
            2 => {
                if kind != DvFrameKind::Voice {
                    return;
                }
                for block in 0..5 {
                    let start = (block * 72 + 20) * 2;
                    if let Some(sent) = self.voice.get(start..start + VD2_BITS) {
                        self.half_vocoder.decode_half_info(
                            &vd2_info(sent),
                            false,
                            &mut Speaker(out),
                        );
                    }
                }
            }
            3 => {
                if kind != DvFrameKind::Voice {
                    return;
                }
                let (first, count) = voice_fr_frames(info);
                for frame_index in 0..count {
                    let start = (first + frame_index * 72) * 2;
                    self.voice_fr(start, out);
                }
            }
            _ => {}
        }
    }

    fn voice_fr(&mut self, start: usize, out: &mut ChannelOutputs) {
        if let Some(sent) = self.voice.get(start..start + VFR_BITS) {
            self.full_vocoder
                .play_full(&voice_fr_frame(sent), &mut Speaker(out));
        }
    }
}

struct FrameInfo {
    frame: DvFrame,
    callsign_type: u8,
    frame_number: u8,
    frame_total: u8,
    data_mode: u8,
}

/// Where a Voice FR communication frame's IMBE frames start and how many it holds: the first
/// after the header carries CSD3 in its first three blocks, every other one five frames.
fn voice_fr_frames(info: &FrameInfo) -> (usize, usize) {
    if info.frame_number == 0 && info.frame_total == 1 {
        (216, 2)
    } else {
        (0, 5)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Callsigns {
    destination: Option<String>,
    source: Option<String>,
    downlink: Option<String>,
    uplink: Option<String>,
}

impl Callsigns {
    fn learn_pair(&mut self, data: &[u8]) {
        remember(&mut self.destination, &data[..CALLSIGN_LEN]);
        remember(&mut self.source, &data[CALLSIGN_LEN..]);
    }

    fn learn_path(&mut self, data: &[u8]) {
        remember(&mut self.downlink, &data[..CALLSIGN_LEN]);
        remember(&mut self.uplink, &data[CALLSIGN_LEN..]);
    }

    fn apply(&self, frame: &mut DvFrame) {
        frame.destination_call.clone_from(&self.destination);
        frame.source_call.clone_from(&self.source);
        frame.via = match (&self.uplink, &self.downlink) {
            (Some(uplink), Some(downlink)) if uplink != downlink => {
                Some(format!("{uplink} → {downlink}"))
            }
            (Some(uplink), _) => Some(uplink.clone()),
            (_, Some(downlink)) => Some(downlink.clone()),
            _ => None,
        };
    }
}

/// A Voice FR frame, soft decoded: still PN modulated, as the IMBE decoder expects.
fn voice_fr_frame(sent: &[i8]) -> FullRateFrame {
    let mut annex_h = [0i8; VFR_BITS];
    for (&value, &place) in sent.iter().zip(VFR_ANNEX_H.iter()) {
        annex_h[place] = value;
    }
    decode_frame_soft(&annex_h)
}

/// The 49 VD2 information bits: the first 27 sent three times and summed soft, the rest once.
fn vd2_info(sent: &[i8]) -> [bool; VD2_INFO_BITS] {
    let mut soft = [0i16; VD2_BITS];
    for (place, &value) in sent.iter().take(VD2_BITS).enumerate() {
        let target = (place % 4) * 26 + place / 4;
        let value = i16::from(value);
        soft[target] = if VD2_WHITENING[target] { -value } else { value };
    }
    std::array::from_fn(|bit| {
        if bit < VD2_REPEATED {
            soft[bit * 3..bit * 3 + 3].iter().sum::<i16>() > 0
        } else {
            soft[bit + 2 * VD2_REPEATED] > 0
        }
    })
}

fn pack<const N: usize>(bits: &[bool]) -> Option<[u8; N]> {
    if bits.len() < N * 8 {
        return None;
    }
    Some(std::array::from_fn(|byte| {
        word_msb(&bits[byte * 8..byte * 8 + 8]) as u8
    }))
}

fn remember(field: &mut Option<String>, bytes: &[u8]) {
    if let Some(value) = callsign(bytes) {
        *field = Some(value);
    }
}

fn callsign(bytes: &[u8]) -> Option<String> {
    if bytes.len() != CALLSIGN_LEN || bytes.iter().any(|byte| !(0x20..=0x7E).contains(byte)) {
        return None;
    }
    let value = std::str::from_utf8(bytes).ok()?.trim_end();
    (!value.is_empty()).then(|| value.to_owned())
}

fn data_mode_name(dt: u8) -> &'static str {
    match dt {
        0 => "V/D mode 1",
        1 => "data FR mode",
        2 => "V/D mode 2",
        _ => "voice FR mode",
    }
}

fn ysf_signatures() -> Vec<SignalSignature> {
    vec![
        SignalSignature::synced(
            "System Fusion",
            BANDWIDTH_HZ,
            FrameSync {
                symbol_rate_hz: BAUD,
                deviation_hz: DEVIATION_HZ,
                pulse: SyncPulse::C4fm { alpha: RRC_ALPHA },
                bits: SYNC_BITS,
                tolerance: SYNC_TOLERANCE,
                patterns: vec![SYNC],
                min_hits: 1,
            },
        )
        .on(AMATEUR_VU),
    ]
}

/// The FICH's coded bits in the order the convolutional code sent them.
fn fich_order(soft: &[Soft], coded: &mut Vec<Soft>) {
    coded.clear();
    for i in 0..FICH_SYMBOLS {
        let n = 2 * (i / 5) + 40 * (i % 5);
        coded.extend_from_slice(&soft[n..n + 2]);
    }
}

/// The FICH and the decisions repaired: the Viterbi decoder's soft output feeds soft
/// Golay(24,12), so a word it leaves with four weak errors still decodes. The CRC has the last
/// word.
fn fich_bytes(
    viterbi: &mut Viterbi5,
    coded: &[Soft],
    reliable: &mut Vec<Soft>,
) -> Option<([u8; FICH_BYTES], u32)> {
    reliable.clear();
    viterbi.decode_soft_output(coded, reliable);
    let mut errors = 0;
    let mut value = 0u64;
    for word in reliable.as_chunks::<24>().0.iter().take(4) {
        let (info, repaired) = golay_word(word)?;
        errors += repaired;
        value = value << 12 | u64::from(info);
    }
    let fich: [u8; FICH_BYTES] = std::array::from_fn(|i| (value >> (40 - i * 8)) as u8);
    let crc = !crc16_msb(0x1021, 0, &fich[..4]);
    (crc == u16::from_be_bytes([fich[4], fich[5]])).then_some((fich, errors))
}

/// Soft Golay first; where its stricter acceptance refuses a word, the hard decision on the
/// same signs, since the FICH CRC still guards what either decode returns.
fn golay_word(word: &[Soft; 24]) -> Option<(u32, u32)> {
    CyclicCode::GOLAY_24_12.decode_soft(word).or_else(|| {
        let hard = word
            .iter()
            .fold(0u64, |acc, &bit| acc << 1 | u64::from(bit > 0));
        CyclicCode::GOLAY_24_12.decode(hard)
    })
}

pub(crate) fn ysf_decoder() -> Native<YsfParams> {
    let decoder = Native::new::<YsfChannel>(|_| occupied_band())
        .filter(|_| Ok(channel_filter()))
        .signatures(ysf_signatures)
        .form(ysf_form)
        .kinds(ysf_kinds);
    cfg_select! {
        any(test, feature = "synth") => decoder.synth(synth::SIGNALS).recipes(synth::RECIPES),
        _ => decoder,
    }
}

pub(crate) fn ysf_form() -> Vec<SettingField> {
    with_vocoder(Vec::new())
}

fn ysf_kinds() -> Vec<KindSpec> {
    vec![]
}

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests {
    use blip25_vocoder::fullrate;

    use super::*;
    use crate::synth::ysf as tx;
    use sdrmm_codec::voice::testutil::{
        full_rate_frames, half_rate_frames, natural_half_rate_frames,
    };
    use sdrmm_decoder_test_support::frames::{assert_tone_audio, decode, decode_with_audio};
    use sdrmm_decoder_test_support::settings;
    use sdrmm_dsp::{CONFIDENT, math::rng::Rng};

    const FICH_TRIALS: usize = 400;
    const FICH_NOISE: f64 = 0.9;
    use sdrmm_wire::ChannelParams;

    fn channel() -> YsfChannel {
        YsfChannel::new(
            ChannelCtx::at(INPUT_RATE_HZ),
            settings(ChannelParams::new("ysf", &YsfParams::default()).expect("ysf settings")),
        )
        .expect("ysf channel")
    }

    #[test]
    fn decodes_the_frame_information_channel() {
        let fich = tx::Fich::default();
        let iq = tx::transmission(&fich, INPUT_RATE_HZ);
        let frames = decode(&mut channel(), &iq);

        let header = frames.first().expect("a decoded frame");
        assert_eq!(header.mode, "YSF");
        assert_eq!(header.kind, DvFrameKind::Header);
        assert_eq!(header.opcode.as_deref(), Some("V/D mode 2"));
        assert_eq!(header.destination, Some(u32::from(fich.dg_id)));
        assert_eq!(header.errors_corrected, 0);
        assert!(
            frames.iter().any(|f| f.kind == DvFrameKind::Terminator),
            "no terminator: {frames:?}"
        );
    }

    #[test]
    fn a_run_of_identical_frames_is_reported_once() {
        let iq = tx::transmission(&tx::Fich::default(), INPUT_RATE_HZ);
        let frames = decode(&mut channel(), &iq);
        assert_eq!(
            frames
                .iter()
                .filter(|f| f.kind == DvFrameKind::Voice)
                .count(),
            1,
            "{frames:?}"
        );
    }

    #[test]
    fn decodes_callsigns_from_the_data_channel() {
        let fich = tx::Fich::default();
        let call = tx::Call::default();
        let iq = tx::transmission_with_callsigns(&fich, &call, INPUT_RATE_HZ);
        let frames = decode(&mut channel(), &iq);

        let header = frames.first().expect("a decoded frame");
        assert_eq!(
            header.destination_call.as_deref(),
            Some(call.destination.as_str())
        );
        assert_eq!(header.source_call.as_deref(), Some(call.source.as_str()));
        assert_eq!(header.via.as_deref(), Some("DB0XYZ → DB0ABC"));
        assert!(frames.iter().all(|frame| {
            frame.source_call.as_deref() == Some(call.source.as_str())
                && frame.destination_call.as_deref() == Some(call.destination.as_str())
        }));
    }

    #[test]
    fn padded_signalling_units_keep_the_callsigns_already_heard() {
        let fich = tx::Fich::default();
        let call = tx::Call::default();
        let iq = tx::transmission_with_padded_communication(&fich, &call, INPUT_RATE_HZ);
        let frames = decode(&mut channel(), &iq);

        assert!(!frames.is_empty(), "nothing decoded");
        assert!(
            frames.iter().all(|frame| {
                frame.source_call.as_deref() == Some(call.source.as_str())
                    && frame.destination_call.as_deref() == Some(call.destination.as_str())
                    && frame.via.as_deref() == Some("DB0XYZ → DB0ABC")
            }),
            "{frames:?}"
        );
    }

    #[test]
    fn a_transmission_that_opens_on_a_communication_frame_is_built() {
        let fich = tx::Fich {
            frame_type: 1,
            ..tx::Fich::default()
        };
        assert!(!decode(&mut channel(), &tx::transmission(&fich, INPUT_RATE_HZ)).is_empty());
    }

    #[test]
    fn recovers_vd2_callsigns_after_a_missed_header() {
        let fich = tx::Fich::default();
        let call = tx::Call::default();
        let iq = tx::late_entry_transmission(&fich, &call, INPUT_RATE_HZ);
        let frames = decode(&mut channel(), &iq);

        let addressed = frames
            .iter()
            .find(|frame| frame.source_call.is_some())
            .expect("a late-entry source callsign");
        assert_eq!(addressed.kind, DvFrameKind::Voice);
        assert_eq!(
            addressed.destination_call.as_deref(),
            Some(call.destination.as_str())
        );
        assert_eq!(addressed.source_call.as_deref(), Some(call.source.as_str()));
    }

    #[test]
    fn decodes_vd1_ambe_voice() {
        let voice = half_rate_frames(15);
        let fich = tx::Fich {
            data_mode: 0,
            ..tx::Fich::default()
        };
        let iq = tx::transmission_with_voice(&fich, tx::Voice::Vd1(&voice), INPUT_RATE_HZ);
        let (_, audio) = decode_with_audio(&mut channel(), &iq);
        assert_tone_audio(&audio, 15);
    }

    #[test]
    fn decodes_vd2_ambe_voice() {
        let voice = natural_half_rate_frames(15);
        let fich = tx::Fich {
            data_mode: 2,
            ..tx::Fich::default()
        };
        let iq = tx::transmission_with_voice(&fich, tx::Voice::Vd2(&voice), INPUT_RATE_HZ);
        let (_, audio) = decode_with_audio(&mut channel(), &iq);
        assert_tone_audio(&audio, 15);
    }

    #[test]
    fn decodes_voice_fr_imbe() {
        let voice = full_rate_frames(17);
        let fich = tx::Fich {
            data_mode: 3,
            frame_total: 1,
            ..tx::Fich::default()
        };
        let iq = tx::transmission_with_voice(&fich, tx::Voice::FullRate(&voice), INPUT_RATE_HZ);
        let (_, audio) = decode_with_audio(&mut channel(), &iq);
        assert_tone_audio(&audio, 17);
    }

    #[test]
    fn a_voice_fr_header_plays_nothing() {
        let voice = full_rate_frames(30);
        let fich = tx::Fich {
            data_mode: 3,
            ..tx::Fich::default()
        };
        let iq = tx::transmission_with_voice(&fich, tx::Voice::FullRate(&voice), INPUT_RATE_HZ);
        let (_, audio) = decode_with_audio(&mut channel(), &iq);
        assert_tone_audio(&audio, 30);
    }

    #[test]
    fn a_headerless_transmission_takes_no_callsigns_from_the_last() {
        let call = tx::Call::default();
        let mut iq = tx::transmission_with_callsigns(&tx::Fich::default(), &call, INPUT_RATE_HZ);
        let headerless = tx::Fich {
            frame_type: 1,
            ..tx::Fich::default()
        };
        iq.extend(tx::transmission(&headerless, INPUT_RATE_HZ));
        let frames = decode(&mut channel(), &iq);

        let end = frames
            .iter()
            .position(|frame| frame.kind == DvFrameKind::Terminator)
            .expect("a terminator");
        assert!(
            frames[..end]
                .iter()
                .any(|frame| frame.source_call.is_some())
        );
        let next = &frames[end + 1..];
        assert!(
            next.iter().any(|frame| frame.kind == DvFrameKind::Voice),
            "{frames:?}"
        );
        assert!(
            next.iter().all(|frame| {
                frame.source_call.is_none()
                    && frame.destination_call.is_none()
                    && frame.via.is_none()
            }),
            "{frames:?}"
        );
    }

    #[test]
    fn recovers_vd1_and_data_fr_paths_after_a_missed_header() {
        let call = tx::Call::default();
        for data_mode in [0, 1] {
            let fich = tx::Fich {
                data_mode,
                ..tx::Fich::default()
            };
            let iq = tx::late_entry_transmission(&fich, &call, INPUT_RATE_HZ);
            let frames = decode(&mut channel(), &iq);

            let routed = frames
                .iter()
                .find(|frame| frame.via.is_some())
                .unwrap_or_else(|| panic!("mode {data_mode}: no path in {frames:?}"));
            assert_eq!(routed.kind, DvFrameKind::Voice);
            assert_eq!(routed.via.as_deref(), Some("DB0XYZ → DB0ABC"));
            assert_eq!(routed.source_call.as_deref(), Some(call.source.as_str()));
        }
    }

    const VFR_INFO: [u16; 8] = [0x0AB, 0x123, 0x456, 0x789, 0x2AB, 0x155, 0x3C0, 0x55];

    fn voice_fr_sent(info: &[u16; 8]) -> [bool; VFR_BITS] {
        let standard = fullrate::fec::deinterleave(&fullrate::frame::encode_frame(info));
        let mut raw = [false; VFR_BITS];
        let mut offset = 0;
        for (&word, width) in standard.iter().zip(VFR_CODE_WIDTHS) {
            for bit in 0..width {
                raw[offset + bit] = word >> (width - 1 - bit) & 1 == 1;
            }
            offset += width;
        }
        std::array::from_fn(|i| raw[VFR_INTERLEAVE[i]])
    }

    fn vocoder_soft(bits: &[bool]) -> Vec<i8> {
        bits.iter()
            .map(|&bit| if bit { 127 } else { -127 })
            .collect()
    }

    #[test]
    fn voice_fr_bits_land_on_a_permutation_of_annex_h() {
        let mut seen = [false; VFR_BITS];
        for &place in VFR_ANNEX_H.iter() {
            assert!(!std::mem::replace(&mut seen[place], true), "{place} twice");
        }
    }

    #[test]
    fn a_conformant_voice_fr_frame_reaches_the_vocoder_still_pn_modulated() {
        let sent = voice_fr_sent(&VFR_INFO);
        assert_eq!(voice_fr_frame(&vocoder_soft(&sent)).info, VFR_INFO);
    }

    #[test]
    fn voice_fr_rides_out_four_weak_errors_in_its_first_golay_word() {
        let sent = voice_fr_sent(&VFR_INFO);
        let errors: Vec<usize> = (0..VFR_BITS)
            .filter(|&i| VFR_INTERLEAVE[i] < 23)
            .step_by(5)
            .take(4)
            .collect();
        let mut hard = sent;
        let mut weak = vocoder_soft(&sent);
        for &place in &errors {
            hard[place] = !hard[place];
            weak[place] = -weak[place] / 4;
        }
        assert_ne!(voice_fr_frame(&vocoder_soft(&hard)).info, VFR_INFO);
        assert_eq!(voice_fr_frame(&weak).info, VFR_INFO);
    }

    #[test]
    fn vd2_sums_its_three_copies_soft() {
        let info: [bool; VD2_INFO_BITS] = std::array::from_fn(|bit| bit % 3 == 1);
        let sent = tx::vd2_voice(&info);
        assert_eq!(vd2_info(&vocoder_soft(&sent)), info);
        let copies: Vec<usize> = [12, 13]
            .iter()
            .map(|&target| target % 26 * 4 + target / 26)
            .collect();
        let mut hard = sent;
        let mut weak = vocoder_soft(&sent);
        for &place in &copies {
            hard[place] = !hard[place];
            weak[place] = -weak[place] / 4;
        }
        assert_ne!(vd2_info(&vocoder_soft(&hard)), info);
        assert_eq!(vd2_info(&weak), info);
    }

    fn fich_hard(coded: &[Soft]) -> Option<[u8; FICH_BYTES]> {
        let mut info = Vec::new();
        Viterbi5::new().decode(coded, &mut info);
        let mut value = 0u64;
        for word in info.as_chunks::<24>().0.iter().take(4) {
            let word = word.iter().fold(0u64, |acc, &b| acc << 1 | u64::from(b));
            let (data, _) = CyclicCode::GOLAY_24_12.decode(word)?;
            value = value << 12 | u64::from(data);
        }
        let fich: [u8; FICH_BYTES] = std::array::from_fn(|i| (value >> (40 - i * 8)) as u8);
        let crc = !crc16_msb(0x1021, 0, &fich[..4]);
        (crc == u16::from_be_bytes([fich[4], fich[5]])).then_some(fich)
    }

    #[test]
    fn fich_feeds_soft_viterbi_output_to_soft_golay() {
        let sent = tx::fich_bits(&tx::Fich::default());
        let limit = f64::from(CONFIDENT);
        let mut rng = Rng::mixed(5);
        let mut viterbi = Viterbi5::new();
        let (mut coded, mut reliable) = (Vec::new(), Vec::new());
        let clean: Vec<Soft> = sent.iter().map(|&bit| sdrmm_dsp::soft(bit)).collect();
        fich_order(&clean, &mut coded);
        let (expected, _) = fich_bytes(&mut viterbi, &coded, &mut reliable).expect("a clean FICH");
        let (mut soft_only, mut hard_only) = (0, 0);
        for _ in 0..FICH_TRIALS {
            let received: Vec<Soft> = sent
                .iter()
                .map(|&bit| {
                    let clean = if bit { limit } else { -limit };
                    (clean + FICH_NOISE * limit * rng.normal()).clamp(-limit, limit) as Soft
                })
                .collect();
            fich_order(&received, &mut coded);
            let soft = fich_bytes(&mut viterbi, &coded, &mut reliable).map(|(fich, _)| fich);
            let hard = fich_hard(&coded);
            assert!(soft.is_none_or(|fich| fich == expected));
            soft_only += usize::from(soft.is_some() && hard.is_none());
            hard_only += usize::from(hard.is_some() && soft.is_none());
        }
        assert!(
            soft_only > 0 && hard_only == 0,
            "{soft_only} vs {hard_only}"
        );
    }

    #[test]
    fn noise_decodes_to_nothing() {
        let noise = sdrmm_decoder_test_support::complex_noise(21, 0.5, 400_000);
        assert!(decode(&mut channel(), &noise).is_empty());
    }
}
