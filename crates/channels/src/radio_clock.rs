use sdrmm_decoder::registry::Native;
use sdrmm_wire::FilterSpec;
use sdrmm_wire::{Control, EventContract, KindSpec, SettingField};
use sdrmm_wire::{HzRange, Modulation, SignalSignature};
mod model;
#[cfg(any(test, feature = "synth"))]
pub mod synth;
pub use model::*;
use std::sync::LazyLock;

use num_complex::Complex;
use sdrmm_wire::{ChannelDescriptor, ChannelSettings, DecoderEvent, DecoderFamily};

use sdrmm_decoder::{
    Channel, ChannelCtx, ChannelError, ChannelOutputs, NativeChannel, Tally, check_input_rate,
};

const RATE: f64 = 2_000.0;
const CHANNEL_TAPS: usize = 257;
const SECOND: u32 = RATE as u32;
const BEAT_SLIP: u32 = SECOND / 20;
const DEBOUNCE: u32 = SECOND / 50;
const MIN_CONTRAST: f32 = 0.2;
const ENVELOPE_BLOCK: u32 = SECOND / 10;
const ENVELOPE_BLOCKS: usize = 30;
const ENVELOPE_SMOOTHING: f32 = 0.05;

static DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "radio_clock".to_owned(),
    name: "Radio clock (DCF77 / WWVB / MSF / JJY)".to_owned(),
    summary: "Time from DCF77, WWVB, MSF or JJY".to_owned(),
    family: DecoderFamily::PAGING,
    verification: sdrmm_wire::Verification::OnAir,
    bandwidth_hz: 200.0,
    input_rate_hz: RATE,
    has_audio: false,
    emits: vec![RadioClockFrame::KIND],
    ..ChannelDescriptor::default()
});

#[derive(Clone, Copy)]
struct Second {
    spacing_ms: f32,
    active_ms: f32,
    a: bool,
    b: bool,
}

/// The carrier's full and reduced levels: the extremes of a 10 ms smoothed envelope over the
/// last three seconds, so a static crash leaves the window instead of blinding the slicer.
struct Envelope {
    smoothed: Option<f32>,
    block_low: f32,
    block_high: f32,
    block_samples: u32,
    lows: [f32; ENVELOPE_BLOCKS],
    highs: [f32; ENVELOPE_BLOCKS],
    next: usize,
    low: f32,
    high: f32,
}

impl Default for Envelope {
    fn default() -> Self {
        Self {
            smoothed: None,
            block_low: f32::INFINITY,
            block_high: 0.0,
            block_samples: 0,
            lows: [f32::INFINITY; ENVELOPE_BLOCKS],
            highs: [0.0; ENVELOPE_BLOCKS],
            next: 0,
            low: f32::INFINITY,
            high: 0.0,
        }
    }
}

impl Envelope {
    /// Takes one magnitude and returns the window's (low, high).
    fn push(&mut self, magnitude: f32) -> (f32, f32) {
        let smoothed = self
            .smoothed
            .map_or(magnitude, |s| s + (magnitude - s) * ENVELOPE_SMOOTHING);
        self.smoothed = Some(smoothed);
        self.block_low = self.block_low.min(smoothed);
        self.block_high = self.block_high.max(smoothed);
        self.block_samples += 1;
        if self.block_samples == ENVELOPE_BLOCK {
            self.close_block();
        }
        (self.low.min(self.block_low), self.high.max(self.block_high))
    }

    fn close_block(&mut self) {
        self.lows[self.next] = self.block_low;
        self.highs[self.next] = self.block_high;
        self.next = (self.next + 1) % ENVELOPE_BLOCKS;
        self.block_low = f32::INFINITY;
        self.block_high = 0.0;
        self.block_samples = 0;
        self.low = self.lows.iter().copied().fold(f32::INFINITY, f32::min);
        self.high = self.highs.iter().copied().fold(0.0, f32::max);
    }
}

pub struct RadioClockChannel {
    standard: RadioClockStandard,
    invert: bool,
    envelope: Envelope,
    last_active: bool,
    held: bool,
    reduced: bool,
    disagreeing: u32,
    since_boundary: u32,
    have_boundary: bool,
    pulse_open: bool,
    pulse_samples: u32,
    bins: [u32; 10],
    decoder: Decoder,
}

fn params(settings: &ChannelSettings) -> Result<RadioClockParams, ChannelError> {
    sdrmm_decoder::settings_of::<RadioClockParams>(settings)
}

pub(crate) fn occupied_band() -> (f64, f64) {
    (-100.0, 100.0)
}

pub(crate) fn channel_filter() -> FilterSpec {
    FilterSpec::lowpass(CHANNEL_TAPS, 100.0)
}

impl NativeChannel for RadioClockChannel {
    fn descriptor() -> &'static ChannelDescriptor {
        &DESCRIPTOR
    }
    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        check_input_rate(ctx, &DESCRIPTOR)?;
        let p = params(&settings)?;
        Ok(Self {
            standard: p.standard,
            invert: p.invert,
            envelope: Envelope::default(),
            last_active: false,
            held: false,
            reduced: false,
            disagreeing: 0,
            since_boundary: 0,
            have_boundary: false,
            pulse_open: false,
            pulse_samples: 0,
            bins: [0; 10],
            decoder: Decoder::new(p.standard),
        })
    }
}

impl Channel for RadioClockChannel {
    fn apply(
        &mut self,
        settings: ChannelSettings,
        _out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        let p = params(&settings)?;
        if p.standard != self.standard || p.invert != self.invert {
            self.standard = p.standard;
            self.invert = p.invert;
            self.reset();
        }
        Ok(())
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        for sample in iq {
            self.push(sample.norm_sqr().sqrt(), out);
        }
    }
}

impl RadioClockChannel {
    fn reset(&mut self) {
        self.envelope = Envelope::default();
        self.last_active = false;
        self.held = false;
        self.reduced = false;
        self.disagreeing = 0;
        self.since_boundary = 0;
        self.have_boundary = false;
        self.pulse_open = false;
        self.pulse_samples = 0;
        self.bins = [0; 10];
        self.decoder = Decoder::new(self.standard);
    }

    fn on_beat(&self) -> bool {
        let since = self.since_boundary;
        since.abs_diff(SECOND) <= BEAT_SLIP || since.abs_diff(2 * SECOND) <= BEAT_SLIP
    }

    fn lose_sync(&mut self) {
        self.have_boundary = false;
        self.pulse_open = false;
        self.decoder = Decoder::new(self.standard);
    }

    fn debounce(&mut self, raw: bool) -> bool {
        let disagreeing = if raw == self.held {
            0
        } else {
            self.disagreeing + 1
        };
        let flip = disagreeing >= DEBOUNCE;
        self.held ^= flip;
        self.disagreeing = if flip { 0 } else { disagreeing };
        self.held
    }

    fn track_pulse(&mut self, active: bool) {
        if self.pulse_open && active {
            self.pulse_samples = self.since_boundary + 1;
        } else {
            self.pulse_open = false;
        }
    }

    fn push(&mut self, magnitude: f32, out: &mut ChannelOutputs) {
        if !magnitude.is_finite() {
            return;
        }
        let (low, high) = self.envelope.push(magnitude);
        let (enter, leave) = match self.standard {
            RadioClockStandard::Jjy => (0.2, 0.35),
            _ => (0.35, 0.6),
        };
        let span = high - low;
        let threshold = if self.reduced { leave } else { enter };
        let level = (magnitude - low) / span;
        self.reduced = if span > high * MIN_CONTRAST {
            level < threshold
        } else {
            self.reduced
        };
        let normally_active = match self.standard {
            RadioClockStandard::Jjy => !self.reduced,
            _ => self.reduced,
        };
        let active = self.debounce(normally_active ^ self.invert);

        if self.have_boundary {
            let bin = ((self.since_boundary as usize) / 200).min(9);
            if active {
                self.bins[bin] = self.bins[bin].saturating_add(1);
            }
            self.track_pulse(active);
            self.since_boundary = self.since_boundary.saturating_add(1);
            if self.since_boundary > 2 * SECOND + BEAT_SLIP {
                self.lose_sync();
            }
        }

        let new_pulse = active && !self.last_active;
        if new_pulse && (!self.have_boundary || self.on_beat()) {
            self.boundary(out);
        }
        self.last_active = active;
    }

    fn boundary(&mut self, out: &mut ChannelOutputs) {
        if self.have_boundary {
            let spacing_ms = self.since_boundary as f32 * 1_000.0 / RATE as f32;
            let active_ms = self.pulse_samples as f32 * 1_000.0 / RATE as f32;
            let half_bin = (RATE / 20.0) as u32;
            let second = Second {
                spacing_ms,
                active_ms,
                a: self.bins[1] >= half_bin,
                b: self.bins[2] >= half_bin,
            };
            if let Some(frame) = self.decoder.feed(second, out.losses_mut()) {
                out.events.push(DecoderEvent::of(&frame));
            }
        }
        self.have_boundary = true;
        self.since_boundary = 0;
        self.pulse_open = true;
        self.pulse_samples = 0;
        self.bins = [0; 10];
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Symbol {
    Zero,
    One,
    Marker,
    Invalid,
}

impl Symbol {
    fn bit(self) -> Option<bool> {
        match self {
            Self::Zero => Some(false),
            Self::One => Some(true),
            Self::Marker | Self::Invalid => None,
        }
    }

    fn char(self) -> char {
        match self {
            Self::Zero => '0',
            Self::One => '1',
            Self::Marker => 'M',
            Self::Invalid => '?',
        }
    }
}

struct Decoder {
    standard: RadioClockStandard,
    symbols: Vec<Symbol>,
    msf_b: Vec<bool>,
}

impl Decoder {
    fn new(standard: RadioClockStandard) -> Self {
        Self {
            standard,
            symbols: Vec::with_capacity(61),
            msf_b: Vec::with_capacity(61),
        }
    }

    /// Takes one second, and at a minute's end its frame; a whole minute that fails its checks
    /// is booked in `losses`.
    fn feed(&mut self, second: Second, losses: &mut Tally) -> Option<RadioClockFrame> {
        let symbol = classify(self.standard, second);
        if self.standard == RadioClockStandard::Dcf77 && second.spacing_ms > 1_500.0 {
            if self.symbols.len() < 59 {
                self.symbols.push(symbol);
            }
            if self.symbols.len() == 59 {
                self.symbols.push(Symbol::Marker);
            }
            let completed = self.complete(losses);
            self.symbols.clear();
            self.msf_b.clear();
            return completed;
        }
        let start = match self.standard {
            RadioClockStandard::Dcf77 => false,
            RadioClockStandard::Msf => second.active_ms > 400.0,
            RadioClockStandard::Wwvb | RadioClockStandard::Jjy => {
                symbol == Symbol::Marker
                    && self.symbols.last() == Some(&Symbol::Marker)
                    && second.spacing_ms < 1_200.0
            }
        };
        let completed = start.then(|| self.complete(losses)).flatten();
        if start {
            self.symbols.clear();
            self.msf_b.clear();
            self.symbols.push(Symbol::Marker);
            self.msf_b.push(false);
        } else if self.symbols.len() < 61 {
            self.symbols.push(symbol);
            self.msf_b.push(second.b);
        }
        completed
    }

    /// The frame of a whole minute, booking one that fails its checks. A minute heard only in
    /// part is no loss: the decoder joined it late.
    fn complete(&self, losses: &mut Tally) -> Option<RadioClockFrame> {
        if self.symbols.len() != 60 {
            return None;
        }
        let frame = self.decode();
        if frame.is_none() {
            losses.reject(1);
        }
        frame
    }

    fn decode(&self) -> Option<RadioClockFrame> {
        match self.standard {
            RadioClockStandard::Dcf77 => decode_dcf77(&self.symbols),
            RadioClockStandard::Wwvb => decode_wwvb(&self.symbols),
            RadioClockStandard::Msf => decode_msf(&self.symbols, &self.msf_b),
            RadioClockStandard::Jjy => decode_jjy(&self.symbols),
        }
    }
}

fn classify(standard: RadioClockStandard, second: Second) -> Symbol {
    let ms = second.active_ms;
    match standard {
        RadioClockStandard::Dcf77 => nearest(ms, &[(100.0, Symbol::Zero), (200.0, Symbol::One)]),
        RadioClockStandard::Wwvb => nearest(
            ms,
            &[
                (200.0, Symbol::Zero),
                (500.0, Symbol::One),
                (800.0, Symbol::Marker),
            ],
        ),
        RadioClockStandard::Jjy => nearest(
            ms,
            &[
                (800.0, Symbol::Zero),
                (500.0, Symbol::One),
                (200.0, Symbol::Marker),
            ],
        ),
        RadioClockStandard::Msf => {
            if second.a {
                Symbol::One
            } else {
                Symbol::Zero
            }
        }
    }
}

fn nearest(ms: f32, choices: &[(f32, Symbol)]) -> Symbol {
    choices
        .iter()
        .min_by(|a, b| (a.0 - ms).abs().total_cmp(&(b.0 - ms).abs()))
        .filter(|(wanted, _)| (*wanted - ms).abs() <= 80.0)
        .map_or(Symbol::Invalid, |(_, symbol)| *symbol)
}

fn weighted(bits: &[Symbol], fields: &[(usize, u16)]) -> Option<u16> {
    fields.iter().try_fold(0, |value, &(index, weight)| {
        bits.get(index)?
            .bit()
            .map(|set| value + u16::from(set) * weight)
    })
}

fn parity(bits: &[Symbol], range: std::ops::RangeInclusive<usize>, at: usize) -> bool {
    let Some(expected) = bits.get(at).and_then(|s| s.bit()) else {
        return false;
    };
    let ones = range.filter(|&i| bits[i] == Symbol::One).count();
    expected == (ones % 2 == 1)
}

fn symbols(bits: &[Symbol]) -> String {
    bits.iter().map(|s| s.char()).collect()
}

fn frame(
    standard: RadioClockStandard,
    datetime: String,
    utc_offset_minutes: Option<i16>,
    dst: bool,
    leap_warning: bool,
    dut1_seconds: Option<f32>,
    bits: &[Symbol],
) -> RadioClockFrame {
    RadioClockFrame {
        standard,
        datetime,
        utc_offset_minutes,
        dst,
        leap_warning,
        dut1_seconds,
        symbols: symbols(bits),
    }
}

fn decode_dcf77(bits: &[Symbol]) -> Option<RadioClockFrame> {
    if bits[20] != Symbol::One
        || !parity(bits, 21..=27, 28)
        || !parity(bits, 29..=34, 35)
        || !parity(bits, 36..=57, 58)
    {
        return None;
    }
    let minute = weighted(
        bits,
        &[
            (21, 1),
            (22, 2),
            (23, 4),
            (24, 8),
            (25, 10),
            (26, 20),
            (27, 40),
        ],
    )?;
    let hour = weighted(
        bits,
        &[(29, 1), (30, 2), (31, 4), (32, 8), (33, 10), (34, 20)],
    )?;
    let day = weighted(
        bits,
        &[(36, 1), (37, 2), (38, 4), (39, 8), (40, 10), (41, 20)],
    )?;
    let month = weighted(bits, &[(45, 1), (46, 2), (47, 4), (48, 8), (49, 10)])?;
    let year = weighted(
        bits,
        &[
            (50, 1),
            (51, 2),
            (52, 4),
            (53, 8),
            (54, 10),
            (55, 20),
            (56, 40),
            (57, 80),
        ],
    )?;
    valid_clock(2000 + year, hour, minute, month, day)?;
    let dst = bits[17] == Symbol::One && bits[18] == Symbol::Zero;
    let offset = if dst { 120 } else { 60 };
    Some(frame(
        RadioClockStandard::Dcf77,
        iso(2000 + year, month, day, hour, minute, offset),
        Some(offset),
        dst,
        bits[19] == Symbol::One,
        None,
        bits,
    ))
}

fn decode_wwvb(bits: &[Symbol]) -> Option<RadioClockFrame> {
    let minute = weighted(
        bits,
        &[(1, 40), (2, 20), (3, 10), (5, 8), (6, 4), (7, 2), (8, 1)],
    )?;
    let hour = weighted(
        bits,
        &[(12, 20), (13, 10), (15, 8), (16, 4), (17, 2), (18, 1)],
    )?;
    let day = weighted(
        bits,
        &[
            (22, 200),
            (23, 100),
            (25, 80),
            (26, 40),
            (27, 20),
            (28, 10),
            (30, 8),
            (31, 4),
            (32, 2),
            (33, 1),
        ],
    )?;
    let year = weighted(
        bits,
        &[
            (45, 80),
            (46, 40),
            (47, 20),
            (48, 10),
            (50, 8),
            (51, 4),
            (52, 2),
            (53, 1),
        ],
    )?;
    let (month, month_day) = ordinal_date(2000 + year, day)?;
    valid_clock(2000 + year, hour, minute, month, month_day)?;
    let dst = bits[58] == Symbol::One;
    Some(frame(
        RadioClockStandard::Wwvb,
        iso(2000 + year, month, month_day, hour, minute, 0),
        Some(0),
        dst,
        bits[56] == Symbol::One,
        None,
        bits,
    ))
}

fn decode_jjy(bits: &[Symbol]) -> Option<RadioClockFrame> {
    if !parity(bits, 12..=18, 36) || !parity(bits, 1..=8, 37) {
        return None;
    }
    let minute = weighted(
        bits,
        &[(1, 40), (2, 20), (3, 10), (5, 8), (6, 4), (7, 2), (8, 1)],
    )?;
    let hour = weighted(
        bits,
        &[(12, 20), (13, 10), (15, 8), (16, 4), (17, 2), (18, 1)],
    )?;
    let day = weighted(
        bits,
        &[
            (22, 200),
            (23, 100),
            (25, 80),
            (26, 40),
            (27, 20),
            (28, 10),
            (30, 8),
            (31, 4),
            (32, 2),
            (33, 1),
        ],
    )?;
    let year = weighted(
        bits,
        &[
            (41, 80),
            (42, 40),
            (43, 20),
            (44, 10),
            (45, 8),
            (46, 4),
            (47, 2),
            (48, 1),
        ],
    )?;
    let (month, month_day) = ordinal_date(2000 + year, day)?;
    valid_clock(2000 + year, hour, minute, month, month_day)?;
    Some(frame(
        RadioClockStandard::Jjy,
        iso(2000 + year, month, month_day, hour, minute, 540),
        Some(540),
        false,
        bits[53] == Symbol::One,
        None,
        bits,
    ))
}

fn decode_msf(bits: &[Symbol], b: &[bool]) -> Option<RadioClockFrame> {
    let odd = |range: std::ops::RangeInclusive<usize>, at: usize| {
        (range.filter(|&i| bits[i] == Symbol::One).count() + usize::from(b[at])) % 2 == 1
    };
    if !odd(17..=24, 54) || !odd(25..=35, 55) || !odd(36..=38, 56) || !odd(39..=51, 57) {
        return None;
    }
    let year = weighted(
        bits,
        &[
            (17, 80),
            (18, 40),
            (19, 20),
            (20, 10),
            (21, 8),
            (22, 4),
            (23, 2),
            (24, 1),
        ],
    )?;
    let month = weighted(bits, &[(25, 10), (26, 8), (27, 4), (28, 2), (29, 1)])?;
    let day = weighted(
        bits,
        &[(30, 20), (31, 10), (32, 8), (33, 4), (34, 2), (35, 1)],
    )?;
    let hour = weighted(
        bits,
        &[(39, 20), (40, 10), (41, 8), (42, 4), (43, 2), (44, 1)],
    )?;
    let minute = weighted(
        bits,
        &[
            (45, 40),
            (46, 20),
            (47, 10),
            (48, 8),
            (49, 4),
            (50, 2),
            (51, 1),
        ],
    )?;
    valid_clock(2000 + year, hour, minute, month, day)?;
    let dst = b[58];
    let offset = if dst { 60 } else { 0 };
    let positive = b[1..=8].iter().take_while(|&&v| v).count();
    let negative = b[9..=16].iter().take_while(|&&v| v).count();
    let dut1 = match (positive, negative) {
        (0, 0) => Some(0.0),
        (n, 0) => Some(n as f32 / 10.0),
        (0, n) => Some(-(n as f32) / 10.0),
        _ => None,
    };
    Some(frame(
        RadioClockStandard::Msf,
        iso(2000 + year, month, day, hour, minute, offset),
        Some(offset),
        dst,
        false,
        dut1,
        bits,
    ))
}

fn valid_clock(year: u16, hour: u16, minute: u16, month: u16, day: u16) -> Option<()> {
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let max_day = *days.get(usize::from(month.checked_sub(1)?))?;
    (hour < 24 && minute < 60 && day > 0 && day <= max_day).then_some(())
}

fn iso(year: u16, month: u16, day: u16, hour: u16, minute: u16, offset: i16) -> String {
    if offset == 0 {
        return format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:00Z");
    }
    let sign = if offset < 0 { '-' } else { '+' };
    let offset = offset.unsigned_abs();
    format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:00{sign}{:02}:{:02}",
        offset / 60,
        offset % 60
    )
}

fn ordinal_date(year: u16, ordinal: u16) -> Option<(u16, u16)> {
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let mut left = ordinal;
    for (index, &days) in [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ]
    .iter()
    .enumerate()
    {
        if left <= days {
            return (left > 0).then_some((index as u16 + 1, left));
        }
        left -= days;
    }
    None
}

const TIME_SIGNALS: &[HzRange] = &[
    HzRange::spot_khz(40.0, 0.5),
    HzRange::spot_khz(60.0, 0.5),
    HzRange::spot_khz(68.5, 0.5),
    HzRange::spot_khz(77.5, 0.5),
    HzRange::spot_khz(162.0, 0.5),
];

fn radio_clock_signatures() -> Vec<SignalSignature> {
    vec![
        SignalSignature::new(
            "Time signal (DCF77 / MSF / WWVB / JJY)",
            &[Modulation::Carrier, Modulation::Ook, Modulation::Am],
            HzRange::new(0.0, 400.0),
            "a longwave carrier dipped once a second on a standard-time frequency",
        )
        .on(TIME_SIGNALS),
    ]
}

pub(crate) fn radio_clock_decoder() -> Native<RadioClockParams> {
    let decoder = Native::new::<RadioClockChannel>(|_| occupied_band())
        .filter(|_| Ok(channel_filter()))
        .home(77_500.0)
        .signatures(radio_clock_signatures)
        .form(radio_clock_form)
        .kinds(radio_clock_kinds);
    cfg_select! {
        any(test, feature = "synth") => decoder.synth(synth::SIGNALS).recipes(synth::RECIPES),
        _ => decoder,
    }
}

pub(crate) fn radio_clock_form() -> Vec<SettingField> {
    vec![
        SettingField::new(
            "standard",
            "Service",
            Control::choice::<RadioClockStandard>(),
        )
        .title("Radio clock service"),
        SettingField::invert(),
    ]
}

fn radio_clock_kinds() -> Vec<KindSpec> {
    vec![radio_clock_kind()]
}

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests {
    use sdrmm_wire::ChannelParams;

    use super::*;

    fn set(bits: &mut [Symbol], fields: &[(usize, u16)], value: u16) {
        let ones = value % 10;
        let tens = value / 10 % 10;
        let hundreds = value / 100;
        for &(index, weight) in fields {
            let set = match weight {
                1 | 2 | 4 | 8 => ones & weight != 0,
                10 | 20 | 40 | 80 => tens & (weight / 10) != 0,
                100 | 200 => hundreds & (weight / 100) != 0,
                _ => false,
            };
            bits[index] = if set { Symbol::One } else { Symbol::Zero };
        }
    }

    fn even_parity(bits: &mut [Symbol], range: std::ops::RangeInclusive<usize>, at: usize) {
        bits[at] = if range.filter(|&i| bits[i] == Symbol::One).count() % 2 == 1 {
            Symbol::One
        } else {
            Symbol::Zero
        };
    }

    #[test]
    fn dcf77_golden_minute_decodes_and_checks_parity() {
        let mut bits = vec![Symbol::Zero; 60];
        bits[59] = Symbol::Marker;
        bits[18] = Symbol::One;
        bits[20] = Symbol::One;
        set(
            &mut bits,
            &[
                (21, 1),
                (22, 2),
                (23, 4),
                (24, 8),
                (25, 10),
                (26, 20),
                (27, 40),
            ],
            34,
        );
        set(
            &mut bits,
            &[(29, 1), (30, 2), (31, 4), (32, 8), (33, 10), (34, 20)],
            12,
        );
        set(
            &mut bits,
            &[(36, 1), (37, 2), (38, 4), (39, 8), (40, 10), (41, 20)],
            15,
        );
        set(
            &mut bits,
            &[(45, 1), (46, 2), (47, 4), (48, 8), (49, 10)],
            8,
        );
        set(
            &mut bits,
            &[
                (50, 1),
                (51, 2),
                (52, 4),
                (53, 8),
                (54, 10),
                (55, 20),
                (56, 40),
                (57, 80),
            ],
            26,
        );
        even_parity(&mut bits, 21..=27, 28);
        even_parity(&mut bits, 29..=34, 35);
        even_parity(&mut bits, 36..=57, 58);
        let decoded = decode_dcf77(&bits).expect("valid minute");
        assert_eq!(decoded.datetime, "2026-08-15T12:34:00+01:00");
        bits[21] = if bits[21] == Symbol::One {
            Symbol::Zero
        } else {
            Symbol::One
        };
        assert!(decode_dcf77(&bits).is_none());
    }

    #[test]
    fn jjy_golden_minute_decodes_day_of_year() {
        let mut bits = vec![Symbol::Zero; 60];
        for i in [0, 9, 19, 29, 39, 49, 59] {
            bits[i] = Symbol::Marker;
        }
        set(
            &mut bits,
            &[(1, 40), (2, 20), (3, 10), (5, 8), (6, 4), (7, 2), (8, 1)],
            15,
        );
        set(
            &mut bits,
            &[(12, 20), (13, 10), (15, 8), (16, 4), (17, 2), (18, 1)],
            17,
        );
        set(
            &mut bits,
            &[
                (22, 200),
                (23, 100),
                (25, 80),
                (26, 40),
                (27, 20),
                (28, 10),
                (30, 8),
                (31, 4),
                (32, 2),
                (33, 1),
            ],
            162,
        );
        set(
            &mut bits,
            &[
                (41, 80),
                (42, 40),
                (43, 20),
                (44, 10),
                (45, 8),
                (46, 4),
                (47, 2),
                (48, 1),
            ],
            16,
        );
        even_parity(&mut bits, 12..=18, 36);
        even_parity(&mut bits, 1..=8, 37);
        let decoded = decode_jjy(&bits).expect("valid minute");
        assert_eq!(decoded.datetime, "2016-06-10T17:15:00+09:00");
    }

    #[test]
    fn wwvb_golden_minute_decodes_utc_day_of_year() {
        let mut bits = vec![Symbol::Zero; 60];
        for i in [0, 9, 19, 29, 39, 49, 59] {
            bits[i] = Symbol::Marker;
        }
        set(
            &mut bits,
            &[(1, 40), (2, 20), (3, 10), (5, 8), (6, 4), (7, 2), (8, 1)],
            34,
        );
        set(
            &mut bits,
            &[(12, 20), (13, 10), (15, 8), (16, 4), (17, 2), (18, 1)],
            12,
        );
        set(
            &mut bits,
            &[
                (22, 200),
                (23, 100),
                (25, 80),
                (26, 40),
                (27, 20),
                (28, 10),
                (30, 8),
                (31, 4),
                (32, 2),
                (33, 1),
            ],
            227,
        );
        set(
            &mut bits,
            &[
                (45, 80),
                (46, 40),
                (47, 20),
                (48, 10),
                (50, 8),
                (51, 4),
                (52, 2),
                (53, 1),
            ],
            26,
        );
        let decoded = decode_wwvb(&bits).expect("valid minute");
        assert_eq!(decoded.datetime, "2026-08-15T12:34:00Z");
    }

    #[test]
    fn msf_golden_minute_checks_four_odd_parities() {
        let mut bits = vec![Symbol::Zero; 60];
        let mut b = vec![false; 60];
        bits[0] = Symbol::Marker;
        set(
            &mut bits,
            &[
                (17, 80),
                (18, 40),
                (19, 20),
                (20, 10),
                (21, 8),
                (22, 4),
                (23, 2),
                (24, 1),
            ],
            26,
        );
        set(
            &mut bits,
            &[(25, 10), (26, 8), (27, 4), (28, 2), (29, 1)],
            8,
        );
        set(
            &mut bits,
            &[(30, 20), (31, 10), (32, 8), (33, 4), (34, 2), (35, 1)],
            15,
        );
        set(&mut bits, &[(36, 4), (37, 2), (38, 1)], 6);
        set(
            &mut bits,
            &[(39, 20), (40, 10), (41, 8), (42, 4), (43, 2), (44, 1)],
            12,
        );
        set(
            &mut bits,
            &[
                (45, 40),
                (46, 20),
                (47, 10),
                (48, 8),
                (49, 4),
                (50, 2),
                (51, 1),
            ],
            34,
        );
        for (range, at) in [(17..=24, 54), (25..=35, 55), (36..=38, 56), (39..=51, 57)] {
            b[at] = range.filter(|&i| bits[i] == Symbol::One).count() % 2 == 0;
        }
        let decoded = decode_msf(&bits, &b).expect("valid minute");
        assert_eq!(decoded.datetime, "2026-08-15T12:34:00Z");
        b[55] = !b[55];
        assert!(decode_msf(&bits, &b).is_none());
    }

    #[test]
    fn pulse_widths_are_standard_specific() {
        let second = |active_ms| Second {
            spacing_ms: 1_000.0,
            active_ms,
            a: false,
            b: false,
        };
        assert_eq!(
            classify(RadioClockStandard::Dcf77, second(100.0)),
            Symbol::Zero
        );
        assert_eq!(
            classify(RadioClockStandard::Wwvb, second(800.0)),
            Symbol::Marker
        );
        assert_eq!(
            classify(RadioClockStandard::Jjy, second(800.0)),
            Symbol::Zero
        );
    }

    fn golden_dcf77_minute() -> Vec<Symbol> {
        let mut bits = vec![Symbol::Zero; 60];
        bits[18] = Symbol::One;
        bits[20] = Symbol::One;
        set(
            &mut bits,
            &[
                (21, 1),
                (22, 2),
                (23, 4),
                (24, 8),
                (25, 10),
                (26, 20),
                (27, 40),
            ],
            34,
        );
        set(
            &mut bits,
            &[(29, 1), (30, 2), (31, 4), (32, 8), (33, 10), (34, 20)],
            12,
        );
        set(
            &mut bits,
            &[(36, 1), (37, 2), (38, 4), (39, 8), (40, 10), (41, 20)],
            15,
        );
        set(
            &mut bits,
            &[(45, 1), (46, 2), (47, 4), (48, 8), (49, 10)],
            8,
        );
        set(
            &mut bits,
            &[
                (50, 1),
                (51, 2),
                (52, 4),
                (53, 8),
                (54, 10),
                (55, 20),
                (56, 40),
                (57, 80),
            ],
            26,
        );
        even_parity(&mut bits, 21..=27, 28);
        even_parity(&mut bits, 29..=34, 35);
        even_parity(&mut bits, 36..=57, 58);
        bits[59] = Symbol::Marker;
        bits
    }

    fn dcf77_iq(bits: &[Symbol], fades: &[(usize, usize)]) -> Vec<Complex<f32>> {
        let mut iq = Vec::with_capacity(121_000);
        iq.extend((0..2_000).map(|_| Complex::new(1.0, 0.0)));
        for _ in 0..2 {
            for symbol in bits {
                let low = match symbol {
                    Symbol::Zero => 200,
                    Symbol::One => 400,
                    Symbol::Marker | Symbol::Invalid => 0,
                };
                iq.extend((0..2_000).map(|n| {
                    let faded = fades.iter().any(|&(at, len)| (at..at + len).contains(&n));
                    Complex::new(if n < low || faded { 0.1 } else { 1.0 }, 0.0)
                }));
            }
        }
        iq
    }

    fn decode(standard: RadioClockStandard, iq: &[Complex<f32>]) -> Vec<RadioClockFrame> {
        decode_counted(standard, iq).0
    }

    fn decode_counted(
        standard: RadioClockStandard,
        iq: &[Complex<f32>],
    ) -> (Vec<RadioClockFrame>, u32) {
        let settings = ChannelSettings {
            frequency_hz: 0.0,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::of(&RadioClockParams {
                standard,
                invert: false,
            })
            .expect("radio_clock settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        };
        let mut channel = RadioClockChannel::new(ChannelCtx { input_rate: RATE }, settings)
            .expect("valid fixture channel");
        let mut output = ChannelOutputs::default();
        for chunk in iq.chunks(997) {
            channel.process(chunk, &mut output);
        }
        let rejected = output.losses().rejected();
        let frames = output
            .events
            .into_iter()
            .filter_map(|event| event.read::<RadioClockFrame>())
            .collect();
        (frames, rejected)
    }

    fn off_air(bytes: &[u8]) -> Vec<Complex<f32>> {
        let mut filtered = Vec::new();
        sdrmm_decoder_test_support::built_filter(channel_filter(), RATE)
            .process(&sdrmm_decoder_test_support::cf32_le(bytes), &mut filtered);
        filtered
    }

    #[test]
    fn synthesized_iq_minute_reaches_the_typed_output() {
        let frames = decode(
            RadioClockStandard::Dcf77,
            &dcf77_iq(&golden_dcf77_minute(), &[]),
        );
        assert!(
            frames
                .iter()
                .any(|frame| frame.datetime == "2026-08-15T12:34:00+01:00")
        );
    }

    #[test]
    fn a_minute_with_a_parity_flip_is_booked_as_rejected() {
        let clean = decode_counted(
            RadioClockStandard::Dcf77,
            &dcf77_iq(&golden_dcf77_minute(), &[]),
        );
        assert_eq!((clean.0.len(), clean.1), (1, 0), "{:?}", clean.0);
        let mut flipped = golden_dcf77_minute();
        flipped[22] = match flipped[22] {
            Symbol::Zero => Symbol::One,
            _ => Symbol::Zero,
        };
        let (frames, rejected) =
            decode_counted(RadioClockStandard::Dcf77, &dcf77_iq(&flipped, &[]));
        assert!(frames.is_empty(), "{frames:?}");
        assert_eq!(rejected, 1);
    }

    #[test]
    fn fades_between_pulses_do_not_split_seconds() {
        let fades = [(250, 15), (700, 30), (1_300, 25), (1_950, 20)];
        let frames = decode(
            RadioClockStandard::Dcf77,
            &dcf77_iq(&golden_dcf77_minute(), &fades),
        );
        assert!(
            frames
                .iter()
                .any(|frame| frame.datetime == "2026-08-15T12:34:00+01:00"),
            "{frames:?}"
        );
    }

    #[test]
    fn a_static_crash_blinds_the_slicer_for_seconds_not_minutes() {
        let mut iq = dcf77_iq(&golden_dcf77_minute(), &[]);
        let crash = 2_000 + 10 * 2_000 + 1_000;
        for sample in &mut iq[crash..crash + 20] {
            *sample = Complex::new(10.0, 0.0);
        }
        iq.extend((0..2_000).map(|n| Complex::new(if n < 200 { 0.1 } else { 1.0 }, 0.0)));
        let frames = decode(RadioClockStandard::Dcf77, &iq);
        assert!(
            frames
                .iter()
                .any(|frame| frame.datetime == "2026-08-15T12:34:00+01:00"),
            "{frames:?}"
        );
    }

    #[test]
    fn dcf77_off_air_with_agc_decodes() {
        let iq = off_air(include_bytes!(
            "../../../fixtures/radio_clock_dcf77_offair_2k.sigmf-data"
        ));
        let frames = decode(RadioClockStandard::Dcf77, &iq);
        assert_eq!(frames.len(), 1, "{frames:?}");
        assert_eq!(frames[0].datetime, "2026-10-03T22:04:00+02:00");
        assert!(frames[0].dst);
    }

    #[test]
    fn wwvb_off_air_through_receiver_agc_decodes() {
        let iq = off_air(include_bytes!(
            "../../../fixtures/radio_clock_wwvb_offair_2k.sigmf-data"
        ));
        let frames = decode(RadioClockStandard::Wwvb, &iq);
        assert_eq!(frames.len(), 1, "{frames:?}");
        assert_eq!(frames[0].datetime, "2021-03-14T05:35:00Z");
        assert_eq!(&frames[0].symbols[57..59], "10");
        assert!(!frames[0].dst, "daylight time starts later that morning");
    }

    #[test]
    fn jjy_off_air_decodes() {
        let iq = off_air(include_bytes!(
            "../../../fixtures/radio_clock_jjy_offair_2k.sigmf-data"
        ));
        let frames = decode(RadioClockStandard::Jjy, &iq);
        assert_eq!(frames.len(), 1, "{frames:?}");
        assert_eq!(frames[0].datetime, "2026-10-04T05:16:00+09:00");
    }
}
