use num_complex::Complex;

#[cfg(any(test, feature = "synth"))]
use super::frame::modulate;
use super::{
    bb::BaseBandFrame,
    bch::Bch,
    fec::Scratch,
    frame::{Constellation, Modulation, demodulate},
    ldpc::{Code, Frame, Rate, Shape},
    level::{Axes, Level},
    pl::{self, Scrambler, Signalling},
};
#[cfg(any(test, feature = "synth"))]
use sdrmm_modem::dvb::{PACKET, bb::TransportWriter};

const CORRECT: usize = 12;

pub const HEADER: usize = 900;
pub const PATTERN_BITS: usize = 896;
const SUPERFRAME_RUN: usize = 1440;
const SUPERFRAME_PILOT: usize = 90;
const SUPERFRAME_TAIL: usize = 54;
const ROW_BITS: usize = 56;
const ROWS: [u64; 16] = [
    0x00FB_F23E_837F_9BC4,
    0x0098_708E_0B39_345E,
    0x00F6_A2C9_FE1B_1737,
    0x0084_18D9_5A6F_997A,
    0x007B_7D7B_3E9F_C9EA,
    0x005E_78BA_03A6_D51A,
    0x0027_9CC2_6543_ECD0,
    0x0034_2B04_98BF_3D7D,
    0x00AD_D036_E9D5_312F,
    0x0010_61C6_DF82_6237,
    0x0072_D3E0_9073_84C7,
    0x003B_D5AC_EE25_E2C9,
    0x0059_087D_8261_5ADA,
    0x00E9_AF01_72CF_9DA7,
    0x003F_4835_A406_3F07,
    0x0023_C9AE_ECF2_ED41,
];
const WALSH: [u16; 16] = [
    0b1111_1111_1111_1111,
    0b1010_1010_1010_1010,
    0b1100_1100_1100_1100,
    0b1001_1001_1001_1001,
    0b1111_0000_1111_0000,
    0b1001_0110_1001_0110,
    0b1100_1100_0011_0011,
    0b1001_1001_0110_0110,
    0b1111_0000_0000_1111,
    0b1100_0011_1100_0011,
    0b1010_0101_1010_0101,
    0b0000_0000_1111_1111,
    0b1010_1010_0101_0101,
    0b1010_0101_0101_1010,
    0b1100_0011_0011_1100,
    0b1001_0110_0110_1001,
];

const SET1_CODE: u8 = 128;
const SET2_CODE: u8 = 130;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VlSet {
    One,
    Two,
}

impl VlSet {
    #[must_use]
    pub const fn stream(self) -> usize {
        match self {
            Self::One => 32_400,
            Self::Two => 16_200,
        }
    }

    #[must_use]
    pub const fn payload(self) -> usize {
        match self {
            Self::One => 30_780,
            Self::Two => 14_976,
        }
    }

    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::One => SET1_CODE,
            Self::Two => SET2_CODE,
        }
    }

    /// The PLHEADER every frame of the set opens with.
    #[must_use]
    pub const fn signalling(self) -> Signalling {
        Signalling::from_code(self.code() | 1)
    }
}

#[must_use]
pub fn set_of(signalling: Signalling) -> Option<VlSet> {
    match signalling.code() {
        code if code == SET1_CODE | 1 => Some(VlSet::One),
        code if code == SET2_CODE | 1 => Some(VlSet::Two),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Carrier {
    Qpsk,
    Bpsk,
    BpskSpread,
}

impl Carrier {
    #[must_use]
    pub const fn symbols(self, coded: usize) -> usize {
        match self {
            Self::Qpsk => coded / 2,
            Self::Bpsk => coded,
            Self::BpskSpread => coded * 2,
        }
    }

    /// Keeps every `every`th decision point of a descrambled payload, up to `out`'s capacity,
    /// with the pi/2 turn and the spreading undone so BPSK lands on [`bpsk_decisions`].
    pub fn decisions(self, payload: &[Complex<f32>], every: usize, out: &mut Vec<Complex<f32>>) {
        let room = out.capacity() - out.len();
        let every = every.max(1);
        match self {
            Self::Qpsk => out.extend(payload.iter().step_by(every).take(room).copied()),
            Self::Bpsk => out.extend(
                payload
                    .iter()
                    .enumerate()
                    .step_by(every)
                    .take(room)
                    .map(|(index, &symbol)| symbol * pl::bpsk(index, false).conj()),
            ),
            Self::BpskSpread => out.extend(
                payload
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .enumerate()
                    .step_by(every)
                    .take(room)
                    .map(|(index, pair)| {
                        let first = pair[0] * pl::bpsk(2 * index, false).conj();
                        let second = pair[1] * pl::bpsk(2 * index + 1, false).conj();
                        (first + second) * 0.5
                    }),
            ),
        }
    }

    /// Appends one true log-likelihood ratio per coded bit, positive for a 0, with the pi/2
    /// turn and the spreading undone, scaled by the [`Level`] `payload` itself shows.
    pub fn soft(
        self,
        payload: &[Complex<f32>],
        constellation: &Constellation,
        llrs: &mut Vec<f32>,
    ) -> Level {
        let start = llrs.len();
        let mut axes = Axes::default();
        let (level, scale) =
            match self {
                Self::Qpsk => {
                    let level = Level::of_moments(payload, constellation.kurtosis());
                    let level = level.decided(demodulate(payload, constellation, level.gain, llrs));
                    (level, level.noise.recip())
                }
                Self::Bpsk => {
                    llrs.extend(
                        payload.iter().enumerate().map(|(index, &symbol)| {
                            axes.take(symbol * pl::bpsk(index, false).conj())
                        }),
                    );
                    let level = axes.level();
                    (level, 4.0 * level.gain / level.noise)
                }
                Self::BpskSpread => {
                    llrs.extend(payload.as_chunks::<2>().0.iter().enumerate().map(
                        |(index, pair)| {
                            axes.take(pair[0] * pl::bpsk(2 * index, false).conj())
                                + axes.take(pair[1] * pl::bpsk(2 * index + 1, false).conj())
                        },
                    ));
                    let level = axes.level();
                    (level, 4.0 * level.gain / level.noise)
                }
            };
        for llr in &mut llrs[start..] {
            *llr *= scale;
        }
        level
    }

    #[cfg(any(test, feature = "synth"))]
    pub fn map(self, bits: &[bool], constellation: &Constellation, out: &mut Vec<Complex<f32>>) {
        match self {
            Self::Qpsk => modulate(bits, constellation, out),
            Self::Bpsk => out.extend(
                bits.iter()
                    .enumerate()
                    .map(|(index, &bit)| pl::bpsk(index, bit)),
            ),
            Self::BpskSpread => {
                for (index, &bit) in bits.iter().enumerate() {
                    out.push(pl::bpsk(2 * index, bit));
                    out.push(pl::bpsk(2 * index + 1, bit));
                }
            }
        }
    }
}

/// The two points [`Carrier::decisions`] puts a BPSK carrier on.
#[must_use]
pub fn bpsk_decisions() -> Constellation {
    Constellation::from_points(&[(1.0, 0.0), (-1.0, 0.0)])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VlMode {
    pub header: u8,
    pub set: VlSet,
    pub carrier: Carrier,
    pub rate: Rate,
    pub frame: Frame,
    pub shape: Shape,
    pub message: usize,
    pub label: &'static str,
}

const fn shape(shorten: usize, period: usize, punctured: usize) -> Shape {
    Shape {
        shorten,
        period,
        punctured,
    }
}

pub const CATALOGUE: [VlMode; 9] = [
    VlMode {
        header: 0,
        set: VlSet::One,
        carrier: Carrier::Qpsk,
        rate: Rate::R2_9,
        frame: Frame::Normal,
        shape: shape(0, 15, 3_240),
        message: 14_208,
        label: "QPSK 2/9",
    },
    VlMode {
        header: 1,
        set: VlSet::One,
        carrier: Carrier::Bpsk,
        rate: Rate::R1_5,
        frame: Frame::Medium,
        shape: shape(640, 25, 980),
        message: 5_660,
        label: "BPSK 1/5",
    },
    VlMode {
        header: 2,
        set: VlSet::One,
        carrier: Carrier::Bpsk,
        rate: Rate::R11_45,
        frame: Frame::Medium,
        shape: shape(0, 15, 1_620),
        message: 7_740,
        label: "BPSK 11/45",
    },
    VlMode {
        header: 3,
        set: VlSet::One,
        carrier: Carrier::Bpsk,
        rate: Rate::R1_3,
        frame: Frame::Medium,
        shape: shape(0, 13, 1_620),
        message: 10_620,
        label: "BPSK 1/3",
    },
    VlMode {
        header: 4,
        set: VlSet::One,
        carrier: Carrier::BpskSpread,
        rate: Rate::R1_4,
        frame: Frame::Short,
        shape: shape(560, 30, 250),
        message: 2_512,
        label: "BPSK-S 1/5",
    },
    VlMode {
        header: 5,
        set: VlSet::One,
        carrier: Carrier::BpskSpread,
        rate: Rate::R11_45,
        frame: Frame::Short,
        shape: shape(0, 15, 810),
        message: 3_792,
        label: "BPSK-S 11/45",
    },
    VlMode {
        header: 9,
        set: VlSet::Two,
        carrier: Carrier::Bpsk,
        rate: Rate::R1_4,
        frame: Frame::Short,
        shape: shape(0, 10, 1_224),
        message: 3_072,
        label: "BPSK 1/5",
    },
    VlMode {
        header: 10,
        set: VlSet::Two,
        carrier: Carrier::Bpsk,
        rate: Rate::R4_15,
        frame: Frame::Short,
        shape: shape(0, 8, 1_224),
        message: 4_152,
        label: "BPSK 4/15",
    },
    VlMode {
        header: 11,
        set: VlSet::Two,
        carrier: Carrier::Bpsk,
        rate: Rate::R1_3,
        frame: Frame::Short,
        shape: shape(0, 8, 1_224),
        message: 5_232,
        label: "BPSK 1/3",
    },
];

impl VlMode {
    #[cfg(any(test, feature = "synth"))]
    #[must_use]
    pub fn from_header(header: u8) -> Option<Self> {
        CATALOGUE.iter().copied().find(|mode| mode.header == header)
    }

    #[cfg(any(test, feature = "synth"))]
    #[must_use]
    pub const fn signalling(self) -> Signalling {
        self.set.signalling()
    }
}

/// The VL-SNR header bits `index` names: the base rows, each kept or inverted by its Walsh word.
#[must_use]
pub const fn pattern(index: u8) -> [bool; PATTERN_BITS] {
    let walsh = WALSH[index as usize & 15];
    let mut out = [false; PATTERN_BITS];
    let mut row = 0;
    while row < ROWS.len() {
        let keep = walsh >> (15 - row) & 1 == 1;
        let mut step = 0;
        while step < ROW_BITS {
            let bit = ROWS[row] >> (ROW_BITS - 1 - step) & 1 == 1;
            out[row * ROW_BITS + step] = bit ^ !keep;
            step += 1;
        }
        row += 1;
    }
    out
}

/// The symbols that carry a VL-SNR header's pattern, two in from either end.
const PATTERN_START: usize = 2;

/// The symbols of header 0, which every other header is a row by row sign flip of.
static BASE: [Complex<f32>; PATTERN_BITS] = {
    let bits = pattern(0);
    let mut out = [Complex::new(0.0, 0.0); PATTERN_BITS];
    let mut at = 0;
    while at < PATTERN_BITS {
        out[at] = pl::bpsk(at + PATTERN_START, bits[at]);
        at += 1;
    }
    out
};

/// The symbols of the VL-SNR header `index` names.
#[cfg(any(test, feature = "synth"))]
fn known_header(index: u8) -> impl Iterator<Item = Complex<f32>> {
    let bits = pattern(index);
    (0..HEADER).map(move |step| {
        let bit =
            (PATTERN_START..HEADER - PATTERN_START).contains(&step) && bits[step - PATTERN_START];
        pl::bpsk(step, bit)
    })
}

#[cfg(any(test, feature = "synth"))]
pub fn header(index: u8, out: &mut Vec<Complex<f32>>) {
    out.extend(known_header(index));
}

/// Whether Walsh word `index` keeps row `row` of the base pattern rather than inverting it.
const fn keeps(index: usize, row: usize) -> bool {
    WALSH[index] >> (15 - row) & 1 == 1
}

/// The least an opening fits before its frame is read. Noise scores about 0.03 a sigma and
/// tops out near 0.09 over every mode and rotation tried, an opening at -10 dB Es/N0 scores
/// 0.3.
pub const CONFIDENCE: f32 = 0.15;
/// The symbols of known content a VL-SNR frame opens with: its PLHEADER and its own header.
pub const KNOWN: usize = pl::HEADER + HEADER;
/// Where the pattern of a VL-SNR header starts, counted from the frame's PLHEADER.
const OPENING_PATTERN: usize = pl::HEADER + PATTERN_START;
/// The known symbols of an opening: all but the padding of its header.
const MATCHED: usize = pl::HEADER + PATTERN_BITS;
/// The stretches an opening is summed over one by one: the start of frame, the signalling
/// code and the 16 rows of the header. A carrier the search has not measured turns little
/// within one, and the unknown sign of a row stays within it.
const STRETCHES: usize = 2 + ROWS.len();
/// The Es/N0 the search is laid out for: -10.5 dB.
const FAINTEST: f32 = 0.09;
/// The deviations under its mean an opening that faint may fall and still be looked at.
const GLIMPSE_MARGIN: f32 = 3.0;
/// The carrier rotation an opening is searched over either side of the guess, in radians a
/// symbol. At its edge a row still sums to three quarters.
const WIDEST_ROTATION: f32 = 0.045;
/// The step of that search: a quarter of the opening's main lobe.
const ROTATION_STEP: f32 = 1.5 / KNOWN as f32;
/// Halvings of the step the best rotation is refined by.
const REFINEMENTS: usize = 8;
/// The symbols of a row summed as one when an opening is matched. Half a row, since a carrier
/// that turns half a cycle from row to row looks like another mode's row signs: only the turn
/// within a row tells the two apart.
const HALF_ROW: usize = ROW_BITS / 2;

/// What a first look shows of a VL-SNR opening at one place in the stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glimpse {
    Nothing,
    /// Every stretch received so far fits; the rest is yet to arrive.
    Partial,
    Opening,
}

/// The known opening of a VL-SNR frame, matched as a whole.
#[derive(Clone, Copy, Debug)]
pub struct Opening {
    pub mode: VlMode,
    /// How closely the opening follows the mode's symbols, from 0 for noise to 1.
    pub coherence: f32,
    /// The carrier rotation left over the guess, in radians a symbol.
    pub rotation: f32,
    /// The phase of the frame's first symbol once that rotation is taken out.
    pub reference: Complex<f32>,
    /// The size of the opening's sum, what a pilot block's sum is weighed against.
    pub weight: f32,
}

impl Opening {
    /// The Es/N0 the opening arrived at.
    #[must_use]
    pub fn snr(&self) -> f32 {
        let signal = self.coherence * self.coherence;
        signal / (1.0 - signal).max(f32::EPSILON)
    }
}

/// An opening summed piece by piece against what the guessed carrier makes of it.
struct Stretches {
    start: Complex<f32>,
    code: Complex<f32>,
    halves: [Complex<f32>; 2 * ROWS.len()],
    energy: f32,
}

impl Stretches {
    /// Every piece turned back by `rotation` radians a symbol from the frame's first.
    fn turned(&self, rotation: f32) -> Self {
        let turn = |middle: f32| Complex::from_polar(1.0, -rotation * middle);
        let step = turn(HALF_ROW as f32);
        let mut next = turn(HALF_MIDDLE);
        Self {
            start: self.start * turn(START_MIDDLE),
            code: self.code * turn(CODE_MIDDLE),
            halves: self.halves.map(|half| {
                let turned = half * next;
                next *= step;
                turned
            }),
            energy: self.energy,
        }
    }

    /// The whole opening summed as `mode` sends it.
    fn sum(&self, mode: VlMode) -> Complex<f32> {
        let header = match mode.set {
            VlSet::One => self.start + self.code,
            VlSet::Two => self.start - self.code,
        };
        self.halves
            .iter()
            .enumerate()
            .fold(header, |sum, (half, &value)| {
                if keeps(usize::from(mode.header), half / 2) {
                    sum + value
                } else {
                    sum - value
                }
            })
    }

    /// The mode and rotation the opening fits best, and the sum they reach.
    fn best(&self) -> (VlMode, f32, Complex<f32>) {
        let steps = (WIDEST_ROTATION / ROTATION_STEP).ceil() as i32;
        let mut best = (CATALOGUE[0], 0.0f32, Complex::new(0.0f32, 0.0));
        for step in -steps..=steps {
            let rotation = step as f32 * ROTATION_STEP;
            let turned = self.turned(rotation);
            for mode in CATALOGUE {
                let sum = turned.sum(mode);
                if sum.norm_sqr() > best.2.norm_sqr() {
                    best = (mode, rotation, sum);
                }
            }
        }
        let mut width = ROTATION_STEP;
        for _ in 0..REFINEMENTS {
            width /= 2.0;
            for rotation in [best.1 - width, best.1 + width] {
                let sum = self.turned(rotation).sum(best.0);
                if sum.norm_sqr() > best.2.norm_sqr() {
                    best = (best.0, rotation, sum);
                }
            }
        }
        best
    }
}

const START_MIDDLE: f32 = (pl::SOF_SYMBOLS - 1) as f32 / 2.0;
const CODE_MIDDLE: f32 = (pl::SOF_SYMBOLS + pl::HEADER - 1) as f32 / 2.0;
const HALF_MIDDLE: f32 = OPENING_PATTERN as f32 + (HALF_ROW - 1) as f32 / 2.0;

/// Where stretch `stage` of an opening lies, counted from the frame's PLHEADER.
const fn stretch(stage: usize) -> std::ops::Range<usize> {
    match stage {
        0 => 0..pl::SOF_SYMBOLS,
        1 => pl::SOF_SYMBOLS..pl::HEADER,
        _ => {
            let start = OPENING_PATTERN + (stage - 2) * ROW_BITS;
            start..start + ROW_BITS
        }
    }
}

/// The known symbols of an opening up to the end of stretch `stage`.
const fn seen(stage: usize) -> usize {
    stretch(stage).end - if stage < 2 { 0 } else { PATTERN_START }
}

/// The least the stretches up to each one sum to, against the noise, before the next is
/// looked at: [`GLIMPSE_MARGIN`] deviations under what an opening at [`FAINTEST`] shows.
fn floors() -> [f32; STRETCHES] {
    let noise = (1.0 + FAINTEST).recip();
    std::array::from_fn(|stage| {
        let freedom = 2.0 * (stage + 1) as f32;
        let offset = 2.0 * FAINTEST * seen(stage) as f32;
        let root = ((offset + freedom - 1.0).sqrt() - GLIMPSE_MARGIN).max(0.0);
        0.5 * noise * root * root
    })
}

/// Finds VL-SNR frames by the whole of their known opening rather than the 26-symbol start of
/// frame, which is lost in the noise below about +1 dB. It sums the stream against the
/// PLHEADER and the header that follows, both turned by the carrier guess so the stream needs
/// no derotation per position. The two PLHEADERs share their start of frame and send opposite
/// signalling codes, so one pass serves both sets.
pub struct HeaderSearch {
    frequency: f32,
    turned_header: [Complex<f32>; pl::HEADER],
    turned_base: [Complex<f32>; PATTERN_BITS],
    floors: [f32; STRETCHES],
}

impl HeaderSearch {
    #[must_use]
    pub fn new() -> Self {
        Self {
            frequency: 0.0,
            turned_header: pl::known_header(VlSet::One.signalling()),
            turned_base: BASE,
            floors: floors(),
        }
    }

    /// The start of frame at the head of `symbols`, the carrier turning `frequency` radians a
    /// symbol. Every PLHEADER opens with it.
    pub fn start(&mut self, symbols: &[Complex<f32>], frequency: f32) -> Option<pl::SofFit> {
        let symbols = symbols.get(..pl::SOF_SYMBOLS)?;
        self.turn(frequency);
        let (sum, energy) = pl::correlate(symbols, &self.turned_header);
        let size = sum.norm();
        Some(pl::SofFit {
            coherence: size / (energy * pl::SOF_SYMBOLS as f32).sqrt().max(1e-12),
            reference: sum / size.max(1e-12),
        })
    }

    fn known(&self, stage: usize) -> &[Complex<f32>] {
        let range = stretch(stage);
        match range.start.checked_sub(OPENING_PATTERN) {
            None => &self.turned_header[range],
            Some(start) => &self.turned_base[start..start + ROW_BITS],
        }
    }

    /// Whether an opening may start at the head of `symbols`: its stretches are summed one
    /// after the other, each on its own, and the look ends at the first the noise explains.
    pub fn glimpse(&mut self, symbols: &[Complex<f32>], frequency: f32) -> Glimpse {
        self.turn(frequency);
        let (mut fit, mut energy) = (0.0f32, 0.0f32);
        for stage in 0..STRETCHES {
            let range = stretch(stage);
            let length = range.len() as f32;
            let Some(received) = symbols.get(range) else {
                return Glimpse::Partial;
            };
            let (sum, power) = pl::correlate(received, self.known(stage));
            fit += sum.norm_sqr() / length;
            energy += power;
            if fit * (seen(stage) as f32) < self.floors[stage] * energy {
                return Glimpse::Nothing;
            }
        }
        Glimpse::Opening
    }

    /// The opening at the head of `symbols`, if one of the modes fits it at [`CONFIDENCE`].
    /// In a superframe the PLHEADER leaves its pilot bit unset, `pilots` false.
    pub fn open(
        &mut self,
        symbols: &[Complex<f32>],
        frequency: f32,
        pilots: bool,
    ) -> Option<Opening> {
        let symbols = symbols.get(..KNOWN)?;
        self.turn(frequency);
        let stretches = self.stretches(symbols, pilots);
        let (mode, rotation, sum) = stretches.best();
        let weight = sum.norm();
        let coherence = weight / (stretches.energy * MATCHED as f32).sqrt().max(1e-12);
        (coherence >= CONFIDENCE).then(|| Opening {
            mode,
            coherence,
            rotation,
            reference: sum / weight.max(1e-12),
            weight,
        })
    }

    fn stretches(&self, symbols: &[Complex<f32>], pilots: bool) -> Stretches {
        let (start, mut energy) = pl::correlate(&symbols[stretch(0)], self.known(0));
        let (mut even, mut odd) = (Complex::new(0.0f32, 0.0), Complex::new(0.0f32, 0.0));
        for (pair, known) in symbols[stretch(1)]
            .as_chunks::<2>()
            .0
            .iter()
            .zip(self.known(1).as_chunks::<2>().0)
        {
            even += pair[0] * known[0].conj();
            odd += pair[1] * known[1].conj();
            energy += pair[0].norm_sqr() + pair[1].norm_sqr();
        }
        let pattern = &symbols[OPENING_PATTERN..];
        let halves = std::array::from_fn(|half| {
            let range = half * HALF_ROW..(half + 1) * HALF_ROW;
            let (sum, power) = pl::correlate(&pattern[range.clone()], &self.turned_base[range]);
            energy += power;
            sum
        });
        Stretches {
            start,
            code: if pilots { even + odd } else { even - odd },
            halves,
            energy,
        }
    }

    fn turn(&mut self, frequency: f32) {
        if frequency == self.frequency {
            return;
        }
        self.frequency = frequency;
        let header = pl::known_header(VlSet::One.signalling());
        for (index, (turned, known)) in self.turned_header.iter_mut().zip(header).enumerate() {
            *turned = known * Complex::from_polar(1.0, frequency * index as f32);
        }
        for (index, (turned, &known)) in self.turned_base.iter_mut().zip(&BASE).enumerate() {
            *turned =
                known * Complex::from_polar(1.0, frequency * (OPENING_PATTERN + index) as f32);
        }
    }
}

impl Default for HeaderSearch {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Piece {
    Header,
    Payload(usize),
    Pilot(usize),
    Boundary,
}

impl Piece {
    #[must_use]
    pub const fn len(self) -> usize {
        match self {
            Self::Header => HEADER,
            Self::Payload(len) | Self::Pilot(len) => len,
            Self::Boundary => pl::PILOT_LENGTH,
        }
    }

    #[must_use]
    pub const fn is_pilot(self) -> bool {
        matches!(self, Self::Pilot(_) | Self::Boundary)
    }
}

#[must_use]
pub fn layout(set: VlSet) -> Vec<Piece> {
    let mut out = vec![Piece::Header, Piece::Payload(540), Piece::Boundary];
    let (narrow, extra, wide, groups) = match set {
        VlSet::One => (703, 34, 702, (18, 3)),
        VlSet::Two => (704, 32, 702, (9, 1)),
    };
    let group = pl::PILOT_PERIOD * pl::SLOT;
    let tail = set.stream() - group * (1 + groups.0 + groups.1);
    for _ in 0..groups.0 {
        out.push(Piece::Payload(narrow));
        out.push(Piece::Pilot(extra));
        out.push(Piece::Payload(narrow));
        out.push(Piece::Boundary);
    }
    for _ in 0..groups.1 {
        out.push(Piece::Payload(wide));
        out.push(Piece::Pilot(pl::PILOT_LENGTH));
        out.push(Piece::Payload(wide));
        out.push(Piece::Boundary);
    }
    out.push(Piece::Payload(tail));
    out
}

pub fn superframe_layout(set: VlSet) -> Vec<Piece> {
    let mut pieces = vec![Piece::Header];
    let mut remaining = set.payload();
    while remaining > SUPERFRAME_RUN {
        pieces.push(Piece::Payload(SUPERFRAME_RUN));
        pieces.push(Piece::Pilot(SUPERFRAME_PILOT));
        remaining -= SUPERFRAME_RUN;
    }
    pieces.push(Piece::Payload(remaining));
    if set == VlSet::Two {
        pieces.push(Piece::Pilot(SUPERFRAME_TAIL));
    }
    pieces
}

/// The symbols of a frame laid out by [`superframe_layout`], its PLHEADER included.
#[must_use]
pub const fn superframe_symbols(set: VlSet) -> usize {
    let pilots = (set.payload() - 1) / SUPERFRAME_RUN;
    let tail = match set {
        VlSet::One => 0,
        VlSet::Two => SUPERFRAME_TAIL,
    };
    pl::HEADER + HEADER + set.payload() + pilots * SUPERFRAME_PILOT + tail
}

/// The symbols of a frame laid out by [`layout`], its PLHEADER included.
#[must_use]
pub const fn frame_symbols(set: VlSet) -> usize {
    let boundaries = (set.stream() / pl::SLOT - 1) / pl::PILOT_PERIOD;
    pl::HEADER + set.stream() + boundaries * pl::PILOT_LENGTH
}

pub struct VlSnrCodec {
    pub mode: VlMode,
    pub ldpc: Code,
    pub bch: Bch,
    pub baseband: BaseBandFrame,
    plain: Vec<Piece>,
    superframe: Vec<Piece>,
    in_superframe: bool,
    constellation: Constellation,
    #[cfg(any(test, feature = "synth"))]
    coded: Vec<bool>,
}

impl VlSnrCodec {
    #[must_use]
    pub fn new(mode: VlMode) -> Option<Self> {
        let ldpc = Code::new(mode.rate, mode.frame)?;
        if mode.carrier.symbols(ldpc.transmitted(mode.shape)) != mode.set.payload() {
            return None;
        }
        Some(Self {
            mode,
            ldpc,
            bch: Bch::new(mode.frame, CORRECT, mode.message),
            baseband: BaseBandFrame::new(mode.message),
            plain: layout(mode.set),
            superframe: superframe_layout(mode.set),
            in_superframe: false,
            constellation: Constellation::new(Modulation::Qpsk, mode.rate),
            #[cfg(any(test, feature = "synth"))]
            coded: Vec::new(),
        })
    }

    #[must_use]
    pub const fn constellation(&self) -> &Constellation {
        &self.constellation
    }

    /// Lays the frames that follow out for a superframe or a plain stream.
    pub const fn arrange(&mut self, superframe: bool) {
        self.in_superframe = superframe;
    }

    /// The pieces of a frame after its PLHEADER, as [`Self::arrange`] laid them out.
    #[must_use]
    pub fn layout(&self) -> &[Piece] {
        if self.in_superframe {
            &self.superframe
        } else {
            &self.plain
        }
    }

    #[cfg(any(test, feature = "synth"))]
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.baseband.capacity()
    }

    #[cfg(any(test, feature = "synth"))]
    #[must_use]
    pub const fn field_bytes(&self) -> usize {
        self.baseband.field_bytes()
    }

    /// `None` when `baseband` is not one base band frame long.
    #[cfg(any(test, feature = "synth"))]
    pub fn encode(&mut self, baseband: &[bool], out: &mut Vec<Complex<f32>>) -> Option<()> {
        let mut protected = Vec::new();
        self.bch.encode(baseband, &mut protected);
        self.coded.clear();
        self.ldpc
            .encode_shaped(&protected, self.mode.shape, &mut self.coded)?;
        self.mode.carrier.map(&self.coded, &self.constellation, out);
        Some(())
    }

    /// Reads the base band frame `payload` carries into `scratch.data`; `None` when its code
    /// does not hold.
    pub fn decode(&mut self, payload: &[Complex<f32>], scratch: &mut Scratch) -> Option<()> {
        scratch.llrs.clear();
        self.mode
            .carrier
            .soft(payload, &self.constellation, &mut scratch.llrs);
        self.ldpc
            .expand(&scratch.llrs, self.mode.shape, &mut scratch.ordered);
        scratch.decode(&self.ldpc)?;
        scratch.bits.drain(..self.mode.shape.shorten);
        self.bch.decode(&mut scratch.bits)?;
        scratch.bits.truncate(self.bch.message());
        self.baseband
            .read_into(&mut scratch.bits, &mut scratch.data)
    }
}

#[cfg(any(test, feature = "synth"))]
pub struct VlSnrEncoder {
    codec: VlSnrCodec,
    carry: u8,
    scrambler: Scrambler,
    payload: Vec<Complex<f32>>,
    frame: Vec<Complex<f32>>,
}

#[cfg(any(test, feature = "synth"))]
impl VlSnrEncoder {
    #[must_use]
    pub fn new(mode: VlMode) -> Option<Self> {
        Some(Self {
            codec: VlSnrCodec::new(mode)?,
            carry: 0x47,
            scrambler: Scrambler::new(),
            payload: Vec::new(),
            frame: Vec::new(),
        })
    }

    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.codec.capacity()
    }

    #[must_use]
    pub const fn field_bytes(&self) -> usize {
        self.codec.field_bytes()
    }

    #[cfg(test)]
    pub fn superframes(&mut self, enabled: bool) {
        self.codec.arrange(enabled);
    }

    pub fn frame(&mut self, packets: &[[u8; PACKET]], out: &mut Vec<Complex<f32>>) -> bool {
        let Some(baseband) = self.codec.baseband.build(packets, &mut self.carry) else {
            return false;
        };
        self.emit(&baseband, out)
    }

    pub fn generic(&mut self, field: &[u8], isi: Option<u8>, out: &mut Vec<Complex<f32>>) -> bool {
        let Some(baseband) = self.codec.baseband.encapsulate(field, isi) else {
            return false;
        };
        self.emit(&baseband, out)
    }

    /// Whether `writer` holds enough to fill this encoder's next frame.
    #[must_use]
    pub fn fills(&self, writer: &TransportWriter) -> bool {
        writer.fills(&self.codec.baseband)
    }

    /// Sends the next frame of the transport stream `writer` holds, in the framing it was
    /// built for. False when `writer` cannot fill a frame and `flush` is not set.
    pub fn transport(
        &mut self,
        writer: &mut TransportWriter,
        flush: bool,
        out: &mut Vec<Complex<f32>>,
    ) -> bool {
        writer
            .frame(&self.codec.baseband, flush)
            .is_some_and(|baseband| self.emit(&baseband, out))
    }

    fn emit(&mut self, baseband: &[bool], out: &mut Vec<Complex<f32>>) -> bool {
        self.payload.clear();
        if self.codec.encode(baseband, &mut self.payload).is_none() {
            return false;
        }
        self.frame.clear();
        let mut taken = 0;
        for piece in self.codec.layout() {
            match piece {
                Piece::Header => header(self.codec.mode.header, &mut self.frame),
                Piece::Payload(len) => {
                    self.frame
                        .extend_from_slice(&self.payload[taken..taken + len]);
                    taken += len;
                }
                Piece::Pilot(len) => self
                    .frame
                    .extend(std::iter::repeat_n(pl::pilot_symbol(), *len)),
                Piece::Boundary => self
                    .frame
                    .extend(std::iter::repeat_n(pl::pilot_symbol(), pl::PILOT_LENGTH)),
            }
        }
        scramble(
            &mut self.scrambler,
            self.codec.layout(),
            self.codec.mode.carrier,
            &mut self.frame,
            true,
        );
        pl::header(self.codec.mode.signalling(), out);
        out.extend_from_slice(&self.frame);
        true
    }
}

/// The sequence is reset after the PLHEADER and runs on through the VL-SNR header without being
/// applied, so the payload starts at the sequence's 900th step.
pub fn scramble(
    scrambler: &mut Scrambler,
    layout: &[Piece],
    carrier: Carrier,
    frame: &mut [Complex<f32>],
    forward: bool,
) {
    scrambler.reset();
    let mut at = 0;
    for piece in layout {
        for index in 0..piece.len() {
            let turn = scrambler.next();
            match piece {
                Piece::Header => {}
                Piece::Payload(_) if carrier != Carrier::Qpsk => {
                    if turn & 1 == 1 {
                        frame[at + index] = -frame[at + index];
                    }
                }
                _ => {
                    let symbol = &mut frame[at + index];
                    *symbol = pl::rotate(*symbol, if forward { turn } else { 4 - turn });
                }
            }
        }
        at += piece.len();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdrmm_modem_test_support::ber::{
        impair::{Awgn, Impairment},
        rng::Rng,
    };

    fn noisy(symbols: &mut Vec<Complex<f32>>, es_n0_db: f64, seed: u64) {
        let sigma = (10f64.powf(-es_n0_db / 10.0) / 2.0).sqrt();
        Awgn::with_sigma(sigma).apply(symbols, &mut Rng::new(seed));
    }

    #[test]
    fn the_two_plheaders_share_a_start_and_send_opposite_codes() {
        let one = pl::known_header(VlSet::One.signalling());
        let two = pl::known_header(VlSet::Two.signalling());
        assert_eq!(one[..pl::SOF_SYMBOLS], two[..pl::SOF_SYMBOLS]);
        for (a, b) in one[pl::SOF_SYMBOLS..].iter().zip(&two[pl::SOF_SYMBOLS..]) {
            assert!((a + b).norm() < 1e-6);
        }
    }

    fn opening(mode: VlMode, pilots: bool) -> Vec<Complex<f32>> {
        let signalling = Signalling {
            pilots,
            ..mode.signalling()
        };
        let mut symbols = Vec::new();
        pl::header(signalling, &mut symbols);
        header(mode.header, &mut symbols);
        symbols
    }

    fn turned(symbols: &mut [Complex<f32>], phase: f32, offset: f32) {
        for (index, symbol) in symbols.iter_mut().enumerate() {
            *symbol *= Complex::from_polar(1.0, phase + offset * index as f32);
        }
    }

    #[test]
    fn an_opening_ten_decibels_under_the_noise_names_its_mode_and_the_carrier_turn() {
        for mode in [CATALOGUE[4], CATALOGUE[6], CATALOGUE[0]] {
            for (offset, seed) in [
                (0.0f32, 3u64),
                (0.001, 5),
                (-0.002, 7),
                (0.02, 9),
                (-0.03, 11),
            ] {
                let mut symbols = opening(mode, true);
                turned(&mut symbols, 2.1, offset);
                noisy(&mut symbols, -10.0, seed);
                let found = HeaderSearch::new()
                    .open(&symbols, 0.0, true)
                    .unwrap_or_else(|| panic!("{} at {offset}", mode.label));
                assert_eq!(found.mode, mode, "{offset}");
                assert!(
                    (found.rotation - offset).abs() < 1e-3,
                    "{offset}: {}",
                    found.rotation
                );
                let phase = (found.reference * Complex::from_polar(1.0, -2.1)).arg();
                assert!(phase.abs() < 0.4, "{offset}: {phase}");
                assert!((found.snr().log10() + 1.0).abs() < 0.2, "{}", found.snr());
            }
        }
    }

    #[test]
    fn a_clean_opening_fits_whatever_the_guess_and_the_pilot_bit() {
        for mode in CATALOGUE {
            for pilots in [true, false] {
                let mut symbols = opening(mode, pilots);
                turned(&mut symbols, -0.4, 0.004);
                let found = HeaderSearch::new()
                    .open(&symbols, 0.003, pilots)
                    .unwrap_or_else(|| panic!("{}", mode.label));
                assert_eq!(found.mode, mode);
                assert!(
                    found.coherence > 0.99,
                    "{}: {}",
                    mode.label,
                    found.coherence
                );
                assert!((found.rotation - 0.001).abs() < 2e-5, "{}", found.rotation);
                assert!(
                    (found.weight - MATCHED as f32).abs() < 10.0,
                    "{}",
                    found.weight
                );
            }
        }
    }

    #[test]
    fn a_glimpse_lets_a_faint_opening_through_at_any_small_carrier_offset() {
        let mut search = HeaderSearch::new();
        for offset in [0.0f32, 0.02, -0.02] {
            let through = (0..400u64)
                .filter(|&seed| {
                    let mut symbols = opening(CATALOGUE[4], true);
                    turned(&mut symbols, seed as f32, offset);
                    noisy(&mut symbols, -10.0, seed + 1);
                    search.glimpse(&symbols, 0.0) == Glimpse::Opening
                })
                .count();
            assert!(through >= 396, "{offset}: {through} of 400");
        }
        let mut short = opening(CATALOGUE[4], true);
        short.truncate(400);
        assert_eq!(search.glimpse(&short, 0.0), Glimpse::Partial);
    }

    #[test]
    fn noise_is_seldom_looked_at_for_long_and_never_opens() {
        let mut noise = vec![Complex::new(0.0f32, 0.0); 40_000 + KNOWN];
        noisy(&mut noise, 0.0, 11);
        let mut search = HeaderSearch::new();
        for at in 0..40_000 {
            assert_eq!(
                search.glimpse(&noise[at..], 0.0),
                Glimpse::Nothing,
                "at {at}"
            );
        }
        for at in (0..40_000).step_by(100) {
            assert!(search.open(&noise[at..], 0.0, true).is_none(), "at {at}");
        }
    }

    #[test]
    fn a_clean_carrier_softens_to_signed_llrs() {
        let bits = [false, true, true, false, true, false, false, true];
        let qpsk = Constellation::new(Modulation::Qpsk, Rate::R1_2);
        for (carrier, strength) in [(Carrier::Bpsk, 1.0), (Carrier::BpskSpread, 2.0)] {
            let mut symbols = Vec::new();
            carrier.map(&bits, &qpsk, &mut symbols);
            assert_eq!(symbols.len(), carrier.symbols(bits.len()));
            let mut llrs = vec![7.0];
            let level = carrier.soft(&symbols, &qpsk, &mut llrs);
            assert!(
                (level.snr_db() - 30.0).abs() < 0.1,
                "{carrier:?}: {level:?}"
            );
            assert!((level.gain - 1.0).abs() < 1e-3, "{carrier:?}: {level:?}");
            assert_eq!(llrs.len(), bits.len() + 1, "{carrier:?} appends");
            assert_eq!(llrs[0], 7.0);
            for (&bit, &llr) in bits.iter().zip(&llrs[1..]) {
                let want = if bit { -strength } else { strength } * 4.0 / level.noise;
                assert!(
                    (llr / want - 1.0).abs() < 1e-3,
                    "{carrier:?}: {llr} for {bit}"
                );
            }
        }
    }

    #[test]
    fn a_qpsk_carrier_softens_like_the_constellation() {
        let bits = [false, true, true, false, true, true, false, false];
        let qpsk = Constellation::new(Modulation::Qpsk, Rate::R1_2);
        let mut symbols = Vec::new();
        Carrier::Qpsk.map(&bits, &qpsk, &mut symbols);
        let mut llrs = Vec::new();
        let level = Carrier::Qpsk.soft(&symbols, &qpsk, &mut llrs);
        assert!((level.snr_db() - 30.0).abs() < 0.1, "{level:?}");
        let mut want = Vec::new();
        demodulate(&symbols, &qpsk, 1.0, &mut want);
        for (llr, want) in llrs.iter().zip(want) {
            assert!(
                (llr * level.noise / want - 1.0).abs() < 1e-3,
                "{llr} for {want}"
            );
        }
    }

    #[test]
    fn every_pattern_differs_from_every_other_in_half_its_bits() {
        let patterns: Vec<[bool; PATTERN_BITS]> = (0..16).map(pattern).collect();
        for (index, first) in patterns.iter().enumerate() {
            for second in &patterns[index + 1..] {
                let apart = first
                    .iter()
                    .zip(second.iter())
                    .filter(|(a, b)| a != b)
                    .count();
                assert!(
                    apart.abs_diff(PATTERN_BITS / 2) <= PATTERN_BITS / 8,
                    "{apart} bits apart"
                );
            }
        }
    }

    #[test]
    fn the_header_is_padded_with_two_zeroes_at_each_end() {
        let mut symbols = Vec::new();
        header(0, &mut symbols);
        for step in [0, 1, HEADER - 2, HEADER - 1] {
            assert_eq!(symbols[step], pl::bpsk(step, false), "symbol {step}");
        }
    }

    #[test]
    fn each_set_is_the_length_of_the_legacy_frame_it_hides_in() {
        assert_eq!(frame_symbols(VlSet::One), 33_282);
        assert_eq!(frame_symbols(VlSet::Two), 16_686);
        for set in [VlSet::One, VlSet::Two] {
            let pieces = layout(set);
            let payload: usize = pieces
                .iter()
                .filter_map(|piece| match piece {
                    Piece::Payload(len) => Some(*len),
                    _ => None,
                })
                .sum();
            assert_eq!(payload, set.payload(), "{set:?}");
            let stream: usize = pieces
                .iter()
                .filter(|piece| !matches!(piece, Piece::Boundary))
                .map(|piece| piece.len())
                .sum();
            assert_eq!(stream, set.stream(), "{set:?}");
            let regular = pieces
                .iter()
                .filter(|piece| matches!(piece, Piece::Boundary))
                .count();
            assert_eq!(regular, (set.stream() / 90 - 1) / 16, "{set:?}");
        }
    }

    #[test]
    fn the_frame_lengths_match_their_layouts() {
        for set in [VlSet::One, VlSet::Two] {
            let sum = |pieces: Vec<Piece>| pieces.iter().map(|piece| piece.len()).sum::<usize>();
            assert_eq!(frame_symbols(set), pl::HEADER + sum(layout(set)), "{set:?}");
            assert_eq!(
                superframe_symbols(set),
                pl::HEADER + sum(superframe_layout(set)),
                "{set:?}"
            );
        }
    }

    #[test]
    fn a_group_is_sixteen_slots_of_the_stream_it_hides_in() {
        for set in [VlSet::One, VlSet::Two] {
            let mut run = 0usize;
            for piece in layout(set) {
                if matches!(piece, Piece::Boundary) {
                    assert_eq!(run, 16 * 90, "{set:?}");
                    run = 0;
                } else {
                    run += piece.len();
                }
            }
            assert!(run < 16 * 90, "{set:?} ends mid-group");
        }
    }

    #[test]
    fn the_signalling_code_names_the_set_it_belongs_to() {
        for mode in CATALOGUE {
            let signalling = mode.signalling();
            assert!(signalling.pilots);
            assert_eq!(set_of(signalling), Some(mode.set), "{}", mode.label);
        }
        assert_eq!(set_of(Signalling::from_code(128)), None);
        assert_eq!(set_of(Signalling::from_code(131)), Some(VlSet::Two));
        assert_eq!(set_of(Signalling::from_code(28 << 2 | 1)), None);
    }

    #[test]
    fn every_mode_fills_the_symbols_its_set_promises() {
        for mode in CATALOGUE {
            let code = Code::new(mode.rate, mode.frame).unwrap_or_else(|| panic!("{}", mode.label));
            assert_eq!(
                code.message(mode.shape),
                mode.message + 12 * mode.frame.correct_bits(),
                "{}",
                mode.label
            );
            assert_eq!(
                mode.carrier.symbols(code.transmitted(mode.shape)),
                mode.set.payload(),
                "{}",
                mode.label
            );
        }
    }
}
