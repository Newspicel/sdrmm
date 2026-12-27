use sdrmm_decoder::registry::Native;
use sdrmm_decoder::voice::{keys_field, with_vocoder};
use sdrmm_wire::{FrameSync, LAND_MOBILE, SignalSignature, SyncPulse};
use sdrmm_wire::{KindSpec, SettingField, VoiceKey};
mod model;
#[cfg(any(test, feature = "synth"))]
pub mod synth;
pub use model::*;
use sdrmm_crypto::hex_bits;
use sdrmm_wire::FilterSpec;
use std::sync::LazyLock;

use blip25_vocoder::fullrate::frame::decode_frame_soft;
use num_complex::Complex;
use sdrmm_dsp::{
    CyclicCode, ParityCode, Permutation, ReedSolomon, Soft, TrellisCode, crc16_msb, word_msb,
};
use sdrmm_modem::cpm::CpmDemod;
use sdrmm_wire::{
    CallGate, ChannelDescriptor, ChannelSettings, ClickProfile, CodeStyle, DecoderEvent,
    DecoderFamily, DvFrame, DvFrameKind, EventKind, Vendor,
};

use sdrmm_codec::voice::MbeDecoder;
use sdrmm_codec::voice::chip::ChipRate;
use sdrmm_decoder::voice::{Speaker, open_chip};
use sdrmm_decoder::{
    Channel, ChannelCtx, ChannelError, ChannelOutputs, NativeChannel, Tally, check_input_rate,
};
use sdrmm_modem::cpm::c4fm::{DibitWindow, c4fm_demod, c4fm_params};
pub(crate) mod phase2;
pub(crate) mod privacy;
pub(crate) mod trunk;
pub(crate) use phase2::p25p2_decoder;
pub use phase2::{P25p2Channel, P25p2Params, P25p2Slots};
use privacy::{ALGORITHM_CLEAR, CipherKey, CipherKeys, Privacy};

const INPUT_RATE_HZ: f64 = 48_000.0;

const CHANNEL_TAPS: usize = 129;

pub(crate) const BAUD: f64 = 4_800.0;
pub(crate) const DEVIATION_HZ: f64 = 1_944.0;
pub(crate) const RRC_ALPHA: f64 = 0.2;
pub(crate) const BANDWIDTH_HZ: f64 = 12_500.0;

pub(crate) const SYNC: u64 = 0x5575_F5FF_77FF;
pub(crate) const SYNC_BITS: u32 = 48;
pub(crate) const SYNC_TOLERANCE: u32 = 4;

/// The shortened RS(63) codes over GF(64) built on x^6 + x + 1, roots from x.
pub(crate) fn reed_solomon(parity: usize) -> ReedSolomon {
    ReedSolomon::with_field(6, 0x43, 1, parity)
}

/// RS(24,12,13) for link control.
static RS_LINK_CONTROL: LazyLock<ReedSolomon> = LazyLock::new(|| reed_solomon(12));
/// RS(24,16,9) for encryption sync.
static RS_ENCRYPTION_SYNC: LazyLock<ReedSolomon> = LazyLock::new(|| reed_solomon(8));
/// RS(36,20,17) for the header.
static RS_HEADER: LazyLock<ReedSolomon> = LazyLock::new(|| reed_solomon(16));

/// Builds the codes and the interleaver a channel reads with, so no data unit builds one on
/// the DSP thread.
fn prepare() {
    LazyLock::force(&RS_LINK_CONTROL);
    LazyLock::force(&RS_ENCRYPTION_SYNC);
    LazyLock::force(&RS_HEADER);
    LazyLock::force(&DATA_ORDER);
}

const STATUS_START: usize = 70;
const STATUS_STRIDE: usize = 72;

const NID_BITS: usize = 64;
const NID_SYMBOLS: usize = usize::midpoint(NID_BITS, 2);
const NID_ROUND_OUT_BIT: u64 = 1;
const MAX_FRAME_BITS: usize = 1_728;
const MAX_FRAME_SYMBOLS: usize = MAX_FRAME_BITS / 2;

const IMBE_OFFSETS: [usize; 9] = [0, 72, 164, 256, 348, 440, 532, 624, 712];
const IMBE_PER_LDU: usize = IMBE_OFFSETS.len();
const IMBE_BITS: usize = 144;
const BODY_START: usize = SYNC_BITS as usize + NID_BITS;
const IMBE_SPANS: [(usize, usize); 9] = imbe_spans();
const TSBK_BITS: usize = 196;
const TSBKS_PER_TSDU: usize = 3;
const TSBK_ENDS: [usize; TSBKS_PER_TSDU] = tsbk_ends();
/// Where a packet header's blocks-to-follow count sits, after the full-message flag of octet 6.
const PDU_BLOCKS_TO_FOLLOW: std::ops::Range<usize> = 49..56;

const DUID_HEADER: u8 = 0x0;
const DUID_TERMINATOR: u8 = 0x3;
const DUID_LDU1: u8 = 0x5;
const DUID_TSDU: u8 = 0x7;
const DUID_LDU2: u8 = 0xA;
const DUID_PDU: u8 = 0xC;
const DUID_TERMINATOR_LC: u8 = 0xF;

static DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "p25".to_owned(),
    name: "P25 Phase 1".to_owned(),
    summary: "P25 public safety voice".to_owned(),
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

pub struct P25Channel {
    demod: CpmDemod,
    symbols: Vec<f32>,
    decoder: Decoder,
}

fn dv_frame(kind: DvFrameKind) -> DvFrame {
    DvFrame {
        code_style: CodeStyle::Nac,
        ..DvFrame::new("P25", kind)
    }
}

fn params(settings: &ChannelSettings) -> Result<P25Params, ChannelError> {
    settings
        .params
        .parse()
        .map_err(ChannelError::InvalidSettings)
}

fn cipher_keys(entries: &[VoiceKey]) -> Result<CipherKeys, ChannelError> {
    entries
        .iter()
        .map(|entry| {
            CipherKey::parse(&entry.key)
                .map(|key| (entry.key_id, key))
                .ok_or_else(|| {
                    ChannelError::InvalidSettings(format!(
                        "a P25 key is 10 (ADP), 16 (DES), 32 or 64 (AES) hex digits, got {:?}",
                        entry.key
                    ))
                })
        })
        .collect()
}

pub(crate) fn occupied_band() -> (f64, f64) {
    (-BANDWIDTH_HZ / 2.0, BANDWIDTH_HZ / 2.0)
}

pub(crate) fn channel_filter() -> FilterSpec {
    FilterSpec::lowpass(CHANNEL_TAPS, BANDWIDTH_HZ / 2.0)
}

impl NativeChannel for P25Channel {
    fn descriptor() -> &'static ChannelDescriptor {
        &DESCRIPTOR
    }
    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        check_input_rate(ctx, &DESCRIPTOR)?;
        let params = params(&settings)?;
        let keys = cipher_keys(&params.keys)?;
        prepare();
        let vocoder = MbeDecoder::full_rate()
            .with_chip(open_chip(params.vocoder.as_deref(), ChipRate::Full)?);
        Ok(Self {
            demod: c4fm_demod(&c4fm_params(ctx.input_rate, BAUD, DEVIATION_HZ, RRC_ALPHA))
                .holding(ctx.largest_block),
            symbols: ctx.block(),
            decoder: Decoder::new(keys, vocoder),
        })
    }
}

impl Channel for P25Channel {
    fn apply(
        &mut self,
        settings: ChannelSettings,
        _out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        self.decoder.keys = cipher_keys(&params(&settings)?.keys)?;
        self.decoder.privacy.rekeyed(&self.decoder.keys);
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
        self.decoder.vocoder.drain(&mut Speaker(out));
    }
}

struct Decoder {
    window: DibitWindow,
    countdown: usize,
    hunting: bool,
    soft: Vec<Soft>,
    vocoder_soft: Vec<i8>,
    last_duid: Option<u8>,
    pending_duid: Option<u8>,
    pending_nac: u16,
    pending_errors: u32,
    next_imbe: usize,
    next_tsbk: usize,
    /// Symbols the pending data unit spans from its sync on.
    unit_symbols: usize,
    encryption: Option<bool>,
    keys: CipherKeys,
    privacy: Privacy,
    vocoder: MbeDecoder,
    logical: Vec<Soft>,
    lost: Tally,
    bands: trunk::BandPlan,
}

impl Decoder {
    fn new(keys: CipherKeys, vocoder: MbeDecoder) -> Self {
        Self {
            window: DibitWindow::new(MAX_FRAME_SYMBOLS),
            countdown: 0,
            hunting: true,
            soft: Vec::with_capacity(MAX_FRAME_BITS),
            vocoder_soft: Vec::with_capacity(MAX_FRAME_BITS),
            last_duid: None,
            pending_duid: None,
            pending_nac: 0,
            pending_errors: 0,
            next_imbe: 0,
            next_tsbk: 0,
            unit_symbols: 0,
            encryption: None,
            keys,
            privacy: Privacy::new(),
            vocoder,
            logical: Vec::with_capacity(MAX_FRAME_BITS),
            lost: Tally::default(),
            bands: trunk::BandPlan::default(),
        }
    }

    fn push(&mut self, symbol: f32, out: &mut ChannelOutputs) {
        self.window.push(symbol);
        if self.countdown > 0 {
            self.countdown -= 1;
            if let Some(duid) = self.pending_duid.filter(|&duid| is_voice(duid)) {
                self.voice(duid, out);
            }
            if self.pending_duid == Some(DUID_TSDU) && self.trunking_progress(out) {
                self.pending_duid = None;
                self.countdown = 0;
                self.hunting = true;
                return;
            }
            if self.pending_duid == Some(DUID_PDU) {
                self.packet_progress();
            }
            if self.countdown == 0 {
                if let Some(duid) = self.pending_duid.take() {
                    for frame in self.metadata(duid) {
                        out.events.push(DecoderEvent::of(&frame));
                    }
                    if matches!(duid, DUID_TERMINATOR | DUID_TERMINATOR_LC) {
                        self.encryption = None;
                        self.privacy.reset();
                    }
                    self.hunting = true;
                } else if let Some((duid, frame)) = self.nid() {
                    if let Some(frame) = frame {
                        out.events.push(DecoderEvent::of(&frame));
                    }
                    let total_symbols = frame_bits(duid) / 2;
                    let consumed = SYNC_BITS as usize / 2 + NID_SYMBOLS;
                    self.pending_duid = Some(duid);
                    self.next_imbe = 0;
                    self.next_tsbk = 0;
                    self.unit_symbols = total_symbols;
                    self.countdown = total_symbols.saturating_sub(consumed);
                    if self.countdown == 0 {
                        self.pending_duid = None;
                        self.hunting = true;
                    }
                } else {
                    self.hunting = true;
                }
            }
            return;
        }
        if self.hunting && self.window.sync_distance(SYNC, SYNC_BITS) <= SYNC_TOLERANCE {
            self.window.anchor(SYNC, SYNC_BITS);
            self.hunting = false;
            self.countdown = NID_SYMBOLS;
        }
    }

    fn reject(&mut self) {
        self.lost.reject(1);
    }

    fn nid(&mut self) -> Option<(u8, Option<DvFrame>)> {
        self.window.soft_bits(0, NID_SYMBOLS, &mut self.soft);
        let mut received = [0 as Soft; NID_BITS];
        for (slot, value) in received
            .iter_mut()
            .zip(without_status(&self.soft, SYNC_BITS as usize))
        {
            *slot = value;
        }
        let Some((info, _)) = CyclicCode::BCH_63_16.decode_soft(&received) else {
            self.reject();
            return None;
        };
        let word = received
            .iter()
            .fold(0u64, |word, &value| word << 1 | u64::from(value > 0));
        let errors =
            ((CyclicCode::BCH_63_16.encode(info) ^ word) & !NID_ROUND_OUT_BIT).count_ones();
        let nac = (info >> 4) as u16 & 0x0FFF;
        let duid = info as u8 & 0x0F;

        let kind = match duid {
            DUID_HEADER => DvFrameKind::Header,
            DUID_TERMINATOR | DUID_TERMINATOR_LC => DvFrameKind::Terminator,
            DUID_TSDU => DvFrameKind::Control,
            DUID_PDU => DvFrameKind::Data,
            _ => DvFrameKind::Voice,
        };
        if kind == DvFrameKind::Voice {
            self.last_duid = Some(duid);
            self.pending_nac = nac;
            self.pending_errors = errors;
            return Some((duid, None));
        }
        self.last_duid = Some(duid);
        self.pending_nac = nac;
        self.pending_errors = errors;

        let mut frame = dv_frame(kind);
        frame.color_code = Some(nac);
        frame.errors_corrected = errors;
        frame.opcode = Some(duid_name(duid).to_owned());
        Some((duid, Some(frame)))
    }

    /// Hands each vocoder frame on the moment its last symbol lands, so a data unit leaves as
    /// nine 20 ms frames instead of one 180 ms burst that live audio downstream sheds.
    fn voice(&mut self, duid: u8, out: &mut ChannelOutputs) {
        let Some(&(first, ready)) = IMBE_SPANS.get(self.next_imbe) else {
            return;
        };
        if frame_bits(duid) / 2 - self.countdown != ready {
            return;
        }
        self.next_imbe += 1;
        self.window
            .vocoder_soft_bits(0, ready - first, &mut self.vocoder_soft);
        let mut soft = [0i8; IMBE_BITS];
        for (slot, value) in soft
            .iter_mut()
            .zip(without_status(&self.vocoder_soft, first * 2))
        {
            *slot = value;
        }
        let mut frame = decode_frame_soft(&soft);
        let ldu = usize::from(duid == DUID_LDU2);
        let index = ldu * IMBE_PER_LDU + self.next_imbe - 1;
        let playable = match self.encryption {
            Some(false) => true,
            Some(true) => self.privacy.decipher(index, &mut frame, &self.keys),
            None => false,
        };
        if playable {
            self.vocoder.play_full(&frame, &mut Speaker(out));
        } else {
            self.vocoder.mute(&mut Speaker(out));
        }
    }

    /// The logical bits of the last `symbols` symbols, status symbols left out.
    fn logical_from(&mut self, symbols: usize) {
        self.window.soft_bits(0, symbols, &mut self.soft);
        self.logical.clear();
        self.logical.extend(without_status(&self.soft, 0));
    }

    fn metadata(&mut self, duid: u8) -> Vec<DvFrame> {
        self.logical_from(self.unit_symbols);
        match duid {
            DUID_HEADER => self.header_data_unit().into_iter().collect(),
            DUID_LDU1 => self.ldu_link_control().into_iter().collect(),
            DUID_LDU2 => self.ldu_encryption_sync().into_iter().collect(),
            DUID_PDU => vec![self.packet_data()],
            _ => Vec::new(),
        }
    }

    /// The 24 hexbits a voice data unit's signalling carries, Reed-Solomon corrected: a hexbit
    /// whose Hamming word fails is an erasure.
    fn signalling_symbols(&self, code: &ReedSolomon) -> Option<([u8; 24], u32)> {
        let mut coded = [0 as Soft; 240];
        for (chunk, voice_index) in coded.as_chunks_mut::<40>().0.iter_mut().zip(1usize..=6) {
            let start = BODY_START + (IMBE_OFFSETS[voice_index] + 72) * 2;
            chunk.copy_from_slice(self.logical.get(start..start + 40)?);
        }
        let mut hexbits = [None; 24];
        let mut errors = 0;
        for (hexbit, soft) in hexbits.iter_mut().zip(coded.as_chunks::<10>().0) {
            let mut word = [false; 10];
            if let Some(overturned) = ParityCode::HAMMING_10_6.decode_soft(soft, &mut word) {
                errors += overturned;
                *hexbit = Some(bits_value(&word[..6]) as u8);
            }
        }
        let (symbols, rs_errors) = correct_hexbits(code, hexbits)?;
        Some((symbols, errors + rs_errors))
    }

    fn ldu_link_control(&mut self) -> Option<DvFrame> {
        let Some((symbols, errors)) = self.signalling_symbols(&RS_LINK_CONTROL) else {
            self.reject();
            return None;
        };
        let bits = symbols_to_bits(&symbols[..12]);
        let mut frame = decode_p25_link_control(&bits);
        frame.kind = DvFrameKind::Voice;
        self.finish_metadata(&mut frame, errors);
        if frame.encrypted.is_some() {
            self.encryption = frame.encrypted;
        }
        frame.cipher = self.privacy.label(&self.keys);
        Some(frame)
    }

    fn ldu_encryption_sync(&mut self) -> Option<DvFrame> {
        let Some((symbols, errors)) = self.signalling_symbols(&RS_ENCRYPTION_SYNC) else {
            self.reject();
            self.privacy.sync_lost();
            return None;
        };
        let bits = symbols_to_bits(&symbols[..16]);
        let mut frame = dv_frame(DvFrameKind::Voice);
        frame.opcode = Some("encryption synchronization".to_owned());
        decode_encryption(&mut frame, &bits, 0);
        self.encryption = frame.encrypted;
        self.sync_privacy(&frame, &bits);
        frame.cipher = self.privacy.label(&self.keys);
        self.finish_metadata(&mut frame, errors);
        (frame.encrypted == Some(true)).then_some(frame)
    }

    /// Hands an encryption sync's algorithm, key ID and the 64 bits of MI the ciphers use on to the
    /// superframe after it.
    fn sync_privacy(&mut self, frame: &DvFrame, bits: &[bool]) {
        match (frame.algorithm_id, frame.key_id) {
            (Some(algorithm), Some(key_id)) if algorithm != ALGORITHM_CLEAR => {
                self.privacy.sync(algorithm, key_id, word_msb(&bits[..64]));
            }
            _ => self.privacy.reset(),
        }
    }

    /// The header's 36 hexbits, Reed-Solomon corrected: a hexbit whose Golay word fails is an
    /// erasure.
    fn header_symbols(&self) -> Option<([u8; 36], u32)> {
        let body = self.logical.get(BODY_START..BODY_START + 36 * 18)?;
        let mut hexbits = [None; 36];
        let mut golay_errors = 0;
        for (hexbit, word) in hexbits.iter_mut().zip(body.as_chunks::<18>().0) {
            if let Some((data, errors)) = CyclicCode::GOLAY_18_6.decode_soft(word) {
                *hexbit = Some(data as u8);
                golay_errors += errors;
            }
        }
        let (symbols, rs_errors) = correct_hexbits(&RS_HEADER, hexbits)?;
        Some((symbols, golay_errors + rs_errors))
    }

    fn header_data_unit(&mut self) -> Option<DvFrame> {
        let Some((symbols, errors)) = self.header_symbols() else {
            self.reject();
            return None;
        };
        let bits = symbols_to_bits(&symbols[..20]);
        let mut frame = dv_frame(DvFrameKind::Header);
        frame.opcode = Some("header data unit".to_owned());
        decode_p25_vendor(&mut frame, bits_value(&bits[72..80]) as u8);
        frame.message_indicator = Some(hex_bits(&bits[..72]));
        frame.algorithm_id = Some(bits_value(&bits[80..88]) as u8);
        frame.key_id = Some(bits_value(&bits[88..104]) as u16);
        frame.encrypted = frame.algorithm_id.map(|algorithm| algorithm != 0x80);
        frame.destination = Some(bits_value(&bits[104..120]));
        frame.group_call = Some(true);
        self.encryption = frame.encrypted;
        self.sync_privacy(&frame, &bits);
        self.finish_metadata(&mut frame, errors);
        Some(frame)
    }

    /// Reads each trunking block the moment its last symbol lands, so a data unit of one or two
    /// blocks frees the receiver for the next sync. True once the data unit is over.
    fn trunking_progress(&mut self, out: &mut ChannelOutputs) -> bool {
        let Some(&end) = TSBK_ENDS.get(self.next_tsbk) else {
            return true;
        };
        if frame_bits(DUID_TSDU) / 2 - self.countdown != end {
            return false;
        }
        let block = self.next_tsbk;
        self.next_tsbk += 1;
        self.logical_from(end);
        let last = self.trunking_block(block).is_some_and(|(frames, last)| {
            out.events
                .extend(frames.iter().flatten().map(DecoderEvent::of));
            last
        });
        last || self.next_tsbk == TSBKS_PER_TSDU
    }

    #[cfg(test)]
    fn trunking_blocks(&mut self) -> Vec<DvFrame> {
        let mut frames = Vec::new();
        for block in 0..TSBKS_PER_TSDU {
            if let Some((block, last)) = self.trunking_block(block) {
                frames.extend(block.into_iter().flatten());
                if last {
                    break;
                }
            }
        }
        frames
    }

    /// One trunking block, a frame per call it names, and its last-block flag, or `None` when it
    /// does not decode.
    fn trunking_block(&mut self, block: usize) -> Option<([Option<DvFrame>; 2], bool)> {
        let (payload, overturned) = self.checked_block(block)?;
        self.bands.learn(&payload);
        let first = decode_tsbk(&payload);
        let second = second_call(&payload, &first);
        let mut corrected = self.pending_errors + u32::from(overturned);
        let frames = [Some(first), second].map(|frame| {
            let mut frame = frame?;
            self.bands.place(&mut frame);
            trunk::mark(&mut frame);
            frame.color_code = Some(self.pending_nac);
            frame.errors_corrected = std::mem::take(&mut corrected);
            Some(frame)
        });
        Some((frames, payload[0]))
    }

    /// The 96 bits of the `block`th trellis block after the NID once its CRC holds, and the
    /// dibits the trellis overturned. A block that fails counts as rejected.
    fn checked_block(&mut self, block: usize) -> Option<([bool; 96], u16)> {
        let start = BODY_START + block * TSBK_BITS;
        let coded = self.logical.get(start..start + TSBK_BITS)?;
        let Some((payload, overturned)) = decode_p25_trellis(coded) else {
            self.reject();
            return None;
        };
        let bytes: [u8; 10] =
            std::array::from_fn(|at| bits_value(&payload[8 * at..8 * at + 8]) as u8);
        let found = bits_value(&payload[80..96]) as u16;
        if crc16_msb(0x1021, 0, &bytes) ^ 0xFFFF != found {
            self.reject();
            return None;
        }
        Some((payload, overturned))
    }

    /// Sizes a packet data unit by its header's blocks to follow the moment the header lands,
    /// so a short packet frees the receiver for the next sync. A header that fails, or a packet
    /// longer than the window, keeps the longest wait.
    fn packet_progress(&mut self) {
        let elapsed = self.unit_symbols - self.countdown;
        if elapsed != block_end(1) {
            return;
        }
        self.logical_from(elapsed);
        let Some((header, _)) = self.checked_block(0) else {
            return;
        };
        let total = block_end(1 + bits_value(&header[PDU_BLOCKS_TO_FOLLOW]) as usize);
        if total <= MAX_FRAME_SYMBOLS {
            self.unit_symbols = total;
            self.countdown = total - elapsed;
        }
    }

    fn packet_data(&self) -> DvFrame {
        let mut frame = dv_frame(DvFrameKind::Data);
        frame.opcode = Some("packet data unit".to_owned());
        let bits: Vec<bool> = self.logical[BODY_START.min(self.logical.len())..]
            .iter()
            .map(|&value| value > 0)
            .collect();
        frame.data = Some(hex_bits(&bits));
        frame.color_code = Some(self.pending_nac);
        frame.errors_corrected = self.pending_errors;
        frame
    }

    fn finish_metadata(&self, frame: &mut DvFrame, errors: u32) {
        frame.color_code = Some(self.pending_nac);
        frame.errors_corrected = self.pending_errors + errors;
    }
}

/// The values of a run of frame bits from `first_bit` on, status symbols left out.
fn without_status<T: Copy>(values: &[T], first_bit: usize) -> impl Iterator<Item = T> + '_ {
    values
        .iter()
        .enumerate()
        .filter(move |&(index, _)| !is_status(first_bit + index))
        .map(|(_, &value)| value)
}

/// Reed-Solomon over hexbits whose inner code may have refused some: those are erasures.
fn correct_hexbits<const N: usize>(
    code: &ReedSolomon,
    hexbits: [Option<u8>; N],
) -> Option<([u8; N], u32)> {
    let mut symbols = [0u8; N];
    let mut erasures = [0usize; N];
    let mut erased = 0;
    for (at, (symbol, hexbit)) in symbols.iter_mut().zip(hexbits).enumerate() {
        if let Some(value) = hexbit {
            *symbol = value;
        } else {
            erasures[erased] = at;
            erased += 1;
        }
    }
    let corrected = code.decode_with_erasures(&mut symbols, &erasures[..erased])?;
    Some((symbols, corrected))
}

fn bits_value(bits: &[bool]) -> u32 {
    word_msb(bits) as u32
}

fn symbols_to_bits(symbols: &[u8]) -> Vec<bool> {
    let mut bits = Vec::with_capacity(symbols.len() * 6);
    for &symbol in symbols {
        bits.extend((0..6).rev().map(|bit| symbol >> bit & 1 != 0));
    }
    bits
}

fn decode_p25_vendor(frame: &mut DvFrame, mfid: u8) {
    frame.manufacturer_id = Some(mfid);
    frame.vendor = Some(match mfid {
        0 => Vendor::Standard,
        0x90 => Vendor::Motorola,
        0xA4 => Vendor::Harris,
        _ => Vendor::Unknown,
    });
}

fn decode_p25_link_control(bits: &[bool]) -> DvFrame {
    let lcf = bits_value(&bits[..8]) as u8;
    let mfid = bits_value(&bits[8..16]) as u8;
    let mut frame = dv_frame(DvFrameKind::Voice);
    decode_p25_vendor(&mut frame, mfid);
    if mfid != 0 {
        frame.opcode = Some(format!(
            "{} link control {lcf:02X}, unparsed",
            frame.vendor.map_or("vendor", Vendor::label)
        ));
        frame.data = Some(hex_bits(&bits[16..72]));
        return frame;
    }
    match lcf {
        0 => {
            frame.opcode = Some("group voice channel user".to_owned());
            frame.group_call = Some(true);
            frame.emergency = Some(bits[16]);
            frame.encrypted = Some(bits[17]);
            frame.destination = Some(bits_value(&bits[32..48]));
            frame.source = Some(bits_value(&bits[48..72]));
        }
        3 => {
            frame.opcode = Some("unit-to-unit voice channel user".to_owned());
            frame.group_call = Some(false);
            frame.emergency = Some(bits[16]);
            frame.encrypted = Some(bits[17]);
            frame.destination = Some(bits_value(&bits[24..48]));
            frame.source = Some(bits_value(&bits[48..72]));
        }
        _ => frame.opcode = Some(format!("link control {lcf:02X}")),
    }
    frame
}

fn decode_encryption(frame: &mut DvFrame, bits: &[bool], offset: usize) {
    frame.message_indicator = Some(hex_bits(&bits[offset..offset + 72]));
    frame.algorithm_id = Some(bits_value(&bits[offset + 72..offset + 80]) as u8);
    frame.key_id = Some(bits_value(&bits[offset + 80..offset + 96]) as u16);
    frame.encrypted = frame.algorithm_id.map(|algorithm| algorithm != 0x80);
}

/// The rate 1/2 data trellis: the next state is the dibit just sent.
pub(crate) const DATA_TRELLIS: TrellisCode<4, 4, 2> = TrellisCode::input_state([
    [[0, 2], [3, 0], [0, 1], [3, 3]],
    [[3, 2], [0, 0], [3, 1], [0, 3]],
    [[2, 1], [1, 3], [2, 2], [1, 0]],
    [[1, 1], [2, 3], [1, 2], [2, 0]],
]);
pub(crate) const DATA_DIBITS: usize = 98;
pub(crate) const DATA_STEPS: usize = DATA_DIBITS / 2;

/// Air dibits to trellis order: four columns read two dibits at a time.
pub(crate) static DATA_ORDER: LazyLock<Permutation> =
    LazyLock::new(|| Permutation::columns(&[26, 24, 24, 24], 2));

/// The 96 payload bits of a data block and the decisions the trellis overturned.
fn decode_p25_trellis(coded: &[Soft]) -> Option<([bool; 96], u16)> {
    let coded: &[Soft; DATA_DIBITS * 2] = coded.try_into().ok()?;
    let mut dibits = [[0 as Soft; 2]; DATA_DIBITS];
    DATA_ORDER.gather(coded.as_chunks::<2>().0, &mut dibits);
    let steps: &[[[Soft; 2]; 2]; DATA_STEPS] = dibits.as_chunks::<2>().0.try_into().ok()?;
    let mut input = [0u8; DATA_STEPS];
    let overturned = DATA_TRELLIS.decode_soft(steps, 0, &mut input);
    let mut payload = [false; 96];
    for (pair, &dibit) in payload.as_chunks_mut::<2>().0.iter_mut().zip(&input[..48]) {
        pair[0] = dibit & 2 != 0;
        pair[1] = dibit & 1 != 0;
    }
    Some((payload, overturned))
}

fn decode_tsbk(payload: &[bool; 96]) -> DvFrame {
    let opcode = bits_value(&payload[2..8]) as u8;
    let mfid = bits_value(&payload[8..16]) as u8;
    let mut frame = dv_frame(DvFrameKind::Control);
    decode_p25_vendor(&mut frame, mfid);
    if mfid != 0 {
        frame.opcode = Some(format!(
            "{} TSBK {opcode:02X}, unparsed",
            frame.vendor.map_or("vendor", Vendor::label)
        ));
        frame.data = Some(hex_bits(&payload[16..80]));
        return frame;
    }
    frame.opcode = Some(tsbk_name(opcode).to_owned());
    match opcode {
        0 => {
            frame.group_call = Some(true);
            frame.emergency = Some(payload[16]);
            frame.encrypted = Some(payload[17]);
            frame.channel = Some(bits_value(&payload[24..40]) as u16);
            frame.destination = Some(bits_value(&payload[40..56]));
            frame.source = Some(bits_value(&payload[56..80]));
        }
        2 => {
            frame.group_call = Some(true);
            frame.channel = Some(bits_value(&payload[16..32]) as u16);
            frame.destination = Some(bits_value(&payload[32..48]));
        }
        3 => {
            frame.group_call = Some(true);
            frame.emergency = Some(payload[16]);
            frame.encrypted = Some(payload[17]);
            frame.channel = Some(bits_value(&payload[32..48]) as u16);
            frame.destination = Some(bits_value(&payload[64..80]));
            frame.data = Some(format!(
                "receive channel {:04X}",
                bits_value(&payload[48..64])
            ));
        }
        4 => {
            frame.group_call = Some(false);
            frame.emergency = Some(payload[16]);
            frame.encrypted = Some(payload[17]);
            frame.channel = Some(bits_value(&payload[24..40]) as u16);
            frame.destination = Some(bits_value(&payload[40..64]));
            frame.data = Some(hex_bits(&payload[64..80]));
        }
        0x3A | 0x3C => {
            if opcode == 0x3A {
                frame.system_id = Some(bits_value(&payload[28..40]) as u16);
            }
            frame.site_id = Some(bits_value(&payload[48..56]) as u16);
            frame.channel = Some(bits_value(&payload[56..72]) as u16);
        }
        0x3B => {
            frame.network_id = Some(bits_value(&payload[24..44]));
            frame.system_id = Some(bits_value(&payload[44..56]) as u16);
            frame.channel = Some(bits_value(&payload[56..72]) as u16);
        }
        _ => frame.data = Some(hex_bits(&payload[16..80])),
    }
    frame
}

/// The other call a grant update names. A site with one call to tell of names it twice.
fn second_call(payload: &[bool; 96], first: &DvFrame) -> Option<DvFrame> {
    const GRANT_UPDATE: u32 = 2;
    let standard = bits_value(&payload[8..16]) == 0;
    if !standard || bits_value(&payload[2..8]) != GRANT_UPDATE {
        return None;
    }
    let channel = Some(bits_value(&payload[48..64]) as u16);
    let destination = Some(bits_value(&payload[64..80]));
    let repeated = channel == first.channel && destination == first.destination;
    (!repeated).then(|| DvFrame {
        channel,
        destination,
        ..first.clone()
    })
}

fn tsbk_name(opcode: u8) -> &'static str {
    match opcode {
        0 => "group voice channel grant",
        2 => "group voice channel grant update",
        3 => "group voice channel grant update explicit",
        4 => "unit-to-unit voice channel grant",
        0x3A => "RFSS status broadcast",
        0x3B => "network status broadcast",
        0x3C => "adjacent site status broadcast",
        0x34 => "channel identifier update VHF/UHF",
        0x3D => "channel identifier update",
        _ => "trunking signalling block",
    }
}

fn frame_bits(duid: u8) -> usize {
    match duid {
        DUID_HEADER => 792,
        DUID_TERMINATOR => 144,
        DUID_TSDU => 720,
        DUID_TERMINATOR_LC => 432,
        _ => MAX_FRAME_BITS,
    }
}

const fn is_status(frame_bit: usize) -> bool {
    frame_bit >= STATUS_START && (frame_bit - STATUS_START) % STATUS_STRIDE < 2
}

const fn on_air_bit(logical: usize) -> usize {
    logical + (STATUS_STRIDE - STATUS_START) * (logical / STATUS_START)
}

/// The symbol count from the sync at which the first `blocks` trellis blocks after the NID
/// have fully arrived. Trunking and packet blocks are all 196 bits on air.
const fn block_end(blocks: usize) -> usize {
    on_air_bit(BODY_START + blocks * TSBK_BITS - 1) / 2 + 1
}

/// The symbol count at which each trunking block of a trunking data unit has fully arrived.
const fn tsbk_ends() -> [usize; TSBKS_PER_TSDU] {
    let mut ends = [0; TSBKS_PER_TSDU];
    let mut i = 0;
    while i < ends.len() {
        ends[i] = block_end(i + 1);
        i += 1;
    }
    ends
}

/// The first symbol of each vocoder frame in a voice data unit, and the symbol count at which
/// its last bit has arrived.
const fn imbe_spans() -> [(usize, usize); 9] {
    let mut spans = [(0, 0); 9];
    let mut i = 0;
    while i < spans.len() {
        let start = BODY_START + IMBE_OFFSETS[i] * 2;
        spans[i] = (
            on_air_bit(start) / 2,
            on_air_bit(start + IMBE_BITS - 1) / 2 + 1,
        );
        i += 1;
    }
    spans
}

fn is_voice(duid: u8) -> bool {
    matches!(duid, DUID_LDU1 | DUID_LDU2)
}

fn duid_name(duid: u8) -> &'static str {
    match duid {
        DUID_HEADER => "header",
        DUID_TERMINATOR => "terminator",
        DUID_LDU1 => "voice (LDU1)",
        DUID_TSDU => "trunking block",
        DUID_LDU2 => "voice (LDU2)",
        DUID_PDU => "packet data",
        DUID_TERMINATOR_LC => "terminator with link control",
        _ => "reserved",
    }
}

fn p25_signatures() -> Vec<SignalSignature> {
    vec![
        SignalSignature::synced(
            "P25 Phase 1",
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
        .on(LAND_MOBILE),
    ]
}

pub(crate) fn p25_decoder() -> Native<P25Params> {
    let decoder = Native::new::<P25Channel>(|_| occupied_band())
        .filter(|_| Ok(channel_filter()))
        .signatures(p25_signatures)
        .form(p25_form)
        .kinds(p25_kinds)
        .trunking(trunk::trunking());
    cfg_select! {
        any(test, feature = "synth") => decoder.synth(synth::SIGNALS).recipes(synth::RECIPES),
        _ => decoder,
    }
}

pub(crate) fn p25_form() -> Vec<SettingField> {
    with_vocoder(vec![keys_field(
        "Key per key ID: 10 hex digits ADP, 16 DES, 32 or 64 AES",
        u16::MAX,
        "10, 16, 32 or 64 hex digits",
    )])
}

fn p25_kinds() -> Vec<KindSpec> {
    vec![]
}

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth::p25 as tx;
    use sdrmm_codec::voice::testutil::full_rate_frames;
    use sdrmm_decoder_test_support::frames::{assert_tone_audio, decode, decode_with_audio};
    use sdrmm_decoder_test_support::settings;
    use sdrmm_wire::ChannelParams;

    fn channel() -> P25Channel {
        keyed_channel(Vec::new()).expect("p25 channel")
    }

    fn keyed_channel(keys: Vec<VoiceKey>) -> Result<P25Channel, ChannelError> {
        P25Channel::new(
            ChannelCtx::at(INPUT_RATE_HZ),
            settings(
                ChannelParams::new(
                    "p25",
                    &P25Params {
                        keys,
                        vocoder: None,
                    },
                )
                .expect("p25 settings"),
            ),
        )
    }

    const KEY_ID: u16 = 0x4099;
    const MI: u64 = 0x0123_4567_89AB_CDEF;

    fn key(key: &str) -> Vec<VoiceKey> {
        vec![VoiceKey {
            key_id: KEY_ID,
            key: key.to_owned(),
        }]
    }

    #[test]
    fn keyed_calls_decipher_every_superframe() {
        let voice = full_rate_frames(36);
        for (text, name) in [
            ("deadbeef69", "ADP"),
            ("465BA1A7F83D10C2", "DES-OFB"),
            ("000102030405060708090A0B0C0D0E0F", "AES-128"),
            (
                "D59DA7112B0D0AF44544C055F381F2D3900896D1C4456078E8ABCD33B1CBADE0",
                "AES-256",
            ),
        ] {
            let iq = tx::keyed_transmission(0x293, KEY_ID, text, MI, &voice, INPUT_RATE_HZ);
            let mut channel = keyed_channel(key(text)).expect("keyed channel");
            let (frames, audio) = decode_with_audio(&mut channel, &iq);
            assert_tone_audio(&audio, 36);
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
        let voice = full_rate_frames(36);
        let iq = tx::keyed_transmission(0x293, KEY_ID, "deadbeef69", MI, &voice, INPUT_RATE_HZ);
        let other_id = vec![VoiceKey {
            key_id: KEY_ID + 1,
            key: "deadbeef69".to_owned(),
        }];
        for keys in [other_id, key("465BA1A7F83D10C2"), Vec::new()] {
            let mut channel = keyed_channel(keys).expect("channel");
            let (_, audio) = decode_with_audio(&mut channel, &iq);
            assert!(!audio.is_empty());
            assert!(audio.iter().all(|&sample| sample == 0.0));
        }
    }

    #[test]
    fn a_key_of_the_wrong_length_is_refused() {
        assert!(matches!(
            keyed_channel(key("123456")),
            Err(ChannelError::InvalidSettings(_))
        ));
    }

    #[test]
    fn decodes_the_network_identifier_of_a_transmission() {
        let iq = tx::transmission(0x293, INPUT_RATE_HZ);
        let frames = decode(&mut channel(), &iq);

        let header = frames.first().expect("a decoded frame");
        assert_eq!(header.mode, "P25");
        assert_eq!(header.kind, DvFrameKind::Header);
        assert_eq!(header.color_code, Some(0x293));
        assert_eq!(header.errors_corrected, 0);
        let hdu = frames
            .iter()
            .find(|frame| frame.opcode.as_deref() == Some("header data unit"))
            .expect("decoded HDU");
        assert_eq!(hdu.destination, Some(0x1201));
        assert_eq!(hdu.algorithm_id, Some(0x80));
        assert_eq!(hdu.key_id, Some(0x1234));
        let link_control = frames
            .iter()
            .find(|frame| frame.opcode.as_deref() == Some("group voice channel user"))
            .expect("LDU1 link control");
        assert_eq!(link_control.destination, Some(0x1201));
        assert_eq!(link_control.source, Some(0xABCDEF));
        assert!(
            frames.iter().any(|f| f.kind == DvFrameKind::Terminator),
            "no terminator: {frames:?}"
        );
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
    fn decodes_a_trunking_block() {
        let iq = tx::trunking(0x4D2, INPUT_RATE_HZ);
        let frames = decode(&mut channel(), &iq);
        let control = frames
            .iter()
            .find(|frame| frame.opcode.as_deref() == Some("group voice channel grant"))
            .expect("decoded TSBK");
        assert_eq!(control.color_code, Some(0x4D2));
        assert_eq!(control.channel, Some(0x1234));
        assert_eq!(control.destination, Some(0x1201));
        assert_eq!(control.source, Some(0xABCDEF));
    }

    #[test]
    fn back_to_back_single_block_trunking_units_all_decode() {
        let iq = tx::single_block_trunking(0x4D2, 6, INPUT_RATE_HZ);
        let frames = decode(&mut channel(), &iq);
        let grants = frames
            .iter()
            .filter(|frame| frame.opcode.as_deref() == Some("group voice channel grant"))
            .count();
        assert_eq!(grants, 6, "{frames:?}");
    }

    #[test]
    fn back_to_back_short_packets_all_decode() {
        let iq = tx::short_packets(0x4D2, 2, 4, INPUT_RATE_HZ);
        let frames = decode(&mut channel(), &iq);
        let packets = frames
            .iter()
            .filter(|frame| frame.opcode.as_deref() == Some("packet data unit"))
            .count();
        assert_eq!(packets, 4, "{frames:?}");
    }

    #[test]
    fn decodes_imbe_voice_to_audio() {
        let encoded = full_rate_frames(18);
        let voice: [[[bool; 144]; 9]; 2] =
            std::array::from_fn(|ldu| std::array::from_fn(|frame| encoded[ldu * 9 + frame]));
        let iq = tx::transmission_with_voice(0x293, &voice, INPUT_RATE_HZ);
        let (_, audio) = decode_with_audio(&mut channel(), &iq);
        assert_tone_audio(&audio, 18);
    }

    #[test]
    fn voice_leaves_the_decoder_one_vocoder_frame_at_a_time() {
        const BLOCK: usize = 480;
        let encoded = full_rate_frames(18);
        let voice: [[[bool; 144]; 9]; 2] =
            std::array::from_fn(|ldu| std::array::from_fn(|frame| encoded[ldu * 9 + frame]));
        let iq = tx::transmission_with_voice(0x293, &voice, INPUT_RATE_HZ);
        let mut channel = channel();
        let mut out = ChannelOutputs::default();
        let mut largest = 0;
        let mut total = 0;
        for block in iq.chunks(BLOCK) {
            out.reset();
            channel.process(block, &mut out);
            largest = largest.max(out.audio_pcm.len());
            total += out.audio_pcm.len();
        }
        assert!((total as isize - 18 * 960).abs() <= 1, "{total} samples");
        assert!(largest <= 960 + 1, "{largest} samples left in one block");
    }

    #[test]
    fn a_late_entry_stays_muted_until_the_call_says_it_is_clear() {
        const HDU_TAIL_SYMBOL: usize = 200 + 380;
        let encoded = full_rate_frames(18);
        let voice: [[[bool; 144]; 9]; 2] =
            std::array::from_fn(|ldu| std::array::from_fn(|frame| encoded[ldu * 9 + frame]));
        let iq = tx::transmission_with_voice(0x293, &voice, INPUT_RATE_HZ);
        let samples_per_symbol = (INPUT_RATE_HZ / BAUD) as usize;
        let (frames, audio) =
            decode_with_audio(&mut channel(), &iq[HDU_TAIL_SYMBOL * samples_per_symbol..]);
        assert!(
            frames.iter().all(|f| f.kind != DvFrameKind::Header),
            "{frames:?}"
        );
        assert_eq!(audio.len(), 18 * 960);
        let (first, second) = audio.split_at(9 * 960);
        assert!(first.iter().all(|&sample| sample == 0.0));
        assert!(sdrmm_decoder_test_support::rms(second) > 0.005);
    }

    #[test]
    fn encrypted_calls_report_identifiers_and_are_muted() {
        let encoded = full_rate_frames(18);
        let voice: [[[bool; 144]; 9]; 2] =
            std::array::from_fn(|ldu| std::array::from_fn(|frame| encoded[ldu * 9 + frame]));
        let iq = tx::encrypted_transmission(0x293, &voice, INPUT_RATE_HZ);
        let (frames, audio) = decode_with_audio(&mut channel(), &iq);
        let hdu = frames
            .iter()
            .find(|frame| frame.opcode.as_deref() == Some("header data unit"))
            .expect("HDU encryption metadata");
        assert_eq!(hdu.encrypted, Some(true));
        assert_eq!(hdu.algorithm_id, Some(0x84));
        assert_eq!(hdu.key_id, Some(0x1234));
        assert!(!audio.is_empty());
        assert!(audio.iter().all(|&sample| sample == 0.0));
    }

    fn spec_symbol(dibit: u8) -> f32 {
        const SPEC_SYMBOL_FOR_DIBIT: [f32; 4] = [1.0, 3.0, -1.0, -3.0];
        SPEC_SYMBOL_FOR_DIBIT[usize::from(dibit)]
    }

    #[test]
    fn the_frame_sync_expands_the_tia_102_baaa_a_sync_word_sequence() {
        const SPEC_SYNC: u32 = 0x04_CF5F;
        const SPEC_SYNC_BITS: u32 = 24;
        let expanded = (0..SPEC_SYNC_BITS).rev().fold(0u64, |word, shift| {
            let dibit = if SPEC_SYNC >> shift & 1 == 1 {
                0b11
            } else {
                0b01
            };
            word << 2 | dibit
        });
        assert_eq!(SPEC_SYNC_BITS * 2, SYNC_BITS);
        assert_eq!(expanded, SYNC);
    }

    #[test]
    fn the_status_symbols_follow_every_seventy_information_bits() {
        assert_eq!(STATUS_START + 2, STATUS_STRIDE);
        for (duid, expected) in [
            (DUID_HEADER, 11),
            (DUID_LDU1, 24),
            (DUID_LDU2, 24),
            (DUID_TERMINATOR, 2),
            (DUID_TERMINATOR_LC, 6),
        ] {
            let inserted = (0..frame_bits(duid)).filter(|&bit| is_status(bit)).count();
            assert_eq!(inserted, expected * 2, "data unit {duid:#X}");
        }
    }

    #[test]
    fn a_network_identifier_from_the_tia_102_baaa_a_generator_matrix_decodes() {
        const SPEC_PARITY: [u64; 16] = [
            0o6331141367235452,
            0o5265521614723276,
            0o4603711461164164,
            0o2301744630472072,
            0o7271623073000466,
            0o5605650752635660,
            0o2702724365316730,
            0o1341352172547354,
            0o0560565075263566,
            0o6141333751704220,
            0o3060555764742110,
            0o1430266772361044,
            0o0614133375170422,
            0o6037114611641642,
            0o5326507063515373,
            0o4662302756473127,
        ];
        const SPEC_STATUS_IDLE: u8 = 0b11;
        for (nac, duid, kind) in [
            (0x293u32, DUID_HEADER, DvFrameKind::Header),
            (0x293, DUID_TERMINATOR, DvFrameKind::Terminator),
            (0xFFF, DUID_TSDU, DvFrameKind::Control),
            (0x001, DUID_PDU, DvFrameKind::Data),
        ] {
            let info = nac << 4 | u32::from(duid);
            let word = (0..16)
                .filter(|bit| info >> bit & 1 == 1)
                .fold(u64::from(info) << 48, |word, bit| {
                    word ^ SPEC_PARITY[15 - bit]
                });

            let mut decoder = Decoder::new(Vec::new(), MbeDecoder::full_rate());
            let mut taken = 0;
            for symbol in 0..NID_SYMBOLS {
                let dibit = if is_status(SYNC_BITS as usize + symbol * 2) {
                    SPEC_STATUS_IDLE
                } else {
                    taken += 2;
                    (word >> (NID_BITS - taken)) as u8 & 0b11
                };
                decoder.window.push(spec_symbol(dibit));
            }

            let (decoded, frame) = decoder.nid().expect("conformant network identifier");
            assert_eq!(decoded, duid, "NAC {nac:#05X}");
            let frame = frame.expect("network identifier metadata");
            assert_eq!(frame.kind, kind);
            assert_eq!(frame.color_code, Some(nac as u16));
            assert_eq!(frame.errors_corrected, 0, "NAC {nac:#05X}");
        }
    }

    /// A symbol just across the boundary toward `dibit` with `bit` flipped, 0 the high bit
    /// and 1 the low: the hard decision is wrong, the soft one next to nothing.
    fn weak_symbol(dibit: u8, bit: usize) -> f32 {
        let level = spec_symbol(dibit);
        let target = spec_symbol(dibit ^ (2 >> bit));
        f32::midpoint(level, target) + (target - level) * 0.005
    }

    fn holding(logical: &[bool]) -> Decoder {
        let mut decoder = Decoder::new(Vec::new(), MbeDecoder::full_rate());
        decoder.logical = logical.iter().map(|&bit| sdrmm_dsp::soft(bit)).collect();
        decoder
    }

    fn weaken(value: &mut Soft) {
        *value = -*value / 4;
    }

    fn hard_word(soft: &[Soft]) -> u64 {
        soft.iter()
            .fold(0u64, |word, &value| word << 1 | u64::from(value > 0))
    }

    #[test]
    fn weak_flips_past_the_hard_radius_still_name_the_network() {
        let info = 0x293 << 4 | u32::from(DUID_HEADER);
        let word = CyclicCode::BCH_63_16.encode(info);
        let mut decoder = Decoder::new(Vec::new(), MbeDecoder::full_rate());
        let mut taken = 0;
        let mut flipped = 0u64;
        for symbol in 0..NID_SYMBOLS {
            if is_status(SYNC_BITS as usize + symbol * 2) {
                decoder.window.push(spec_symbol(0b11));
                continue;
            }
            taken += 2;
            let dibit = (word >> (NID_BITS - taken)) as u8 & 0b11;
            if dibit & 1 == 1 && flipped.count_ones() < 12 {
                flipped |= 1 << (NID_BITS - taken);
                decoder.window.push(weak_symbol(dibit, 1));
            } else {
                decoder.window.push(spec_symbol(dibit));
            }
        }
        assert_eq!(flipped.count_ones(), 12);
        let hard = CyclicCode::BCH_63_16.decode(word ^ flipped);
        assert_ne!(hard.map(|(decoded, _)| decoded), Some(info));
        let (duid, frame) = decoder.nid().expect("soft network identifier");
        assert_eq!(duid, DUID_HEADER);
        assert_eq!(frame.and_then(|frame| frame.color_code), Some(0x293));
    }

    #[test]
    fn failed_golay_words_become_reed_solomon_erasures() {
        let mut decoder = holding(&tx::logical_bits(0x293, DUID_HEADER, 0x80));
        let body = &mut decoder.logical[BODY_START..BODY_START + 36 * 18];
        for at in [0, 5, 10, 15] {
            weaken(&mut body[at]);
        }
        assert!(
            CyclicCode::GOLAY_18_6
                .decode(hard_word(&body[..18]))
                .is_none()
        );
        body[2 * 18..14 * 18].fill(0);
        let frame = decoder.header_data_unit().expect("header");
        assert_eq!(frame.destination, Some(0x1201));
        assert_eq!(frame.key_id, Some(0x1234));
        assert_eq!(decoder.lost.rejected(), 0);
    }

    #[test]
    fn failed_hamming_words_become_reed_solomon_erasures() {
        let at = |index: usize| BODY_START + (IMBE_OFFSETS[index / 40 + 1] + 72) * 2 + index % 40;
        for duid in [DUID_LDU1, DUID_LDU2] {
            let mut decoder = holding(&tx::logical_bits(0x293, duid, 0x84));
            let mut first = [false; 10];
            for (index, bit) in first.iter_mut().enumerate() {
                if matches!(index, 1 | 8) {
                    weaken(&mut decoder.logical[at(index)]);
                }
                *bit = decoder.logical[at(index)] > 0;
            }
            let clean = &tx::logical_bits(0x293, duid, 0x84)[at(0)..at(0) + 6];
            assert!(
                ParityCode::HAMMING_10_6
                    .decode(&mut first)
                    .is_none_or(|_| first[..6] != *clean)
            );
            for index in 40..100 {
                decoder.logical[at(index)] = 0;
            }
            if duid == DUID_LDU1 {
                let frame = decoder.ldu_link_control().expect("link control");
                assert_eq!(frame.destination, Some(0x1201));
            } else {
                let frame = decoder.ldu_encryption_sync().expect("encryption sync");
                assert_eq!(frame.key_id, Some(0x1234));
            }
            assert_eq!(decoder.lost.rejected(), 0, "data unit {duid:#X}");
        }
    }

    #[test]
    fn the_trellis_corrects_weak_errors_the_hard_decoder_misses() {
        let mut decoder = holding(&tx::logical_bits(0x4D2, DUID_TSDU, 0x80));
        let index: [usize; DATA_DIBITS] = std::array::from_fn(|at| at);
        let mut air = [0usize; DATA_DIBITS];
        DATA_ORDER.gather(&index, &mut air);
        for step in 18..26 {
            let (symbol, bit) = (step % 2, step / 2 % 2);
            weaken(&mut decoder.logical[BODY_START + air[2 * step + symbol] * 2 + bit]);
        }
        let mut hard = holding(&[]);
        hard.logical = decoder
            .logical
            .iter()
            .map(|&value| sdrmm_dsp::soft(value > 0))
            .collect();
        assert!(hard.trunking_blocks().is_empty());
        let frames = decoder.trunking_blocks();
        let grant = frames.first().expect("trunking block");
        assert_eq!(grant.opcode.as_deref(), Some("group voice channel grant"));
        assert_eq!(grant.source, Some(0xABCDEF));
        assert_eq!(grant.errors_corrected, 8);
    }

    fn grant_update(calls: [(u64, u64); 2]) -> Vec<DvFrame> {
        use sdrmm_modem::synth::bits;
        let mut payload = bits(2, 2);
        payload.extend(bits(2, 6));
        payload.extend(bits(0, 8));
        for (channel, talkgroup) in calls {
            payload.extend(bits(channel, 16));
            payload.extend(bits(talkgroup, 16));
        }
        let mut logical = tx::logical_bits(0x4D2, DUID_TSDU, 0x80);
        tx::insert_block(&mut logical, payload);
        holding(&logical).trunking_blocks()
    }

    #[test]
    fn a_grant_update_grants_each_call_it_names_once() {
        let grants = |frames: &[DvFrame]| -> Vec<(u16, u32)> {
            frames
                .iter()
                .flat_map(trunk::trunking().grants)
                .map(|grant| (grant.logical_channel, grant.destination))
                .collect()
        };
        let two = grant_update([(0x1005, 201), (0x1009, 202)]);
        assert_eq!(grants(&two), [(0x1005, 201), (0x1009, 202)]);
        let repeated = grant_update([(0x1005, 201), (0x1005, 201)]);
        assert_eq!(grants(&repeated), [(0x1005, 201)]);
    }

    fn play_ldu1(symbols: &[f32]) -> Vec<f32> {
        let mut decoder = Decoder::new(Vec::new(), MbeDecoder::full_rate());
        decoder.encryption = Some(false);
        let mut out = ChannelOutputs::default();
        for &symbol in symbols {
            decoder.push(symbol, &mut out);
        }
        decoder.vocoder.drain(&mut Speaker(&mut out));
        out.audio_pcm
    }

    #[test]
    fn weak_flips_in_imbe_golay_vectors_play_as_the_clean_call() {
        let encoded = full_rate_frames(9);
        let voice: [[bool; 144]; 9] = std::array::from_fn(|frame| encoded[frame]);
        let dibits = tx::ldu1_dibits(0x293, &voice);
        let clean: Vec<f32> = dibits.iter().map(|&dibit| spec_symbol(dibit)).collect();
        let mut weak = clean.clone();
        let mut hard_wrong = 0;
        for (frame, &offset) in voice.iter().zip(&IMBE_OFFSETS) {
            let dibits: [u8; 72] = std::array::from_fn(|at| {
                u8::from(frame[2 * at]) << 1 | u8::from(frame[2 * at + 1])
            });
            let expected = sdrmm_codec::voice::full_frame(&dibits);
            let mut flipped = dibits;
            let mut flips = 0;
            for bit in 0..IMBE_BITS {
                let (at, place) = (bit / 2, bit % 2);
                let mut probe = dibits;
                probe[at] ^= 2 >> place;
                let adjacent = place == 1 || dibits[at] & 1 == 0;
                if flips == 4 || !adjacent || sdrmm_codec::voice::full_frame(&probe).errors[0] == 0
                {
                    continue;
                }
                flips += 1;
                flipped[at] ^= 2 >> place;
                let symbol = on_air_bit(BODY_START + offset * 2 + bit) / 2;
                weak[symbol] = weak_symbol(dibits[at], place);
            }
            assert_eq!(flips, 4);
            hard_wrong +=
                usize::from(sdrmm_codec::voice::full_frame(&flipped).info != expected.info);
        }
        assert!(hard_wrong > 0, "four errors stay in the hard radius");
        let audio = play_ldu1(&weak);
        assert_eq!(audio.len(), 9 * 960);
        assert_eq!(audio, play_ldu1(&clean));
    }

    #[test]
    fn noise_decodes_to_nothing() {
        let noise = sdrmm_decoder_test_support::complex_noise(33, 0.5, 400_000);
        assert!(decode(&mut channel(), &noise).is_empty());
    }
}
