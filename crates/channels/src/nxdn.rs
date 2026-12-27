use sdrmm_decoder::voice::keys_field;
use sdrmm_decoder::voice::with_vocoder;
use sdrmm_dsp::field_msb;
use sdrmm_wire::{FrameSync, LAND_MOBILE, SignalSignature, SyncPulse};
mod model;
#[cfg(any(test, feature = "synth"))]
pub mod synth;
pub use model::*;
use sdrmm_decoder::registry::Native;
use sdrmm_wire::FilterSpec;
use sdrmm_wire::{Control, KindSpec, SettingField};
use std::sync::LazyLock;

use num_complex::Complex;
use sdrmm_dsp::{
    Viterbi5,
    coding::fec::conv::{CONFIDENT, ERASURE, Soft},
    crc_msb_bits, word_msb,
};
use sdrmm_modem::cpm::CpmDemod;
use sdrmm_wire::VoiceKey;
use sdrmm_wire::{
    CallGate, ChannelDescriptor, ChannelSettings, ClickProfile, CodeStyle, DecoderEvent,
    DecoderFamily, DvFrame, DvFrameKind, EventKind,
};

use sdrmm_codec::voice::chip::ChipRate;
use sdrmm_codec::voice::{HALF_RATE_SOFT_BITS, MbeDecoder, half_soft_frame};
use sdrmm_decoder::voice::{Speaker, open_chip};
use sdrmm_decoder::{
    Channel, ChannelCtx, ChannelError, ChannelOutputs, NativeChannel, check_input_rate,
};
use sdrmm_modem::cpm::c4fm::{DibitWindow, c4fm_demod, c4fm_params, inverted};
pub(crate) mod privacy;
use privacy::{CipherKey, CipherKeys, Privacy};

const INPUT_RATE_HZ: f64 = 48_000.0;

const CHANNEL_TAPS: usize = 129;

pub(crate) const FSW: u64 = 0x000C_DF59;
pub(crate) const FSW_BITS: u32 = 20;
pub(crate) const FSWS: [u64; 2] = [FSW, inverted(FSW, FSW_BITS)];
pub(crate) const SYNC_TOLERANCE: u32 = 2;

const LICH_SYMBOLS: usize = 8;
const FSW_SYMBOLS: usize = FSW_BITS as usize / 2;

const FRAME_SYMBOLS: u64 = 192;
const HELD_RELEASE_SYMBOLS: u64 = FRAME_SYMBOLS * 3;
/// Two superframes: a call not heard for this long is over, whether or not its release was heard.
const CALL_SYMBOLS: u64 = FRAME_SYMBOLS * 8;
const POST_FSW_SYMBOLS: usize = FRAME_SYMBOLS as usize - FSW_SYMBOLS;
const SACCH_SYMBOLS: usize = 30;
const VOICE_START: usize = LICH_SYMBOLS + SACCH_SYMBOLS;
const SACCH_BITS: usize = SACCH_SYMBOLS * 2;
const FACCH_BITS: usize = 144;
const FACCH_INFO_BITS: usize = 80;
const FACCH_FIRST: usize = VOICE_START * 2;
const FACCH_SECOND: usize = FACCH_FIRST + FACCH_BITS;
/// The soft zeros that flush the encoder after a SACCH or FACCH.
const FLUSH_BITS: usize = 8;
const SACCH_MOTHER_BITS: usize = 72;
const FACCH_MOTHER_BITS: usize = 192;
const SACCH_CODED: usize = SACCH_MOTHER_BITS + FLUSH_BITS;
const FACCH_CODED: usize = FACCH_MOTHER_BITS + FLUSH_BITS;

const SACCH_PUNCTURES: [usize; 12] = [5, 11, 17, 23, 29, 35, 41, 47, 53, 59, 65, 71];
const FACCH_PUNCTURES: [usize; 48] = [
    1, 5, 9, 13, 17, 21, 25, 29, 33, 37, 41, 45, 49, 53, 57, 61, 65, 69, 73, 77, 81, 85, 89, 93,
    97, 101, 105, 109, 113, 117, 121, 125, 129, 133, 137, 141, 145, 149, 153, 157, 161, 165, 169,
    173, 177, 181, 185, 189,
];

const L3_VOICE_CALL: u32 = 0x01;
const L3_VOICE_CALL_IV: u32 = 0x03;
const MAX_KEY_ID: u16 = 63;
const VOICE_PER_FRAME: usize = 4;
const L3_TX_RELEASE: u32 = 0x08;
const L3_PROPRIETARY: u32 = 0x3F;
const KENWOOD_ALIAS: u32 = 0x68_8204;
const ALIAS_SEGMENTS: usize = 4;
const ALIAS_CRC_BYTES: usize = 2;

pub(crate) const RRC_ALPHA: f64 = 0.2;

pub(crate) fn shape(bandwidth: NxdnBandwidth) -> (f64, f64, f64) {
    match bandwidth {
        NxdnBandwidth::Narrow => (2_400.0, 1_050.0, 6_250.0),
        NxdnBandwidth::Wide => (4_800.0, 1_944.0, 12_500.0),
    }
}

static DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "nxdn".to_owned(),
    name: "NXDN".to_owned(),
    summary: "NXDN two-way radio voice".to_owned(),
    family: DecoderFamily::DIGITAL_VOICE,
    verification: sdrmm_wire::Verification::OnAir,
    bandwidth_hz: 6_250.0,
    input_rate_hz: INPUT_RATE_HZ,
    has_audio: true,
    emits: vec![EventKind::DV],
    calls: Some(CallGate::Frames),
    click: ClickProfile::Vocoder,
    ..ChannelDescriptor::default()
});

pub struct NxdnChannel {
    demod: CpmDemod,
    symbols: Vec<f32>,
    decoder: Decoder,
    bandwidth: NxdnBandwidth,
    input_rate: f64,
    baud: f64,
}

/// A frame with the fields that take no heap. [`Held::handed_out`] names its mode.
fn dv_frame(kind: DvFrameKind) -> DvFrame {
    DvFrame {
        code_style: CodeStyle::Ran,
        kind,
        ..DvFrame::default()
    }
}

fn params(settings: &ChannelSettings) -> Result<NxdnParams, ChannelError> {
    settings
        .params
        .parse()
        .map_err(ChannelError::InvalidSettings)
}

fn cipher_keys(entries: &[VoiceKey]) -> Result<CipherKeys, ChannelError> {
    entries
        .iter()
        .map(|entry| {
            let key_id = u8::try_from(entry.key_id)
                .ok()
                .filter(|&id| u16::from(id) <= MAX_KEY_ID)
                .ok_or_else(|| {
                    ChannelError::InvalidSettings(format!(
                        "an NXDN key ID is 0 to {MAX_KEY_ID}, got {}",
                        entry.key_id
                    ))
                })?;
            CipherKey::parse(&entry.key)
                .map(|key| (key_id, key))
                .ok_or_else(|| {
                    ChannelError::InvalidSettings(format!(
                        "an NXDN key is up to 4 (scrambler), 16 (DES) or 64 (AES) hex digits, got {:?}",
                        entry.key
                    ))
                })
        })
        .collect()
}

pub(crate) fn occupied_band(p: &NxdnParams) -> (f64, f64) {
    let (_, _, bandwidth) = shape(p.bandwidth);
    (-bandwidth / 2.0, bandwidth / 2.0)
}

pub(crate) fn channel_filter(p: &NxdnParams) -> FilterSpec {
    let (_, _, bandwidth) = shape(p.bandwidth);
    FilterSpec::lowpass(CHANNEL_TAPS, bandwidth / 2.0)
}

impl NativeChannel for NxdnChannel {
    fn descriptor() -> &'static ChannelDescriptor {
        &DESCRIPTOR
    }
    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        check_input_rate(ctx, &DESCRIPTOR)?;
        let p = params(&settings)?;
        let (baud, deviation, _) = shape(p.bandwidth);
        Ok(Self {
            demod: c4fm_demod(&c4fm_params(ctx.input_rate, baud, deviation, RRC_ALPHA))
                .holding(ctx.largest_block),
            symbols: ctx.block(),
            decoder: Decoder::new(
                cipher_keys(&p.keys)?,
                MbeDecoder::half_rate().with_chip(open_chip(p.vocoder.as_deref(), ChipRate::Half)?),
            ),
            bandwidth: p.bandwidth,
            input_rate: ctx.input_rate,
            baud,
        })
    }
}

impl Channel for NxdnChannel {
    fn apply(
        &mut self,
        settings: ChannelSettings,
        _out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        let p = params(&settings)?;
        self.decoder.keys = cipher_keys(&p.keys)?;
        self.decoder.privacy.rekeyed(&self.decoder.keys);
        if p.bandwidth != self.bandwidth {
            let (baud, deviation, _) = shape(p.bandwidth);
            self.demod = c4fm_demod(&c4fm_params(self.input_rate, baud, deviation, RRC_ALPHA));
            self.baud = baud;
            self.decoder.reset();
            self.bandwidth = p.bandwidth;
        }
        Ok(())
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        self.symbols.clear();
        self.demod.process(iq, &mut self.symbols);
        out.symbols
            .c4fm(&self.demod, &self.symbols, self.baud, self.input_rate);
        for &symbol in &self.symbols {
            self.decoder.push(symbol, out);
        }
        self.decoder.vocoder.drain(&mut Speaker(out));
    }
}

struct Decoder {
    window: DibitWindow,
    countdown: usize,
    hunting: bool,
    bits: Vec<bool>,
    last_kind: Option<DvFrameKind>,
    clock: u64,
    held: Option<Held>,
    sync_at: u64,
    /// When the last frame that was kept came.
    kept_at: u64,
    vocoder: MbeDecoder,
    fec: Fec,
    soft: Vec<i16>,
    sacch: SacchAssembler,
    alias: AliasAssembler,
    keys: CipherKeys,
    privacy: Privacy,
    last_quarter: Option<usize>,
    inverted: bool,
    in_run: bool,
}

/// A frame's voice: each vocoder frame's slot (0 to 3) and its soft bits on the vocoder's scale.
#[derive(Clone, Copy)]
struct Voice {
    frames: [(usize, [i8; HALF_RATE_SOFT_BITS]); VOICE_PER_FRAME],
    len: usize,
}

impl Voice {
    const fn new() -> Self {
        Self {
            frames: [(0, [0; HALF_RATE_SOFT_BITS]); VOICE_PER_FRAME],
            len: 0,
        }
    }

    fn push(&mut self, slot: usize, soft: [i8; HALF_RATE_SOFT_BITS]) {
        if let Some(place) = self.frames.get_mut(self.len) {
            *place = (slot, soft);
            self.len += 1;
        }
    }

    fn frames(&self) -> &[(usize, [i8; HALF_RATE_SOFT_BITS])] {
        &self.frames[..self.len]
    }
}

/// What a frame's opcode says, put in words once the frame is handed out.
#[derive(Clone, Copy)]
enum Opcode {
    Channel { rf_channel: u32, outbound: bool },
    VoiceCall,
    VoiceCallIv,
    TransmitRelease,
}

impl Opcode {
    fn text(self) -> String {
        match self {
            Self::Channel {
                rf_channel,
                outbound,
            } => format!(
                "{} {}",
                channel_name(rf_channel),
                if outbound { "outbound" } else { "inbound" }
            ),
            Self::VoiceCall => "voice call".to_owned(),
            Self::VoiceCallIv => "voice call IV".to_owned(),
            Self::TransmitRelease => "transmit release".to_owned(),
        }
    }
}

/// What becomes a held frame's texts once it is handed out, so holding it allocates nothing.
#[derive(Clone, Copy)]
struct Texts {
    opcode: Opcode,
    iv: Option<u64>,
    alias: Option<Alias>,
}

struct Held {
    at: u64,
    /// The frame's fields that take no heap; `texts` fills in the rest.
    frame: DvFrame,
    texts: Texts,
    quarter: Option<usize>,
    voice: Voice,
    confirmed: bool,
    /// Checked parts of the frame that failed their check, booked if the frame is kept.
    failed: u32,
}

impl Held {
    /// The frame as it is handed out, deciphered with `cipher` if with any.
    fn handed_out(&self, cipher: Option<String>) -> DvFrame {
        DvFrame {
            mode: "NXDN".to_owned(),
            opcode: Some(self.texts.opcode.text()),
            message_indicator: self.texts.iv.map(|iv| format!("{iv:016X}")),
            talker_alias: self.texts.alias.map(|alias| alias.text()),
            cipher,
            ..self.frame.clone()
        }
    }
}

impl Decoder {
    fn new(keys: CipherKeys, vocoder: MbeDecoder) -> Self {
        Self {
            window: DibitWindow::new(POST_FSW_SYMBOLS.max(FSW_SYMBOLS)),
            countdown: 0,
            hunting: true,
            bits: Vec::with_capacity(POST_FSW_SYMBOLS * 2),
            last_kind: None,
            clock: 0,
            held: None,
            sync_at: 0,
            kept_at: 0,
            vocoder,
            fec: Fec::new(),
            soft: Vec::with_capacity(POST_FSW_SYMBOLS * 2),
            sacch: SacchAssembler::default(),
            alias: AliasAssembler::default(),
            keys,
            privacy: Privacy::new(),
            last_quarter: None,
            inverted: false,
            in_run: false,
        }
    }

    fn reset(&mut self) {
        self.window.reset();
        self.countdown = 0;
        self.hunting = true;
        self.last_kind = None;
        self.clock = 0;
        self.held = None;
        self.sync_at = 0;
        self.kept_at = 0;
        self.vocoder.reset();
        self.forget_call();
        self.inverted = false;
        self.in_run = false;
    }

    /// Forgets what the call said of itself, so the next one stays muted until it says it is clear.
    fn forget_call(&mut self) {
        self.sacch.reset();
        self.alias = AliasAssembler::default();
        self.privacy.reset();
        self.last_quarter = None;
    }

    fn push(&mut self, symbol: f32, out: &mut ChannelOutputs) {
        self.window.push(symbol);
        self.clock += 1;
        if self.clock == self.kept_at + CALL_SYMBOLS {
            self.forget_call();
        }
        if self.countdown > 0 {
            self.countdown -= 1;
            if self.countdown == 0 {
                self.hunting = true;
                self.held = self.frame();
                if self.held.is_none() && self.in_run {
                    out.reject(1);
                }
            }
            return;
        }
        if self
            .held
            .as_ref()
            .is_some_and(|held| self.clock > held.at + HELD_RELEASE_SYMBOLS)
        {
            self.release(false, out);
            self.in_run = false;
        }
        let Some(fsw) = self.hunting_sync() else {
            return;
        };
        if let Some(held) = &self.held
            && self.clock < held.at + FRAME_SYMBOLS - 1
        {
            return;
        }
        match self.held.as_ref().map(|held| self.clock - held.at) {
            Some(delta) => {
                let cadence = on_cadence(delta);
                if cadence || self.held.as_ref().is_some_and(|held| held.confirmed) {
                    out.reject(frames_missed(delta));
                }
                self.release(cadence, out);
                self.in_run = cadence;
            }
            None => self.in_run = false,
        }
        self.window.anchor(fsw, FSW_BITS);
        self.inverted = fsw != FSW;
        self.hunting = false;
        self.sync_at = self.clock;
        self.countdown = POST_FSW_SYMBOLS;
    }

    fn release(&mut self, trailing_sync_on_cadence: bool, out: &mut ChannelOutputs) {
        let Some(held) = self.held.take() else {
            return;
        };
        if !trailing_sync_on_cadence && !held.confirmed {
            out.reject(1);
            return;
        }
        self.kept_at = held.at;
        out.reject(held.failed);
        self.emit(&held, out);
        if held.voice.frames().is_empty() {
            return;
        }
        if let Some(quarter) = held.quarter {
            if self.last_quarter.is_none_or(|last| quarter <= last) {
                self.privacy.superframe(&self.keys);
            }
            self.last_quarter = Some(quarter);
        }
        for &(slot, soft) in held.voice.frames() {
            let mut frame = half_soft_frame(&soft);
            let playable = match (self.privacy.encrypted(), held.quarter) {
                (Some(false), _) => true,
                (Some(true), Some(quarter)) => self
                    .privacy
                    .decipher(quarter * VOICE_PER_FRAME + slot, &mut frame),
                (Some(true), None) | (None, _) => false,
            };
            if playable {
                self.vocoder.play_half(&frame, &mut Speaker(out));
            } else {
                self.vocoder.mute(&mut Speaker(out));
            }
        }
    }

    fn hunting_sync(&self) -> Option<u64> {
        if !self.hunting {
            return None;
        }
        FSWS.into_iter()
            .find(|&fsw| self.window.sync_distance(fsw, FSW_BITS) <= SYNC_TOLERANCE)
    }

    fn emit(&mut self, held: &Held, out: &mut ChannelOutputs) {
        if matches!(held.frame.kind, DvFrameKind::Voice | DvFrameKind::Control)
            && self.last_kind == Some(held.frame.kind)
            && held.frame.source.is_none()
            && held.texts.alias.is_none()
        {
            return;
        }
        self.last_kind = Some(held.frame.kind);
        let frame = held.handed_out(self.privacy.label(&self.keys));
        out.events.push(DecoderEvent::of(&frame));
    }

    fn frame(&mut self) -> Option<Held> {
        self.window.soft_bits(0, POST_FSW_SYMBOLS, &mut self.soft);
        let mut register = 0xE4u16;
        for symbol in 0..POST_FSW_SYMBOLS {
            let pn = register & 1 != 0;
            let feedback = (register ^ (register >> 4)) & 1;
            register = register >> 1 | feedback << 8;
            if pn != self.inverted {
                self.soft[symbol * 2] = -self.soft[symbol * 2];
            }
        }
        self.bits.clear();
        self.bits.extend(self.soft.iter().map(|&bit| bit > 0));
        let information: [bool; LICH_SYMBOLS] = std::array::from_fn(|i| self.bits[i * 2]);
        if !lich_parity_holds(&information) {
            return None;
        }
        let rf_channel = field_msb(&information, 0, 2);
        let functional = field_msb(&information, 2, 2);
        let outbound = information[6];

        let kind = match functional {
            _ if rf_channel == 0 => DvFrameKind::Control,
            0 => DvFrameKind::Header,
            1 => DvFrameKind::Data,
            _ => DvFrameKind::Voice,
        };
        let mut frame = dv_frame(kind);
        let mut texts = Texts {
            opcode: Opcode::Channel {
                rf_channel,
                outbound,
            },
            iv: None,
            alias: None,
        };
        if kind == DvFrameKind::Control {
            return Some(Held {
                at: self.sync_at,
                frame,
                texts,
                quarter: None,
                voice: Voice::new(),
                confirmed: self.in_run,
                failed: 0,
            });
        }
        let option = field_msb(&information, 4, 2);
        let sacch_start = LICH_SYMBOLS * 2;
        let mut quarter = None;
        let mut failed = 0;
        match decode_sacch(
            &self.soft[sacch_start..sacch_start + SACCH_BITS],
            &mut self.fec,
        ) {
            Some(sacch) => {
                frame.color_code = Some(u16::from(sacch.ran));
                quarter = Some(sacch.quarter());
                if let Some(layer3) = self.sacch.push(sacch) {
                    self.apply_layer3(&mut frame, &mut texts, &layer3);
                }
            }
            None => failed += u32::from(functional != 1),
        }
        let facch_ranges: &[(usize, usize)] = match option {
            0 => &[
                (FACCH_FIRST, FACCH_FIRST + FACCH_BITS),
                (FACCH_SECOND, FACCH_SECOND + FACCH_BITS),
            ],
            1 => &[(FACCH_FIRST, FACCH_FIRST + FACCH_BITS)],
            2 => &[(FACCH_SECOND, FACCH_SECOND + FACCH_BITS)],
            _ => &[],
        };
        let facch = facch_ranges
            .iter()
            .find_map(|&(start, end)| decode_facch(&self.soft[start..end], &mut self.fec));
        match facch {
            Some(layer3) => self.apply_layer3(&mut frame, &mut texts, &layer3),
            None => failed += u32::from(!facch_ranges.is_empty()),
        }
        let mut voice = Voice::new();
        if matches!(functional, 0 | 2) {
            let ranges: &[(usize, usize)] = match option {
                1 => &[(VOICE_START + 72, VOICE_START + 144)],
                2 => &[(VOICE_START, VOICE_START + 72)],
                3 => &[(VOICE_START, VOICE_START + 144)],
                _ => &[],
            };
            for &(start, end) in ranges {
                for frame_start in (start..end).step_by(36) {
                    let at = frame_start * 2;
                    let soft: [i8; HALF_RATE_SOFT_BITS] =
                        std::array::from_fn(|bit| vocoder_soft(self.soft[at + bit]));
                    voice.push((frame_start - VOICE_START) / 36, soft);
                }
            }
        }
        Some(Held {
            at: self.sync_at,
            frame,
            texts,
            quarter,
            voice,
            confirmed: self.in_run,
            failed,
        })
    }

    fn apply_layer3(&mut self, frame: &mut DvFrame, texts: &mut Texts, layer3: &[bool]) {
        if let Some(segment) = alias_segment(layer3) {
            texts.alias = self.alias.push(&segment);
            return;
        }
        match field_msb(layer3, 2, 6) {
            L3_VOICE_CALL => {
                let cipher = field_msb(layer3, 56, 2) as u8;
                let key_id = field_msb(layer3, 58, 6) as u8;
                self.privacy.call(cipher, key_id);
                frame.encrypted = Some(cipher != privacy::CIPHER_CLEAR);
                if cipher != privacy::CIPHER_CLEAR {
                    frame.algorithm_id = Some(cipher);
                    frame.key_id = Some(u16::from(key_id));
                }
            }
            L3_VOICE_CALL_IV if layer3.len() >= 72 => {
                let iv = word_msb(&layer3[8..72]);
                self.privacy.iv(iv);
                texts.iv = Some(iv);
                texts.opcode = Opcode::VoiceCallIv;
            }
            L3_TX_RELEASE => {
                self.privacy.reset();
                self.alias = AliasAssembler::default();
            }
            _ => {}
        }
        apply_call(frame, texts, layer3);
    }
}

/// A soft bit on the vocoder's scale, where full confidence is `i8::MAX`.
fn vocoder_soft(value: Soft) -> i8 {
    let full = i32::from(i8::MAX);
    (i32::from(value) * full / i32::from(CONFIDENT)).clamp(-full, full) as i8
}

fn lich_parity_holds(information: &[bool]) -> bool {
    information[..4]
        .iter()
        .fold(false, |parity, &bit| parity ^ bit)
        == information[7]
}

#[derive(Clone, Copy)]
struct Sacch {
    ran: u8,
    structure: u8,
    data: [bool; 18],
}

impl Sacch {
    /// Which of the superframe's four frames this is, 0 the first.
    fn quarter(&self) -> usize {
        3usize.saturating_sub(usize::from(self.structure))
    }
}

struct SacchAssembler {
    data: [bool; 72],
    received: u8,
}

impl Default for SacchAssembler {
    fn default() -> Self {
        Self {
            data: [false; 72],
            received: 0,
        }
    }
}

impl SacchAssembler {
    fn reset(&mut self) {
        self.received = 0;
        self.data.fill(false);
    }

    fn push(&mut self, sacch: Sacch) -> Option<[bool; 72]> {
        let quarter = sacch.quarter();
        if quarter == 0 {
            self.received = 0;
        }
        self.data[quarter * 18..quarter * 18 + 18].copy_from_slice(&sacch.data);
        self.received |= 1 << quarter;
        if self.received == 0x0f {
            self.received = 0;
            Some(self.data)
        } else {
            None
        }
    }
}

/// The convolutional decoder the SACCH and FACCH share, with the room the longer needs.
struct Fec {
    viterbi: Viterbi5,
    info: Vec<bool>,
}

impl Fec {
    fn new() -> Self {
        Self {
            viterbi: Viterbi5::new().holding(FACCH_CODED / 2),
            info: Vec::with_capacity(FACCH_CODED / 2),
        }
    }

    fn decode(&mut self, coded: &[Soft]) -> &[bool] {
        self.info.clear();
        self.viterbi.decode(coded, &mut self.info);
        &self.info
    }
}

/// `deinterleaved` put back on the mother code: an erasure where `punctures` cut a bit, and
/// the encoder's flush after.
fn depunctured<const CODED: usize>(deinterleaved: &[Soft], punctures: &[usize]) -> [Soft; CODED] {
    let mut coded = [-CONFIDENT; CODED];
    let mut kept = deinterleaved.iter();
    for (i, slot) in coded[..CODED - FLUSH_BITS].iter_mut().enumerate() {
        *slot = if punctures.contains(&i) {
            ERASURE
        } else {
            kept.next().copied().unwrap_or(ERASURE)
        };
    }
    coded
}

fn decode_sacch(channel: &[i16], fec: &mut Fec) -> Option<Sacch> {
    if channel.len() != SACCH_BITS {
        return None;
    }
    let mut deinterleaved = [ERASURE; SACCH_BITS];
    for (i, value) in deinterleaved.iter_mut().enumerate() {
        *value = channel[(i % 12) * 5 + i / 12];
    }
    let coded = depunctured::<SACCH_CODED>(&deinterleaved, &SACCH_PUNCTURES);
    let info = fec.decode(&coded);
    if info.len() < 32
        || crc_msb_bits(0x27, 6, 0x3f, info[..26].iter().copied()) != field_msb(info, 26, 6)
    {
        return None;
    }
    let data = std::array::from_fn(|i| info[8 + i]);
    Some(Sacch {
        structure: field_msb(info, 0, 2) as u8,
        ran: field_msb(info, 2, 6) as u8,
        data,
    })
}

fn decode_facch(channel: &[i16], fec: &mut Fec) -> Option<[bool; FACCH_INFO_BITS]> {
    if channel.len() != FACCH_BITS {
        return None;
    }
    let mut deinterleaved = [ERASURE; FACCH_BITS];
    for (i, value) in deinterleaved.iter_mut().enumerate() {
        *value = channel[(i % 16) * 9 + i / 16];
    }
    let coded = depunctured::<FACCH_CODED>(&deinterleaved, &FACCH_PUNCTURES);
    let info = fec.decode(&coded);
    if info.len() < 92
        || crc_msb_bits(0x080f, 12, 0x0fff, info[..80].iter().copied()) != field_msb(info, 80, 12)
    {
        return None;
    }
    Some(std::array::from_fn(|i| info[i]))
}

struct AliasSegment {
    index: usize,
    total: usize,
    bytes: [u8; 4],
}

#[derive(Default)]
struct AliasAssembler {
    bytes: [u8; ALIAS_SEGMENTS * 4],
    total: usize,
    received: u8,
}

/// A talker alias as it is shown: its printable characters, trimmed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Alias {
    bytes: [u8; ALIAS_SEGMENTS * 4],
    len: usize,
}

impl Alias {
    /// The alias `raw` carries up to its first zero, or none where it shows nothing.
    fn of(raw: &[u8]) -> Option<Self> {
        let mut bytes = [0; ALIAS_SEGMENTS * 4];
        let mut len = 0;
        let shown = raw
            .iter()
            .take_while(|&&byte| byte != 0)
            .filter(|byte| byte.is_ascii_graphic() || **byte == b' ')
            .skip_while(|&&byte| byte == b' ');
        for (place, &byte) in bytes.iter_mut().zip(shown) {
            *place = byte;
            len += 1;
        }
        while len > 0 && bytes[len - 1] == b' ' {
            len -= 1;
        }
        (len > 0).then_some(Self { bytes, len })
    }

    fn text(&self) -> String {
        self.bytes[..self.len]
            .iter()
            .copied()
            .map(char::from)
            .collect()
    }
}

impl AliasAssembler {
    fn push(&mut self, segment: &AliasSegment) -> Option<Alias> {
        if segment.total != self.total {
            *self = Self {
                total: segment.total,
                ..Self::default()
            };
        }
        self.bytes[segment.index * 4..segment.index * 4 + 4].copy_from_slice(&segment.bytes);
        self.received |= 1 << segment.index;
        if self.received != (1 << self.total) - 1 {
            return None;
        }
        self.received = 0;
        Alias::of(&self.bytes[..self.total * 4 - ALIAS_CRC_BYTES])
    }
}

fn alias_segment(layer3: &[bool]) -> Option<AliasSegment> {
    if field_msb(layer3, 2, 6) != L3_PROPRIETARY || field_msb(layer3, 8, 24) != KENWOOD_ALIAS {
        return None;
    }
    let index = field_msb(layer3, 32, 4) as usize;
    let total = field_msb(layer3, 36, 4) as usize;
    if index == 0 || index > total || total > ALIAS_SEGMENTS {
        return None;
    }
    Some(AliasSegment {
        index: index - 1,
        total,
        bytes: std::array::from_fn(|i| field_msb(layer3, 40 + i * 8, 8) as u8),
    })
}

fn apply_call(frame: &mut DvFrame, texts: &mut Texts, layer3: &[bool]) {
    (frame.kind, texts.opcode) = match field_msb(layer3, 2, 6) {
        L3_VOICE_CALL => (frame.kind, Opcode::VoiceCall),
        L3_TX_RELEASE => (DvFrameKind::Terminator, Opcode::TransmitRelease),
        _ => return,
    };
    frame.group_call = Some(!layer3[16]);
    frame.source = Some(field_msb(layer3, 24, 16));
    frame.destination = Some(field_msb(layer3, 40, 16));
}

/// The frames a run passed over between two syncs `delta` symbols apart.
fn frames_missed(delta: u64) -> u32 {
    u32::try_from(((delta + FRAME_SYMBOLS / 2) / FRAME_SYMBOLS).saturating_sub(1))
        .unwrap_or(u32::MAX)
}

fn on_cadence(delta: u64) -> bool {
    let rem = delta % FRAME_SYMBOLS;
    delta > 0 && rem.min(FRAME_SYMBOLS - rem) <= 1
}

fn channel_name(rf_channel: u32) -> &'static str {
    match rf_channel {
        0 => "control channel",
        1 => "traffic channel",
        2 => "direct channel",
        _ => "traffic channel (composite control)",
    }
}

/// Bit errors Signal ID allows in the short frame sync word, tighter than the decoder's own
/// search.
const IDENT_SYNC_TOLERANCE: u32 = 1;

fn nxdn_signature(name: &str, bandwidth: NxdnBandwidth) -> SignalSignature {
    let (baud, deviation_hz, bandwidth_hz) = shape(bandwidth);
    SignalSignature::synced(
        name,
        bandwidth_hz,
        FrameSync {
            symbol_rate_hz: baud,
            deviation_hz,
            pulse: SyncPulse::C4fm { alpha: RRC_ALPHA },
            bits: FSW_BITS,
            tolerance: IDENT_SYNC_TOLERANCE,
            patterns: FSWS.to_vec(),
            min_hits: 2,
        },
    )
    .on(LAND_MOBILE)
}

fn nxdn_signatures() -> Vec<SignalSignature> {
    vec![
        nxdn_signature("NXDN (6.25 kHz)", NxdnBandwidth::Narrow),
        nxdn_signature("NXDN (12.5 kHz)", NxdnBandwidth::Wide),
    ]
}

pub(crate) fn nxdn_decoder() -> Native<NxdnParams> {
    let decoder = Native::new::<NxdnChannel>(occupied_band)
        .filter(|p| Ok(channel_filter(p)))
        .signatures(nxdn_signatures)
        .form(nxdn_form)
        .kinds(nxdn_kinds);
    cfg_select! {
        any(test, feature = "synth") => decoder.synth(synth::SIGNALS),
        _ => decoder,
    }
}

pub(crate) fn nxdn_form() -> Vec<SettingField> {
    with_vocoder(vec![
        SettingField::new("bandwidth", "BW", Control::choice::<NxdnBandwidth>())
            .title("Channel bandwidth"),
        keys_field(
            "Key per key ID: up to 4 hex digits scrambler, 16 DES, 64 AES",
            MAX_KEY_ID,
            "4, 16 or 64 hex digits",
        ),
    ])
}

fn nxdn_kinds() -> Vec<KindSpec> {
    vec![]
}

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth::nxdn as tx;
    use sdrmm_codec::voice::testutil::half_rate_frames;
    use sdrmm_decoder_test_support::frames::{assert_tone_audio, decode, decode_with_audio};
    use sdrmm_decoder_test_support::settings;
    use sdrmm_wire::ChannelParams;

    #[test]
    fn weak_voice_bits_stay_weak_on_the_vocoders_scale() {
        use sdrmm_codec::voice::{AMBE_3600_INTERLEAVE, half_frame, half_rate_code_vectors};
        assert_eq!(vocoder_soft(CONFIDENT), i8::MAX);
        assert_eq!(vocoder_soft(-4 * CONFIDENT), -i8::MAX);
        let air = half_rate_frames(1)[0];
        let clean = half_frame(half_rate_code_vectors(&air, &AMBE_3600_INTERLEAVE)).info;
        let mut soft = air.map(sdrmm_dsp::soft);
        let mut hard = air;
        for place in [0, 4, 8, 12] {
            soft[place] = -soft[place] / 4;
            hard[place] = !hard[place];
        }
        assert_ne!(
            half_frame(half_rate_code_vectors(&hard, &AMBE_3600_INTERLEAVE)).info,
            clean
        );
        assert_eq!(half_soft_frame(&soft.map(vocoder_soft)).info, clean);
    }

    fn channel(bandwidth: NxdnBandwidth) -> NxdnChannel {
        NxdnChannel::new(
            ChannelCtx::at(INPUT_RATE_HZ),
            settings(
                ChannelParams::new(
                    "nxdn",
                    &NxdnParams {
                        bandwidth,
                        ..NxdnParams::default()
                    },
                )
                .expect("nxdn settings"),
            ),
        )
        .expect("nxdn channel")
    }

    fn keyed_channel(keys: Vec<VoiceKey>) -> Result<NxdnChannel, ChannelError> {
        NxdnChannel::new(
            ChannelCtx::at(INPUT_RATE_HZ),
            settings(
                ChannelParams::new(
                    "nxdn",
                    &NxdnParams {
                        keys,
                        ..NxdnParams::default()
                    },
                )
                .expect("nxdn settings"),
            ),
        )
    }

    const KEY_ID: u8 = 1;
    const IV: u64 = 0xABCD_EF12_3456_7890;

    fn key(key_id: u8, key: &str) -> Vec<VoiceKey> {
        vec![VoiceKey {
            key_id: u16::from(key_id),
            key: key.to_owned(),
        }]
    }

    #[test]
    fn keyed_calls_decipher_every_superframe() {
        let voice = half_rate_frames(64);
        for (text, name) in [
            ("0001", "Scrambler"),
            ("ABCDEF0123456789", "DES-OFB"),
            (
                "ABCDEF0123456789CDEF0123456789ABEF0123456789ABCD0123456789ABCDEF",
                "AES-256",
            ),
        ] {
            let iq = tx::keyed_transmission(
                &tx::Shape::default(),
                1,
                KEY_ID,
                text,
                IV,
                &voice,
                INPUT_RATE_HZ,
            );
            let mut channel = keyed_channel(key(KEY_ID, text)).expect("keyed channel");
            let (frames, audio) = decode_with_audio(&mut channel, &iq);
            assert_tone_audio(&audio, 64);
            assert!(
                frames
                    .iter()
                    .any(|frame| frame.cipher.as_deref() == Some(name)),
                "{name} is not named"
            );
        }
    }

    #[test]
    fn a_keyed_call_stays_muted_without_its_key() {
        let voice = half_rate_frames(32);
        let iq = tx::keyed_transmission(
            &tx::Shape::default(),
            1,
            KEY_ID,
            "ABCDEF0123456789",
            IV,
            &voice,
            INPUT_RATE_HZ,
        );
        for keys in [
            key(KEY_ID + 1, "ABCDEF0123456789"),
            key(KEY_ID, "0001"),
            Vec::new(),
        ] {
            let (frames, audio) =
                decode_with_audio(&mut keyed_channel(keys).expect("channel"), &iq);
            assert!(!audio.is_empty());
            assert!(audio.iter().all(|&sample| sample == 0.0));
            assert!(frames.iter().any(|frame| frame.encrypted == Some(true)));
        }
    }

    #[test]
    fn a_keyed_call_joined_late_plays_no_noise() {
        const HEADER_SYMBOLS: usize = 200 + FRAME_SYMBOLS as usize;
        const LEAD_SYMBOLS: usize = 20;
        let iq = tx::keyed_transmission(
            &tx::Shape::default(),
            1,
            KEY_ID,
            "0001",
            IV,
            &half_rate_frames(32),
            INPUT_RATE_HZ,
        );
        let samples_per_symbol = (INPUT_RATE_HZ / 2_400.0) as usize;
        let late = &iq[(HEADER_SYMBOLS - LEAD_SYMBOLS) * samples_per_symbol..];
        let (frames, audio) = decode_with_audio(&mut channel(NxdnBandwidth::Narrow), late);
        assert!(!audio.is_empty());
        assert!(audio.iter().all(|&sample| sample == 0.0));
        assert!(frames.iter().any(|frame| frame.encrypted == Some(true)));
    }

    #[test]
    fn a_clear_call_joined_late_plays_once_it_says_it_is_clear() {
        const MUTED_FRAMES: usize = 3 * VOICE_PER_FRAME;
        let mut iq = tx::late_entry(
            &tx::Shape::default(),
            1,
            &half_rate_frames(32),
            INPUT_RATE_HZ,
        );
        iq.extend(sdrmm_decoder_test_support::complex_noise(
            0x4E58, 0.01, 48_000,
        ));
        let (_, audio) = decode_with_audio(&mut channel(NxdnBandwidth::Narrow), &iq);
        assert_tone_audio(&audio, 32);
        let muted = MUTED_FRAMES * 960;
        assert!(audio[..muted].iter().all(|&sample| sample == 0.0));
        assert!(audio[muted..].iter().any(|&sample| sample != 0.0));
    }

    #[test]
    fn a_keyed_call_after_a_clear_one_whose_release_was_missed_stays_muted() {
        const FRAME_SAMPLES: usize = FRAME_SYMBOLS as usize * 20;
        const HEADER_SAMPLES: usize = (200 + FRAME_SYMBOLS as usize) * 20;
        let voice = half_rate_frames(32);
        let mut clear = tx::late_entry(&tx::Shape::default(), 1, &voice, INPUT_RATE_HZ);
        clear.extend(sdrmm_decoder_test_support::complex_noise(
            0x4E58, 0.01, 48_000,
        ));
        let keyed = tx::keyed_transmission(
            &tx::Shape::default(),
            1,
            KEY_ID,
            "0001",
            IV,
            &voice,
            INPUT_RATE_HZ,
        );
        let mut channel = channel(NxdnBandwidth::Narrow);
        let (_, audio) = decode_with_audio(&mut channel, &clear);
        assert!(audio.iter().any(|&sample| sample != 0.0));
        let late = &keyed[HEADER_SAMPLES + FRAME_SAMPLES / 2..];
        let (frames, audio) = decode_with_audio(&mut channel, late);
        assert!(!audio.is_empty());
        assert!(audio.iter().all(|&sample| sample == 0.0));
        assert!(frames.iter().any(|frame| frame.encrypted == Some(true)));
    }

    #[test]
    fn a_key_out_of_range_is_refused() {
        for keys in [key(KEY_ID, "123456"), key(64, "0001")] {
            assert!(matches!(
                keyed_channel(keys),
                Err(ChannelError::InvalidSettings(_))
            ));
        }
    }

    #[test]
    fn decodes_the_link_information_channel_of_a_traffic_channel() {
        let iq = tx::transmission(&tx::Shape::default(), 1, true, INPUT_RATE_HZ);
        let frames = decode(&mut channel(NxdnBandwidth::Narrow), &iq);
        let first = frames.first().expect("a decoded frame");
        assert_eq!(first.mode, "NXDN");
        assert_eq!(first.kind, DvFrameKind::Header);
        assert_eq!(
            first.opcode.as_deref(),
            Some("traffic channel outbound"),
            "{frames:?}"
        );
    }

    #[test]
    fn decodes_the_twelve_and_a_half_kilohertz_variant() {
        let shape = tx::Shape {
            baud: 4_800.0,
            deviation_hz: 1_944.0,
        };
        let iq = tx::transmission(&shape, 0, false, INPUT_RATE_HZ);
        let frames = decode(&mut channel(NxdnBandwidth::Wide), &iq);
        let control = frames
            .iter()
            .find(|f| f.kind == DvFrameKind::Control)
            .expect("control channel frame");
        assert_eq!(control.opcode.as_deref(), Some("control channel inbound"));
    }

    #[test]
    fn decodes_ehr_voice_to_audio() {
        let encoded = half_rate_frames(20);
        let voice: [[[bool; 72]; 4]; 5] =
            std::array::from_fn(|frame| std::array::from_fn(|slot| encoded[frame * 4 + slot]));
        let iq = tx::transmission_with_voice(&tx::Shape::default(), 1, true, &voice, INPUT_RATE_HZ);
        let (_, audio) = decode_with_audio(&mut channel(NxdnBandwidth::Narrow), &iq);
        assert_tone_audio(&audio, 16);
    }

    #[test]
    fn the_last_voice_frame_of_an_over_still_reaches_the_speaker() {
        let encoded = half_rate_frames(20);
        let voice: [[[bool; 72]; 4]; 5] =
            std::array::from_fn(|frame| std::array::from_fn(|slot| encoded[frame * 4 + slot]));
        let mut iq =
            tx::transmission_with_voice(&tx::Shape::default(), 1, true, &voice, INPUT_RATE_HZ);
        iq.extend(sdrmm_decoder_test_support::complex_noise(
            0x4E58, 0.01, 48_000,
        ));

        let (_, audio) = decode_with_audio(&mut channel(NxdnBandwidth::Narrow), &iq);

        assert_tone_audio(&audio, 20);
    }

    #[test]
    fn a_sync_lost_mid_transmission_does_not_delete_the_frame_before_it() {
        const PREAMBLE_SYMBOLS: usize = 200;
        const JITTER_SYMBOLS: usize = 4;
        let encoded = half_rate_frames(20);
        let voice: [[[bool; 72]; 4]; 5] =
            std::array::from_fn(|frame| std::array::from_fn(|slot| encoded[frame * 4 + slot]));
        let clean =
            tx::transmission_with_voice(&tx::Shape::default(), 1, true, &voice, INPUT_RATE_HZ);
        let samples_per_symbol = (INPUT_RATE_HZ / 2_400.0) as usize;
        let last_sync = (PREAMBLE_SYMBOLS + 5 * FRAME_SYMBOLS as usize) * samples_per_symbol;
        let mut jittered = clean[..last_sync].to_vec();
        jittered.extend(sdrmm_decoder_test_support::complex_noise(
            0x9A17,
            0.01,
            samples_per_symbol * JITTER_SYMBOLS,
        ));
        jittered.extend_from_slice(&clean[last_sync..]);
        jittered.extend(sdrmm_decoder_test_support::complex_noise(
            0x4E58, 0.01, 48_000,
        ));

        let (_, audio) = decode_with_audio(&mut channel(NxdnBandwidth::Narrow), &jittered);

        assert_tone_audio(&audio, 16);
    }

    #[test]
    fn facch_reports_the_call_addresses_and_ran() {
        let iq =
            tx::addressed_transmission(&tx::Shape::default(), 17, 12_345, 234, true, INPUT_RATE_HZ);
        let frames = decode(&mut channel(NxdnBandwidth::Narrow), &iq);
        let header = frames
            .iter()
            .find(|frame| frame.kind == DvFrameKind::Header && frame.source.is_some())
            .expect("FACCH voice-call header");
        assert_eq!(header.color_code, Some(17));
        assert_eq!(header.source, Some(12_345));
        assert_eq!(header.destination, Some(234));
        assert_eq!(header.group_call, Some(true));
        assert_eq!(header.opcode.as_deref(), Some("voice call"));

        let release = frames
            .iter()
            .find(|frame| frame.kind == DvFrameKind::Terminator)
            .expect("FACCH transmit release");
        assert_eq!(
            (release.source, release.destination),
            (Some(12_345), Some(234))
        );
        assert_eq!(release.opcode.as_deref(), Some("transmit release"));
    }

    #[test]
    fn sacch_superframe_supports_late_entry_addressing() {
        let iq =
            tx::addressed_transmission(&tx::Shape::default(), 9, 65_000, 42, false, INPUT_RATE_HZ);
        let frames = decode(&mut channel(NxdnBandwidth::Narrow), &iq);
        let late_entry = frames
            .iter()
            .find(|frame| frame.kind == DvFrameKind::Voice && frame.source == Some(65_000))
            .expect("four assembled SACCH quarters");
        assert_eq!(late_entry.color_code, Some(9));
        assert_eq!(late_entry.destination, Some(42));
        assert_eq!(late_entry.group_call, Some(false));
    }

    #[test]
    fn decodes_the_committed_addressed_iq_fixture() {
        const FIXTURE: &[u8] = include_bytes!("../../../fixtures/nxdn_addressed_48k.sigmf-data");
        let iq: Vec<Complex<f32>> = FIXTURE
            .as_chunks::<8>()
            .0
            .iter()
            .map(|sample| {
                Complex::new(
                    f32::from_le_bytes(sample[..4].try_into().expect("I bytes")),
                    f32::from_le_bytes(sample[4..].try_into().expect("Q bytes")),
                )
            })
            .collect();
        let frames = decode(&mut channel(NxdnBandwidth::Narrow), &iq);
        let addressed = frames
            .iter()
            .find(|frame| frame.source == Some(12_345))
            .expect("fixture FACCH/SACCH addressing");
        assert_eq!(addressed.color_code, Some(17));
        assert_eq!(addressed.destination, Some(234));
        assert_eq!(addressed.group_call, Some(true));
    }

    #[test]
    fn lich_parity_covers_only_the_channel_type_bits() {
        let octet_bits =
            |octet: u8| -> Vec<bool> { (0..8).rev().map(|i| octet >> i & 1 == 1).collect() };
        for octet in [0x02, 0x41, 0xA0, 0xAC, 0xAE, 0x6C] {
            assert!(lich_parity_holds(&octet_bits(octet)), "{octet:#04x}");
            assert!(!lich_parity_holds(&octet_bits(octet ^ 1)), "{octet:#04x}");
        }
    }

    fn spec_symbol(dibit: usize) -> f32 {
        const SPEC_SYMBOL_FOR_DIBIT: [f32; 4] = [1.0, 3.0, -1.0, -3.0];
        SPEC_SYMBOL_FOR_DIBIT[dibit]
    }

    fn message_bits(value: u32, width: usize, out: &mut Vec<bool>) {
        out.extend((0..width).rev().map(|shift| value >> shift & 1 == 1));
    }

    fn convolutional(message: &[bool]) -> Vec<bool> {
        const SPEC_G1: [usize; 3] = [0, 3, 4];
        const SPEC_G2: [usize; 4] = [0, 1, 2, 4];
        let tapped = |step: usize, taps: &[usize]| {
            taps.iter().fold(false, |acc, &delay| {
                acc ^ (step >= delay && message[step - delay])
            })
        };
        (0..message.len())
            .flat_map(|step| [tapped(step, &SPEC_G1), tapped(step, &SPEC_G2)])
            .collect()
    }

    fn erased(first_row: &[u8], second_row: &[u8], coded_bits: usize) -> Vec<usize> {
        let period = first_row.len() * 2;
        (0..coded_bits)
            .filter(|index| {
                let slot = index % period;
                let row = if slot.is_multiple_of(2) {
                    first_row
                } else {
                    second_row
                };
                row[slot / 2] == 0
            })
            .collect()
    }

    fn punctured(coded: &[bool], first_row: &[u8], second_row: &[u8]) -> Vec<bool> {
        let period = first_row.len() * 2;
        coded
            .iter()
            .enumerate()
            .filter(|(index, _)| {
                let slot = index % period;
                let row = if slot.is_multiple_of(2) {
                    first_row
                } else {
                    second_row
                };
                row[slot / 2] == 1
            })
            .map(|(_, &bit)| bit)
            .collect()
    }

    fn interleaved(payload: &[bool], depth: usize) -> Vec<i16> {
        let columns = payload.len() / depth;
        (0..payload.len())
            .map(|slot| payload[(slot % depth) * columns + slot / depth])
            .map(|bit| if bit { CONFIDENT } else { -CONFIDENT })
            .collect()
    }

    #[test]
    fn the_frame_sync_word_matches_the_nxdn_ts_1_a_symbol_table() {
        const SPEC_SYMBOLS: [f32; FSW_SYMBOLS] =
            [-3.0, 1.0, -3.0, 3.0, -3.0, -3.0, 3.0, 3.0, -1.0, 3.0];
        let symbols: [f32; FSW_SYMBOLS] = std::array::from_fn(|i| {
            spec_symbol((FSW >> (FSW_BITS as usize - 2 - i * 2)) as usize & 0b11)
        });
        assert_eq!(symbols, SPEC_SYMBOLS);
    }

    #[test]
    fn the_check_polynomials_match_their_published_check_values() {
        let bits: Vec<bool> = b"123456789"
            .iter()
            .flat_map(|byte| (0..8).rev().map(move |shift| byte >> shift & 1 == 1))
            .collect();
        assert_eq!(crc_msb_bits(0x27, 6, 0x3F, bits.iter().copied()), 0x0D);
        assert_eq!(
            crc_msb_bits(0x80F, 12, 0, bits.iter().copied()).reverse_bits() >> 20,
            0xDAF
        );
    }

    #[test]
    fn the_lich_conformance_vectors_of_nxdn_ts_2_b_name_their_channels() {
        const SPEC_LICH: [(u16, &str); 23] = [
            (0x5D77, "control channel outbound"),
            (0x5F7D, "control channel inbound"),
            (0x577F, "control channel inbound"),
            (0xD5DF, "direct channel inbound"),
            (0x75DF, "traffic channel inbound"),
            (0xD5D7, "direct channel outbound"),
            (0x75D7, "traffic channel outbound"),
            (0xDD7D, "direct channel inbound"),
            (0x7D7D, "traffic channel inbound"),
            (0xDD75, "direct channel outbound"),
            (0x7D75, "traffic channel outbound"),
            (0xD57F, "direct channel inbound"),
            (0x757F, "traffic channel inbound"),
            (0xD577, "direct channel outbound"),
            (0x7577, "traffic channel outbound"),
            (0xDF7F, "direct channel inbound"),
            (0x7F7F, "traffic channel inbound"),
            (0xDF77, "direct channel outbound"),
            (0x7F77, "traffic channel outbound"),
            (0xDFDF, "direct channel inbound"),
            (0x7FDF, "traffic channel inbound"),
            (0xDFD7, "direct channel outbound"),
            (0x7FD7, "traffic channel outbound"),
        ];
        for (scrambled, expected) in SPEC_LICH {
            let mut decoder = Decoder::new(Vec::new(), MbeDecoder::half_rate());
            for position in 0..POST_FSW_SYMBOLS {
                let dibit = if position < LICH_SYMBOLS {
                    (scrambled >> (14 - position * 2)) as usize & 0b11
                } else {
                    0
                };
                decoder.window.push(spec_symbol(dibit));
            }
            let held = decoder.frame().expect("conformant LICH");
            let frame = held.handed_out(None);
            assert_eq!(frame.opcode.as_deref(), Some(expected), "{scrambled:#06X}");
            if expected.starts_with("control channel") {
                assert_eq!(frame.kind, DvFrameKind::Control, "{scrambled:#06X}");
                assert_eq!(held.failed, 0, "{scrambled:#06X}");
                let mut out = ChannelOutputs::default();
                decoder.emit(&held, &mut out);
                decoder.emit(&held, &mut out);
                assert_eq!(out.events.len(), 1, "{scrambled:#06X}");
            }
        }
    }

    #[test]
    fn a_sacch_built_to_the_nxdn_ts_1_a_coding_rules_decodes() {
        const SPEC_FIRST_ROW: [u8; 6] = [1, 1, 1, 1, 1, 1];
        const SPEC_SECOND_ROW: [u8; 6] = [1, 1, 0, 1, 1, 0];
        const SPEC_DEPTH: usize = 5;
        const STRUCTURE: u32 = 0b01;
        const RAN: u32 = 0b10_1010;
        let data: [bool; 18] = std::array::from_fn(|i| i.is_multiple_of(3));

        let mut message = Vec::new();
        message_bits(STRUCTURE, 2, &mut message);
        message_bits(RAN, 6, &mut message);
        message.extend(data);
        let check = crc_msb_bits(0x27, 6, 0x3F, message.iter().copied());
        message_bits(check, 6, &mut message);
        message.extend([false; 4]);

        assert_eq!(
            erased(&SPEC_FIRST_ROW, &SPEC_SECOND_ROW, 72),
            SACCH_PUNCTURES
        );
        let coded = punctured(&convolutional(&message), &SPEC_FIRST_ROW, &SPEC_SECOND_ROW);
        assert_eq!(coded.len(), SACCH_BITS);
        let channel = interleaved(&coded, SPEC_DEPTH);

        let sacch = decode_sacch(&channel, &mut Fec::new()).expect("conformant SACCH");
        assert_eq!(u32::from(sacch.structure), STRUCTURE);
        assert_eq!(u32::from(sacch.ran), RAN);
        assert_eq!(sacch.data, data);

        let mut wrong_check = message.clone();
        wrong_check[26] = !wrong_check[26];
        let broken = interleaved(
            &punctured(
                &convolutional(&wrong_check),
                &SPEC_FIRST_ROW,
                &SPEC_SECOND_ROW,
            ),
            SPEC_DEPTH,
        );
        assert!(decode_sacch(&broken, &mut Fec::new()).is_none());
    }

    #[test]
    fn a_facch1_built_to_the_nxdn_ts_1_a_coding_rules_decodes() {
        const SPEC_FIRST_ROW: [u8; 2] = [1, 1];
        const SPEC_SECOND_ROW: [u8; 2] = [0, 1];
        const SPEC_DEPTH: usize = 9;
        let layer3: [bool; FACCH_INFO_BITS] = std::array::from_fn(|i| i % 5 < 2);

        let mut message = layer3.to_vec();
        let check = crc_msb_bits(0x080F, 12, 0x0FFF, message.iter().copied());
        message_bits(check, 12, &mut message);
        message.extend([false; 4]);

        assert_eq!(
            erased(&SPEC_FIRST_ROW, &SPEC_SECOND_ROW, 192),
            FACCH_PUNCTURES
        );
        let coded = punctured(&convolutional(&message), &SPEC_FIRST_ROW, &SPEC_SECOND_ROW);
        assert_eq!(coded.len(), FACCH_BITS);
        let channel = interleaved(&coded, SPEC_DEPTH);

        assert_eq!(
            decode_facch(&channel, &mut Fec::new()),
            Some(layer3),
            "conformant FACCH1"
        );
    }

    #[test]
    fn decodes_inbound_frames() {
        let iq = tx::transmission(&tx::Shape::default(), 1, false, INPUT_RATE_HZ);
        let frames = decode(&mut channel(NxdnBandwidth::Narrow), &iq);
        assert_eq!(
            frames.first().and_then(|f| f.opcode.as_deref()),
            Some("traffic channel inbound"),
            "{frames:?}"
        );
    }

    #[test]
    fn decodes_inverted_polarity() {
        let iq: Vec<Complex<f32>> =
            tx::addressed_transmission(&tx::Shape::default(), 1, 901, 0, true, INPUT_RATE_HZ)
                .iter()
                .map(Complex::conj)
                .collect();
        let frames = decode(&mut channel(NxdnBandwidth::Narrow), &iq);
        let call = frames
            .iter()
            .find(|frame| frame.source == Some(901))
            .expect("inverted call addressing");
        assert_eq!(call.color_code, Some(1));
        assert_eq!(call.destination, Some(0));
    }

    #[test]
    fn assembles_the_kenwood_talker_alias() {
        let iq = tx::aliased_transmission(&tx::Shape::default(), 1, "REPEATER", INPUT_RATE_HZ);
        let frames = decode(&mut channel(NxdnBandwidth::Narrow), &iq);
        assert!(
            frames
                .iter()
                .any(|frame| frame.talker_alias.as_deref() == Some("REPEATER")),
            "{frames:?}"
        );
    }

    #[test]
    fn noise_decodes_to_nothing() {
        let noise = sdrmm_decoder_test_support::complex_noise(57, 0.5, 400_000);
        assert!(decode(&mut channel(NxdnBandwidth::Narrow), &noise).is_empty());
    }

    fn alias_segments(alias: [u8; 8]) -> [AliasSegment; 3] {
        std::array::from_fn(|index| AliasSegment {
            index,
            total: 3,
            bytes: std::array::from_fn(|i| alias.get(index * 4 + i).copied().unwrap_or(0)),
        })
    }

    #[test]
    fn a_new_talkers_alias_never_mixes_with_the_last() {
        let mut assembler = AliasAssembler::default();
        let first = alias_segments(*b"ALICE123");
        let second = alias_segments(*b"BOBBY456");
        let mut heard = |segment| assembler.push(segment).map(|alias| alias.text());
        let alice: Vec<_> = first.iter().map(&mut heard).collect();
        assert_eq!(alice, [None, None, Some("ALICE123".to_owned())]);
        let bobby: Vec<_> = second.iter().map(&mut heard).collect();
        assert_eq!(bobby, [None, None, Some("BOBBY456".to_owned())]);
    }
}
