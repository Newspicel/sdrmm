use sdrmm_decoder::voice::with_vocoder;
use sdrmm_wire::{AMATEUR_VU, FrameSync, SignalSignature, SyncPulse};
mod model;
#[cfg(any(test, feature = "synth"))]
pub mod synth;
pub use model::*;
use sdrmm_decoder::registry::Native;
use sdrmm_wire::FilterSpec;
use sdrmm_wire::{KindSpec, SettingField};
use std::borrow::Cow;
use std::sync::LazyLock;

use num_complex::Complex;
use sdrmm_dsp::{Soft, crc16_x25, hamming_distance};
use sdrmm_modem::{
    cpm::{CoherentCpmStream, CpmDemod, CpmParams, Mapping, TIMING_BW_BURST},
    pulse::{self, Norm},
    soft::SoftBit,
};
use sdrmm_wire::{
    CallGate, ChannelDescriptor, ChannelSettings, ClickProfile, DecoderEvent, DecoderFamily,
    DvFrame, DvFrameKind, EventKind,
};

use sdrmm_codec::voice::DstarVocoder;
use sdrmm_codec::voice::chip::ChipRate;
use sdrmm_decoder::voice::{Speaker, open_chip};
use sdrmm_decoder::{
    Channel, ChannelCtx, ChannelError, ChannelOutputs, NativeChannel, check_input_rate,
};

const INPUT_RATE_HZ: f64 = 48_000.0;

const CHANNEL_TAPS: usize = 129;

pub(crate) const BAUD: f64 = 4_800.0;
pub(crate) const DEVIATION_HZ: f64 = 1_200.0;
pub(crate) const BT: f64 = 0.5;
pub(crate) const PULSE_SPAN: usize = 3;
pub(crate) const MATCHED_SPAN: usize = 3;
pub(crate) const BANDWIDTH_HZ: f64 = 6_250.0;

pub(crate) const SYNC: u32 = 0x00AA_B468;
pub(crate) const SYNC_BITS: u32 = 24;
pub(crate) const SYNC_TOLERANCE: u32 = 2;
const SYNC_MASK: u128 = (1 << SYNC_BITS) - 1;

const FRAME_BITS: usize = 96;
const DATA_BITS: usize = 24;
const VOICE_BITS: usize = FRAME_BITS - DATA_BITS;
/// The soft bits kept back: a voice frame and the sync word behind it.
const RECENT_BITS: usize = VOICE_BITS + SYNC_BITS as usize;
const FRAMES_PER_SUPERFRAME: usize = 21;

const COHERENT_LOOP_BW: f64 = 0.01;
const COHERENT_TIMING_BW: f64 = 0.02;
const RELEASE_SYMBOLS: usize = FRAME_BITS;
const SYNC_SLACK: usize = 4;

const SCRAMBLER: [u8; 3] = [0x70, 0x4F, 0x93];

const TYPE_TEXT: u8 = 0x4;
const TYPE_HEADER: u8 = 0x5;

const HEADER_BYTES: usize = 41;
const CALLSIGN_LEN: usize = 8;
const PACKET_BYTES: usize = 6;
const SEGMENT_BYTES: usize = PACKET_BYTES - 1;
const MESSAGE_BLOCKS: usize = 4;
const MESSAGE_LEN: usize = MESSAGE_BLOCKS * SEGMENT_BYTES;
const ALL_BLOCKS: u8 = (1 << MESSAGE_BLOCKS) - 1;
const SAMPLES_PER_SYMBOL: usize = (INPUT_RATE_HZ / BAUD) as usize;
const FRAME_AUDIO: usize = sdrmm_decoder::AUDIO_RATE as usize * FRAME_BITS / BAUD as usize;

/// The bytes a field of `len` bytes takes as text, each one unreadable at worst.
const fn text_room(len: usize) -> usize {
    len * char::REPLACEMENT_CHARACTER.len_utf8()
}

/// The most voice frames a block of up to `block` samples ends: one a frame time, one the
/// sync word brings back and one for the symbol clock's slack.
const fn most_frames(block: usize) -> usize {
    block / (FRAME_BITS * SAMPLES_PER_SYMBOL) + 3
}

/// Outputs for the decoder not heard, with room for all a block makes it say.
fn shadow_outputs(block: usize) -> ChannelOutputs {
    let mut out = ChannelOutputs::default();
    out.audio_pcm.reserve(most_frames(block) * FRAME_AUDIO);
    out.events.reserve(most_frames(block));
    out
}

static DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "dstar".to_owned(),
    name: "D-STAR".to_owned(),
    summary: "D-STAR amateur digital voice".to_owned(),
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Discriminator,
    Coherent,
}

pub struct DstarChannel {
    demod: CpmDemod,
    coherent: CoherentCpmStream,
    slicer: Mapping,
    decoder: Decoder,
    coherent_decoder: Decoder,
    source: Source,
    unlocked: usize,
    soft: Vec<f32>,
    coherent_soft: Vec<f32>,
    shadow: ChannelOutputs,
}

pub(crate) fn cpm_params(sps: f64) -> CpmParams {
    CpmParams::from_deviation(
        Mapping::natural(2),
        DEVIATION_HZ,
        BAUD,
        pulse::gaussian_freq(sps, BT, PULSE_SPAN, Norm::Area),
        sps,
    )
}

fn dv_frame(kind: DvFrameKind) -> DvFrame {
    DvFrame::new("D-STAR", kind)
}

fn params(settings: &ChannelSettings) -> Result<DstarParams, ChannelError> {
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

impl NativeChannel for DstarChannel {
    fn descriptor() -> &'static ChannelDescriptor {
        &DESCRIPTOR
    }
    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        check_input_rate(ctx, &DESCRIPTOR)?;
        let chip = open_chip(params(&settings)?.vocoder.as_deref(), ChipRate::Dstar)?;
        let sps = ctx.input_rate / BAUD;
        let cpm = cpm_params(sps);
        let coherent = CoherentCpmStream::new(&cpm, COHERENT_LOOP_BW, COHERENT_TIMING_BW)
            .map_err(|e| ChannelError::InvalidSettings(e.to_string()))?
            .holding(ctx.largest_block);
        Ok(Self {
            demod: CpmDemod::new(
                &cpm,
                &pulse::gaussian(sps, BT, MATCHED_SPAN, Norm::Area),
                TIMING_BW_BURST,
            )
            .holding(ctx.largest_block),
            coherent,
            slicer: cpm.mapping().clone(),
            decoder: Decoder::with_vocoder(DstarVocoder::new().with_chip(chip)),
            coherent_decoder: Decoder::new(),
            source: Source::Discriminator,
            unlocked: 0,
            soft: ctx.block(),
            coherent_soft: ctx.block(),
            shadow: shadow_outputs(ctx.largest_block),
        })
    }
}

impl Channel for DstarChannel {
    fn apply(
        &mut self,
        settings: ChannelSettings,
        _out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        params(&settings)?;
        Ok(())
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        self.soft.clear();
        self.demod.process(iq, &mut self.soft);
        self.coherent_soft.clear();
        self.coherent.process(iq, &mut self.coherent_soft);
        self.follow_lock();
        self.shadow.reset();
        let (live, shadow) = match self.source {
            Source::Discriminator => (&mut *out, &mut self.shadow),
            Source::Coherent => (&mut self.shadow, &mut *out),
        };
        feed(&mut self.decoder, &self.soft, live);
        feed(&mut self.coherent_decoder, &self.coherent_soft, shadow);
        self.forward_shadow_calls(out);
        self.tap(out);
        match self.source {
            Source::Discriminator => self.decoder.vocoder.drain(&mut Speaker(out)),
            Source::Coherent => self.coherent_decoder.vocoder.drain(&mut Speaker(out)),
        }
    }
}

fn same_call(a: &DvFrame, b: &DvFrame) -> bool {
    a.kind == b.kind
        && match a.kind {
            DvFrameKind::Header => a.source_call == b.source_call,
            _ => a.text == b.text,
        }
}

/// Hands each symbol on as a soft bit: the levels sit at -1 and +1, a one above.
fn feed(decoder: &mut Decoder, soft: &[f32], out: &mut ChannelOutputs) {
    for &symbol in soft {
        decoder.push(SoftBit(symbol).to_fec(), out);
    }
}

impl DstarChannel {
    fn follow_lock(&mut self) {
        for &locked in self.coherent.locked() {
            self.unlocked = if locked { 0 } else { self.unlocked + 1 };
        }
        let next = match self.source {
            Source::Discriminator if self.coherent.is_locked() => Source::Coherent,
            Source::Coherent if self.unlocked >= RELEASE_SYMBOLS => Source::Discriminator,
            current => current,
        };
        if next == self.source {
            return;
        }
        self.source = next;
        match next {
            Source::Coherent => self.coherent_decoder.adopt(&self.decoder),
            Source::Discriminator => self.decoder.adopt(&self.coherent_decoder),
        }
        self.decoder
            .vocoder
            .swap_chip(&mut self.coherent_decoder.vocoder);
    }

    /// The tracker can change hands mid-call, so a call only the shadow decoder completed is
    /// still a call. Each side then knows what the other reported, so neither repeats it.
    fn forward_shadow_calls(&mut self, out: &mut ChannelOutputs) {
        let (live, shadow) = match self.source {
            Source::Discriminator => (&mut self.decoder, &mut self.coherent_decoder),
            Source::Coherent => (&mut self.coherent_decoder, &mut self.decoder),
        };
        for event in self.shadow.events.drain(..) {
            let Some(frame) = event.read::<DvFrame>() else {
                continue;
            };
            let heard_live = out
                .events
                .iter()
                .filter_map(DecoderEvent::read::<DvFrame>)
                .any(|live_frame| same_call(&live_frame, &frame));
            if !heard_live && live.first_to_hear(&frame) {
                out.events.push(event);
            }
        }
        shadow.reported.clone_from(&live.reported);
        shadow.announced.clone_from(&live.announced);
    }

    fn tap(&self, out: &mut ChannelOutputs) {
        match self.source {
            Source::Discriminator => {
                out.symbols
                    .cpm(&self.demod, &self.soft, &self.slicer, BAUD, INPUT_RATE_HZ);
            }
            Source::Coherent => out.symbols.levels(
                &self.coherent_soft,
                self.coherent.locked(),
                &self.slicer,
                BAUD,
                self.coherent.frequency_error_cycles_per_sample() * INPUT_RATE_HZ,
            ),
        }
    }
}

struct Decoder {
    register: u128,
    bit: usize,
    frame: usize,
    synced: bool,
    expecting: usize,
    data: u32,
    voice_bits: [Soft; VOICE_BITS],
    recent: [Soft; RECENT_BITS],
    pushed: usize,
    packet: Vec<u8>,
    header: Vec<u8>,
    heard: Vec<u8>,
    text: [u8; MESSAGE_LEN],
    blocks: u8,
    /// The call last reported, empty for none.
    reported: String,
    /// The message last reported, empty for none.
    announced: String,
    vocoder: DstarVocoder,
}

/// The header field at `offset` as text.
fn field(heard: &[u8], offset: usize, len: usize) -> Cow<'_, str> {
    String::from_utf8_lossy(heard.get(offset..offset + len).unwrap_or_default())
}

impl Decoder {
    fn new() -> Self {
        Self::with_vocoder(DstarVocoder::new())
    }

    fn with_vocoder(vocoder: DstarVocoder) -> Self {
        Self {
            register: 0,
            bit: 0,
            frame: 0,
            synced: false,
            expecting: 0,
            data: 0,
            voice_bits: [0; VOICE_BITS],
            recent: [0; RECENT_BITS],
            pushed: 0,
            packet: Vec::with_capacity(PACKET_BYTES),
            header: Vec::with_capacity(HEADER_BYTES),
            heard: Vec::with_capacity(HEADER_BYTES),
            text: [b' '; MESSAGE_LEN],
            blocks: 0,
            reported: String::with_capacity(text_room(CALLSIGN_LEN)),
            announced: String::with_capacity(text_room(MESSAGE_LEN)),
            vocoder,
        }
    }

    fn adopt(&mut self, other: &Self) {
        self.reported.clone_from(&other.reported);
        self.announced.clone_from(&other.announced);
        self.heard.clone_from(&other.heard);
        self.text = other.text;
        self.blocks = other.blocks;
    }

    fn first_to_hear(&mut self, frame: &DvFrame) -> bool {
        let (known, heard) = match frame.kind {
            DvFrameKind::Header => (&mut self.reported, &frame.source_call),
            DvFrameKind::Data => (&mut self.announced, &frame.text),
            _ => return false,
        };
        let Some(heard) = heard.as_deref().filter(|heard| *known != *heard) else {
            return false;
        };
        known.clear();
        known.push_str(heard);
        true
    }

    /// The superframe sync did not come back, so the transmission is over and nothing it
    /// said may carry into the next one.
    fn end_call(&mut self) {
        self.header.clear();
        self.heard.clear();
        self.text = [b' '; MESSAGE_LEN];
        self.blocks = 0;
        self.reported.clear();
        self.announced.clear();
        self.vocoder.reset();
    }

    fn push(&mut self, soft: Soft, out: &mut ChannelOutputs) {
        let bit = soft > 0;
        self.register = self.register << 1 | u128::from(bit);
        self.recent[self.pushed % RECENT_BITS] = soft;
        self.pushed = self.pushed.wrapping_add(1);
        if !self.synced {
            let expected = self.expecting > 0;
            let tolerance = if expected { SYNC_TOLERANCE } else { 0 };
            self.expecting = self.expecting.saturating_sub(1);
            if hamming_distance((self.register & SYNC_MASK) as u64, u64::from(SYNC)) <= tolerance {
                self.synced = true;
                self.bit = 0;
                self.frame = 1;
                self.packet.clear();
                if expected {
                    self.sync_frame_voice(out);
                } else {
                    self.header.clear();
                }
            } else if expected && self.expecting == 0 {
                self.end_call();
            }
            return;
        }
        self.bit += 1;
        if self.bit <= VOICE_BITS {
            self.voice_bits[self.bit - 1] = soft;
        }
        if self.bit > VOICE_BITS {
            self.data = self.data << 1 | u32::from(bit);
        }
        if self.bit < FRAME_BITS {
            return;
        }
        self.bit = 0;
        self.vocoder
            .decode(&self.voice_bits, false, &mut Speaker(out));
        let frame = self.frame;
        self.frame += 1;
        if self.frame >= FRAMES_PER_SUPERFRAME {
            self.synced = false;
            self.expecting = FRAME_BITS + SYNC_SLACK;
        }
        if !frame.is_multiple_of(FRAMES_PER_SUPERFRAME) {
            self.slow_data(frame, out);
        }
    }

    /// Plays the voice frame that came before the sync word, the oldest of the recent bits.
    fn sync_frame_voice(&mut self, out: &mut ChannelOutputs) {
        for (index, slot) in self.voice_bits.iter_mut().enumerate() {
            *slot = self.recent[(self.pushed + index) % RECENT_BITS];
        }
        self.vocoder
            .decode(&self.voice_bits, false, &mut Speaker(out));
    }

    fn slow_data(&mut self, frame: usize, out: &mut ChannelOutputs) {
        for (i, mask) in SCRAMBLER.into_iter().enumerate() {
            self.packet
                .push(((self.data >> (16 - i * 8)) as u8).reverse_bits() ^ mask);
        }
        if frame.is_multiple_of(2)
            && let Some(&packet) = self.packet.first_chunk::<PACKET_BYTES>()
        {
            self.packet.clear();
            self.packet_complete(&packet, out);
        } else if self.packet.len() > PACKET_BYTES {
            self.packet.clear();
        }
    }

    fn packet_complete(&mut self, packet: &[u8], out: &mut ChannelOutputs) {
        let kind = packet[0] >> 4;
        let length = usize::from(packet[0] & 0x0F).min(packet.len() - 1);
        match kind {
            TYPE_HEADER => self.header_packet(&packet[1..=length], out),
            TYPE_TEXT => {
                let block = usize::from(packet[0] & 0x03);
                let slot = block * SEGMENT_BYTES;
                self.text[slot..slot + SEGMENT_BYTES].copy_from_slice(&packet[1..PACKET_BYTES]);
                self.blocks |= 1 << block;
                if let Some(frame) = self.message_frame() {
                    out.events.push(DecoderEvent::of(&frame));
                }
            }
            _ => {}
        }
    }

    /// A header packet shorter than a full segment is the header's last, so a header that
    /// lost a packet ends there instead of shifting every one after it.
    fn header_packet(&mut self, segment: &[u8], out: &mut ChannelOutputs) {
        if self.header.len() + segment.len() > HEADER_BYTES {
            self.drop_header(out);
        }
        self.header.extend_from_slice(segment);
        if self.header.len() == HEADER_BYTES {
            if let Some(frame) = self.header_frame(out) {
                out.events.push(DecoderEvent::of(&frame));
            }
        } else if segment.len() < SEGMENT_BYTES {
            self.drop_header(out);
        }
    }

    fn drop_header(&mut self, out: &mut ChannelOutputs) {
        self.header.clear();
        out.reject(1);
    }

    fn call(&self, offset: usize, len: usize) -> Option<String> {
        let raw = field(&self.heard, offset, len);
        let text = raw.trim();
        (!text.is_empty()).then(|| text.to_owned())
    }

    fn call_frame(&self, kind: DvFrameKind) -> DvFrame {
        let mut frame = dv_frame(kind);
        frame.destination_call = self.call(19, CALLSIGN_LEN);
        frame.source_call = self.call(27, CALLSIGN_LEN);
        frame.via = self.call(3, CALLSIGN_LEN);
        frame.group_call = Some(frame.destination_call.as_deref() == Some("CQCQCQ"));
        frame
    }

    fn message_frame(&mut self) -> Option<DvFrame> {
        if self.blocks != ALL_BLOCKS || self.heard.is_empty() {
            return None;
        }
        let message = String::from_utf8_lossy(&self.text);
        let text = message.trim();
        if text.is_empty() || self.announced == text {
            return None;
        }
        self.announced.clear();
        self.announced.push_str(text);
        let mut frame = self.call_frame(DvFrameKind::Data);
        frame.text = Some(text.to_owned());
        Some(frame)
    }

    fn header_frame(&mut self, out: &mut ChannelOutputs) -> Option<DvFrame> {
        let (body, crc) = self.header.split_at(HEADER_BYTES - 2);
        let intact = crc16_x25(body) == u16::from_le_bytes([crc[0], crc[1]]);
        if !intact {
            self.header.clear();
            out.reject(1);
            return None;
        }
        std::mem::swap(&mut self.heard, &mut self.header);
        self.header.clear();
        let source = field(&self.heard, 27, CALLSIGN_LEN);
        let source = source.trim();
        if !source.is_empty() && self.reported == source {
            return None;
        }
        self.reported.clear();
        self.reported.push_str(source);
        Some(self.call_frame(DvFrameKind::Header))
    }
}

/// Bit errors Signal ID allows in the sync word, tighter than the decoder's own search.
const IDENT_SYNC_TOLERANCE: u32 = 1;

fn dstar_signatures() -> Vec<SignalSignature> {
    vec![
        SignalSignature::synced(
            "D-STAR",
            BANDWIDTH_HZ,
            FrameSync {
                symbol_rate_hz: BAUD,
                deviation_hz: DEVIATION_HZ,
                pulse: SyncPulse::Gaussian {
                    bt: BT,
                    pulse_span: PULSE_SPAN,
                    matched_span: MATCHED_SPAN,
                },
                bits: SYNC_BITS,
                tolerance: IDENT_SYNC_TOLERANCE,
                patterns: vec![u64::from(SYNC)],
                min_hits: 2,
            },
        )
        .on(AMATEUR_VU),
    ]
}

pub(crate) fn dstar_decoder() -> Native<DstarParams> {
    let decoder = Native::new::<DstarChannel>(|_| occupied_band())
        .filter(|_| Ok(channel_filter()))
        .signatures(dstar_signatures)
        .form(dstar_form)
        .kinds(dstar_kinds);
    cfg_select! {
        any(test, feature = "synth") => decoder.synth(synth::SIGNALS).recipes(synth::RECIPES),
        _ => decoder,
    }
}

pub(crate) fn dstar_form() -> Vec<SettingField> {
    with_vocoder(Vec::new())
}

fn dstar_kinds() -> Vec<KindSpec> {
    vec![]
}

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth::dstar as tx;
    use sdrmm_decoder_test_support::frames::{decode, decode_with_audio};
    use sdrmm_decoder_test_support::{Tallied, settings};
    use sdrmm_wire::ChannelParams;

    fn channel() -> DstarChannel {
        DstarChannel::new(
            ChannelCtx::at(INPUT_RATE_HZ),
            settings(ChannelParams::new("dstar", &DstarParams::default()).expect("dstar settings")),
        )
        .expect("dstar channel")
    }

    #[test]
    fn decodes_the_callsigns_from_the_slow_data_channel() {
        let call = tx::Call::default();
        let iq = tx::transmission(&call, INPUT_RATE_HZ);
        let frames = decode(&mut channel(), &iq);

        let header = frames.first().expect("a decoded frame");
        assert_eq!(header.mode, "D-STAR");
        assert_eq!(header.kind, DvFrameKind::Header);
        assert_eq!(header.source_call.as_deref(), Some(call.mycall.as_str()));
        assert_eq!(
            header.destination_call.as_deref(),
            Some(call.urcall.as_str())
        );
        assert_eq!(header.via.as_deref(), Some(call.repeater.as_str()));
        assert_eq!(header.group_call, Some(true));
    }

    #[test]
    fn every_call_between_stretches_of_noise_is_heard() {
        const NOISE_AMPLITUDE: f32 = 0.122;
        let gap = vec![Complex::default(); 14_400];
        let mut clean = gap.clone();
        let callers: Vec<String> = (b'A'..=b'H')
            .map(|last| format!("DL1AB{}", char::from(last)))
            .collect();
        for mycall in &callers {
            let call = tx::Call {
                mycall: mycall.clone(),
                ..tx::Call::default()
            };
            clean.extend(tx::transmission(&call, INPUT_RATE_HZ));
            clean.extend_from_slice(&gap);
        }
        let hiss = sdrmm_decoder_test_support::complex_noise(4, NOISE_AMPLITUDE, clean.len());
        let iq: Vec<Complex<f32>> = clean.iter().zip(hiss).map(|(&s, n)| s + n).collect();

        assert_eq!(headers(&iq, 4_096), callers);
        assert_eq!(headers(&clean, 65_536), callers, "a call was repeated");
    }

    fn headers(iq: &[Complex<f32>], block: usize) -> Vec<String> {
        let mut chan = channel();
        let mut out = ChannelOutputs::default();
        let mut heard = Vec::new();
        for chunk in iq.chunks(block) {
            out.reset();
            chan.process(chunk, &mut out);
            heard.extend(
                out.events
                    .iter()
                    .filter_map(DecoderEvent::read::<DvFrame>)
                    .filter(|frame| frame.kind == DvFrameKind::Header)
                    .filter_map(|frame| frame.source_call),
            );
        }
        heard
    }

    #[test]
    fn a_repeated_header_is_reported_once() {
        let iq = tx::transmission(&tx::Call::default(), INPUT_RATE_HZ);
        let frames = decode(&mut channel(), &iq);
        assert_eq!(
            frames
                .iter()
                .filter(|frame| frame.kind == DvFrameKind::Header)
                .count(),
            1,
            "{frames:?}"
        );
    }

    #[test]
    fn decodes_ambe_voice_to_audio() {
        let superframes = 4;
        let iq = tx::repeated_transmission(&tx::Call::default(), superframes, INPUT_RATE_HZ);
        let (_, audio) = decode_with_audio(&mut channel(), &iq);
        let acquired_without_voice = 1;
        let expected = superframes * FRAMES_PER_SUPERFRAME - acquired_without_voice;
        assert_eq!(
            audio.len(),
            expected * 960,
            "the frame carrying the superframe sync lost its voice"
        );
        assert!(audio.iter().all(|sample| sample.is_finite()));
        assert!(audio.iter().all(|sample| sample.abs() <= 1.0));
    }

    #[test]
    fn a_header_that_fails_its_checksum_is_reported_as_rejected() {
        let iq = tx::transmission_with_broken_header(&tx::Call::default(), INPUT_RATE_HZ);
        let mut chan = Tallied::new(channel());

        let frames = decode(&mut chan, &iq);

        assert!(
            frames.is_empty(),
            "a broken header was reported: {frames:?}"
        );
        assert!(
            chan.losses().rejected() > 0,
            "a broken header was dropped in silence"
        );
    }

    #[test]
    fn the_frame_sync_is_the_published_preamble_and_two_maximal_length_sequences() {
        const SPEC_TEN_BIT_SYNC: &str = "1010101010";
        const SPEC_MAXIMAL_LENGTH_SEQUENCE: &str = "1101000";
        let on_air = format!(
            "{SPEC_TEN_BIT_SYNC}{SPEC_MAXIMAL_LENGTH_SEQUENCE}{SPEC_MAXIMAL_LENGTH_SEQUENCE}"
        );
        assert_eq!(on_air.len(), SYNC_BITS as usize);
        let expected = on_air
            .bytes()
            .fold(0u32, |word, bit| word << 1 | u32::from(bit == b'1'));
        assert_eq!(SYNC, expected);
    }

    #[test]
    fn the_slow_data_scrambler_is_the_published_seven_stage_sequence() {
        const SPEC_STAGES: usize = 7;
        const SPEC_TAP: usize = 4;
        let mut history = [true; SPEC_STAGES];
        let mut on_air = [0u8; SCRAMBLER.len()];
        for index in 0..SCRAMBLER.len() * 8 {
            let bit = history[SPEC_STAGES - 1] ^ history[SPEC_TAP - 1];
            history.rotate_right(1);
            history[0] = bit;
            on_air[index / 8] |= u8::from(bit) << (7 - index % 8);
        }
        let descrambled: [u8; SCRAMBLER.len()] = std::array::from_fn(|i| on_air[i].reverse_bits());
        assert_eq!(descrambled, SCRAMBLER);
    }

    fn jarl_header() -> Vec<u8> {
        let mut header = vec![0u8, 0, 0];
        for field in ["DB0ABC B", "DB0ABC B", "CQCQCQ  ", "DL1ABC  "] {
            header.extend_from_slice(field.as_bytes());
        }
        header.extend_from_slice(b"SDR ");
        header.extend_from_slice(&crc16_x25(&header).to_le_bytes());
        assert_eq!(header.len(), HEADER_BYTES);
        header
    }

    fn header_packets(header: &[u8]) -> Vec<[u8; PACKET_BYTES]> {
        header
            .chunks(SEGMENT_BYTES)
            .map(|segment| {
                let mut packet = [0x66u8; PACKET_BYTES];
                packet[0] = TYPE_HEADER << 4 | segment.len() as u8;
                packet[1..=segment.len()].copy_from_slice(segment);
                packet
            })
            .collect()
    }

    #[test]
    fn slow_data_built_to_the_jarl_mini_header_rules_reports_the_call_and_its_message() {
        const SPEC_MESSAGE: &str = "hello from SDRmm";
        let mut decoder = Decoder::new();
        let mut out = ChannelOutputs::default();
        for packet in header_packets(&jarl_header()) {
            decoder.packet_complete(&packet, &mut out);
        }
        let padded = format!("{SPEC_MESSAGE:<MESSAGE_LEN$}");
        for (block, segment) in padded.as_bytes().chunks(SEGMENT_BYTES).enumerate() {
            let mut packet = [0x66u8; PACKET_BYTES];
            packet[0] = TYPE_TEXT << 4 | block as u8;
            packet[1..PACKET_BYTES].copy_from_slice(segment);
            decoder.packet_complete(&packet, &mut out);
        }

        let frames: Vec<DvFrame> = out
            .events
            .iter()
            .filter_map(DecoderEvent::read::<DvFrame>)
            .collect();
        let header_frame = frames
            .iter()
            .find(|frame| frame.kind == DvFrameKind::Header)
            .expect("a header frame");
        assert_eq!(header_frame.source_call.as_deref(), Some("DL1ABC"));
        assert_eq!(header_frame.destination_call.as_deref(), Some("CQCQCQ"));
        assert_eq!(header_frame.via.as_deref(), Some("DB0ABC B"));

        let message = frames
            .iter()
            .find(|frame| frame.text.is_some())
            .expect("the slow data message never reached a frame");
        assert_eq!(message.text.as_deref(), Some(SPEC_MESSAGE));
        assert_eq!(message.source_call.as_deref(), Some("DL1ABC"));

        let before = out.events.len();
        for (block, segment) in padded.as_bytes().chunks(SEGMENT_BYTES).enumerate() {
            let mut packet = [0x66u8; PACKET_BYTES];
            packet[0] = TYPE_TEXT << 4 | block as u8;
            packet[1..PACKET_BYTES].copy_from_slice(segment);
            decoder.packet_complete(&packet, &mut out);
        }
        assert_eq!(out.events.len(), before, "the message repeated");
    }

    #[test]
    fn a_header_that_lost_a_packet_lets_the_next_one_decode() {
        let packets = header_packets(&jarl_header());
        let mut decoder = Decoder::new();
        let mut out = ChannelOutputs::default();
        for (index, packet) in packets.iter().enumerate() {
            if index != 2 {
                decoder.packet_complete(packet, &mut out);
            }
        }
        assert!(out.events.is_empty());
        assert_eq!(
            out.losses().rejected(),
            1,
            "the short header was dropped in silence"
        );

        for packet in &packets {
            decoder.packet_complete(packet, &mut out);
        }
        let calls: Vec<Option<String>> = out
            .events
            .iter()
            .filter_map(DecoderEvent::read::<DvFrame>)
            .map(|frame| frame.source_call)
            .collect();
        assert_eq!(calls, vec![Some("DL1ABC".to_owned())]);
    }

    fn calls_apart(calls: &[Vec<Complex<f32>>]) -> Vec<Complex<f32>> {
        let gap = vec![Complex::default(); 14_400];
        let mut iq = gap.clone();
        for call in calls {
            iq.extend_from_slice(call);
            iq.extend_from_slice(&gap);
        }
        iq
    }

    #[test]
    fn a_second_call_from_the_same_station_is_heard() {
        let call = tx::transmission(&tx::Call::default(), INPUT_RATE_HZ);
        let iq = calls_apart(&[call.clone(), call]);
        assert_eq!(headers(&iq, 4_096), vec!["DL1ABC", "DL1ABC"]);
    }

    #[test]
    fn a_call_without_a_header_takes_no_text_from_the_last() {
        let first = tx::Call {
            text: "first call".to_owned(),
            ..tx::Call::default()
        };
        let second = tx::Call {
            mycall: "DL2XYZ".to_owned(),
            text: "second call".to_owned(),
            ..tx::Call::default()
        };
        let iq = calls_apart(&[
            tx::transmission(&first, INPUT_RATE_HZ),
            tx::transmission_with_broken_header(&second, INPUT_RATE_HZ),
        ]);
        let texts: Vec<String> = decode(&mut channel(), &iq)
            .into_iter()
            .filter_map(|frame| frame.text)
            .collect();
        assert_eq!(texts, vec!["first call"]);
    }

    #[test]
    fn the_header_checksum_matches_the_published_crc_ccitt_check_value() {
        assert_eq!(crc16_x25(b"123456789"), 0x906E);
    }

    #[test]
    fn noise_plays_no_voice() {
        let noise = sdrmm_decoder_test_support::complex_noise(7, 0.5, 4_800_000);
        let mut channel = channel();
        let mut out = ChannelOutputs::default();
        for chunk in noise.chunks(4_096) {
            channel.process(chunk, &mut out);
        }
        assert!(out.audio_pcm.is_empty(), "{} samples", out.audio_pcm.len());
    }

    #[test]
    fn noise_decodes_to_nothing() {
        let noise = sdrmm_decoder_test_support::complex_noise(81, 0.5, 400_000);
        assert!(decode(&mut channel(), &noise).is_empty());
    }

    fn weak(snr_db: f32, offset_hz: f64, seed: u64) -> Vec<Complex<f32>> {
        let mut iq = vec![Complex::new(0.0, 0.0); 9_600];
        iq.extend(tx::repeated_transmission(
            &tx::Call::default(),
            6,
            INPUT_RATE_HZ,
        ));
        let step = std::f64::consts::TAU * offset_hz / INPUT_RATE_HZ;
        for (k, s) in iq.iter_mut().enumerate() {
            let theta = step * k as f64;
            *s *= Complex::new(theta.cos() as f32, theta.sin() as f32);
        }
        let signal_power = 1.0;
        let sigma = (signal_power / 10f32.powf(snr_db / 10.0) / 2.0).sqrt();
        sdrmm_decoder_test_support::add_awgn(&mut iq, sigma, seed);
        let mut filtered = Vec::new();
        sdrmm_decoder_test_support::built_filter(channel_filter(), DESCRIPTOR.input_rate_hz)
            .process(&iq, &mut filtered);
        filtered
    }

    fn discriminator_headers(iq: &[Complex<f32>]) -> usize {
        let sps = INPUT_RATE_HZ / BAUD;
        let cpm = cpm_params(sps);
        let mut demod = CpmDemod::new(
            &cpm,
            &pulse::gaussian(sps, BT, MATCHED_SPAN, Norm::Area),
            TIMING_BW_BURST,
        );
        let mut decoder = Decoder::new();
        let mut out = ChannelOutputs::default();
        let mut soft = Vec::new();
        demod.process(iq, &mut soft);
        feed(&mut decoder, &soft, &mut out);
        out.events.len()
    }

    #[test]
    fn the_voice_before_a_late_sync_keeps_its_soft_bits() {
        let mut decoder = Decoder::new();
        let mut out = ChannelOutputs::default();
        decoder.expecting = RECENT_BITS + 50;
        let voice: Vec<Soft> = (0..VOICE_BITS)
            .map(|index| (index as Soft % 50 + 1) * if index % 3 == 0 { -1 } else { 1 })
            .collect();
        for _ in 0..30 {
            decoder.push(0, &mut out);
        }
        decoder.expecting = RECENT_BITS;
        for &value in &voice {
            decoder.push(value, &mut out);
        }
        for place in (0..SYNC_BITS).rev() {
            decoder.push(sdrmm_dsp::soft(SYNC >> place & 1 == 1), &mut out);
        }
        assert!(decoder.synced);
        assert_eq!(decoder.voice_bits.as_slice(), voice.as_slice());
    }

    #[test]
    fn coherent_detection_decodes_headers_the_discriminator_loses() {
        let (mut coherent, mut discriminator) = (0, 0);
        for seed in 0..4 {
            let iq = weak(-2.0, 700.0, 0x5eed + seed);
            coherent += usize::from(!decode(&mut channel(), &iq).is_empty());
            discriminator += usize::from(discriminator_headers(&iq) > 0);
        }
        assert_eq!(coherent, 4, "coherent decoded {coherent} of 4");
        assert_eq!(
            discriminator, 0,
            "discriminator decoded {discriminator} of 4"
        );
    }
}
