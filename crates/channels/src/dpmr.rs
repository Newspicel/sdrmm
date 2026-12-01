use sdrmm_decoder::voice::with_vocoder;
use sdrmm_dsp::field_msb;
use sdrmm_wire::{FrameSync, LAND_MOBILE, SignalSignature, SyncPulse};
mod model;
#[cfg(any(test, feature = "synth"))]
pub mod synth;
pub use model::*;
use sdrmm_decoder::registry::Native;
use sdrmm_wire::FilterSpec;
use sdrmm_wire::{KindSpec, SettingField};
use std::sync::LazyLock;

use num_complex::Complex;
use sdrmm_dsp::{CONFIDENT, ParityCode, Prbs, PrbsSpec, Soft, crc_msb_bits, crc8_msb};
use sdrmm_modem::cpm::CpmDemod;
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
use sdrmm_modem::cpm::c4fm::{self, DibitWindow, c4fm_demod, c4fm_params};
use std::ops::Neg;

const INPUT_RATE_HZ: f64 = 48_000.0;

const CHANNEL_TAPS: usize = 129;

pub(crate) const BAUD: f64 = 2_400.0;
pub(crate) const DEVIATION_HZ: f64 = 1_050.0;
pub(crate) const RRC_ALPHA: f64 = 0.2;
pub(crate) const BANDWIDTH_HZ: f64 = 6_250.0;

pub(crate) const FS1: u64 = 0x57FF_5F75_D577;
pub(crate) const FS4: u64 = 0xFD55_F5DF_7FDD;
const FS3: u64 = 0x7D_DFF5;
const FS2: u64 = 0x5F_F77D;
pub(crate) const LONG_SYNC_BITS: u32 = 48;
const SHORT_SYNC_BITS: u32 = 24;
pub(crate) const LONG_TOLERANCE: u32 = 4;
const SHORT_TOLERANCE: u32 = 2;

const CHANNEL_CODE_ZERO: u32 = 0x57_5F77;
const CHANNEL_CODE_ROWS: [u32; 6] = [
    0x57_7577, 0x57_DD75, 0x55_577D, 0x5F_555F, 0x77_5DD7, 0xD7_55F7,
];
const CHANNEL_CODE_TOLERANCE: u32 = 1;
const HAMMING_WORD_BITS: usize = 12;

const HI_BITS: usize = 72;
const HI_CODED_BITS: usize = 120;
const HI_BLOCKS: usize = 10;
const HI_SYMBOLS: usize = HI_CODED_BITS / 2;
const CC_SYMBOLS: usize = 12;
const HEADER_SYMBOLS: usize = HI_SYMBOLS * 2 + CC_SYMBOLS;
const SUPERFRAME_SYMBOLS: usize = 756;
const TCH_STARTS: [usize; 4] = [36, 228, 420, 612];
const TCH_SYMBOLS: usize = 144;
const AMBE_SYMBOLS: usize = 36;
const CCH_STARTS: [usize; 4] = [0, 192, 384, 576];
const CCH_BITS: usize = 72;
const CCH_INFO_BITS: usize = 48;
const CCH_CRC_BITS: usize = 7;
const FRAME_SYMBOLS: usize = 192;
const SYNC_SYMBOLS: usize = SHORT_SYNC_BITS as usize / 2;
/// Symbols a frame sync may land early or late by and still be the one expected there.
const SYNC_SLIP: usize = 2;
/// Frames a call is followed through without a sync before it counts as lost.
const FRAMES_UNTIL_LOST: usize = 4;

static DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "dpmr".to_owned(),
    name: "dPMR".to_owned(),
    summary: "dPMR two-way radio voice".to_owned(),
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

pub struct DpmrChannel {
    demod: CpmDemod,
    symbols: Vec<f32>,
    decoder: Decoder,
}

fn dv_frame(kind: DvFrameKind) -> DvFrame {
    DvFrame {
        code_style: CodeStyle::Ran,
        ..DvFrame::new("dPMR", kind)
    }
}

fn params(settings: &ChannelSettings) -> Result<DpmrParams, ChannelError> {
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

impl NativeChannel for DpmrChannel {
    fn descriptor() -> &'static ChannelDescriptor {
        &DESCRIPTOR
    }
    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        check_input_rate(ctx, &DESCRIPTOR)?;
        let chip = open_chip(params(&settings)?.vocoder.as_deref(), ChipRate::Half)?;
        Ok(Self {
            demod: c4fm_demod(&c4fm_params(ctx.input_rate, BAUD, DEVIATION_HZ, RRC_ALPHA))
                .holding(ctx.largest_block),
            symbols: ctx.block(),
            decoder: Decoder::new(MbeDecoder::half_rate().with_chip(chip)),
        })
    }
}

impl Channel for DpmrChannel {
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
        self.decoder.vocoder.drain(&mut Speaker(out));
    }
}

struct Decoder {
    window: DibitWindow,
    countdown: usize,
    pending: Option<Pending>,
    soft: Vec<Soft>,
    voice: Vec<i8>,
    in_call: bool,
    voice_call: bool,
    inverted: bool,
    reported: Option<(u32, u32)>,
    id_halves: [Option<u32>; 4],
    vocoder: MbeDecoder,
    searched: usize,
}

/// What one payload frame's CCH carries.
struct ControlChannel {
    number: usize,
    id_half: u32,
    mode: u32,
}

#[derive(Clone, Copy)]
enum Pending {
    Header { fs4: bool },
    Superframe,
}

impl Decoder {
    fn new(vocoder: MbeDecoder) -> Self {
        Self {
            window: DibitWindow::new(SUPERFRAME_SYMBOLS),
            countdown: 0,
            pending: None,
            soft: Vec::with_capacity(SUPERFRAME_SYMBOLS * 2),
            voice: Vec::with_capacity(SUPERFRAME_SYMBOLS * 2),
            in_call: false,
            voice_call: false,
            inverted: false,
            reported: None,
            id_halves: [None; 4],
            vocoder,
            searched: 0,
        }
    }

    fn push(&mut self, symbol: f32, out: &mut ChannelOutputs) {
        self.window.push(symbol);
        let guessing = !self.in_call && matches!(self.pending, Some(Pending::Superframe));
        if guessing && self.header_sync() {
            return;
        }
        if self.countdown > 0 {
            self.countdown -= 1;
            if self.countdown == 0 {
                self.searched = 0;
                match self.pending.take() {
                    Some(Pending::Header { fs4 }) => match self.header(fs4) {
                        Some((frame, voice_call)) => {
                            let call = frame.destination.zip(frame.source);
                            let repeated = self.in_call && call == self.reported;
                            self.in_call = true;
                            self.voice_call = voice_call;
                            self.reported = call;
                            if !repeated {
                                self.id_halves = [None; 4];
                                out.events.push(DecoderEvent::of(&frame));
                            }
                        }
                        None => out.reject(1),
                    },
                    Some(Pending::Superframe) => self.superframe(out),
                    None => {}
                }
            }
            return;
        }
        if self.pending.is_some() {
            return;
        }
        if self.header_sync() {
            return;
        }
        if !self.in_call {
            self.late_entry_sync();
            return;
        }
        self.searched += 1;
        let Some(frame) = self.frame_boundary() else {
            if self.searched > FRAMES_UNTIL_LOST * FRAME_SYMBOLS + SYNC_SYMBOLS + SYNC_SLIP {
                self.lose_call(out);
            }
            return;
        };
        let fs2 = self.observed(FS2);
        if frame == 0 && self.window.sync_distance(fs2, SHORT_SYNC_BITS) <= SHORT_TOLERANCE {
            self.window.anchor(fs2, SHORT_SYNC_BITS);
            self.await_superframe();
            return;
        }
        let fs3 = self.observed(FS3);
        if self.window.sync_distance(fs3, SHORT_SYNC_BITS) <= SHORT_TOLERANCE {
            self.window.anchor(fs3, SHORT_SYNC_BITS);
            self.end_call();
            out.events
                .push(DecoderEvent::of(&dv_frame(DvFrameKind::Terminator)));
        }
    }

    /// Which frame after the last one decoded the window's sync would open, when it sits where
    /// a frame sync can. A superframe's next sync is FS2 and an end frame's FS3 may follow any
    /// frame, but neither is looked for inside one: their patterns sit within the tolerance of
    /// channel codes and header fields.
    fn frame_boundary(&self) -> Option<usize> {
        let since = self
            .searched
            .checked_sub(SYNC_SYMBOLS.saturating_sub(SYNC_SLIP))?;
        let frame = (since + SYNC_SLIP) / FRAME_SYMBOLS;
        let offset = since % FRAME_SYMBOLS;
        (frame < FRAMES_UNTIL_LOST
            && (offset <= 2 * SYNC_SLIP || offset + SYNC_SLIP >= FRAME_SYMBOLS))
            .then_some(frame)
    }

    fn header_sync(&mut self) -> bool {
        for (sync, fs4) in [(FS1, false), (FS4, true)] {
            if self.window.sync_distance(sync, LONG_SYNC_BITS) <= LONG_TOLERANCE {
                self.window.anchor(sync, LONG_SYNC_BITS);
                self.pending = Some(Pending::Header { fs4 });
                self.countdown = HEADER_SYMBOLS;
                return true;
            }
        }
        false
    }

    /// Joins a call whose header was missed on a payload sync of either polarity. The short
    /// sync alone could be noise, so the CCH checksums decide and it never trains the levels.
    fn late_entry_sync(&mut self) {
        for inverted in [false, true] {
            let fs2 = if inverted {
                c4fm::inverted(FS2, SHORT_SYNC_BITS)
            } else {
                FS2
            };
            if self.window.sync_distance(fs2, SHORT_SYNC_BITS) <= SHORT_TOLERANCE {
                self.inverted = inverted;
                self.await_superframe();
                return;
            }
        }
    }

    fn await_superframe(&mut self) {
        self.pending = Some(Pending::Superframe);
        self.countdown = SUPERFRAME_SYMBOLS;
    }

    /// Drops a call whose syncs stopped and counts it, since its end was never heard. Its ids
    /// stay reported, so rejoining the same call says nothing new, but half-read ids go, so they
    /// cannot mix into the next call's.
    fn lose_call(&mut self, out: &mut ChannelOutputs) {
        out.reject(1);
        self.in_call = false;
        self.voice_call = false;
        self.id_halves = [None; 4];
    }

    fn end_call(&mut self) {
        self.in_call = false;
        self.voice_call = false;
        self.reported = None;
        self.id_halves = [None; 4];
    }

    fn observed(&self, sync: u64) -> u64 {
        if self.inverted {
            c4fm::inverted(sync, SHORT_SYNC_BITS)
        } else {
            sync
        }
    }

    fn header(&mut self, fs4: bool) -> Option<(DvFrame, bool)> {
        self.window.soft_bits(0, HEADER_SYMBOLS, &mut self.soft);
        for inverted in [false, true] {
            if inverted {
                invert_dibits(&mut self.soft);
            }
            let hi = header_info(&self.soft[..HI_CODED_BITS])
                .or_else(|| header_info(&self.soft[HI_CODED_BITS + CC_SYMBOLS * 2..]));
            if let Some(hi) = hi {
                self.inverted = inverted;
                return Some(self.header_frame(&hi, fs4 != inverted));
            }
        }
        None
    }

    fn header_frame(&self, hi: &[bool], packet: bool) -> (DvFrame, bool) {
        let mut frame = dv_frame(if packet {
            DvFrameKind::Data
        } else {
            DvFrameKind::Header
        });
        frame.color_code =
            channel_code_number(&self.soft[HI_CODED_BITS..HI_CODED_BITS + CC_SYMBOLS * 2]);
        frame.destination = Some(field_msb(hi, 4, 24));
        frame.source = Some(field_msb(hi, 28, 24));
        let mode = field_msb(hi, 52, 3);
        (frame, voice_mode(mode))
    }

    fn superframe(&mut self, out: &mut ChannelOutputs) {
        self.window.soft_bits(0, SUPERFRAME_SYMBOLS, &mut self.soft);
        if self.inverted {
            invert_dibits(&mut self.soft);
        }
        self.read_control_channels(out);
        if !self.voice_call {
            return;
        }
        self.window
            .vocoder_soft_bits(0, SUPERFRAME_SYMBOLS, &mut self.voice);
        if self.inverted {
            invert_dibits(&mut self.voice);
        }
        for start in TCH_STARTS {
            for frame_start in (start..start + TCH_SYMBOLS).step_by(AMBE_SYMBOLS) {
                let at = frame_start * 2;
                let frame: Option<&[i8; HALF_RATE_SOFT_BITS]> = self
                    .voice
                    .get(at..at + HALF_RATE_SOFT_BITS)
                    .and_then(|frame| frame.try_into().ok());
                if let Some(frame) = frame {
                    self.vocoder
                        .play_half(&half_soft_frame(frame), &mut Speaker(out));
                }
            }
        }
    }
}

impl Decoder {
    /// Collects the called and own IDs from the CCHs and reports a call the header did not
    /// name once both are whole.
    fn read_control_channels(&mut self, out: &mut ChannelOutputs) {
        let mut mode = None;
        for start in CCH_STARTS {
            let coded = &self.soft[start * 2..start * 2 + CCH_BITS];
            match control_channel(coded) {
                Some(cch) => {
                    self.id_halves[cch.number] = Some(cch.id_half);
                    mode = Some(cch.mode);
                }
                None if self.in_call => out.reject(1),
                None => {}
            }
        }
        let Some(mode) = mode else {
            return;
        };
        self.in_call = true;
        self.voice_call = voice_mode(mode);
        let [
            Some(called_high),
            Some(called_low),
            Some(own_high),
            Some(own_low),
        ] = self.id_halves
        else {
            return;
        };
        let call = (called_high << 12 | called_low, own_high << 12 | own_low);
        if self.reported == Some(call) {
            return;
        }
        let mut frame = dv_frame(DvFrameKind::Header);
        (frame.destination, frame.source) = (Some(call.0), Some(call.1));
        frame.late_entry = Some(true);
        self.reported = Some(call);
        out.events.push(DecoderEvent::of(&frame));
    }
}

fn voice_mode(mode: u32) -> bool {
    matches!(mode, 0 | 1 | 5)
}

fn control_channel(coded: &[Soft]) -> Option<ControlChannel> {
    let mut info = [false; CCH_INFO_BITS];
    read_blocks(coded, &mut info)?;
    let checked = CCH_INFO_BITS - CCH_CRC_BITS;
    let crc = crc_msb_bits(
        0x09,
        CCH_CRC_BITS as u32,
        0,
        info[..checked].iter().copied(),
    );
    (crc == field_msb(&info, checked, CCH_CRC_BITS)).then(|| ControlChannel {
        number: field_msb(&info, 0, 2) as usize,
        id_half: field_msb(&info, 2, 12),
        mode: field_msb(&info, 14, 3),
    })
}

fn channel_code(number: u8) -> u32 {
    CHANNEL_CODE_ROWS
        .iter()
        .enumerate()
        .filter(|(bit, _)| number >> bit & 1 == 1)
        .fold(CHANNEL_CODE_ZERO, |code, (_, &row)| {
            code ^ row ^ CHANNEL_CODE_ZERO
        })
}

/// The channel code nearest `received`, if it is at most [`CHANNEL_CODE_TOLERANCE`] confident
/// errors away and strictly nearer than any other. A weak error costs its confidence.
fn channel_code_number(received: &[Soft]) -> Option<u16> {
    let mut best = (0u8, i32::MAX);
    let mut runner_up = i32::MAX;
    for number in 0..64u8 {
        let distance = soft_distance(channel_code(number), received);
        if distance < best.1 {
            runner_up = best.1;
            best = (number, distance);
        } else {
            runner_up = runner_up.min(distance);
        }
    }
    let tolerance = CHANNEL_CODE_TOLERANCE as i32 * i32::from(CONFIDENT);
    (best.1 <= tolerance && best.1 < runner_up).then_some(u16::from(best.0))
}

fn soft_distance(code: u32, received: &[Soft]) -> i32 {
    let last = received.len().saturating_sub(1);
    received
        .iter()
        .enumerate()
        .filter(|&(place, &value)| (value > 0) != (code >> (last - place) & 1 == 1))
        .map(|(_, &value)| i32::from(value.clamp(-CONFIDENT, CONFIDENT)).abs())
        .sum()
}

/// x^9 + x^5 + 1 from all ones, read from its far end.
const SCRAMBLER: PrbsSpec = PrbsSpec {
    stages: 9,
    taps: 0x110,
    seed: 0x1FF,
};

fn descramble(soft: &mut [Soft]) {
    let mut prbs = Prbs::new(SCRAMBLER);
    for value in soft {
        if prbs.next_tail_bit() {
            *value = -*value;
        }
    }
}

/// Flips the sign bit of every dibit, as an inverted channel sends it.
fn invert_dibits<T: Copy + Neg<Output = T>>(soft: &mut [T]) {
    for value in soft.iter_mut().step_by(2) {
        *value = -*value;
    }
}

/// Descrambles `coded`, Hamming (12,8) words sent row by row across the blocks, decodes each
/// soft and writes its eight data bits to `info`.
fn read_blocks(coded: &[Soft], info: &mut [bool]) -> Option<()> {
    let blocks = coded.len() / HAMMING_WORD_BITS;
    let mut descrambled = [0; HI_CODED_BITS];
    let descrambled = descrambled.get_mut(..coded.len())?;
    descrambled.copy_from_slice(coded);
    descramble(descrambled);
    let mut decoded = [false; HAMMING_WORD_BITS];
    let data_bits = info.as_chunks_mut::<8>().0;
    for (block, data) in data_bits.iter_mut().take(blocks).enumerate() {
        let word: [Soft; HAMMING_WORD_BITS] =
            std::array::from_fn(|row| descrambled[row * blocks + block]);
        ParityCode::HAMMING_12_8.decode_soft(&word, &mut decoded)?;
        data.copy_from_slice(&decoded[..8]);
    }
    Some(())
}

fn header_info(coded: &[Soft]) -> Option<[bool; HI_BITS]> {
    let mut decoded = [false; HI_BLOCKS * 8];
    read_blocks(coded, &mut decoded)?;
    let bytes: [u8; HI_BLOCKS] = std::array::from_fn(|byte| field_msb(&decoded, byte * 8, 8) as u8);
    (crc8(&bytes[..9]) == bytes[9]).then(|| std::array::from_fn(|bit| decoded[bit]))
}

fn crc8(data: &[u8]) -> u8 {
    crc8_msb(0x07, 0, data)
}

fn dpmr_signatures() -> Vec<SignalSignature> {
    vec![
        SignalSignature::synced(
            "dPMR",
            BANDWIDTH_HZ,
            FrameSync {
                symbol_rate_hz: BAUD,
                deviation_hz: DEVIATION_HZ,
                pulse: SyncPulse::C4fm { alpha: RRC_ALPHA },
                bits: LONG_SYNC_BITS,
                tolerance: LONG_TOLERANCE,
                patterns: vec![FS1, FS4],
                min_hits: 1,
            },
        )
        .on(LAND_MOBILE),
    ]
}

pub(crate) fn dpmr_decoder() -> Native<DpmrParams> {
    let decoder = Native::new::<DpmrChannel>(|_| occupied_band())
        .filter(|_| Ok(channel_filter()))
        .signatures(dpmr_signatures)
        .form(dpmr_form)
        .kinds(dpmr_kinds);
    cfg_select! {
        any(test, feature = "synth") => decoder.recipes(synth::RECIPES),
        _ => decoder,
    }
}

pub(crate) fn dpmr_form() -> Vec<SettingField> {
    with_vocoder(Vec::new())
}

fn dpmr_kinds() -> Vec<KindSpec> {
    vec![]
}

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests {
    use super::*;
    use sdrmm_dsp::soft;

    fn scramble(bits: &mut [bool]) {
        let mut sequence = vec![CONFIDENT; bits.len()];
        descramble(&mut sequence);
        for (bit, key) in bits.iter_mut().zip(sequence) {
            *bit ^= key < 0;
        }
    }

    fn soften(bits: &[bool]) -> Vec<Soft> {
        bits.iter().map(|&bit| soft(bit)).collect()
    }

    fn code_soft(code: u32) -> Vec<Soft> {
        (0..24)
            .rev()
            .map(|bit| soft(code >> bit & 1 == 1))
            .collect()
    }

    /// Flips `places` of `soft`, to full confidence or weakly.
    fn flipped(soft: &[Soft], places: &[usize], weak: bool) -> Vec<Soft> {
        let mut out = soft.to_vec();
        for &place in places {
            out[place] = if weak { -out[place] / 4 } else { -out[place] };
        }
        out
    }

    #[test]
    fn the_scrambler_matches_its_right_shifting_register() {
        let mut register = 0x1FFu16;
        let mut expected = [false; 400];
        for bit in &mut expected {
            *bit = register & 1 == 1;
            let feedback = (register ^ register >> 4) & 1;
            register = register >> 1 | feedback << 8;
        }
        let mut bits = [false; 400];
        scramble(&mut bits);
        assert_eq!(bits, expected);
    }
    use crate::synth::dpmr as tx;
    use sdrmm_codec::voice::testutil::half_rate_frames;
    use sdrmm_decoder_test_support::frames::{assert_tone_audio, decode, decode_with_audio};
    use sdrmm_decoder_test_support::settings;
    use sdrmm_wire::ChannelParams;

    fn channel() -> DpmrChannel {
        DpmrChannel::new(
            ChannelCtx::at(INPUT_RATE_HZ),
            settings(ChannelParams::new("dpmr", &DpmrParams::default()).expect("dpmr settings")),
        )
        .expect("dpmr channel")
    }

    #[test]
    fn a_header_that_cannot_be_read_is_reported_as_rejected() {
        let iq = tx::transmission_with_unreadable_header(&tx::Call::default(), INPUT_RATE_HZ);
        let mut chan = sdrmm_decoder_test_support::Tallied::new(channel());

        let frames = decode(&mut chan, &iq);

        let headers: Vec<&DvFrame> = frames
            .iter()
            .filter(|frame| frame.kind == DvFrameKind::Header)
            .collect();
        assert!(
            headers.iter().all(|frame| frame.late_entry == Some(true)),
            "an unreadable header was reported: {frames:?}"
        );
        let call = tx::Call::default();
        assert!(
            headers
                .iter()
                .any(|frame| frame.destination == Some(call.called)
                    && frame.source == Some(call.own)),
            "the control channel did not name the call: {frames:?}"
        );
        assert!(
            chan.losses().rejected() > 0,
            "an unreadable header was dropped in silence"
        );
    }

    #[test]
    fn a_call_whose_header_noise_hid_is_named_by_its_control_channel() {
        const NOISE_AMPLITUDE: f32 = 0.5;
        let gap = vec![Complex::default(); 14_400];
        let mut clean = gap.clone();
        let owners: Vec<u32> = (0..8).map(|index| 0x12_3450 + index).collect();
        for (index, &own) in owners.iter().enumerate() {
            let call = tx::Call {
                own,
                ..tx::Call::default()
            };
            clean.extend(if index % 2 == 0 {
                tx::transmission(&call, INPUT_RATE_HZ)
            } else {
                tx::transmission_with_unreadable_header(&call, INPUT_RATE_HZ)
            });
            clean.extend_from_slice(&gap);
        }
        let hiss = sdrmm_decoder_test_support::complex_noise(1, NOISE_AMPLITUDE, clean.len());
        let iq: Vec<Complex<f32>> = clean.iter().zip(hiss).map(|(&s, n)| s + n).collect();

        let frames = decode(&mut channel(), &iq);
        let heard: Vec<u32> = frames
            .iter()
            .filter(|frame| frame.kind == DvFrameKind::Header)
            .filter_map(|frame| frame.source)
            .collect();

        assert_eq!(heard, owners);
        assert!(
            frames.iter().any(|frame| frame.late_entry == Some(true)),
            "every header survived, so late entry went untested"
        );
    }

    #[test]
    fn decodes_a_header_and_its_end_frame() {
        let call = tx::Call::default();
        let iq = tx::transmission(&call, INPUT_RATE_HZ);
        let frames = decode(&mut channel(), &iq);

        let header = frames.first().expect("a decoded frame");
        assert_eq!(header.mode, "dPMR");
        assert_eq!(header.kind, DvFrameKind::Header);
        assert_eq!(header.color_code, Some(u16::from(call.channel_code)));
        assert_eq!(header.destination, Some(call.called));
        assert_eq!(header.source, Some(call.own));
        assert!(
            frames.iter().any(|f| f.kind == DvFrameKind::Terminator),
            "no end frame: {frames:?}"
        );
    }

    #[test]
    fn a_call_that_fades_before_its_end_frame_is_counted() {
        let mut iq = tx::faded_transmission(&tx::Call::default(), INPUT_RATE_HZ);
        iq.extend(sdrmm_decoder_test_support::complex_noise(
            0x7a11,
            0.5,
            INPUT_RATE_HZ as usize / 2,
        ));
        let mut chan = sdrmm_decoder_test_support::Tallied::new(channel());

        let frames = decode(&mut chan, &iq);

        assert!(frames.iter().all(|f| f.kind != DvFrameKind::Terminator));
        assert_eq!(
            chan.losses().rejected(),
            1,
            "the faded call vanished in silence"
        );
    }

    #[test]
    fn decodes_a_voice_only_call() {
        let call = tx::Call {
            mode: 0,
            called: 0x00_00FF,
            ..tx::Call::default()
        };
        let iq = tx::transmission(&call, INPUT_RATE_HZ);
        let frames = decode(&mut channel(), &iq);
        let header = frames.first().expect("a decoded frame");
        assert_eq!(header.group_call, None);
        assert_eq!(header.destination, Some(call.called));
    }

    #[test]
    fn decodes_inverted_polarity() {
        let call = tx::Call::default();
        let iq: Vec<Complex<f32>> = tx::transmission(&call, INPUT_RATE_HZ)
            .iter()
            .map(Complex::conj)
            .collect();
        let frames = decode(&mut channel(), &iq);
        let header = frames.first().expect("a decoded frame");
        assert_eq!(header.kind, DvFrameKind::Header);
        assert_eq!(header.source, Some(call.own));
        assert!(
            frames.iter().any(|f| f.kind == DvFrameKind::Terminator),
            "{frames:?}"
        );
    }

    const SPEC_CHANNEL_CODES: [u32; 63] = [
        0x57_7577, 0x57_DD75, 0x57_F775, 0x55_577D, 0x55_7D7D, 0x55_D57F, 0x55_FF7F, 0x5F_555F,
        0x5F_7F5F, 0x5F_D75D, 0x5F_FD5D, 0x5D_5D55, 0x5D_7755, 0x5D_DF57, 0x5D_F557, 0x77_5DD7,
        0x77_77D7, 0x77_DFD5, 0x77_F5D5, 0x75_55DD, 0x75_7FDD, 0x75_D7DF, 0x75_FDDF, 0x7F_57FF,
        0x7F_7DFF, 0x7F_D5FD, 0x7F_FFFD, 0x7D_5FF5, 0x7D_75F5, 0x7D_DDF7, 0x7D_F7F7, 0xD7_55F7,
        0xD7_7FF7, 0xD7_D7F5, 0xD7_FDF5, 0xD5_5DFD, 0xD5_77FD, 0xD5_DFFF, 0xD5_F5FF, 0xDF_5FDF,
        0xDF_75DF, 0xDF_DDDD, 0xDF_F7DD, 0xDD_57D5, 0xDD_7DD5, 0xDD_D5D7, 0xDD_FFD7, 0xF7_5757,
        0xF7_7D57, 0xF7_D555, 0xF7_FF55, 0xF5_5F5D, 0xF5_755D, 0xF5_DD5F, 0xF5_F75F, 0xFF_5D7F,
        0xFF_777F, 0xFF_DF7D, 0xFF_F57D, 0xFD_5575, 0xFD_7F75, 0xFD_D777, 0xFD_FD77,
    ];

    #[test]
    fn the_frame_syncs_match_the_etsi_ts_102_490_sequences() {
        assert_eq!(FS1, 0x57FF_5F75_D577);
        assert_eq!(FS2, 0x5F_F77D);
        assert_eq!(FS3, 0x7D_DFF5);
        assert_eq!(FS4, 0xFD55_F5DF_7FDD);
    }

    #[test]
    fn the_channel_codes_match_the_etsi_ts_102_490_table() {
        for (index, &code) in SPEC_CHANNEL_CODES.iter().enumerate() {
            let number = index as u8 + 1;
            assert_eq!(channel_code(number), code, "channel code {number}");
            assert_eq!(
                channel_code_number(&code_soft(code)),
                Some(u16::from(number))
            );
            assert_eq!(
                channel_code_number(&code_soft(code ^ 0x80)),
                Some(u16::from(number))
            );
        }
        for number in 0..64u8 {
            let code = channel_code(number);
            for pair in 0..12 {
                assert!(
                    matches!(code >> (pair * 2) & 0b11, 0b01 | 0b11),
                    "channel code {number} is not di-bit coded"
                );
            }
        }
    }

    #[test]
    fn the_control_channel_checksum_matches_the_published_crc_7_check_value() {
        let check: Vec<bool> = b"123456789"
            .iter()
            .flat_map(|byte| (0..8).rev().map(move |bit| byte >> bit & 1 == 1))
            .collect();
        assert_eq!(crc_msb_bits(0x09, CCH_CRC_BITS as u32, 0, check), 0x75);
    }

    #[test]
    fn the_header_checksum_matches_the_published_crc_8_check_value() {
        assert_eq!(crc8(b"123456789"), 0xF4);
    }

    #[test]
    fn the_scrambler_matches_the_etsi_ts_102_490_polynomial() {
        const SPEC_STAGES: usize = 9;
        const SPEC_TAP: usize = 5;
        const PERIOD: usize = (1 << SPEC_STAGES) - 1;
        let mut expected = [true; PERIOD];
        for step in SPEC_STAGES..PERIOD {
            expected[step] = expected[step - SPEC_STAGES] ^ expected[step - SPEC_TAP];
        }
        let mut sequence = [false; PERIOD];
        scramble(&mut sequence);
        assert_eq!(sequence, expected);
        assert_eq!(expected.iter().filter(|bit| **bit).count(), PERIOD / 2 + 1);
    }

    #[test]
    fn a_header_built_to_the_etsi_ts_102_490_coding_rules_decodes() {
        const SPEC_GENERATOR: [[u8; 4]; 8] = [
            [1, 1, 1, 0],
            [0, 1, 1, 1],
            [1, 0, 1, 0],
            [0, 1, 0, 1],
            [1, 0, 1, 1],
            [1, 1, 0, 0],
            [0, 1, 1, 0],
            [0, 0, 1, 1],
        ];
        const SPEC_HEADER: [u8; HI_BITS / 8] =
            [0x5A, 0x3C, 0x96, 0xE1, 0x0F, 0xF0, 0x12, 0x34, 0xAB];
        const SPEC_CRC_TAPS: [u8; 3] = [2, 1, 0];
        let information: [bool; HI_BITS] =
            std::array::from_fn(|i| SPEC_HEADER[i / 8] >> (7 - i % 8) & 1 == 1);
        let mut remainder = 0u8;
        for &bit in &information {
            let feedback = bit != (remainder & 0x80 != 0);
            remainder <<= 1;
            if feedback {
                remainder = SPEC_CRC_TAPS
                    .iter()
                    .fold(remainder, |value, &tap| value ^ 1 << tap);
            }
        }
        let mut bytes = [0u8; HI_BLOCKS];
        bytes[..9].copy_from_slice(&SPEC_HEADER);
        bytes[9] = remainder;

        let mut blocks = [false; HI_CODED_BITS];
        for (block, &byte) in bytes.iter().enumerate() {
            let data: [bool; 8] = std::array::from_fn(|bit| byte >> (7 - bit) & 1 == 1);
            let word = &mut blocks[block * HAMMING_WORD_BITS..(block + 1) * HAMMING_WORD_BITS];
            word[..8].copy_from_slice(&data);
            for check in 0..4 {
                word[8 + check] = data
                    .iter()
                    .zip(SPEC_GENERATOR)
                    .fold(false, |parity, (&bit, row)| {
                        parity ^ (bit && row[check] == 1)
                    });
            }
        }

        let mut coded = [false; HI_CODED_BITS];
        for row in 0..HAMMING_WORD_BITS {
            for column in 0..HI_BLOCKS {
                coded[row * HI_BLOCKS + column] = blocks[column * HAMMING_WORD_BITS + row];
            }
        }
        scramble(&mut coded);

        assert_eq!(
            header_info(&soften(&coded)).as_ref().map(|hi| &hi[..]),
            Some(&information[..])
        );
        let mut single_error = coded;
        single_error[37] = !single_error[37];
        assert_eq!(
            header_info(&soften(&single_error))
                .as_ref()
                .map(|hi| &hi[..]),
            Some(&information[..])
        );
        let mut wrong_checksum = coded;
        wrong_checksum[9] = !wrong_checksum[9];
        wrong_checksum[19] = !wrong_checksum[19];
        wrong_checksum[29] = !wrong_checksum[29];
        assert_eq!(header_info(&soften(&wrong_checksum)), None);
        let double_error = [0, 10];
        assert_eq!(
            header_info(&flipped(&soften(&coded), &double_error, false)),
            None
        );
        assert_eq!(
            header_info(&flipped(&soften(&coded), &double_error, true))
                .as_ref()
                .map(|hi| &hi[..]),
            Some(&information[..])
        );
    }

    #[test]
    fn the_control_channel_decodes_a_weak_double_error() {
        let call = tx::Call::default();
        let coded = soften(&tx::control_channel(&call, 2));
        let double_error = [1, 7];
        assert!(control_channel(&flipped(&coded, &double_error, false)).is_none());
        let cch = control_channel(&flipped(&coded, &double_error, true)).expect("CCH");
        assert_eq!((cch.number, cch.id_half), (2, call.own >> 12 & 0xFFF));
    }

    #[test]
    fn the_channel_code_takes_weak_errors_past_its_tolerance() {
        let code = code_soft(channel_code(23));
        let errors = [0, 9, 20];
        assert_eq!(channel_code_number(&flipped(&code, &errors, false)), None);
        assert_eq!(
            channel_code_number(&flipped(&code, &errors, true)),
            Some(23)
        );
    }

    #[test]
    fn soft_voice_frames_read_the_ambe_interleave_and_ride_out_weak_errors() {
        use sdrmm_codec::voice::{AMBE_3600_INTERLEAVE, half_frame, half_rate_code_vectors};
        let air = half_rate_frames(1)[0];
        let errors = [0, 4, 8, 12];
        let soft: [i8; 72] = air.map(|bit| if bit { 127 } else { -127 });
        let clean = half_frame(half_rate_code_vectors(&air, &AMBE_3600_INTERLEAVE));
        assert_eq!(half_soft_frame(&soft).info, clean.info);
        let mut hard = air;
        let mut weak = soft;
        for place in errors {
            hard[place] = !hard[place];
            weak[place] = -weak[place] / 4;
        }
        assert_ne!(
            half_frame(half_rate_code_vectors(&hard, &AMBE_3600_INTERLEAVE)).info,
            clean.info
        );
        assert_eq!(half_soft_frame(&weak).info, clean.info);
    }

    #[test]
    fn decodes_superframe_voice_to_audio() {
        let voice = half_rate_frames(32);
        let iq = tx::transmission_with_voice(&tx::Call::default(), &voice, INPUT_RATE_HZ);
        let (_, audio) = decode_with_audio(&mut channel(), &iq);
        assert_tone_audio(&audio, 32);
    }

    #[test]
    fn noise_decodes_to_nothing() {
        let noise = sdrmm_decoder_test_support::complex_noise(69, 0.5, 400_000);
        assert!(decode(&mut channel(), &noise).is_empty());
    }
}
