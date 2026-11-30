use sdrmm_decoder::registry::Native;
use sdrmm_wire::FilterSpec;
use sdrmm_wire::{HzRange, Modulation, SignalSignature};
use sdrmm_wire::{KindSpec, PagerPayload, SettingField};
mod model;
#[cfg(any(test, feature = "synth"))]
pub mod synth;
pub use model::*;
use std::sync::LazyLock;

use num_complex::Complex;
use sdrmm_dsp::hamming_distance;
use sdrmm_modem::cpm::Mapping;
use sdrmm_wire::{ChannelDescriptor, ChannelSettings, DecoderEvent, DecoderFamily, EventKind};

use sdrmm_decoder::{
    Channel, ChannelCtx, ChannelError, ChannelOutputs, NativeChannel, check_input_rate,
};

pub(crate) mod codeword;
mod fragments;
mod tones;

use codeword::{PHASE_BITS, Received, WORDS, Word};
use fragments::{MAX_TEXT, Piece, Reassembly};
use tones::{Afc, Bank, Powers, TONES};

const RATE: f64 = 48_000.0;
const CHANNEL_TAPS: usize = 129;
/// The AFC centres the tones after the channel filter, so the filter leaves this much room past
/// the signal for a radio that is off frequency; without it the outer tone is cut and the AFC
/// locks short.
const AFC_PULL_HZ: f64 = 2_500.0;
pub(crate) const SYNC_MARKER: u32 = 0xA6C6_AAAA;
const SEARCH_SPS: usize = 30;
const FAST_SPS: usize = 15;
const LATE: usize = 2;
const HISTORY: usize = 2 * LATE + 1;
const TIMING_GAIN: f32 = 0.15;
const SYNC_TOLERANCE: u32 = 3;
const FRAME_SAMPLES: u64 = 90_000;
/// The next piece of a long page can follow idle frames, so a piece waits this long for it.
const FRAGMENT_WAIT: u64 = 32 * FRAME_SAMPLES;
const LINE_FEED: u8 = b'\n';
const MAX_SOFT_ADDRESS_ERRORS: u32 = 3;
const CAPCODE_OFFSET: u32 = 0x8000;
const FIRST_ADDRESS_WORD: u32 = 0x8001;
const LAST_ADDRESS_WORD: u32 = 0x1F_7FFE;
const IDLE_ADDRESS_WORDS: [u32; 2] = [0, 0x1F_FFFF];
const LONG_FIRST_WORDS: std::ops::RangeInclusive<u32> = 1..=0x8000;
const LONG_SECOND_WORDS: [std::ops::RangeInclusive<u32>; 2] =
    [0x1E_0001..=0x1F_0000, 0x1F_7FFF..=0x1F_FFFE];
/// The ARIB long capcode base; the patent's 2067456 does not match real pagers.
const LONG_CAPCODE_BASE: u64 = 0x1F_9000;

static DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "flex".to_owned(),
    name: "FLEX pager".to_owned(),
    summary: "FLEX pager messages".to_owned(),
    family: DecoderFamily::PAGING,
    verification: sdrmm_wire::Verification::OnAir,
    bandwidth_hz: 12_500.0,
    input_rate_hz: RATE,
    has_audio: false,
    emits: vec![EventKind::named("flex")],
    ..ChannelDescriptor::default()
});

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Mode {
    pub(crate) symbol_rate: u16,
    pub(crate) levels: u8,
}

pub(crate) const SYNC_CODES: [(u16, Mode); 5] = [
    (
        0x870C,
        Mode {
            symbol_rate: 1_600,
            levels: 2,
        },
    ),
    (
        0xB068,
        Mode {
            symbol_rate: 1_600,
            levels: 4,
        },
    ),
    (
        0x7B18,
        Mode {
            symbol_rate: 3_200,
            levels: 2,
        },
    ),
    (
        0xDEA0,
        Mode {
            symbol_rate: 3_200,
            levels: 4,
        },
    ),
    (
        0x4C7C,
        Mode {
            symbol_rate: 3_200,
            levels: 4,
        },
    ),
];

impl Mode {
    fn payload_baud(self) -> u16 {
        self.symbol_rate * if self.levels == 4 { 2 } else { 1 }
    }

    fn active_phases(self) -> &'static [usize] {
        match (self.symbol_rate, self.levels) {
            (1_600, 2) => &[0],
            (1_600, 4) => &[0, 1],
            (3_200, 2) => &[0, 2],
            (3_200, 4) => &[0, 1, 2, 3],
            _ => &[],
        }
    }
}

#[derive(Clone, Copy)]
struct Candidate {
    mode: Mode,
    polarity: bool,
    first: u64,
    last: u64,
}

#[derive(Clone, Copy, Default)]
struct SearchLane {
    register: u64,
}

enum State {
    Search,
    Fiw {
        mode: Mode,
        count: usize,
        word: Received,
    },
    Sync2 {
        mode: Mode,
        cycle: u8,
        frame: u8,
        errors: u32,
        remaining: usize,
    },
    Data {
        mode: Mode,
        cycle: u8,
        frame: u8,
        errors: u32,
        symbols: usize,
        toggle: bool,
    },
}

pub struct FlexChannel {
    invert: bool,
    afc: Afc,
    slow: Bank,
    fast: Bank,
    history: [Powers; HISTORY],
    sample: u64,
    search_lanes: [SearchLane; SEARCH_SPS],
    candidate: Option<Candidate>,
    state: State,
    timing: f32,
    symbol_samples: usize,
    symbol_target: usize,
    polarity: bool,
    /// The soft bits of each phase of the frame being read, kept so no frame allocates.
    phases: [Vec<f32>; 4],
    fragments: Reassembly,
    scope: Scope,
}

/// The data symbols a block read, on the rail of the mode that sent them.
struct Scope {
    points: Vec<f32>,
    mode: Mode,
    rails: [Mapping; 2],
}

impl Scope {
    fn new() -> Self {
        Self {
            points: Vec::new(),
            mode: SYNC_CODES[0].1,
            rails: [Mapping::natural(2), Mapping::natural(4)],
        }
    }

    fn push(&mut self, powers: Powers, mode: Mode) {
        self.mode = mode;
        self.points.push(tones::level(powers, mode.levels));
    }

    fn show(&mut self, out: &mut ChannelOutputs, frequency_error_hz: f64) {
        let rail = &self.rails[usize::from(self.mode.levels == 4)];
        out.symbols.levels(
            &self.points,
            &[],
            rail,
            f64::from(self.mode.symbol_rate),
            frequency_error_hz,
        );
        self.points.clear();
    }
}

fn params(settings: &ChannelSettings) -> Result<FlexParams, ChannelError> {
    sdrmm_decoder::settings_of::<FlexParams>(settings)
}

fn check_params(params: &FlexParams) -> Result<(), ChannelError> {
    if params.bandwidth_hz.is_finite()
        && params.bandwidth_hz >= 10_000.0
        && params.bandwidth_hz + 2.0 * AFC_PULL_HZ < RATE
    {
        Ok(())
    } else {
        Err(ChannelError::InvalidSettings(format!(
            "flex bandwidth must be in [10000, {}) Hz, got {}",
            RATE - 2.0 * AFC_PULL_HZ,
            params.bandwidth_hz
        )))
    }
}

pub(crate) fn occupied_band(params: &FlexParams) -> (f64, f64) {
    let half = params.bandwidth_hz / 2.0;
    (-half, half)
}

pub(crate) fn channel_filter(params: &FlexParams) -> Result<FilterSpec, ChannelError> {
    check_params(params)?;
    Ok(FilterSpec::lowpass(
        CHANNEL_TAPS,
        params.bandwidth_hz / 2.0 + AFC_PULL_HZ,
    ))
}

fn mode(sync: u16) -> Option<Mode> {
    SYNC_CODES
        .into_iter()
        .find(|(word, _)| hamming_distance(u64::from(*word), u64::from(sync)) <= SYNC_TOLERANCE)
        .map(|(_, mode)| mode)
}

fn sync_match(register: u64) -> Option<(Mode, bool)> {
    for polarity in [false, true] {
        let candidate = if polarity { !register } else { register };
        let marker = (candidate >> 16) as u32;
        if hamming_distance(u64::from(marker), u64::from(SYNC_MARKER)) > SYNC_TOLERANCE {
            continue;
        }
        let high = (candidate >> 48) as u16;
        let low = candidate as u16;
        if hamming_distance(u64::from(high), u64::from(!low)) > SYNC_TOLERANCE {
            continue;
        }
        if let Some(mode) = mode(high) {
            return Some((mode, polarity));
        }
    }
    None
}

fn checksum(word: u32) -> bool {
    let sum = (0..5).map(|index| word >> (index * 4) & 0xF).sum::<u32>() + (word >> 20);
    sum & 0xF == 0xF
}

impl FlexChannel {
    fn reset(&mut self) {
        self.state = State::Search;
        self.candidate = None;
        self.timing = 0.0;
        self.symbol_samples = 0;
        self.symbol_target = SEARCH_SPS;
    }

    fn search(&mut self, powers: Powers) {
        let position = self.sample as usize % SEARCH_SPS;
        if self.sample < SEARCH_SPS as u64 {
            return;
        }
        let bit = powers[0] > powers[TONES - 1];
        let lane = &mut self.search_lanes[position];
        lane.register = lane.register << 1 | u64::from(bit);
        let found = sync_match(lane.register);
        match (&mut self.candidate, found) {
            (None, Some((mode, polarity))) => {
                self.candidate = Some(Candidate {
                    mode,
                    polarity,
                    first: self.sample,
                    last: self.sample,
                });
            }
            (Some(candidate), Some(found)) if found == (candidate.mode, candidate.polarity) => {
                candidate.last = self.sample;
            }
            _ => {}
        }
        if let Some(candidate) = self.candidate
            && self.sample - candidate.first + 1 >= SEARCH_SPS as u64
        {
            self.lock(candidate);
        }
    }

    fn lock(&mut self, candidate: Candidate) {
        let centre = candidate.first + (candidate.last - candidate.first) / 2;
        self.candidate = None;
        self.polarity = candidate.polarity ^ self.invert;
        self.state = State::Fiw {
            mode: candidate.mode,
            count: 0,
            word: Received::EMPTY,
        };
        self.timing = 0.0;
        self.symbol_samples = (self.sample - centre) as usize;
        self.symbol_target = SEARCH_SPS;
    }

    fn push_sample(&mut self, sample: Complex<f32>, out: &mut ChannelOutputs) {
        let searching = matches!(self.state, State::Search);
        let centred = self.afc.centre(sample, searching);
        let slow = self.slow.push(centred);
        if searching {
            self.search(slow);
            return;
        }
        let fast = self.fast.push(centred);
        self.history.rotate_left(1);
        self.history[HISTORY - 1] = if self.symbol_target == FAST_SPS {
            fast
        } else {
            slow
        };
        self.symbol_samples += 1;
        if self.symbol_samples < self.symbol_target + LATE {
            return;
        }
        let levels = self.levels();
        let tone = tones::decide(self.history[LATE], levels);
        self.symbol_samples = LATE.saturating_add_signed(-self.retime(tone));
        let powers = if self.polarity {
            let mut powers = self.history[LATE];
            powers.reverse();
            powers
        } else {
            self.history[LATE]
        };
        if out.symbols.wanted()
            && let State::Data { mode, .. } = &self.state
        {
            self.scope.push(powers, *mode);
        }
        self.symbol(powers, out);
    }

    fn levels(&self) -> u8 {
        match &self.state {
            State::Data { mode, .. } => mode.levels,
            _ => 2,
        }
    }

    fn retime(&mut self, tone: usize) -> isize {
        let early = self.history[0][tone];
        let late = self.history[HISTORY - 1][tone];
        let total = early + late;

        if total > 0.0 {
            self.timing += TIMING_GAIN * (late - early) / total;
        }
        if self.timing >= 1.0 {
            self.timing -= 1.0;
            return 1;
        }
        if self.timing <= -1.0 {
            self.timing += 1.0;
            return -1;
        }
        0
    }

    fn symbol(&mut self, powers: Powers, out: &mut ChannelOutputs) {
        let mut next = None;
        let mut rejected = 0;
        match &mut self.state {
            State::Search => {}
            State::Fiw { mode, count, word } => {
                if *count >= 16 {
                    word.set(*count - 16, soft_bits(powers, 2)[0]);
                }
                *count += 1;
                if *count == 48 {
                    let mode = *mode;
                    next = frame_information(word).map(|(data, errors)| State::Sync2 {
                        mode,
                        cycle: (data >> 4 & 0xF) as u8,
                        frame: (data >> 8 & 0x7F) as u8,
                        errors,
                        remaining: usize::from(mode.symbol_rate) / 40,
                    });
                    rejected = u32::from(next.is_none());
                    self.symbol_target = RATE as usize / usize::from(mode.symbol_rate);
                }
            }
            State::Sync2 {
                mode,
                cycle,
                frame,
                errors,
                remaining,
            } => {
                *remaining -= 1;
                if *remaining == 0 {
                    for phase in &mut self.phases {
                        phase.clear();
                    }
                    next = Some(State::Data {
                        mode: *mode,
                        cycle: *cycle,
                        frame: *frame,
                        errors: *errors,
                        symbols: 0,
                        toggle: false,
                    });
                }
            }
            State::Data {
                mode,
                cycle,
                frame,
                errors,
                symbols,
                toggle,
            } => {
                let pair = soft_bits(powers, mode.levels);
                let group = if mode.symbol_rate == 3_200 && *toggle {
                    2
                } else {
                    0
                };
                self.phases[group].push(pair[0]);
                if mode.levels == 4 {
                    self.phases[group + 1].push(pair[1]);
                }
                if mode.symbol_rate == 3_200 {
                    *toggle = !*toggle;
                }
                *symbols += 1;
                let total = usize::from(mode.symbol_rate) * 176 / 100;
                if *symbols == total {
                    let mut delivery = Delivery {
                        events: &mut out.events,
                        fragments: &mut self.fragments,
                        now: self.sample,
                        rejected: 0,
                    };
                    for &phase in mode.active_phases() {
                        decode_phase(
                            &self.phases[phase],
                            FrameInfo {
                                mode: *mode,
                                cycle: *cycle,
                                frame: *frame,
                                phase,
                                errors: *errors,
                            },
                            &mut delivery,
                        );
                    }
                    rejected = delivery.rejected;
                    next = Some(State::Search);
                    self.symbol_target = SEARCH_SPS;
                }
            }
        }
        out.reject(rejected);
        if let Some(state) = next {
            self.state = state;
        } else if matches!(self.state, State::Fiw { count: 48, .. }) {
            self.reset();
        }
    }
}

/// The frame information word's data and the bits repaired, once its checksum holds.
fn frame_information(word: &Received) -> Option<(u32, u32)> {
    let decoded = codeword::decode(word);
    let data = decoded.data()?;
    checksum(data).then_some((data, decoded.errors()))
}

fn contrast(high: f32, low: f32, total: f32) -> f32 {
    if total > 0.0 {
        (high - low) / total
    } else {
        0.0
    }
}

fn soft_bits(powers: Powers, levels: u8) -> [f32; 2] {
    if levels == 2 {
        let total = powers[0] + powers[TONES - 1];
        return [contrast(powers[TONES - 1], powers[0], total), 0.0];
    }
    let total = powers.iter().sum();
    [
        contrast(powers[2].max(powers[3]), powers[0].max(powers[1]), total),
        contrast(powers[1].max(powers[2]), powers[0].max(powers[3]), total),
    ]
}

struct Delivery<'a> {
    events: &'a mut Vec<DecoderEvent>,
    fragments: &'a mut Reassembly,
    now: u64,
    rejected: u32,
}

impl Delivery<'_> {
    fn reject(&mut self) {
        self.rejected = self.rejected.saturating_add(1);
    }
}

fn decode_phase(bits: &[f32], sync: FrameInfo, delivery: &mut Delivery) {
    let Some(received) = codeword::deinterleave(bits) else {
        return;
    };
    let words = received.map(|word| codeword::decode(&word));
    if idle(words[0]) {
        return;
    }
    let Some(biw) = trusted_biw(words[0]) else {
        delivery.reject();
        return;
    };
    let address_start = usize::from(((biw >> 8) & 3) as u8) + 1;
    let vector_start = usize::from(((biw >> 10) & 0x3F) as u8);
    if address_start > vector_start || vector_start >= WORDS {
        delivery.reject();
        return;
    }
    let info = FrameInfo {
        errors: sync.errors + words[0].errors(),
        ..sync
    };
    let mut address_index = address_start;
    while address_index < vector_start {
        let vector_index = vector_start + address_index - address_start;
        if vector_index >= WORDS {
            break;
        }
        let capcode = capcode_at(&words[..vector_start], address_index);
        match capcode {
            Capcode::Idle => {}
            Capcode::Unusable { .. } => delivery.reject(),
            Capcode::Address {
                capcode: address,
                long,
            } => {
                let used = words.get(address_index..address_index + capcode.words());
                let addressed = FrameInfo {
                    errors: info.errors + used.map_or(0, errors_in),
                    ..info
                };
                match page(&words, address, vector_index, long, &addressed) {
                    Some((message, piece)) => {
                        delivery
                            .fragments
                            .accept(message, piece, delivery.now, delivery.events);
                    }
                    None => delivery.reject(),
                }
            }
        }
        address_index += capcode.words();
    }
}

#[derive(Debug, PartialEq)]
enum Capcode {
    Idle,
    Unusable { long: bool },
    Address { capcode: u64, long: bool },
}

impl Capcode {
    fn words(&self) -> usize {
        match self {
            Self::Unusable { long: true } | Self::Address { long: true, .. } => 2,
            _ => 1,
        }
    }
}

fn capcode_at(addresses: &[Word], index: usize) -> Capcode {
    let Some(first) = addresses.get(index).copied().and_then(trusted_address) else {
        return Capcode::Unusable { long: false };
    };
    if IDLE_ADDRESS_WORDS.contains(&first) {
        return Capcode::Idle;
    }
    if LONG_FIRST_WORDS.contains(&first) {
        return long_capcode(first, addresses.get(index + 1).copied());
    }
    if !(FIRST_ADDRESS_WORD..=LAST_ADDRESS_WORD).contains(&first) {
        return Capcode::Unusable { long: false };
    }
    Capcode::Address {
        capcode: u64::from(first - CAPCODE_OFFSET),
        long: false,
    }
}

fn long_capcode(first: u32, second: Option<Word>) -> Capcode {
    match second.and_then(trusted_address) {
        Some(second)
            if LONG_SECOND_WORDS
                .iter()
                .any(|range| range.contains(&second)) =>
        {
            Capcode::Address {
                capcode: (u64::from(second ^ 0x1F_FFFF) << 15)
                    + LONG_CAPCODE_BASE
                    + u64::from(first),
                long: true,
            }
        }
        _ => Capcode::Unusable { long: true },
    }
}

#[derive(Clone, Copy)]
struct FrameInfo {
    mode: Mode,
    cycle: u8,
    frame: u8,
    phase: usize,
    errors: u32,
}

fn errors_in(words: &[Word]) -> u32 {
    words.iter().map(|word| word.errors()).sum()
}

/// A phase with nothing to send carries idle words, its block information word too.
fn idle(word: Word) -> bool {
    word.data()
        .is_some_and(|data| IDLE_ADDRESS_WORDS.contains(&data))
}

fn trusted_biw(word: Word) -> Option<u32> {
    let data = word.data()?;
    checksum(data).then_some(data)
}

fn trusted_address(word: Word) -> Option<u32> {
    match word {
        Word::Hard { data, .. } => Some(data),
        Word::Soft { data, errors } => (errors <= MAX_SOFT_ADDRESS_ERRORS).then_some(data),
        Word::Lost => None,
    }
}

fn page(
    words: &[Word; WORDS],
    address: u64,
    vector_index: usize,
    long: bool,
    info: &FrameInfo,
) -> Option<(FlexMessage, Piece)> {
    let vector = words[vector_index].data()?;
    if !checksum(vector) {
        return None;
    }
    let kind = (vector >> 4) & 7;
    let field = message_field(words, vector_index, vector, kind, long)?;
    if !content_trusted(&field, kind) {
        return None;
    }
    let data = field
        .iter()
        .map(|word| word.data().unwrap_or(0))
        .collect::<Vec<_>>();
    let piece = match (kind, data.first()) {
        (5, Some(&header)) => Piece::of(header),
        _ => Piece::WHOLE,
    };
    let (payload, text) = match kind {
        2 => (PagerPayload::Tone, String::new()),
        3 | 4 | 7 => (PagerPayload::Numeric, numeric(&data, kind)),
        5 => (PagerPayload::Alpha, alpha(&data)),
        6 => (PagerPayload::Binary, binary(&data)),
        _ => return None,
    };
    let message = FlexMessage {
        address,
        payload,
        text,
        baud: info.mode.payload_baud(),
        levels: info.mode.levels,
        cycle: info.cycle,
        frame: info.frame,
        phase: char::from(b'A' + info.phase as u8),
        errors_corrected: info.errors + words[vector_index].errors() + errors_in(&field),
        complete: true,
    };
    Some((message, piece))
}

/// A long address moves the first message word into its second vector word.
fn message_field(
    words: &[Word; WORDS],
    vector_index: usize,
    vector: u32,
    kind: u32,
    long: bool,
) -> Option<Vec<Word>> {
    let start = ((vector >> 7) & 0x7F) as usize;
    let count = match kind {
        3 | 4 | 7 => ((vector >> 14) & 7) as usize + 1,
        5 | 6 => ((vector >> 14) & 0x7F) as usize,
        _ => return Some(Vec::new()),
    };
    if !long {
        return words.get(start..start + count).map(<[Word]>::to_vec);
    }
    let first = *words.get(vector_index + 1)?;
    let rest = words.get(start..start + count.checked_sub(1)?)?;
    Some(std::iter::once(first).chain(rest.iter().copied()).collect())
}

fn content_trusted(used: &[Word], kind: u32) -> bool {
    if used.contains(&Word::Lost) {
        return false;
    }
    if kind == 5 {
        return alpha_checksum_holds(used);
    }
    !used.iter().any(|word| word.is_soft())
}

fn alpha_checksum_holds(used: &[Word]) -> bool {
    let Some((first, rest)) = used.split_first() else {
        return false;
    };
    let Some(header) = first.data() else {
        return false;
    };
    let sum = std::iter::once(header & !0x3FF)
        .chain(rest.iter().filter_map(|word| word.data()))
        .map(|word| (word & 0xFF) + (word >> 8 & 0xFF) + (word >> 16 & 0x1F))
        .sum::<u32>();
    !sum & 0x3FF == header & 0x3FF
}

fn alpha(field: &[u32]) -> String {
    let Some((header, words)) = field.split_first() else {
        return String::new();
    };
    let fragment = header >> 11 & 3;
    let mut text = String::new();
    for (index, &word) in words.iter().enumerate() {
        for slot in 0..3 {
            if index == 0 && slot == 0 && fragment == 3 {
                continue;
            }
            let character = (word >> (slot * 7) & 0x7F) as u8;
            if character == 3 {
                return text;
            }
            if character == LINE_FEED || !character.is_ascii_control() {
                text.push(char::from(character));
            }
        }
    }
    text
}

fn numeric(field: &[u32], kind: u32) -> String {
    const ALPHABET: &[u8; 16] = b"0123456789 U -][";
    let mut stream = Vec::new();
    for &word in field {
        stream.extend((0..21).map(|bit| word >> bit & 1 == 1));
    }
    let skip = if kind == 7 { 10 } else { 2 };
    stream
        .get(skip..)
        .unwrap_or_default()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| {
            chunk
                .iter()
                .rev()
                .fold(0usize, |value, bit| value << 1 | usize::from(*bit))
        })
        .filter(|&digit| digit != 12)
        .take(MAX_TEXT)
        .map(|digit| char::from(ALPHABET[digit]))
        .collect::<String>()
        .trim_end()
        .to_owned()
}

fn binary(field: &[u32]) -> String {
    field
        .iter()
        .map(|word| format!("{word:06X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

impl NativeChannel for FlexChannel {
    fn descriptor() -> &'static ChannelDescriptor {
        &DESCRIPTOR
    }
    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        check_input_rate(ctx, &DESCRIPTOR)?;
        let params = params(&settings)?;
        check_params(&params)?;
        Ok(Self {
            invert: params.invert,
            afc: Afc::new(RATE),
            slow: Bank::new(RATE, SEARCH_SPS),
            fast: Bank::new(RATE, FAST_SPS),
            history: [[0.0; TONES]; HISTORY],
            sample: 0,
            search_lanes: [SearchLane::default(); SEARCH_SPS],
            candidate: None,
            state: State::Search,
            timing: 0.0,
            symbol_samples: 0,
            symbol_target: SEARCH_SPS,
            polarity: false,
            phases: std::array::from_fn(|_| Vec::with_capacity(PHASE_BITS)),
            fragments: Reassembly::new(FRAGMENT_WAIT),
            scope: Scope::new(),
        })
    }
}

impl Channel for FlexChannel {
    fn apply(
        &mut self,
        settings: ChannelSettings,
        _out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        let params = params(&settings)?;
        check_params(&params)?;
        self.invert = params.invert;
        Ok(())
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        for &sample in iq {
            self.push_sample(sample, out);
            self.sample = self.sample.wrapping_add(1);
        }
        if out.symbols.wanted() {
            let frequency_error_hz = self.afc.offset() * RATE / std::f64::consts::TAU;
            self.scope.show(out, frequency_error_hz);
        }
        self.fragments.expire(self.sample, &mut out.events);
    }

    fn retuned(&mut self, out: &mut ChannelOutputs) {
        self.fragments.abandon(&mut out.events);
    }
}

const PAGING: &[HzRange] = &[
    HzRange::mhz(148.0, 175.0),
    HzRange::mhz(426.0, 470.0),
    HzRange::mhz(929.0, 932.0),
];

fn flex_signatures() -> Vec<SignalSignature> {
    vec![
        SignalSignature::new(
            "FLEX",
            &[Modulation::Fsk2, Modulation::Fsk4],
            HzRange::new(6_000.0, 20_000.0),
            "1600 to 6400 baud keying at ±4.8 kHz, pager band",
        )
        .symbol_rate(HzRange::new(1_500.0, 6_700.0))
        .deviation(HzRange::new(3_500.0, 6_000.0))
        .on(PAGING),
    ]
}

fn flex_trial() -> sdrmm_wire::SignalTrial {
    sdrmm_wire::SignalTrial::proven_by(EventKind::named("flex"))
}

pub(crate) fn flex_decoder() -> Native<FlexParams> {
    let decoder = Native::new::<FlexChannel>(occupied_band)
        .filter(channel_filter)
        .signatures(flex_signatures)
        .trial(flex_trial)
        .form(flex_form)
        .kinds(flex_kinds);
    cfg_select! {
        any(test, feature = "synth") => decoder.synth(synth::SIGNALS).recipes(synth::RECIPES),
        _ => decoder,
    }
}

pub(crate) fn flex_form() -> Vec<SettingField> {
    vec![
        SettingField::bandwidth(&[12_500.0, 25_000.0]),
        SettingField::invert(),
    ]
}

fn flex_kinds() -> Vec<KindSpec> {
    vec![crate::flex::flex_kind()]
}

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth;
    use sdrmm_decoder_test_support::settings;
    use sdrmm_wire::ChannelParams;

    #[test]
    fn decodes_a_p2000_page_off_air() {
        let iq = sdrmm_decoder_test_support::cf32_le(include_bytes!(
            "../../../fixtures/flex_p2000_offair_48k.sigmf-data"
        ));
        let params = FlexParams::default();
        let mut filtered = Vec::new();
        sdrmm_decoder_test_support::built_filter(channel_filter(&params).unwrap(), RATE)
            .process(&iq, &mut filtered);
        let mut channel = FlexChannel::new(
            ChannelCtx { input_rate: RATE },
            settings(ChannelParams::of(&params).expect("settings")),
        )
        .unwrap();
        let mut out = ChannelOutputs::default();
        for chunk in filtered.chunks(997) {
            channel.process(chunk, &mut out);
        }
        let messages = out
            .events
            .iter()
            .filter_map(sdrmm_wire::DecoderEvent::read::<FlexMessage>)
            .collect::<Vec<_>>();
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert_eq!(messages[0].address, 2_029_574);
        assert_eq!(
            messages[0].text,
            "A2 DP2 Leidschendam-Voorburg Via Donizetti VOORB VWS 15123"
        );
        assert_eq!((messages[0].cycle, messages[0].frame), (0, 72));
    }

    #[test]
    fn a_retune_hands_out_the_page_waiting_on_its_next_piece() {
        let mut channel = FlexChannel::new(
            ChannelCtx { input_rate: RATE },
            settings(ChannelParams::of(&FlexParams::default()).expect("settings")),
        )
        .unwrap();
        let waiting = FlexMessage {
            address: 7,
            payload: PagerPayload::Alpha,
            text: "Trauma ".to_owned(),
            baud: 1_600,
            levels: 2,
            cycle: 0,
            frame: 0,
            phase: 'A',
            errors_corrected: 0,
            complete: true,
        };
        let continued = Piece::of(3 << 11 | 1 << 10);
        let mut out = ChannelOutputs::default();
        channel
            .fragments
            .accept(waiting, continued, 0, &mut out.events);
        assert!(out.events.is_empty());
        channel.retuned(&mut out);
        let pages: Vec<FlexMessage> = out
            .events
            .iter()
            .filter_map(sdrmm_wire::DecoderEvent::read::<FlexMessage>)
            .collect();
        assert_eq!(pages.len(), 1, "{pages:?}");
        assert!(!pages[0].complete);
    }

    fn active_power(iq: &[Complex<f32>]) -> f64 {
        let powers: Vec<f64> = iq
            .chunks(48)
            .map(|block| {
                block.iter().map(|s| f64::from(s.norm_sqr())).sum::<f64>() / block.len() as f64
            })
            .collect();
        let top = powers.iter().copied().fold(0.0, f64::max);
        let active: Vec<f64> = powers.into_iter().filter(|&p| p >= top / 100.0).collect();
        active.iter().sum::<f64>() / active.len() as f64
    }

    fn gaussian_noise(iq: &mut [Complex<f32>], snr_db: f64, seed: u64) {
        let sigma = (active_power(iq) / 10f64.powf(snr_db / 10.0) / 2.0).sqrt();
        sdrmm_decoder_test_support::add_awgn(iq, sigma as f32, seed);
    }

    #[test]
    fn the_p2000_page_survives_extra_noise_on_a_weak_recording() {
        let clean = sdrmm_decoder_test_support::cf32_le(include_bytes!(
            "../../../fixtures/flex_p2000_offair_48k.sigmf-data"
        ));
        for seed in 1..=8 {
            let mut iq = clean.clone();
            gaussian_noise(&mut iq, 35.0, seed);
            let messages = received(&iq);
            assert_eq!(messages.len(), 1, "seed {seed}: {messages:?}");
            assert_eq!(
                messages[0].text,
                "A2 DP2 Leidschendam-Voorburg Via Donizetti VOORB VWS 15123"
            );
        }
    }

    #[test]
    fn an_alpha_page_with_a_wrong_k_checksum_is_dropped() {
        let header = 3 << 11 | 1 << 19;
        let text = [0x12_3456, 0x0A_BCDE];
        let sum = [header, text[0], text[1]]
            .iter()
            .map(|word| (word & 0xFF) + (word >> 8 & 0xFF) + (word >> 16 & 0x1F))
            .sum::<u32>();
        let words =
            |k: u32| [header | k, text[0], text[1]].map(|data| Word::Hard { data, errors: 0 });
        assert!(alpha_checksum_holds(&words(!sum & 0x3FF)));
        assert!(!alpha_checksum_holds(&words(!sum & 0x3FF ^ 1)));
    }

    #[test]
    fn decodes_all_flex_modes_from_recorded_iq_in_ragged_blocks() {
        let page = synth::flex::Page {
            address: 123_456,
            text: "FLEX ALPHA PAGE".to_owned(),
        };
        for (mode, baud, levels) in [
            (synth::flex::Mode::Flex1600_2, 1_600, 2),
            (synth::flex::Mode::Flex1600_4, 3_200, 4),
            (synth::flex::Mode::Flex3200_2, 3_200, 2),
            (synth::flex::Mode::Flex3200_4, 6_400, 4),
        ] {
            let iq = synth::flex::transmission_mode(&page, 7, 83, RATE, mode);
            let mut channel = FlexChannel::new(
                ChannelCtx { input_rate: RATE },
                settings(
                    ChannelParams::new("flex", &FlexParams::default()).expect("flex settings"),
                ),
            )
            .unwrap();
            let mut out = ChannelOutputs::default();
            for chunk in iq.chunks(997) {
                channel.process(chunk, &mut out);
            }
            let messages = out
                .events
                .iter()
                .filter_map(sdrmm_wire::DecoderEvent::read::<FlexMessage>)
                .collect::<Vec<_>>();
            assert_eq!(messages.len(), 1, "{mode:?}");
            assert_eq!(messages[0].address, 123_456);
            assert_eq!(messages[0].text, "FLEX ALPHA PAGE");
            assert_eq!(messages[0].baud, baud);
            assert_eq!(messages[0].levels, levels);
            assert_eq!(messages[0].cycle, 7);
            assert_eq!(messages[0].frame, 83);
        }
    }

    #[test]
    fn the_scope_sees_each_mode_on_its_own_rail() {
        for (mode, symbol_rate, levels) in [
            (synth::flex::Mode::Flex1600_2, 1_600.0, 2),
            (synth::flex::Mode::Flex1600_4, 1_600.0, 4),
            (synth::flex::Mode::Flex3200_4, 3_200.0, 4),
        ] {
            let iq = synth::flex::transmission_mode(&page(), 7, 83, RATE, mode);
            let mut channel = FlexChannel::new(
                ChannelCtx { input_rate: RATE },
                settings(
                    ChannelParams::new("flex", &FlexParams::default()).expect("flex settings"),
                ),
            )
            .unwrap();
            let mut out = ChannelOutputs::default();
            out.symbols.set_wanted(true);
            for chunk in iq.chunks(997) {
                channel.process(chunk, &mut out);
            }
            let tap = &out.symbols;
            assert_eq!(tap.plane, Some(sdrmm_wire::SymbolPlane::Level));
            assert_eq!(tap.reference.len(), levels, "{mode:?}");
            assert!(tap.symbols.len() > 1_000, "{mode:?}: {}", tap.symbols.len());
            assert_eq!(tap.symbol_rate, symbol_rate, "{mode:?}");
            assert!(tap.evm < 0.2, "{mode:?}: EVM {}", tap.evm);
        }
    }

    fn page() -> synth::flex::Page {
        synth::flex::Page {
            address: 123_456,
            text: "FLEX ALPHA PAGE".to_owned(),
        }
    }

    fn received(iq: &[Complex<f32>]) -> Vec<FlexMessage> {
        received_with_rejected(iq).0
    }

    fn received_with_rejected(iq: &[Complex<f32>]) -> (Vec<FlexMessage>, u32) {
        let mut filter = sdrmm_decoder_test_support::built_filter(
            channel_filter(&FlexParams::default()).unwrap(),
            RATE,
        );
        let mut filtered = Vec::new();
        filter.process(iq, &mut filtered);
        let mut channel = FlexChannel::new(
            ChannelCtx { input_rate: RATE },
            settings(ChannelParams::new("flex", &FlexParams::default()).expect("flex settings")),
        )
        .unwrap();
        let mut out = ChannelOutputs::default();
        for chunk in filtered.chunks(997) {
            channel.process(chunk, &mut out);
        }
        let rejected = out.losses().rejected();
        let messages = out
            .events
            .into_iter()
            .filter_map(|event| event.read::<FlexMessage>())
            .collect();
        (messages, rejected)
    }

    fn hard(data: u32) -> Word {
        Word::Hard { data, errors: 0 }
    }

    fn short(capcode: u64) -> Capcode {
        Capcode::Address {
            capcode,
            long: false,
        }
    }

    #[test]
    fn address_words_outside_the_capcode_range_are_refused() {
        let single = |word| capcode_at(&[word], 0);
        assert_eq!(single(hard(0x8001)), short(1));
        assert_eq!(single(hard(0x1F_7806)), short(2_029_574));
        assert_eq!(single(hard(0)), Capcode::Idle);
        assert_eq!(single(hard(0x1F_FFFF)), Capcode::Idle);
        for refused in [0x1F_7FFF, 0x1F_FFFE] {
            assert_eq!(
                single(hard(refused)),
                Capcode::Unusable { long: false },
                "{refused:#X}"
            );
        }
        assert_eq!(single(Word::Lost), Capcode::Unusable { long: false });
    }

    #[test]
    fn a_long_address_takes_two_words() {
        assert_eq!(
            capcode_at(&[hard(0x00_7112), hard(0x1F_FF50)], 0),
            Capcode::Address {
                capcode: 7_831_826,
                long: true
            }
        );
        for first in [1, 0x100, 0x8000] {
            assert_eq!(
                capcode_at(&[hard(first)], 0),
                Capcode::Unusable { long: true }
            );
            assert_eq!(
                capcode_at(&[hard(first), hard(0x9000)], 0),
                Capcode::Unusable { long: true }
            );
        }
    }

    fn frame_info() -> FrameInfo {
        FrameInfo {
            mode: SYNC_CODES[0].1,
            cycle: 0,
            frame: 0,
            phase: 0,
            errors: 0,
        }
    }

    #[test]
    fn a_long_numeric_page_starts_in_its_second_vector_word() {
        let digits = 1 << 2 | 2 << 6 | 3 << 10 | 0xC << 14;
        let mut words = [hard(0); WORDS];
        words[3] = hard(checksum_filled(3 << 4 | 5 << 7));
        words[4] = hard(digits);
        let (message, piece) =
            super::page(&words, 7_831_826, 3, true, &frame_info()).expect("numeric page");
        assert_eq!(piece, Piece::WHOLE);
        assert_eq!(message.payload, PagerPayload::Numeric);
        assert_eq!(message.text, "123");
    }

    fn checksum_filled(data: u32) -> u32 {
        (0..16)
            .map(|nibble| data | nibble)
            .find(|&word| checksum(word))
            .unwrap_or(data)
    }

    #[test]
    fn numeric_digits_follow_the_checksum_bits() {
        let fill = 0xC << 10 | 0xC << 14;
        assert_eq!(numeric(&[0b11 | 4 << 2 | 2 << 6 | fill], 3), "42");
        assert_eq!(numeric(&[0x3FF | 4 << 10 | 2 << 14], 7), "42");
    }

    fn phase_of(words: &[u32; WORDS]) -> Vec<f32> {
        let mut bits = Vec::with_capacity(PHASE_BITS);
        for block in 0..11 {
            for bit in 0..32 {
                for &word in &words[block * 8..block * 8 + 8] {
                    bits.push(if word >> bit & 1 == 1 { 1.0 } else { -1.0 });
                }
            }
        }
        bits
    }

    fn rejected_in_phase(biw: u32) -> u32 {
        let mut words = [codeword::encode_word(0); WORDS];
        words[0] = codeword::encode_word(biw);
        let mut events = Vec::new();
        let mut fragments = Reassembly::new(FRAGMENT_WAIT);
        let mut delivery = Delivery {
            events: &mut events,
            fragments: &mut fragments,
            now: 0,
            rejected: 0,
        };
        decode_phase(&phase_of(&words), frame_info(), &mut delivery);
        delivery.rejected
    }

    #[test]
    fn a_phase_whose_block_information_word_fails_counts_as_rejected() {
        assert_eq!(rejected_in_phase(checksum_filled(1 << 10)), 0);
        assert_eq!(rejected_in_phase(0), 0);
        assert_eq!(rejected_in_phase(0x1F_FFFF), 0);
        assert_eq!(rejected_in_phase(2 << 10), 1);
        assert_eq!(rejected_in_phase(checksum_filled(3 << 8 | 2 << 10)), 1);
    }

    #[test]
    fn a_frame_information_word_is_repaired_softly() {
        let data = checksum_filled(5 << 4 | 83 << 8);
        let weak = [3, 17, 29];
        let raw = weak
            .iter()
            .fold(codeword::encode_word(data), |raw, &bit| raw ^ 1 << bit);
        let mut word = Received::EMPTY;
        for bit in 0..32 {
            let sign = if raw >> bit & 1 == 1 { 1.0 } else { -1.0 };
            let sure = if weak.contains(&bit) { 0.05 } else { 1.0 };
            word.set(bit, sign * sure);
        }
        assert_eq!(codeword::decode_word(raw), None);
        assert_eq!(frame_information(&word), Some((data, 3)));
    }

    #[test]
    fn decodes_a_long_address_page_off_air() {
        let iq = sdrmm_decoder_test_support::cf32_le(include_bytes!(
            "../../../fixtures/flex_us_long_address_48k.sigmf-data"
        ));
        let messages = received(&iq);
        assert_eq!(messages.len(), 1, "{messages:?}");
        let message = &messages[0];
        assert_eq!(message.address, 7_831_826);
        assert_eq!(message.payload, PagerPayload::Alpha);
        assert_eq!((message.baud, message.levels), (6_400, 4));
        assert_eq!((message.cycle, message.frame), (13, 17));
        assert_eq!(message.errors_corrected, 0);
        assert_eq!(message.text.len(), 196);
        assert!(
            message.text.starts_with("84bG9OxYeX+1gAgG"),
            "{}",
            message.text
        );
        assert!(message.text.ends_with("ZPFj77mAAAA"), "{}", message.text);
    }

    fn fragment(text: &str, number: u8, continued: bool, frame: u8) -> Vec<Complex<f32>> {
        let page = synth::flex::Page {
            address: 123_456,
            text: text.to_owned(),
        };
        let fragment = synth::flex::Fragment { number, continued };
        synth::flex::fragment_transmission(&page, fragment, 7, frame, RATE)
    }

    #[test]
    fn a_page_split_over_frames_arrives_whole() {
        let mut iq = fragment("TRAUMA ALERT # ", 3, true, 83);
        iq.extend(sdrmm_modem::synth::silence(3 * FRAME_SAMPLES as usize));
        iq.extend(fragment("OF PATIENTS: 1", 0, false, 87));
        let messages = received(&iq);
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert_eq!(messages[0].text, "TRAUMA ALERT # OF PATIENTS: 1");
        assert!(messages[0].complete);
        assert_eq!(messages[0].frame, 83);
    }

    #[test]
    fn joins_pages_split_over_two_frames_off_air() {
        let iq = sdrmm_decoder_test_support::cf32_le(include_bytes!(
            "../../../fixtures/flex_us_fragments_48k.sigmf-data"
        ));
        let messages = received(&iq);
        assert!(messages.iter().all(|m| m.complete), "{messages:?}");
        let joined = messages
            .iter()
            .find(|m| m.address == 420_006_712)
            .expect("the split page");
        assert_eq!(
            joined.text,
            "Trauma Alert 9999 # of Patients: 1 Mechanism: Fall ETA: 4 MINS +18888581081 ID 727333692"
        );
        assert_eq!((joined.cycle, joined.frame), (11, 46));
        let note = messages
            .iter()
            .find(|m| m.address == 420_051_701)
            .expect("the page with a line break");
        assert!(note.text.starts_with("Room 412"), "{}", note.text);
        assert_eq!(messages.len(), 6, "{messages:?}");
    }

    #[test]
    fn a_continuation_whose_start_was_lost_is_marked_incomplete() {
        let messages = received(&fragment("OF PATIENTS: 1", 0, false, 87));
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert_eq!(messages[0].text, "OF PATIENTS: 1");
        assert!(!messages[0].complete);
    }

    #[test]
    fn an_alpha_page_keeps_its_line_breaks() {
        let character = |slot: u32, value: u8| u32::from(value) << (slot * 7);
        let line = character(0, b'A') | character(1, b'\n') | character(2, b'B');
        let ignored = character(0, b'\r') | character(1, 3);
        assert_eq!(alpha(&[0, line, ignored]), "A\nB");
    }

    #[test]
    fn a_hard_block_information_word_still_has_to_check_out() {
        let hard = |data| Word::Hard { data, errors: 0 };
        let biw = 2 << 10 | 7;
        assert!(checksum(biw));
        assert_eq!(trusted_biw(hard(biw)), Some(biw));
        assert_eq!(trusted_biw(hard(2 << 10)), None);
        assert_eq!(trusted_biw(hard(biw ^ 0x10)), None);
    }

    #[test]
    fn a_numeric_page_decodes_its_digits() {
        let page = synth::flex::Page {
            address: 123_456,
            text: "0123456789-U".to_owned(),
        };
        let iq = synth::flex::numeric_transmission(&page, 7, 83, RATE);
        let (messages, rejected) = received_with_rejected(&iq);
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert_eq!(messages[0].address, 123_456);
        assert_eq!(messages[0].payload, PagerPayload::Numeric);
        assert_eq!(messages[0].text, "0123456789-U");
        assert_eq!(rejected, 0);
    }

    #[test]
    fn a_damaged_message_word_counts_the_page_it_loses() {
        let mut iq = synth::flex::transmission(&page(), 7, 83, RATE);
        let data_start = (1_072 + 40) * 30;
        for bit in 0..6 {
            let start = data_start + (bit * 8 + 3) * 30;
            for sample in &mut iq[start..start + 30] {
                *sample = sample.conj();
            }
        }
        let (messages, rejected) = received_with_rejected(&iq);
        assert!(messages.is_empty(), "{messages:?}");
        assert_eq!(rejected, 1);
    }

    #[test]
    fn a_detuned_pager_with_a_drifting_clock_decodes_in_noise() {
        for mode in [
            synth::flex::Mode::Flex1600_2,
            synth::flex::Mode::Flex1600_4,
            synth::flex::Mode::Flex3200_2,
            synth::flex::Mode::Flex3200_4,
        ] {
            for seed in [0x1357_9bdf, 0x2468_ace1] {
                let mut iq = sdrmm_modem::synth::silence(3_000);
                iq.extend(synth::flex::transmission_mode(&page(), 7, 83, RATE, mode));
                iq.extend(sdrmm_modem::synth::silence(3_000));
                let mut iq = sdrmm_modem::synth::resample(&iq, RATE, RATE * 1.000_15);
                sdrmm_modem::synth::shift(&mut iq, 800.0, RATE);
                sdrmm_modem::synth::add_noise(&mut iq, seed, 1.5);
                let messages = received(&iq);
                assert!(
                    messages.iter().any(|m| m.text == "FLEX ALPHA PAGE"),
                    "{mode:?} seed {seed:#x}: {messages:?}"
                );
            }
        }
    }

    #[test]
    fn a_pager_off_frequency_by_more_than_the_tone_margin_decodes_in_noise() {
        for mode in [synth::flex::Mode::Flex1600_2, synth::flex::Mode::Flex3200_4] {
            for offset in [-2_500.0, 2_500.0] {
                let mut iq = sdrmm_modem::synth::silence(3_000);
                iq.extend(synth::flex::transmission_mode(&page(), 7, 83, RATE, mode));
                iq.extend(sdrmm_modem::synth::silence(3_000));
                sdrmm_modem::synth::shift(&mut iq, offset, RATE);
                sdrmm_modem::synth::add_noise(&mut iq, 0x2468_ace1, 1.5);
                let messages = received(&iq);
                assert!(
                    messages.iter().any(|m| m.text == "FLEX ALPHA PAGE"),
                    "{mode:?} {offset} Hz: {messages:?}"
                );
            }
        }
    }

    #[test]
    fn an_uncorrectable_word_drops_only_the_messages_that_use_it() {
        let mut iq = synth::flex::transmission(&page(), 7, 83, RATE);
        let data_start = (1_072 + 40) * 30;
        let last_word_bits = (10 * 256 + 7..10 * 256 + 7 + 3 * 8).step_by(8);
        for symbol in last_word_bits {
            let start = data_start + symbol * 30;
            for sample in &mut iq[start..start + 30] {
                *sample = sample.conj();
            }
        }
        let messages = received(&iq);
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert_eq!(messages[0].text, "FLEX ALPHA PAGE");
    }
}
