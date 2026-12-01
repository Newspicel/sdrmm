use sdrmm_decoder::registry::Native;
use sdrmm_wire::FilterSpec;
use sdrmm_wire::{HzRange, Modulation, SignalSignature};
use sdrmm_wire::{KindSpec, SettingField};
mod model;
#[cfg(any(test, feature = "synth"))]
pub mod synth;
pub use model::*;
use std::sync::LazyLock;

use num_complex::Complex;
use sdrmm_dsp::{
    ShortBch, SyncDetector,
    coding::fec::{Acceptance, chase},
};
use sdrmm_modem::{
    cpm::{CpmDemod, CpmParams, Mapping, TIMING_BW_CONTINUOUS},
    pulse::{self, Norm},
};
use sdrmm_wire::PagerPayload;
use sdrmm_wire::{ChannelDescriptor, ChannelSettings, DecoderEvent, DecoderFamily, EventKind};

use sdrmm_decoder::{
    Channel, ChannelCtx, ChannelError, ChannelOutputs, NativeChannel, check_input_rate,
};

/// BCH(30,18).
pub(crate) const BCH: ShortBch<30> = ShortBch::new(0o15315, 12);
const RATE: f64 = 48_000.0;
const BAUD: f64 = 3_125.0;
const DEVIATION_HZ: f64 = 4_687.5;
const CHANNEL_TAPS: usize = 129;
const SYNC: u32 = 0b10_00_10_10_00_10_00_00_10_10_00_00_10_10_10;
const APT: u32 = 0b10_01_00_11_10_00_01_10_00_10_00_11_10_01_00;
const DELIMITER: u32 = 0b11_01_01_01_11_10_01_11_11_10_11_10_11_10_11;
const MAX_MESSAGE_WORDS: usize = 1_024;
const MAX_TEXT: usize = 4_096;
const WORD_BITS: usize = 30;
const BLOCK_BITS: usize = 9 * WORD_BITS;
const CHASE_BITS: usize = 4;
const CORRECTABLE: u32 = 2;
/// The level between a symbol's inner and outer deviation.
const OUTER: f32 = 2.0;

static DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "ermes".to_owned(),
    name: "ERMES pager".to_owned(),
    summary: "ERMES pager messages".to_owned(),
    family: DecoderFamily::PAGING,
    verification: sdrmm_wire::Verification::OwnModulator,
    bandwidth_hz: 12_500.0,
    input_rate_hz: RATE,
    has_audio: false,
    emits: vec![EventKind::named("ermes")],
    ..ChannelDescriptor::default()
});

#[derive(Debug)]
enum State {
    Search,
    System {
        bits: usize,
        word: u32,
        words: usize,
    },
    Address {
        bits: usize,
        word: u32,
        terminated: bool,
    },
    Message {
        filled: usize,
    },
}

pub struct ErmesChannel {
    invert: bool,
    mapping: Mapping,
    demod: CpmDemod,
    soft: Vec<f32>,
    sync: SyncDetector,
    state: State,
    /// The reliability of the last word's bits, the newest at index 0.
    recent: [f32; WORD_BITS],
    /// The message block being gathered, in arrival order.
    block_bits: [bool; BLOCK_BITS],
    /// The reliability of each bit of the message block being gathered, in arrival order.
    block: [f32; BLOCK_BITS],
    message: Vec<u32>,
    message_errors: u32,
    message_dropped: bool,
    /// Whether the dropped message was already booked rejected.
    drop_booked: bool,
}

fn mapping() -> Mapping {
    Mapping::new(vec![-3.0, -1.0, 3.0, 1.0])
}

fn params(settings: &ChannelSettings) -> Result<ErmesParams, ChannelError> {
    sdrmm_decoder::settings_within(settings, ermes_form)
}

pub(crate) fn occupied_band(params: &ErmesParams) -> (f64, f64) {
    let half = params.bandwidth_hz / 2.0;
    (-half, half)
}

pub(crate) fn channel_filter(params: &ErmesParams) -> FilterSpec {
    FilterSpec::lowpass(CHANNEL_TAPS, params.bandwidth_hz / 2.0)
}

impl ErmesChannel {
    fn reset(&mut self) {
        self.start_message();
        self.state = State::Search;
    }

    /// Whether a message was begun that is neither out nor booked.
    fn message_open(&self) -> bool {
        matches!(self.state, State::Message { .. })
            && !self.drop_booked
            && (self.message_dropped || !self.message.is_empty())
    }

    /// Starts over; a message cut off before its delimiter counts as rejected, unless it was
    /// already booked when it broke.
    fn abandon_message(&mut self, out: &mut ChannelOutputs) {
        if self.message_open() {
            out.reject(1);
        }
        self.start_message();
    }

    fn start_message(&mut self) {
        self.message.clear();
        self.message_errors = 0;
        self.message_dropped = false;
        self.drop_booked = false;
    }

    /// Gives up the message being read, booking one already begun the moment it breaks, since
    /// a broken message may never see its delimiter.
    fn drop_message(&mut self, out: &mut ChannelOutputs) {
        if !self.message_dropped && !self.message.is_empty() {
            out.reject(1);
            self.drop_booked = true;
        }
        self.message.clear();
        self.message_errors = 0;
        self.message_dropped = true;
    }

    fn bit(&mut self, bit: bool, reliability: f32, out: &mut ChannelOutputs) {
        self.recent.copy_within(..WORD_BITS - 1, 1);
        self.recent[0] = reliability;
        if self.sync.push(bit) {
            self.abandon_message(out);
            self.state = State::System {
                bits: 0,
                word: 0,
                words: 0,
            };
            return;
        }
        match &mut self.state {
            State::Search => {}
            State::System { bits, word, words } => {
                *word = *word << 1 | u32::from(bit);
                *bits += 1;
                if *bits == WORD_BITS {
                    if repair(*word, &self.recent).is_none() {
                        out.reject(1);
                        self.reset();
                    } else {
                        *words += 1;
                        *bits = 0;
                        *word = 0;
                        if *words == 3 {
                            self.state = State::Address {
                                bits: 0,
                                word: 0,
                                terminated: false,
                            };
                        }
                    }
                }
            }
            State::Address {
                bits,
                word,
                terminated,
            } => {
                *word = *word << 1 | u32::from(bit);
                *bits += 1;
                if *bits == WORD_BITS {
                    if *word == APT {
                        *terminated = true;
                        *bits = 0;
                        *word = 0;
                    } else if !*terminated && BCH.decode(*word).is_some() {
                        *bits = 0;
                        *word = 0;
                    } else {
                        for (at, position) in (0..WORD_BITS).rev().enumerate() {
                            self.block_bits[at] = *word >> position & 1 == 1;
                        }
                        for (at, &reliability) in self.recent.iter().rev().enumerate() {
                            self.block[at] = reliability;
                        }
                        self.state = State::Message { filled: WORD_BITS };
                    }
                }
            }
            State::Message { filled } => {
                if *filled < BLOCK_BITS {
                    self.block[*filled] = reliability;
                    self.block_bits[*filled] = bit;
                    *filled += 1;
                }
                if *filled == BLOCK_BITS {
                    *filled = 0;
                    self.read_block(out);
                }
            }
        }
    }

    fn read_block(&mut self, out: &mut ChannelOutputs) {
        let mut words = [(0u32, [0.0f32; WORD_BITS]); 9];
        let mut at = 0;
        for position in (0..WORD_BITS).rev() {
            for (word, reliability) in &mut words {
                *word = *word << 1 | u32::from(self.block_bits[at]);
                reliability[position] = self.block[at];
                at += 1;
            }
        }
        for (word, reliability) in words {
            if word == DELIMITER {
                self.flush(out);
                continue;
            }
            let Some((word, errors)) = repair(word, &reliability) else {
                self.drop_message(out);
                continue;
            };
            if self.message.len() == MAX_MESSAGE_WORDS {
                self.drop_message(out);
                continue;
            }
            self.message.push(word >> 12);
            self.message_errors += errors;
        }
    }

    fn flush(&mut self, out: &mut ChannelOutputs) {
        if self.message_dropped {
            if !self.drop_booked {
                out.reject(1);
            }
            self.start_message();
            return;
        }
        if self.message.len() < 2 {
            self.start_message();
            return;
        }
        let header = u64::from(self.message[0]) << 18 | u64::from(self.message[1]);
        let local_address = (header >> 14) as u32;
        let message_number = (header >> 9 & 0x1F) as u8;
        let additional = header >> 7 & 1 == 1;
        let vif = (header & 0x7F) as u8;
        if additional {
            out.reject(1);
            self.start_message();
            return;
        }
        let payload = match vif >> 4 & 3 {
            0 => PagerPayload::Tone,
            1 => PagerPayload::Numeric,
            2 => PagerPayload::Alpha,
            _ => PagerPayload::Binary,
        };
        let text = match payload {
            PagerPayload::Tone => String::new(),
            PagerPayload::Numeric => decode_numeric(&self.message[2..]),
            PagerPayload::Alpha => decode_alpha(&self.message[2..]),
            PagerPayload::Binary => decode_binary(&self.message[2..]),
        };
        out.events.push(DecoderEvent::of(&ErmesMessage {
            local_address,
            message_number,
            payload,
            text,
            urgent: vif >> 3 & 1 == 1,
            alert: vif & 7,
            errors_corrected: self.message_errors,
        }));
        self.start_message();
    }
}

/// The codeword nearest `word` by Chase search over its weakest bits, and the bits it differs in.
fn repair(word: u32, reliability: &[f32; WORD_BITS]) -> Option<(u32, u32)> {
    let decode = |trial: u32| BCH.decode(trial).map(|(fixed, _)| fixed);
    let acceptance = Acceptance::Radius(CORRECTABLE);
    let fixed = chase(word, reliability, CHASE_BITS, acceptance, decode)?;
    Some((fixed, (fixed ^ word).count_ones()))
}

/// The two bits of a four level symbol, each with its reliability: the sign, then whether it
/// sits on an inner level.
fn symbol_bits(symbol: f32) -> [(bool, f32); 2] {
    let inner = OUTER - symbol.abs();
    [(symbol > 0.0, symbol.abs()), (inner > 0.0, inner.abs())]
}

fn data_bits(words: &[u32]) -> impl Iterator<Item = bool> + '_ {
    words
        .iter()
        .flat_map(|word| (0..18).rev().map(move |bit| word >> bit & 1 == 1))
}

fn decode_alpha(words: &[u32]) -> String {
    let bits = data_bits(words).collect::<Vec<_>>();
    let mut text = String::new();
    for character in bits.as_chunks::<7>().0 {
        let value = character
            .iter()
            .fold(0u8, |value, bit| value << 1 | u8::from(*bit));
        if value == 0x11 || text.len() == MAX_TEXT {
            break;
        }
        if value.is_ascii() && !value.is_ascii_control() {
            text.push(char::from(value));
        }
    }
    text.trim_end().to_owned()
}

fn decode_numeric(words: &[u32]) -> String {
    const ALPHABET: &[u8; 16] = b"0123456789*U -)(";
    data_bits(words)
        .collect::<Vec<_>>()
        .as_chunks::<4>()
        .0
        .iter()
        .take(MAX_TEXT)
        .map(|digit| {
            digit
                .iter()
                .fold(0usize, |value, bit| value << 1 | usize::from(*bit))
        })
        .map(|digit| char::from(ALPHABET[digit]))
        .collect::<String>()
        .trim_end()
        .to_owned()
}

fn decode_binary(words: &[u32]) -> String {
    words
        .iter()
        .map(|word| format!("{word:05X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

impl NativeChannel for ErmesChannel {
    fn descriptor() -> &'static ChannelDescriptor {
        &DESCRIPTOR
    }
    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        check_input_rate(ctx, &DESCRIPTOR)?;
        let configured = params(&settings)?;
        let mapping = mapping();
        let sps = RATE / BAUD;
        let params = CpmParams::from_deviation(
            mapping.clone(),
            DEVIATION_HZ,
            BAUD,
            pulse::rect(sps, Norm::Area),
            sps,
        );
        Ok(Self {
            invert: configured.invert,
            mapping,
            demod: CpmDemod::new(&params, &pulse::rect(sps, Norm::Area), TIMING_BW_CONTINUOUS)
                .holding(ctx.largest_block),
            soft: ctx.block(),
            sync: SyncDetector::new(u64::from(SYNC), 30, 2),
            state: State::Search,
            recent: [0.0; WORD_BITS],
            block_bits: [false; BLOCK_BITS],
            block: [0.0; BLOCK_BITS],
            message: Vec::with_capacity(MAX_MESSAGE_WORDS),
            message_errors: 0,
            message_dropped: false,
            drop_booked: false,
        })
    }
}

impl Channel for ErmesChannel {
    fn apply(
        &mut self,
        settings: ChannelSettings,
        _out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        let params = params(&settings)?;
        self.invert = params.invert;
        Ok(())
    }

    /// Books the message the move cuts short as dropped unread.
    fn retuned(&mut self, out: &mut ChannelOutputs) {
        if self.message_open() {
            out.skip(1);
        }
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        let mut soft = std::mem::take(&mut self.soft);
        self.demod.process(iq, &mut soft);
        out.symbols
            .cpm(&self.demod, &soft, &self.mapping, BAUD, RATE);
        for symbol in soft.drain(..) {
            let symbol = if self.invert { -symbol } else { symbol };
            for (bit, reliability) in symbol_bits(symbol) {
                self.bit(bit, reliability, out);
            }
        }
        self.soft = soft;
    }
}

const ERMES_BAND: &[HzRange] = &[HzRange::mhz(169.4, 169.8)];

fn ermes_signatures() -> Vec<SignalSignature> {
    vec![
        SignalSignature::new(
            "ERMES",
            &[Modulation::Fsk4],
            HzRange::new(12_500.0, 30_000.0),
            "four-level keying at 3125 baud in the ERMES band",
        )
        .symbol_rate(HzRange::about(3_125.0, 0.05))
        .deviation(HzRange::new(3_500.0, 6_500.0))
        .on(ERMES_BAND),
    ]
}

fn ermes_trial() -> sdrmm_wire::SignalTrial {
    sdrmm_wire::SignalTrial::proven_by(EventKind::named("ermes"))
}

pub(crate) fn ermes_decoder() -> Native<ErmesParams> {
    let decoder = Native::new::<ErmesChannel>(occupied_band)
        .filter(|params| Ok(channel_filter(params)))
        .signatures(ermes_signatures)
        .trial(ermes_trial)
        .form(ermes_form)
        .kinds(ermes_kinds);
    cfg_select! {
        any(test, feature = "synth") => decoder.synth(synth::SIGNALS).recipes(synth::RECIPES),
        _ => decoder,
    }
}

pub(crate) fn ermes_form() -> Vec<SettingField> {
    vec![
        SettingField::bandwidth(&[12_500.0, 25_000.0]),
        SettingField::invert(),
    ]
}

fn ermes_kinds() -> Vec<KindSpec> {
    vec![crate::ermes::ermes_kind()]
}

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth;
    use sdrmm_decoder::Tally;
    use sdrmm_decoder_test_support::settings;
    use sdrmm_wire::ChannelParams;

    #[test]
    fn decodes_recorded_ermes_iq_in_ragged_blocks() {
        let page = synth::ermes::Page {
            local_address: 234_567,
            message_number: 3,
            text: "ERMES ALPHA PAGE".to_owned(),
            urgent: true,
            alert: 5,
        };
        let iq = synth::ermes::transmission(&page, RATE);
        let mut exact = ErmesChannel::new(
            ChannelCtx::at(RATE),
            settings(ChannelParams::new("ermes", &ErmesParams::default()).expect("ermes settings")),
        )
        .unwrap();
        let mut exact_out = ChannelOutputs::default();
        for bit in synth::ermes::bits(&page) {
            exact.bit(bit, 1.0, &mut exact_out);
        }
        assert_eq!(
            exact_out.events.len(),
            1,
            "exact bitstream state {:?} message {:?}",
            exact.state,
            exact.message
        );
        let mut channel = ErmesChannel::new(
            ChannelCtx::at(RATE),
            settings(ChannelParams::new("ermes", &ErmesParams::default()).expect("ermes settings")),
        )
        .unwrap();
        let mut out = ChannelOutputs::default();
        for chunk in iq.chunks(997) {
            channel.process(chunk, &mut out);
        }
        let messages = out
            .events
            .iter()
            .filter_map(sdrmm_wire::DecoderEvent::read::<ErmesMessage>)
            .collect::<Vec<_>>();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].local_address, 234_567);
        assert_eq!(messages[0].message_number, 3);
        assert_eq!(messages[0].text, "ERMES ALPHA PAGE");
        assert!(messages[0].urgent);
        assert_eq!(messages[0].alert, 5);
    }

    fn page() -> synth::ermes::Page {
        synth::ermes::Page {
            local_address: 234_567,
            message_number: 3,
            text: "ERMES ALPHA PAGE".to_owned(),
            urgent: true,
            alert: 5,
        }
    }

    fn pages(invert: bool, iq: &[Complex<f32>]) -> Vec<ErmesMessage> {
        let mut channel = ErmesChannel::new(
            ChannelCtx::at(RATE),
            settings(
                ChannelParams::new(
                    "ermes",
                    &ErmesParams {
                        invert,
                        ..ErmesParams::default()
                    },
                )
                .expect("ermes settings"),
            ),
        )
        .unwrap();
        let mut out = ChannelOutputs::default();
        for chunk in iq.chunks(997) {
            channel.process(chunk, &mut out);
        }
        out.events
            .into_iter()
            .filter_map(|event| event.read::<ErmesMessage>())
            .collect()
    }

    #[test]
    fn the_scope_sees_four_clean_levels_at_3125_baud() {
        let mut channel = ErmesChannel::new(
            ChannelCtx::at(RATE),
            settings(ChannelParams::new("ermes", &ErmesParams::default()).expect("ermes settings")),
        )
        .unwrap();
        let mut out = ChannelOutputs::default();
        out.symbols.set_wanted(true);
        for chunk in synth::ermes::transmission(&page(), RATE).chunks(997) {
            channel.process(chunk, &mut out);
        }
        let tap = &out.symbols;
        assert_eq!(tap.plane, Some(sdrmm_wire::SymbolPlane::Level));
        assert_eq!(tap.reference.len(), 4);
        assert!(tap.symbols.len() > 150, "{} symbols", tap.symbols.len());
        assert_eq!(tap.symbol_rate, BAUD);
        assert!(tap.evm < 0.15, "EVM {}", tap.evm);
    }

    #[test]
    fn a_spectrum_inverted_transmission_decodes_only_when_inverted() {
        let iq: Vec<Complex<f32>> = synth::ermes::transmission(&page(), RATE)
            .into_iter()
            .map(|sample| sample.conj())
            .collect();
        let inverted = pages(true, &iq);
        assert_eq!(inverted.len(), 1, "{inverted:?}");
        assert_eq!(inverted[0].text, "ERMES ALPHA PAGE");
        assert_eq!(inverted[0].local_address, 234_567);
        assert!(pages(false, &iq).is_empty());
    }

    #[test]
    fn a_broken_header_word_emits_no_page() {
        let page = synth::ermes::Page {
            local_address: 234_567,
            message_number: 3,
            text: "ERMES ALPHA PAGE".to_owned(),
            urgent: true,
            alert: 5,
        };
        let mut bits = synth::ermes::bits(&page);
        let block = 30 * (8 + 1 + 3 + 5);
        for bit in 0..6 {
            let at = block + bit * 9 + 1;
            bits[at] = !bits[at];
        }
        let mut channel = ErmesChannel::new(
            ChannelCtx::at(RATE),
            settings(ChannelParams::new("ermes", &ErmesParams::default()).expect("ermes settings")),
        )
        .unwrap();
        let mut out = ChannelOutputs::default();
        for bit in bits {
            channel.bit(bit, 1.0, &mut out);
        }
        assert!(
            !out.events
                .iter()
                .any(sdrmm_wire::DecoderEvent::is::<ErmesMessage>),
            "{:?}",
            out.events
        );
        assert_eq!(out.losses().rejected(), 1);
    }

    fn heard(bits: &[bool], weak: &[usize]) -> Vec<ErmesMessage> {
        let mut channel = ErmesChannel::new(
            ChannelCtx::at(RATE),
            settings(ChannelParams::new("ermes", &ErmesParams::default()).expect("ermes settings")),
        )
        .unwrap();
        let mut out = ChannelOutputs::default();
        for (at, &bit) in bits.iter().enumerate() {
            let reliability = if weak.contains(&at) { 0.05 } else { 1.0 };
            channel.bit(bit, reliability, &mut out);
        }
        out.events
            .into_iter()
            .filter_map(|event| event.read::<ErmesMessage>())
            .collect()
    }

    #[test]
    fn three_weak_errors_in_a_message_word_are_repaired_softly() {
        let mut bits = synth::ermes::bits(&page());
        let block = 30 * (8 + 1 + 3 + 5);
        let flipped = [block + 1, block + 9 * 7 + 1, block + 9 * 20 + 1];
        for at in flipped {
            bits[at] = !bits[at];
        }
        assert!(
            heard(&bits, &[])
                .iter()
                .all(|message| message.text != "ERMES ALPHA PAGE")
        );
        let messages = heard(&bits, &flipped);
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert_eq!(messages[0].text, "ERMES ALPHA PAGE");
        assert_eq!(messages[0].errors_corrected, 3);
    }

    fn channel() -> ErmesChannel {
        ErmesChannel::new(
            ChannelCtx::at(RATE),
            settings(ChannelParams::new("ermes", &ErmesParams::default()).expect("ermes settings")),
        )
        .unwrap()
    }

    #[test]
    fn an_additional_information_page_counts_as_rejected() {
        let mut channel = channel();
        channel.message = vec![0, 1 << 7 | 2 << 4];
        let mut out = ChannelOutputs::default();
        channel.flush(&mut out);
        assert!(out.events.is_empty(), "{:?}", out.events);
        assert_eq!(out.losses().rejected(), 1);
    }

    #[test]
    fn a_message_cut_off_before_its_delimiter_counts_as_rejected() {
        let bits = synth::ermes::bits(&page());
        let first_block_end = 30 * (8 + 1 + 3 + 5) + 270;
        let mut channel = channel();
        let mut out = ChannelOutputs::default();
        for &bit in bits[..first_block_end].iter().chain(&bits) {
            channel.bit(bit, 1.0, &mut out);
        }
        let messages = out
            .events
            .iter()
            .filter_map(sdrmm_wire::DecoderEvent::read::<ErmesMessage>)
            .collect::<Vec<_>>();
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert_eq!(messages[0].text, "ERMES ALPHA PAGE");
        assert_eq!(out.losses().rejected(), 1);
    }

    const FIRST_BLOCK: usize = 30 * (8 + 1 + 3 + 5);

    fn retuned_after(bits: &[bool]) -> ChannelOutputs {
        let mut channel = channel();
        let mut out = ChannelOutputs::default();
        for &bit in bits {
            channel.bit(bit, 1.0, &mut out);
        }
        channel.retuned(&mut out);
        out
    }

    #[test]
    fn a_retune_books_the_message_it_cuts() {
        let bits = synth::ermes::bits(&page());
        let out = retuned_after(&bits[..FIRST_BLOCK + BLOCK_BITS]);
        assert!(out.events.is_empty(), "{:?}", out.events);
        assert_eq!(out.losses(), Tally::new(0, 1));
    }

    #[test]
    fn a_retune_between_messages_books_nothing() {
        let bits = synth::ermes::bits(&page());
        let before = retuned_after(&bits[..FIRST_BLOCK]);
        assert_eq!(before.losses(), Tally::default());
        let after = retuned_after(&bits);
        assert_eq!(after.events.len(), 1, "{:?}", after.events);
        assert_eq!(after.losses(), Tally::default());
    }

    #[test]
    fn a_retune_does_not_book_a_broken_message_twice() {
        let mut bits = synth::ermes::bits(&page());
        for bit in 0..6 {
            let at = FIRST_BLOCK + bit * 9 + 3;
            bits[at] = !bits[at];
        }
        let out = retuned_after(&bits[..FIRST_BLOCK + BLOCK_BITS]);
        assert_eq!(out.losses(), Tally::new(1, 0));
    }

    #[test]
    fn a_symbol_splits_into_sign_and_inner_bits_with_their_margins() {
        assert_eq!(symbol_bits(3.0), [(true, 3.0), (false, 1.0)]);
        assert_eq!(symbol_bits(-0.5), [(false, 0.5), (true, 1.5)]);
    }
}
