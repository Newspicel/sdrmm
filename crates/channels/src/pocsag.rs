use sdrmm_decoder::registry::Native;
use sdrmm_wire::FilterSpec;
use sdrmm_wire::{Control, KindSpec, NumberSpec, SettingField};
use sdrmm_wire::{HzRange, Modulation, SignalSignature};
pub(crate) mod idea;
mod model;
#[cfg(any(test, feature = "synth"))]
pub mod synth;
use idea::{Civil, Header, KEY_BYTES};
pub use model::*;
use std::sync::LazyLock;
use std::time::SystemTime;

use num_complex::Complex;
use sdrmm_dsp::{
    ShortBch, SyncDetector,
    coding::fec::{Acceptance, chase},
    hamming_distance,
};
use sdrmm_modem::{
    cpm::{CpmDemod, CpmParams, Mapping, TIMING_BW_BURST},
    pulse::{self, Norm},
};
use sdrmm_wire::{ChannelDescriptor, ChannelSettings, DecoderEvent, DecoderFamily, EventKind};

use sdrmm_decoder::{
    Channel, ChannelCtx, ChannelError, ChannelOutputs, NativeChannel, check_input_rate,
};

/// BCH(31,21) plus an even parity bit.
pub(crate) const BCH: ShortBch<31> = ShortBch::new(0x769, 10);
const CHANNEL_TAPS: usize = 65;
const BANDWIDTHS_HZ: [f64; 2] = [12_500.0, 20_000.0];

const NOMINAL_DEVIATION_HZ: f64 = 4_500.0;

const FRAME_SYNC: u32 = 0x7CD2_15D8;
const IDLE: u32 = 0x7A89_C197;
const CODEWORD_BITS: u32 = 32;
const BATCH_CODEWORDS: usize = 16;
const PAYLOAD_BITS: usize = 20;
const ALPHA_BITS: usize = 7;
const NUMERIC_BITS: usize = 4;

const SYNC_TOLERANCE: u32 = 2;
const CHASE_BITS: usize = 4;
const CORRECTABLE: u32 = 2;

const MAX_PAYLOAD_BITS: usize = 128 * PAYLOAD_BITS;
const MAX_RIC: u32 = (1 << 21) - 1;

const QUIET_SYMBOLS: f64 = 512.0;

const NUMERIC_ALPHABET: [char; 16] = [
    '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', '*', 'U', ' ', '-', ')', '(',
];
const ALPHA_PADDING: [u8; 3] = [0x00, 0x03, 0x04];
const GERMAN_ALPHABET: [(u8, char); 7] = [
    (0x5B, 'Ä'),
    (0x5C, 'Ö'),
    (0x5D, 'Ü'),
    (0x7B, 'ä'),
    (0x7C, 'ö'),
    (0x7D, 'ü'),
    (0x7E, 'ß'),
];
const BRACKET_PAIRS: [(u8, u8); 2] = [(b'[', b']'), (b'{', b'}')];

static DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "pocsag".to_owned(),
    name: "POCSAG".to_owned(),
    summary: "POCSAG pager messages".to_owned(),
    family: DecoderFamily::PAGING,
    verification: sdrmm_wire::Verification::OnAir,
    bandwidth_hz: 12_500.0,
    input_rate_hz: 24_000.0,
    has_audio: false,
    emits: vec![EventKind::named("pocsag")],
    ..ChannelDescriptor::default()
});

pub struct PocsagChannel {
    slicer: Mapping,
    invert: bool,
    baud: PocsagBaud,
    candidates: Vec<Candidate>,
    /// The most samples one block carries, for the candidates a baud change builds.
    block: usize,
    locked: Option<usize>,
    soft: Vec<f32>,
    reader: Reader,
}

/// How pages are read: the IDEA keys, and whether numeric and tone-only pages are dropped.
struct Reader {
    vault: Vault,
    alpha_only: bool,
}

/// The IDEA keys the operator entered, and the clock the pager would seed them with.
struct Vault {
    keys: Vec<(u32, [u8; KEY_BYTES])>,
    org_code: u16,
    clock: Option<SystemTime>,
}

impl Vault {
    fn of(p: &PocsagParams, clock: Option<SystemTime>) -> Result<Self, ChannelError> {
        let keys = p
            .idea_keys
            .iter()
            .map(|entry| Ok((entry.ric, idea_key(&entry.key)?)))
            .collect::<Result<_, ChannelError>>()?;
        Ok(Self {
            keys,
            org_code: org_code(&p.idea_org_code)?,
            clock,
        })
    }

    fn key_for(&self, address: u32) -> Option<&[u8; KEY_BYTES]> {
        self.keys
            .iter()
            .find(|(ric, _)| *ric == address)
            .map(|(_, key)| key)
    }

    fn now(&self) -> Civil {
        Civil::local(self.clock.unwrap_or_else(SystemTime::now))
    }
}

impl Reader {
    fn of(p: &PocsagParams, clock: Option<SystemTime>) -> Result<Self, ChannelError> {
        Ok(Self {
            vault: Vault::of(p, clock)?,
            alpha_only: p.alpha_only,
        })
    }
}

fn idea_key(text: &str) -> Result<[u8; KEY_BYTES], ChannelError> {
    sdrmm_crypto::hex(text)
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| {
            ChannelError::InvalidSettings(format!(
                "an IDEA key is {} hex digits, got {text:?}",
                2 * KEY_BYTES
            ))
        })
}

fn org_code(text: &str) -> Result<u16, ChannelError> {
    let digits = text.trim();
    if digits.is_empty() {
        return Ok(0);
    }
    u16::from_str_radix(digits.trim_start_matches("0x"), 16).map_err(|_| {
        ChannelError::InvalidSettings(format!(
            "the IDEA org code is up to four hex digits, got {text:?}"
        ))
    })
}

fn mapping() -> Mapping {
    Mapping::new(vec![1.0, -1.0])
}

fn cpm_params(rate: f64, baud: u16) -> CpmParams {
    let sps = rate / f64::from(baud);
    CpmParams::from_deviation(
        mapping(),
        NOMINAL_DEVIATION_HZ,
        f64::from(baud),
        pulse::rect(sps, Norm::Area),
        sps,
    )
}

fn params(settings: &ChannelSettings) -> Result<PocsagParams, ChannelError> {
    sdrmm_decoder::settings_within(settings, pocsag_form)
}

pub(crate) fn occupied_band(p: &PocsagParams) -> (f64, f64) {
    let half = p.bandwidth_hz / 2.0;
    (-half, half)
}

pub(crate) fn channel_filter(p: &PocsagParams) -> FilterSpec {
    let (_, half) = occupied_band(p);
    FilterSpec::lowpass(CHANNEL_TAPS, half)
}

fn candidates(rate: f64, baud: PocsagBaud, block: usize) -> Vec<Candidate> {
    baud.rates()
        .iter()
        .map(|&b| Candidate::new(rate, b, block))
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Framing {
    Held,
    Acquired,
    Lost,
}

#[derive(Clone, Copy, Debug)]
enum Batching {
    Hunt,
    Codeword { index: usize, bits: u32 },
    Resync { bits: u32 },
}

#[derive(Clone, Copy, Debug)]
struct Pending {
    address: u32,
    function: u8,
    errors: u32,
    poisoned: bool,
}

struct Candidate {
    baud: u16,
    demod: CpmDemod,
    detector: SyncDetector,
    batching: Batching,
    pending: Option<Pending>,
    payload: Vec<bool>,
    /// The reliability of each bit in the detector's register, the newest at index 0.
    reliability: [f32; CODEWORD_BITS as usize],
}

impl Candidate {
    /// A candidate with room for blocks of up to `block` samples.
    fn new(rate: f64, baud: u16, block: usize) -> Self {
        let params = cpm_params(rate, baud);
        let sps = params.sps();
        let mut demod = CpmDemod::tones(&params, &[1.0], TIMING_BW_BURST).holding(block);
        let quiet = vec![Complex::new(0.0, 0.0); (QUIET_SYMBOLS * sps).ceil() as usize];
        demod.process(&quiet, &mut Vec::new());
        Self {
            baud,
            demod,
            detector: SyncDetector::new(u64::from(FRAME_SYNC), CODEWORD_BITS, SYNC_TOLERANCE),
            batching: Batching::Hunt,
            pending: None,
            payload: Vec::with_capacity(MAX_PAYLOAD_BITS),
            reliability: [0.0; CODEWORD_BITS as usize],
        }
    }

    fn reset(&mut self) {
        self.detector.reset();
        self.batching = Batching::Hunt;
        self.pending = None;
        self.payload.clear();
    }

    /// Starts afresh, booking the page it was reading as dropped unfinished.
    fn cut(&mut self, out: &mut ChannelOutputs) {
        if self.pending.is_some() {
            out.skip(1);
        }
        self.reset();
    }

    fn bit(&mut self, soft: f32, reader: &Reader, out: &mut ChannelOutputs) -> Framing {
        let synced = self.detector.push(soft < 0.0);
        self.reliability
            .copy_within(..CODEWORD_BITS as usize - 1, 1);
        self.reliability[0] = soft.abs();
        match self.batching {
            Batching::Hunt => {
                if synced {
                    self.batching = Batching::Codeword { index: 0, bits: 0 };
                    return Framing::Acquired;
                }
            }
            Batching::Codeword { index, bits } => {
                let bits = bits + 1;
                if bits < CODEWORD_BITS {
                    self.batching = Batching::Codeword { index, bits };
                } else {
                    self.codeword(index, self.detector.register() as u32, reader, out);
                    let index = index + 1;
                    self.batching = if index == BATCH_CODEWORDS {
                        Batching::Resync { bits: 0 }
                    } else {
                        Batching::Codeword { index, bits: 0 }
                    };
                }
            }
            Batching::Resync { bits } => {
                let bits = bits + 1;
                if bits < CODEWORD_BITS {
                    self.batching = Batching::Resync { bits };
                } else if hamming_distance(self.detector.register(), u64::from(FRAME_SYNC))
                    <= SYNC_TOLERANCE
                {
                    self.batching = Batching::Codeword { index: 0, bits: 0 };
                    return Framing::Acquired;
                } else {
                    self.flush(reader, out);
                    self.batching = Batching::Hunt;
                    return Framing::Lost;
                }
            }
        }
        Framing::Held
    }

    fn codeword(&mut self, index: usize, word: u32, reader: &Reader, out: &mut ChannelOutputs) {
        let Some((word, errors)) = repair(word, &self.reliability) else {
            if let Some(pending) = &mut self.pending {
                pending.poisoned = true;
            }
            return;
        };
        if word == IDLE {
            self.flush(reader, out);
            return;
        }
        if word >> 31 == 0 {
            self.flush(reader, out);
            self.payload.clear();
            self.pending = Some(Pending {
                address: ((word >> 13) & 0x3_FFFF) << 3 | (index / 2) as u32,
                function: ((word >> 11) & 3) as u8,
                errors,
                poisoned: false,
            });
        } else if let Some(pending) = &mut self.pending {
            pending.errors += errors;
            if self.payload.len() >= MAX_PAYLOAD_BITS {
                pending.poisoned = true;
                return;
            }
            self.payload
                .extend((0..PAYLOAD_BITS).rev().map(|i| word >> (11 + i) & 1 == 1));
        }
    }

    fn flush(&mut self, reader: &Reader, out: &mut ChannelOutputs) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        if pending.poisoned {
            out.reject(1);
            return;
        }
        if reader.alpha_only && self.kind(&pending) != PocsagPayload::Alpha {
            return;
        }
        let Some((payload, text, encrypted)) = self.message(&pending, &reader.vault) else {
            out.reject(1);
            return;
        };
        out.events.push(DecoderEvent::of(&PocsagMessage {
            address: pending.address,
            function: pending.function,
            baud: self.baud,
            payload,
            text,
            errors_corrected: pending.errors,
            encrypted,
        }));
    }

    /// What the page carries, known before its text is built.
    fn kind(&self, pending: &Pending) -> PocsagPayload {
        if self.payload.is_empty() {
            PocsagPayload::Tone
        } else if pending.function == 0 {
            PocsagPayload::Numeric
        } else {
            PocsagPayload::Alpha
        }
    }

    /// The page as sent, or `None` when it must be dropped: damaged, or on an IDEA RIC
    /// without the header the cipher needs or with one that fails the pager's check.
    fn message(&self, pending: &Pending, vault: &Vault) -> Option<(PocsagPayload, String, bool)> {
        if pending.poisoned {
            return None;
        }
        match self.kind(pending) {
            PocsagPayload::Tone => Some((PocsagPayload::Tone, String::new(), false)),
            PocsagPayload::Numeric => {
                Some((PocsagPayload::Numeric, numeric_text(&self.payload), false))
            }
            PocsagPayload::Alpha => self.alpha(pending, vault),
        }
    }

    fn alpha(&self, pending: &Pending, vault: &Vault) -> Option<(PocsagPayload, String, bool)> {
        let Some(key) = vault.key_for(pending.address) else {
            return Some((PocsagPayload::Alpha, alpha_text(&self.payload), false));
        };
        let (header, sealed) = Header::parse(&self.payload)?;
        let opened = idea::decrypt(
            key,
            vault.org_code,
            vault.now(),
            header,
            &alpha_bytes(sealed),
        )?;
        Some((PocsagPayload::Alpha, render_alpha(&opened), true))
    }
}

/// The codeword nearest `word` by Chase search over its weakest bits, and the bits it differs in.
fn repair(word: u32, reliability: &[f32; CODEWORD_BITS as usize]) -> Option<(u32, u32)> {
    let decode = |trial: u32| BCH.decode_extended(trial).map(|(fixed, _)| fixed);
    let acceptance = Acceptance::Radius(CORRECTABLE);
    let fixed = chase(word, reliability, CHASE_BITS, acceptance, decode)?;
    Some((fixed, (fixed ^ word).count_ones()))
}

fn character(bits: &[bool]) -> u8 {
    bits.iter()
        .enumerate()
        .fold(0, |acc, (i, &bit)| acc | u8::from(bit) << i)
}

fn alpha_bytes(bits: &[bool]) -> Vec<u8> {
    bits.as_chunks::<ALPHA_BITS>()
        .0
        .iter()
        .map(|chunk| character(chunk))
        .collect()
}

fn alpha_text(bits: &[bool]) -> String {
    let bytes: Vec<u8> = alpha_bytes(bits)
        .into_iter()
        .take_while(|c| !ALPHA_PADDING.contains(c))
        .collect();
    render_alpha(&bytes)
}

fn render_alpha(bytes: &[u8]) -> String {
    if reads_as_german(bytes) {
        bytes.iter().map(|&byte| german_letter(byte)).collect()
    } else {
        bytes.iter().copied().map(char::from).collect()
    }
}

fn german_slot(byte: u8) -> bool {
    GERMAN_ALPHABET.iter().any(|&(code, _)| code == byte)
}

fn german_letter(byte: u8) -> char {
    GERMAN_ALPHABET
        .iter()
        .find(|&&(code, _)| code == byte)
        .map_or(char::from(byte), |&(_, letter)| letter)
}

fn reads_as_german(bytes: &[u8]) -> bool {
    if bracketed(bytes) {
        return false;
    }
    let score: i32 = bytes
        .iter()
        .enumerate()
        .filter(|&(_, &byte)| german_slot(byte))
        .map(|(at, _)| if inside_a_word(bytes, at) { 1 } else { -1 })
        .sum();
    score > 0
}

fn inside_a_word(bytes: &[u8], at: usize) -> bool {
    let before = at.checked_sub(1).map(|i| bytes[i]);
    let after = bytes.get(at + 1).copied();
    [before, after]
        .into_iter()
        .flatten()
        .any(|byte| byte.is_ascii_lowercase())
}

fn bracketed(bytes: &[u8]) -> bool {
    BRACKET_PAIRS.iter().any(|&(open, close)| {
        bytes
            .iter()
            .position(|&byte| byte == open)
            .is_some_and(|at| bytes[at + 1..].contains(&close))
    })
}

fn numeric_text(bits: &[bool]) -> String {
    let mut text: String = bits
        .as_chunks::<NUMERIC_BITS>()
        .0
        .iter()
        .map(|chunk| NUMERIC_ALPHABET[usize::from(character(chunk) & 0x0F)])
        .collect();
    text.truncate(text.trim_end_matches(' ').len());
    text
}

impl NativeChannel for PocsagChannel {
    fn descriptor() -> &'static ChannelDescriptor {
        &DESCRIPTOR
    }
    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        check_input_rate(ctx, &DESCRIPTOR)?;
        let p = params(&settings)?;
        Ok(Self {
            slicer: mapping(),
            invert: p.invert,
            baud: p.baud,
            candidates: candidates(ctx.input_rate, p.baud, ctx.largest_block),
            locked: None,
            soft: ctx.block(),
            block: ctx.largest_block,
            reader: Reader::of(&p, None)?,
        })
    }
}

impl Channel for PocsagChannel {
    fn apply(
        &mut self,
        settings: ChannelSettings,
        _out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        let p = params(&settings)?;
        self.reader = Reader::of(&p, self.reader.vault.clock)?;
        self.invert = p.invert;
        if p.baud != self.baud {
            self.baud = p.baud;
            self.candidates = candidates(DESCRIPTOR.input_rate_hz, p.baud, self.block);
            self.locked = None;
        }
        Ok(())
    }

    fn retuned(&mut self, out: &mut ChannelOutputs) {
        for candidate in &mut self.candidates {
            candidate.cut(out);
        }
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        let mut soft = std::mem::take(&mut self.soft);
        for index in 0..self.candidates.len() {
            if self.locked.is_some_and(|held| held != index) {
                continue;
            }
            soft.clear();
            self.candidates[index].demod.process(iq, &mut soft);
            if index == self.locked.unwrap_or(0) {
                let candidate = &self.candidates[index];
                out.symbols.cpm(
                    &candidate.demod,
                    &soft,
                    &self.slicer,
                    f64::from(candidate.baud),
                    DESCRIPTOR.input_rate_hz,
                );
            }
            for &symbol in &soft {
                let symbol = if self.invert { -symbol } else { symbol };
                match self.candidates[index].bit(symbol, &self.reader, out) {
                    Framing::Held => {}
                    Framing::Acquired => self.acquire(index),
                    Framing::Lost => {
                        self.candidates[index].reset();
                        self.locked = None;
                    }
                }
            }
        }
        self.soft = soft;
    }

    fn captured_at(&mut self, time: SystemTime) {
        self.reader.vault.clock = Some(time);
    }
}

impl PocsagChannel {
    fn acquire(&mut self, index: usize) {
        self.locked = Some(index);
        for (i, candidate) in self.candidates.iter_mut().enumerate() {
            if i != index {
                candidate.reset();
            }
        }
    }
}

const PAGING: &[HzRange] = &[
    HzRange::mhz(148.0, 175.0),
    HzRange::mhz(426.0, 470.0),
    HzRange::mhz(929.0, 932.0),
];

fn pocsag_signatures() -> Vec<SignalSignature> {
    vec![
        SignalSignature::new(
            "POCSAG (512 bd)",
            &[Modulation::Fsk2],
            HzRange::new(6_000.0, 20_000.0),
            "two-level keying at a pager rate and ±4.5 kHz",
        )
        .symbol_rate(HzRange::about(512.0, 0.05))
        .deviation(HzRange::new(3_000.0, 6_000.0))
        .on(PAGING),
        SignalSignature::new(
            "POCSAG (1200 bd)",
            &[Modulation::Fsk2],
            HzRange::new(6_000.0, 20_000.0),
            "two-level keying at a pager rate and ±4.5 kHz",
        )
        .symbol_rate(HzRange::about(1_200.0, 0.05))
        .deviation(HzRange::new(3_000.0, 6_000.0))
        .on(PAGING),
        SignalSignature::new(
            "POCSAG (2400 bd)",
            &[Modulation::Fsk2],
            HzRange::new(6_000.0, 20_000.0),
            "two-level keying at a pager rate and ±4.5 kHz",
        )
        .symbol_rate(HzRange::about(2_400.0, 0.05))
        .deviation(HzRange::new(3_000.0, 6_000.0))
        .on(PAGING),
    ]
}

fn pocsag_trial() -> sdrmm_wire::SignalTrial {
    sdrmm_wire::SignalTrial::proven_by(EventKind::named("pocsag"))
}

pub(crate) fn pocsag_decoder() -> Native<PocsagParams> {
    let decoder = Native::new::<PocsagChannel>(occupied_band)
        .filter(|p| Ok(channel_filter(p)))
        .signatures(pocsag_signatures)
        .trial(pocsag_trial)
        .form(pocsag_form)
        .kinds(pocsag_kinds);
    cfg_select! {
        any(test, feature = "synth") => decoder.synth(synth::SIGNALS).recipes(synth::RECIPES),
        _ => decoder,
    }
}

pub(crate) fn pocsag_form() -> Vec<SettingField> {
    vec![
        SettingField::new("baud", "Baud", Control::choice::<PocsagBaud>())
            .title("POCSAG baud")
            .quiet(PocsagBaud::Auto),
        SettingField::bandwidth(&BANDWIDTHS_HZ),
        SettingField::invert(),
        SettingField::new("alpha_only", "Alpha only", Control::Toggle)
            .title("Drop numeric and tone-only pages")
            .quiet(false),
        SettingField::new(
            "idea_keys",
            "IDEA keys",
            Control::list(idea_key_form(), "none"),
        )
        .title("Swissphone IDEA message key per RIC, as programmed into the pagers")
        .quiet(Vec::<IdeaKey>::new()),
        SettingField::new("idea_org_code", "Org code", Control::optional_text("hex"))
            .title("IDEA organisation code the pagers are programmed with, up to four hex digits")
            .quiet(""),
    ]
}

fn idea_key_form() -> Vec<SettingField> {
    vec![
        SettingField::new("ric", "RIC", NumberSpec::new(0.0, f64::from(MAX_RIC), 1.0)),
        SettingField::new(
            "key",
            "IDEA key",
            Control::bounded_text("32 hex digits", 2 * KEY_BYTES, true),
        ),
    ]
}

fn pocsag_kinds() -> Vec<KindSpec> {
    vec![crate::pocsag::pocsag_kind()]
}

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use sdrmm_wire::ChannelParams;

    use super::idea::Civil;
    use super::*;
    use crate::synth::pocsag::{IdeaSeal, Page, codewords, keyed, transmission};
    use sdrmm_decoder_test_support::settings;
    use sdrmm_modem::synth::{add_noise, silence};

    const RATE: f64 = 24_000.0;
    const DEVIATION_HZ: f64 = 4_500.0;
    const ALPHA_ADDRESS: u32 = 1_234_567;
    const NUMERIC_ADDRESS: u32 = 1_987_648;
    const OTHER_ADDRESS: u32 = 4_242;
    const IDEA_KEY: [u8; 16] = [
        0x0f, 0x1e, 0x2d, 0x3c, 0x4b, 0x5a, 0x69, 0x78, 0x87, 0x96, 0xa5, 0xb4, 0xc3, 0xd2, 0xe1,
        0xf0,
    ];
    const IDEA_KEY_HEX: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";
    const ORG_CODE: u16 = 0x4af5;

    fn captured() -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_hours(500000)
    }

    fn sealed_page(text: &str) -> Page {
        Page {
            seal: Some(IdeaSeal {
                key: IDEA_KEY,
                org_code: ORG_CODE,
                sent: Civil::local(captured()),
                mask: 0x5A5A5,
            }),
            ..alpha_page(text)
        }
    }

    fn keyed_params(key: &str) -> PocsagParams {
        PocsagParams {
            idea_org_code: "4af5".to_owned(),
            idea_keys: vec![IdeaKey {
                ric: ALPHA_ADDRESS,
                key: key.to_owned(),
            }],
            ..PocsagParams::default()
        }
    }

    fn keyed_channel(key: &str) -> PocsagChannel {
        let mut chan = channel_with(&keyed_params(key));
        chan.captured_at(captured());
        chan
    }

    #[test]
    fn a_keyed_ric_decrypts_an_idea_page() {
        let mut chan = keyed_channel(IDEA_KEY_HEX);
        let messages = run(&mut chan, &burst(&[sealed_page("ALARM 42")], 1_200));
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert_eq!(messages[0].payload, PocsagPayload::Alpha);
        assert!(messages[0].encrypted);
        assert_eq!(messages[0].text, "ALARM 42");
    }

    #[test]
    fn an_unkeyed_ric_keeps_the_characters_as_sent() {
        let mut chan = channel();
        let messages = run(&mut chan, &burst(&[sealed_page("ALARM 42")], 1_200));
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert!(!messages[0].encrypted);
        assert_ne!(messages[0].text, "ALARM 42");
    }

    #[test]
    fn a_wrong_key_reads_as_noise_but_still_names_the_cipher() {
        let mut chan = keyed_channel("00000000000000000000000000000000");
        let messages = run(&mut chan, &burst(&[sealed_page("ALARM 42")], 1_200));
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert!(messages[0].encrypted);
        assert_ne!(messages[0].text, "ALARM 42");
    }

    #[test]
    fn plain_pages_decode_beside_sealed_ones() {
        let plain = Page {
            address: OTHER_ADDRESS,
            ..alpha_page("PLAIN")
        };
        let numeric = Page {
            address: ALPHA_ADDRESS,
            function: 0,
            text: "4711".to_owned(),
            numeric: true,
            seal: None,
        };
        let mut chan = keyed_channel(IDEA_KEY_HEX);
        let messages = run(
            &mut chan,
            &burst(&[sealed_page("ALARM 42"), plain, numeric], 1_200),
        );
        assert_eq!(messages.len(), 3, "{messages:?}");
        assert_eq!(messages[0].text, "ALARM 42");
        assert!(messages[0].encrypted);
        assert_eq!(messages[1].text, "PLAIN");
        assert!(!messages[1].encrypted);
        assert_eq!(messages[2].payload, PocsagPayload::Numeric);
        assert_eq!(messages[2].text, "4711");
        assert!(!messages[2].encrypted);
    }

    #[test]
    fn alpha_only_drops_numeric_and_tone_pages() {
        let tone = Page {
            address: OTHER_ADDRESS,
            function: 1,
            text: String::new(),
            numeric: true,
            seal: None,
        };
        let mut sent = pages();
        sent.push(tone);
        let iq = burst(&sent, 1_200);
        assert_eq!(run(&mut channel(), &iq).len(), 3);
        let mut chan = sdrmm_decoder_test_support::Tallied::new(channel_with(&PocsagParams {
            alpha_only: true,
            ..PocsagParams::default()
        }));
        let messages = run(&mut chan, &iq);
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert_eq!(messages[0].payload, PocsagPayload::Alpha);
        assert_eq!(chan.losses().rejected(), 0);
    }

    #[test]
    fn a_keyed_page_too_short_for_its_header_is_rejected() {
        let mut chan = sdrmm_decoder_test_support::Tallied::new(keyed_channel(IDEA_KEY_HEX));
        assert!(run(&mut chan, &burst(&[alpha_page("AB")], 1_200)).is_empty());
        assert_eq!(chan.losses().rejected(), 1);
    }

    #[test]
    fn a_malformed_idea_key_or_org_code_is_rejected() {
        let bad_org = PocsagParams {
            idea_org_code: "xyz".to_owned(),
            ..keyed_params(IDEA_KEY_HEX)
        };
        for params in [keyed_params("zz"), keyed_params("0f1e"), bad_org] {
            let built = PocsagChannel::new(
                ChannelCtx::at(RATE),
                settings(ChannelParams::of(&params).expect("settings")),
            );
            assert!(
                matches!(built, Err(ChannelError::InvalidSettings(_))),
                "{params:?} must be rejected"
            );
        }
    }

    fn channel_with(params: &PocsagParams) -> PocsagChannel {
        PocsagChannel::new(
            ChannelCtx::at(RATE),
            settings(ChannelParams::of(params).expect("settings")),
        )
        .unwrap()
    }

    fn channel() -> PocsagChannel {
        channel_with(&PocsagParams::default())
    }

    fn pages() -> Vec<Page> {
        vec![
            Page {
                address: ALPHA_ADDRESS,
                function: 3,
                text: "CALL CONTROL 42".to_owned(),
                numeric: false,
                seal: None,
            },
            Page {
                address: NUMERIC_ADDRESS,
                function: 0,
                text: "0123456789-U".to_owned(),
                numeric: true,
                seal: None,
            },
        ]
    }

    fn burst(pages: &[Page], baud: u16) -> Vec<Complex<f32>> {
        let mut iq = silence(4_000);
        iq.extend(transmission(pages, baud, DEVIATION_HZ, RATE));
        iq.extend(silence(4_000));
        iq
    }

    fn run(chan: &mut dyn Channel, iq: &[Complex<f32>]) -> Vec<PocsagMessage> {
        run_chunked(chan, iq, &[iq.len().max(1)])
    }

    fn run_chunked(
        chan: &mut dyn Channel,
        iq: &[Complex<f32>],
        chunks: &[usize],
    ) -> Vec<PocsagMessage> {
        let mut out = ChannelOutputs::default();
        let mut messages = Vec::new();
        let mut pos = 0;
        for len in chunks.iter().cycle() {
            if pos >= iq.len() {
                break;
            }
            let end = (pos + len).min(iq.len());
            out.reset();
            chan.process(&iq[pos..end], &mut out);
            assert!(out.audio_pcm.is_empty(), "pocsag must produce no audio");
            for event in out.events.drain(..) {
                messages.push(
                    event
                        .read::<PocsagMessage>()
                        .unwrap_or_else(|| panic!("unexpected event {event:?}")),
                );
            }
            pos = end;
        }
        messages
    }

    fn assert_expected_pages(messages: &[PocsagMessage], baud: u16) {
        assert_eq!(messages.len(), 2, "{messages:?}");
        let alpha = &messages[0];
        assert_eq!(alpha.address, ALPHA_ADDRESS);
        assert_eq!(alpha.function, 3);
        assert_eq!(alpha.baud, baud);
        assert_eq!(alpha.payload, PocsagPayload::Alpha);
        assert_eq!(alpha.text, "CALL CONTROL 42");
        let numeric = &messages[1];
        assert_eq!(numeric.address, NUMERIC_ADDRESS);
        assert_eq!(numeric.function, 0);
        assert_eq!(numeric.baud, baud);
        assert_eq!(numeric.payload, PocsagPayload::Numeric);
        assert_eq!(numeric.text, "0123456789-U");
    }

    #[test]
    fn round_trips_two_pages_at_every_rate() {
        for baud in [512u16, 1_200, 2_400] {
            let mut chan = channel_with(&PocsagParams {
                baud: match baud {
                    512 => PocsagBaud::B512,
                    1_200 => PocsagBaud::B1200,
                    _ => PocsagBaud::B2400,
                },
                ..PocsagParams::default()
            });
            let messages = run(&mut chan, &burst(&pages(), baud));
            assert_expected_pages(&messages, baud);
            assert!(
                messages.iter().all(|m| m.errors_corrected == 0),
                "a clean signal must need no correction: {messages:?}"
            );
        }
    }

    #[test]
    fn auto_detection_finds_every_rate() {
        for baud in [512u16, 1_200, 2_400] {
            let mut chan = channel();
            let messages = run(&mut chan, &burst(&pages(), baud));
            assert_expected_pages(&messages, baud);
        }
    }

    #[test]
    fn back_to_back_transmissions_at_different_rates_both_decode() {
        let mut chan = channel();
        let mut iq = burst(&pages(), 2_400);
        iq.extend(burst(&pages(), 512));
        let messages = run(&mut chan, &iq);
        assert_eq!(messages.len(), 4, "{messages:?}");
        assert_expected_pages(&messages[..2], 2_400);
        assert_expected_pages(&messages[2..], 512);
    }

    #[test]
    fn a_retune_drops_the_batch_being_read_and_books_each_page_it_cut() {
        let mut chan = channel();
        let mut out = ChannelOutputs::default();
        for block in burst(&pages(), 2_400).chunks((RATE / 20.0) as usize) {
            chan.process(block, &mut out);
            chan.retuned(&mut out);
        }
        assert!(out.events.is_empty(), "{:?}", out.events);
        assert!(out.losses().skipped() > 0, "a cut page went unbooked");
    }

    #[test]
    fn apply_switches_the_rate_set() {
        let mut chan = channel();
        chan.apply(
            settings(
                ChannelParams::new(
                    "pocsag",
                    &PocsagParams {
                        baud: PocsagBaud::B512,
                        ..PocsagParams::default()
                    },
                )
                .expect("pocsag settings"),
            ),
            &mut ChannelOutputs::default(),
        )
        .unwrap();
        assert_expected_pages(&run(&mut chan, &burst(&pages(), 512)), 512);
        assert!(
            run(&mut chan, &burst(&pages(), 2_400)).is_empty(),
            "a pinned rate must not decode another one"
        );

        chan.apply(
            settings(
                ChannelParams::new(
                    "pocsag",
                    &PocsagParams {
                        baud: PocsagBaud::B2400,
                        ..PocsagParams::default()
                    },
                )
                .expect("pocsag settings"),
            ),
            &mut ChannelOutputs::default(),
        )
        .unwrap();
        assert_expected_pages(&run(&mut chan, &burst(&pages(), 2_400)), 2_400);
    }

    #[test]
    fn a_tone_only_page_decodes_with_an_empty_payload() {
        let page = Page {
            address: 42,
            function: 2,
            text: String::new(),
            numeric: false,
            seal: None,
        };
        let mut chan = channel();
        let messages = run(&mut chan, &burst(&[page], 1_200));
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert_eq!(messages[0].address, 42);
        assert_eq!(messages[0].function, 2);
        assert_eq!(messages[0].payload, PocsagPayload::Tone);
        assert!(messages[0].text.is_empty());
    }

    fn alpha_page(text: &str) -> Page {
        Page {
            address: ALPHA_ADDRESS,
            function: 3,
            text: text.to_owned(),
            numeric: false,
            seal: None,
        }
    }

    fn decoded(text: &str) -> String {
        let mut chan = channel();
        let messages = run(&mut chan, &burst(&[alpha_page(text)], 1_200));
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert_eq!(messages[0].payload, PocsagPayload::Alpha);
        messages[0].text.clone()
    }

    #[test]
    fn national_letters_inside_words_decode_as_umlauts() {
        assert_eq!(decoded("Einsatz M}nchen"), "Einsatz München");
        assert_eq!(decoded("Stra~e 7"), "Straße 7");
        assert_eq!(decoded("[nderung 12:30"), "Änderung 12:30");
        assert_eq!(
            decoded("\\rtliche ]bung f}r \\lheizung"),
            "Örtliche Übung für Ölheizung"
        );
        assert_eq!(decoded("gr|~er"), "größer");
    }

    #[test]
    fn punctuation_that_is_not_a_letter_stays_ascii() {
        for text in [
            "[ALARM] TEST",
            "Info [wichtig] jetzt",
            "A|B|C",
            "{100}",
            "PUMPE ~ 42",
            "GROSSE ~BUNG",
        ] {
            assert_eq!(decoded(text), text);
        }
    }

    #[test]
    fn polarity_follows_the_invert_setting() {
        let inverted: Vec<Complex<f32>> =
            burst(&pages(), 1_200).iter().map(Complex::conj).collect();

        let mut chan = channel();
        assert!(
            run(&mut chan, &inverted).is_empty(),
            "an inverted transmission must not decode with the default polarity"
        );

        let mut chan = channel_with(&PocsagParams {
            invert: true,
            ..PocsagParams::default()
        });
        assert_expected_pages(&run(&mut chan, &inverted), 1_200);

        let mut chan = channel_with(&PocsagParams {
            invert: true,
            ..PocsagParams::default()
        });
        assert!(run(&mut chan, &burst(&pages(), 1_200)).is_empty());
    }

    #[test]
    fn a_pager_detuned_by_kilohertz_decodes_in_heavy_noise() {
        for offset_hz in [-5_000.0, 3_000.0] {
            let mut iq = burst(&pages(), 1_200);
            sdrmm_modem::synth::shift(&mut iq, offset_hz, RATE);
            add_noise(&mut iq, 0x2468_ace1, 2.0);
            let mut chan = channel();
            assert_expected_pages(&run(&mut chan, &iq), 1_200);
        }
    }

    #[test]
    fn noise_that_flips_bits_still_decodes_through_the_bch_code() {
        for seed in [0x51d3_2ac1u32, 0x1234_5678, 0xdead_beef, 0x0f0f_0f0f] {
            let mut iq = burst(&pages(), 1_200);
            add_noise(&mut iq, seed, 1.85);
            let mut chan = channel();
            let messages = run(&mut chan, &iq);
            assert_expected_pages(&messages, 1_200);
            let corrected: u32 = messages.iter().map(|m| m.errors_corrected).sum();
            assert!(
                corrected > 0,
                "seed {seed:#x} left the BCH path unexercised"
            );
        }
    }

    #[test]
    fn three_errors_on_weak_bits_are_repaired_softly() {
        let word = BCH.encode_extended(0x1_2345);
        let broken = word ^ (1 << 4 | 1 << 15 | 1 << 27);
        assert_eq!(BCH.decode_extended(broken), None);
        let mut reliability = [1.0; CODEWORD_BITS as usize];
        for bit in [4, 15, 27] {
            reliability[bit] = 0.05;
        }
        assert_eq!(repair(broken, &reliability), Some((word, 3)));
    }

    #[test]
    fn an_uncorrectable_codeword_drops_only_its_own_message() {
        let mut damaged = codewords(&pages());
        let victim = damaged
            .iter()
            .position(|&w| w >> 31 == 1)
            .expect("the fixture carries message codewords");
        damaged[victim] ^= 0b0111_0000_0000;
        assert_eq!(
            BCH.decode_extended(damaged[victim]),
            None,
            "the fixture must be uncorrectable"
        );

        let mut chan = sdrmm_decoder_test_support::Tallied::new(channel());
        let messages = run(&mut chan, &burst_of_codewords(&damaged, 1_200));
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert_eq!(
            messages[0].address, NUMERIC_ADDRESS,
            "the undamaged page must survive"
        );
        assert_eq!(chan.losses().rejected(), 1);
    }

    fn burst_of_codewords(words: &[u32], baud: u16) -> Vec<Complex<f32>> {
        let mut iq = silence(4_000);
        iq.extend(keyed(words, baud, DEVIATION_HZ, RATE));
        iq.extend(silence(4_000));
        iq
    }

    #[test]
    fn an_overlong_message_is_dropped_rather_than_truncated() {
        let long = Page {
            address: ALPHA_ADDRESS,
            function: 3,
            text: "X".repeat(MAX_PAYLOAD_BITS / ALPHA_BITS + 1),
            numeric: false,
            seal: None,
        };
        let mut chan = sdrmm_decoder_test_support::Tallied::new(channel());
        assert!(run(&mut chan, &burst(&[long], 2_400)).is_empty());
        assert_eq!(chan.losses().rejected(), 1);
    }

    #[test]
    fn the_scope_sees_two_clean_levels_at_the_page_rate() {
        let mut chan = channel_with(&PocsagParams {
            baud: PocsagBaud::B1200,
            ..PocsagParams::default()
        });
        let mut out = ChannelOutputs::default();
        out.symbols.set_wanted(true);
        for block in burst(&pages(), 1_200).chunks(2_048) {
            chan.process(block, &mut out);
        }
        let tap = &out.symbols;
        assert_eq!(tap.plane, Some(sdrmm_wire::SymbolPlane::Level));
        assert_eq!(tap.reference.len(), 2);
        assert!(tap.symbols.len() > 500, "{} symbols", tap.symbols.len());
        assert_eq!(tap.symbol_rate, 1_200.0);
        assert!(tap.evm < 0.15, "EVM {}", tap.evm);
    }

    #[test]
    fn ragged_blocks_match_one_shot_exactly() {
        let iq = burst(&pages(), 1_200);
        let mut whole = channel();
        let expected = run(&mut whole, &iq);

        let mut ragged = channel();
        let got = run_chunked(&mut ragged, &iq, &[997, 1, 4_096, 65, 2_048, 7, 1_024]);
        assert_eq!(got, expected);
    }

    #[test]
    fn mismatched_params_variant_is_rejected() {
        let mut chan = channel();
        let err = chan.apply(
            settings(ChannelParams::bare("nfm")),
            &mut ChannelOutputs::default(),
        );
        assert!(matches!(err, Err(ChannelError::InvalidSettings(_))));
        let built = PocsagChannel::new(ChannelCtx::at(RATE), settings(ChannelParams::bare("nfm")));
        assert!(matches!(built, Err(ChannelError::InvalidSettings(_))));
    }

    #[test]
    fn out_of_range_bandwidth_is_rejected() {
        for bad in [0.0, -1.0, 24_000.0, f64::NAN] {
            let built = PocsagChannel::new(
                ChannelCtx::at(RATE),
                settings(
                    ChannelParams::new(
                        "pocsag",
                        &PocsagParams {
                            bandwidth_hz: bad,
                            ..PocsagParams::default()
                        },
                    )
                    .expect("pocsag settings"),
                ),
            );
            assert!(
                matches!(built, Err(ChannelError::InvalidSettings(_))),
                "bandwidth {bad} must be rejected"
            );
        }
    }

    #[test]
    fn wrong_input_rate_is_rejected() {
        let built = PocsagChannel::new(
            ChannelCtx::at(240_000.0),
            settings(
                ChannelParams::new("pocsag", &PocsagParams::default()).expect("pocsag settings"),
            ),
        );
        assert!(matches!(built, Err(ChannelError::InvalidSettings(_))));
    }
}
