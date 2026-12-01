use num_complex::Complex;

#[cfg(any(test, feature = "synth"))]
use super::frame::modulate;
use super::{
    bb::{BaseBandData, BaseBandFrame},
    bch::Bch,
    frame::{Constellation, Modulation, demodulate},
    ldpc::{Frame, Ldpc, Rate, Shape},
    level::{Axes, Level},
    pl::{self, Scrambler, Signalling},
};
#[cfg(any(test, feature = "synth"))]
use sdrmm_modem::dvb::{PACKET, bb::TransportWriter};

const CORRECT: usize = 12;

pub const HEADER: usize = 900;
pub const PATTERN_BITS: usize = 896;
/// The least [`read_header`] confidence a frame is read at. Noise alone scores about 0.024 for
/// one sigma, so this sits six sigma above it, while a header at -10 dB Es/N0 still scores 0.3.
pub const CONFIDENCE: f32 = 0.15;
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

/// Each row of `pattern` correlated with the same row of `base`, and the energy of all rows.
fn row_sums(pattern: &[Complex<f32>], base: &[Complex<f32>]) -> ([Complex<f32>; 16], f32) {
    let mut rows = [Complex::new(0.0f32, 0.0); 16];
    let mut energy = 0.0f32;
    for ((row, symbols), base) in rows
        .iter_mut()
        .zip(pattern.as_chunks::<ROW_BITS>().0)
        .zip(base.as_chunks::<ROW_BITS>().0)
    {
        for (&symbol, &known) in symbols.iter().zip(base) {
            *row += symbol * known.conj();
            energy += symbol.norm_sqr();
        }
    }
    (rows, energy)
}

/// `rows` with the phase they turn from row to row taken out, so a carrier offset the search
/// has not yet measured cannot pull rows at one end of the header against those at the other.
/// The turn is read off squared row to row steps, which the unknown row signs leave alone.
fn untwist(rows: &[Complex<f32>; 16]) -> [Complex<f32>; 16] {
    let doubled = rows
        .windows(2)
        .fold(Complex::new(0.0f32, 0.0), |sum, pair| {
            let step = pair[1] * pair[0].conj();
            sum + step * step
        });
    let step = doubled.arg() / 2.0;
    let mut out = *rows;
    for (row, value) in out.iter_mut().enumerate() {
        *value *= Complex::from_polar(1.0, -step * row as f32);
    }
    out
}

/// The Walsh word whose row signs best fit `rows`, and the normalized correlation it reaches,
/// `score` reading the signed sum of the rows.
fn walsh(rows: &[Complex<f32>; 16], energy: f32, score: impl Fn(Complex<f32>) -> f32) -> (u8, f32) {
    let mut best = (f32::NEG_INFINITY, 0u8);
    for index in 0..WALSH.len() {
        let sum = rows
            .iter()
            .enumerate()
            .fold(Complex::new(0.0f32, 0.0), |sum, (row, &value)| {
                if keeps(index, row) {
                    sum + value
                } else {
                    sum - value
                }
            });
        let score = score(sum);
        if score > best.0 {
            best = (score, index as u8);
        }
    }
    (
        best.1,
        best.0 / (energy * PATTERN_BITS as f32).sqrt().max(1e-12),
    )
}

#[must_use]
pub fn read_header(symbols: &[Complex<f32>]) -> Option<(u8, f32)> {
    let pattern = symbols.get(PATTERN_START..HEADER - PATTERN_START)?;
    let (rows, energy) = row_sums(pattern, &BASE);
    Some(walsh(&rows, energy, |sum| sum.re))
}

/// The least coherence the PLHEADER of a VL-SNR frame shows before its own header is read.
/// Noise reaches it at about one position in 20, and the header read after weeds those out,
/// while a frame at -9 dB Es/N0 shows about 0.33.
pub const PLHEADER_COHERENCE: f32 = 0.2;
/// The symbols of known content a VL-SNR frame opens with: its PLHEADER and its own header.
pub const KNOWN: usize = pl::HEADER + HEADER;
/// Where the pattern of a VL-SNR header starts, counted from the frame's PLHEADER.
const OPENING_PATTERN: usize = pl::HEADER + PATTERN_START;

/// A VL-SNR frame found by its PLHEADER, which for these frames carries no unknown bit.
#[derive(Clone, Copy, Debug)]
pub struct Found {
    pub set: VlSet,
    pub coherence: f32,
    pub reference: Complex<f32>,
}

/// Finds VL-SNR frames by the whole of their known opening rather than the 26-symbol start of
/// frame, which is lost in the noise below about +1 dB. It correlates the stream with the two
/// VL-SNR PLHEADERs and then the header that follows, both turned by the carrier offset so the
/// stream needs no derotation per position. The two PLHEADERs share their start of frame and
/// send opposite signalling codes, so one pass serves both.
pub struct HeaderSearch {
    frequency: f32,
    turned_header: [Complex<f32>; pl::HEADER],
    turned_base: [Complex<f32>; PATTERN_BITS],
}

impl HeaderSearch {
    #[must_use]
    pub fn new() -> Self {
        Self {
            frequency: 0.0,
            turned_header: pl::known_header(VlSet::One.signalling()),
            turned_base: BASE,
        }
    }

    /// The set whose PLHEADER fits `symbols` best when the carrier turns `frequency` radians a
    /// symbol, if it fits at least [`PLHEADER_COHERENCE`].
    pub fn fit(&mut self, symbols: &[Complex<f32>], frequency: f32) -> Option<Found> {
        let symbols = symbols.get(..pl::HEADER)?;
        self.turn(frequency);
        let (start, code) = self.header_parts(symbols);
        let (set, sum) = [(VlSet::One, start + code), (VlSet::Two, start - code)]
            .into_iter()
            .max_by(|a, b| a.1.norm_sqr().total_cmp(&b.1.norm_sqr()))?;
        let energy: f32 = symbols.iter().map(Complex::norm_sqr).sum();
        let coherence = sum.norm() / (energy * pl::HEADER as f32).sqrt().max(1e-12);
        (coherence >= PLHEADER_COHERENCE).then(|| Found {
            set,
            coherence,
            reference: sum / sum.norm().max(1e-12),
        })
    }

    /// Confirms a frame of `set` from `symbols`, its PLHEADER first: the header after must name
    /// a mode of that set at [`CONFIDENCE`]. Returns the carrier rotation left over
    /// `frequency`, in radians a symbol, from how the phase moves across the opening.
    pub fn confirm(&mut self, symbols: &[Complex<f32>], set: VlSet, frequency: f32) -> Option<f32> {
        let symbols = symbols.get(..KNOWN)?;
        self.turn(frequency);
        let pattern = &symbols[OPENING_PATTERN..OPENING_PATTERN + PATTERN_BITS];
        let (rows, energy) = row_sums(pattern, &self.turned_base);
        let (index, confidence) = walsh(&untwist(&rows), energy, Complex::norm);
        if confidence < CONFIDENCE || VlMode::from_header(index).is_none_or(|mode| mode.set != set)
        {
            return None;
        }
        let (start, code) = self.header_parts(symbols);
        let header = match set {
            VlSet::One => start + code,
            VlSet::Two => start - code,
        };
        let signed = |row: usize| {
            if keeps(usize::from(index), row) {
                rows[row]
            } else {
                -rows[row]
            }
        };
        let first = (0..8).map(signed).fold(header, |sum, row| sum + row);
        let second = (8..16)
            .map(signed)
            .fold(Complex::new(0.0, 0.0), |sum, row| sum + row);
        Some((second * first.conj()).arg() / HALVES_APART)
    }

    fn header_parts(&self, symbols: &[Complex<f32>]) -> (Complex<f32>, Complex<f32>) {
        let correlate = |range: std::ops::Range<usize>| {
            symbols[range.clone()]
                .iter()
                .zip(&self.turned_header[range])
                .fold(Complex::new(0.0f32, 0.0), |sum, (&symbol, &known)| {
                    sum + symbol * known.conj()
                })
        };
        (
            correlate(0..pl::SOF_SYMBOLS),
            correlate(pl::SOF_SYMBOLS..pl::HEADER),
        )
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

/// Symbols between the centres of the two halves [`HeaderSearch::confirm`] splits an opening
/// into: the PLHEADER with the first eight rows, and the last eight rows.
const HALVES_APART: f32 = {
    let rows = 8 * ROW_BITS;
    let header = pl::HEADER as f32 * (pl::HEADER - 1) as f32 / 2.0;
    let early = rows as f32 * (OPENING_PATTERN as f32 + (rows - 1) as f32 / 2.0);
    let first = (header + early) / (pl::HEADER + rows) as f32;
    let second = (OPENING_PATTERN + rows) as f32 + (rows - 1) as f32 / 2.0;
    second - first
};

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
    pub ldpc: Ldpc,
    pub bch: Bch,
    pub baseband: BaseBandFrame,
    pub layout: Vec<Piece>,
    superframe: bool,
    constellation: Constellation,
    #[cfg(any(test, feature = "synth"))]
    coded: Vec<bool>,
    bits: Vec<bool>,
    llrs: Vec<f32>,
    expanded: Vec<f32>,
}

impl VlSnrCodec {
    #[must_use]
    pub fn new(mode: VlMode) -> Option<Self> {
        let ldpc = Ldpc::new(mode.rate, mode.frame)?;
        if mode.carrier.symbols(ldpc.transmitted(mode.shape)) != mode.set.payload() {
            return None;
        }
        Some(Self {
            mode,
            ldpc,
            bch: Bch::new(mode.frame, CORRECT, mode.message),
            baseband: BaseBandFrame::new(mode.message),
            layout: layout(mode.set),
            superframe: false,
            constellation: Constellation::new(Modulation::Qpsk, mode.rate),
            #[cfg(any(test, feature = "synth"))]
            coded: Vec::new(),
            bits: Vec::new(),
            llrs: Vec::new(),
            expanded: Vec::new(),
        })
    }

    #[must_use]
    pub const fn constellation(&self) -> &Constellation {
        &self.constellation
    }

    /// Lays the frame out for a superframe or a plain frame, building it only on a change.
    pub fn arrange(&mut self, superframe: bool) {
        if self.superframe != superframe || self.layout.is_empty() {
            self.superframe = superframe;
            self.layout = if superframe {
                superframe_layout(self.mode.set)
            } else {
                layout(self.mode.set)
            };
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

    fn soft(&mut self, payload: &[Complex<f32>]) {
        self.llrs.clear();
        self.mode
            .carrier
            .soft(payload, &self.constellation, &mut self.llrs);
    }

    pub fn decode(&mut self, payload: &[Complex<f32>]) -> Option<BaseBandData> {
        self.soft(payload);
        let llrs = std::mem::take(&mut self.llrs);
        self.ldpc.expand(&llrs, self.mode.shape, &mut self.expanded);
        self.llrs = llrs;
        self.bits.clear();
        let expanded = std::mem::take(&mut self.expanded);
        let converged = self.ldpc.decode(&expanded, &mut self.bits).is_some();
        self.expanded = expanded;
        if !converged {
            return None;
        }
        self.bits.drain(..self.mode.shape.shorten);
        self.bch.decode(&mut self.bits)?;
        self.bits.truncate(self.bch.message());
        self.baseband.read(&self.bits)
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
        for piece in &self.codec.layout {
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
            &self.codec.layout,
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

    #[test]
    fn a_faint_opening_is_found_and_measures_the_carrier_turn() {
        for (header_index, set) in [(4u8, VlSet::One), (9, VlSet::Two)] {
            for (offset, seed) in [(0.0f32, 3u64), (0.001, 5), (-0.002, 7)] {
                let mut symbols = Vec::new();
                pl::header(set.signalling(), &mut symbols);
                header(header_index, &mut symbols);
                for (index, symbol) in symbols.iter_mut().enumerate() {
                    *symbol *= Complex::from_polar(1.0, 2.1 + offset * index as f32);
                }
                noisy(&mut symbols, -6.0, seed);
                let mut search = HeaderSearch::new();
                let found = search.fit(&symbols, 0.0).expect("a PLHEADER");
                assert_eq!(found.set, set, "{offset}");
                let turn = search.confirm(&symbols, set, 0.0).expect("an opening");
                assert!((turn - offset).abs() < 3e-4, "{offset}: {turn}");
            }
        }
    }

    #[test]
    fn noise_seldom_fits_a_plheader_and_never_a_whole_opening() {
        let mut noise = vec![Complex::new(0.0f32, 0.0); 4_000 + KNOWN];
        noisy(&mut noise, 0.0, 11);
        let mut search = HeaderSearch::new();
        let mut fits = 0;
        for at in 0..4_000 {
            if let Some(found) = search.fit(&noise[at..], 0.0) {
                fits += 1;
                assert!(
                    search.confirm(&noise[at..], found.set, 0.0).is_none(),
                    "at {at}"
                );
            }
        }
        assert!(fits < 400, "{fits} fits");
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
    fn a_clean_header_names_its_mode() {
        for mode in CATALOGUE {
            let mut symbols = Vec::new();
            header(mode.header, &mut symbols);
            assert_eq!(symbols.len(), HEADER);
            let (read, confidence) = read_header(&symbols).expect("a full header");
            assert_eq!(read, mode.header, "{}", mode.label);
            assert!(confidence > 0.99, "{}: {confidence}", mode.label);
        }
        for index in 0..16u8 {
            let mut symbols = Vec::new();
            header(index, &mut symbols);
            assert_eq!(read_header(&symbols).map(|fit| fit.0), Some(index));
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
    fn noise_does_not_pick_a_header_out_of_nothing() {
        let mut state = 0x51ee_7c0du32;
        let noise: Vec<Complex<f32>> = (0..HEADER)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                Complex::new(
                    (state >> 16) as f32 / 32_768.0 - 1.0,
                    (state & 0xFFFF) as f32 / 32_768.0 - 1.0,
                )
            })
            .collect();
        let (_, confidence) = read_header(&noise).expect("a full block");
        assert!(confidence < 0.2, "{confidence}");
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
    fn a_header_far_below_the_noise_is_still_read() {
        use sdrmm_modem_test_support::ber::{
            impair::{Awgn, Impairment},
            rng::Rng,
        };

        for (es_n0_db, seed) in [(-6.0f64, 3u64), (-9.0, 5), (-10.0, 7)] {
            let mut symbols = Vec::new();
            header(9, &mut symbols);
            let sigma = (10f64.powf(-es_n0_db / 10.0) / 2.0).sqrt();
            Awgn::with_sigma(sigma).apply(&mut symbols, &mut Rng::new(seed));
            let (read, confidence) = read_header(&symbols).expect("a full header");
            assert_eq!(read, 9, "{es_n0_db} dB");
            assert!(confidence >= CONFIDENCE, "{es_n0_db} dB: {confidence}");
        }
        let mut noise = vec![Complex::new(0.0f32, 0.0); HEADER];
        for seed in 0..32u64 {
            noise.fill(Complex::new(0.0, 0.0));
            Awgn::with_sigma(1.0).apply(&mut noise, &mut Rng::new(seed));
            let (_, confidence) = read_header(&noise).expect("a full block");
            assert!(confidence < CONFIDENCE, "seed {seed}: {confidence}");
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
            let code = sdrmm_modem::dvb::ldpc::Ldpc::new(mode.rate, mode.frame)
                .unwrap_or_else(|| panic!("{}", mode.label));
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
