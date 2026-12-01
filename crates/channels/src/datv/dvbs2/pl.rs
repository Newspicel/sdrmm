use num_complex::Complex;

pub const HEADER: usize = 90;
pub const SLOT: usize = 90;
pub const PILOT_PERIOD: usize = 16;
pub const PILOT_LENGTH: usize = 36;
pub const SOF_SYMBOLS: usize = 26;
/// A dummy PLFRAME: its header and 36 slots of unmodulated carrier, never with pilots.
pub const DUMMY_FRAME: usize = HEADER + 36 * SLOT;

const SOF: [bool; SOF_SYMBOLS] = [
    false, true, true, false, false, false, true, true, false, true, false, false, true, false,
    true, true, true, false, true, false, false, false, false, false, true, false,
];

const GENERATORS: [u32; 7] = [
    0x90AC_2DDD,
    0x5555_5555,
    0x3333_3333,
    0x0F0F_0F0F,
    0x00FF_00FF,
    0x0000_FFFF,
    0xFFFF_FFFF,
];

const SCRAMBLE: [bool; 64] = {
    let raw: [u8; 64] = [
        0, 1, 1, 1, 0, 0, 0, 1, 1, 0, 0, 1, 1, 1, 0, 1, 1, 0, 0, 0, 0, 0, 1, 1, 1, 1, 0, 0, 1, 0,
        0, 1, 0, 1, 0, 1, 0, 0, 1, 1, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 1, 1, 0, 1, 1, 1, 1, 1,
        1, 0, 1, 0,
    ];
    let mut out = [false; 64];
    let mut index = 0;
    while index < 64 {
        out[index] = raw[index] == 1;
        index += 1;
    }
    out
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Signalling {
    pub modcod: u8,
    pub short: bool,
    pub pilots: bool,
}

impl Signalling {
    #[must_use]
    pub const fn code(self) -> u8 {
        if self.modcod & 0x80 != 0 {
            self.modcod | self.pilots as u8
        } else {
            self.modcod << 2 | (self.short as u8) << 1 | self.pilots as u8
        }
    }

    /// MODCOD 0 marks a dummy PLFRAME a transmitter sends when its stream runs short.
    #[must_use]
    pub const fn is_dummy(self) -> bool {
        self.modcod == 0
    }

    #[must_use]
    pub const fn from_code(code: u8) -> Self {
        Self {
            modcod: if code & 0x80 != 0 {
                code & 0xfe
            } else {
                code >> 2
            },
            short: if code & 0x80 != 0 {
                code >= 216
            } else {
                code >> 1 & 1 == 1
            },
            pilots: code & 1 == 1,
        }
    }
}

#[must_use]
pub fn signalling_bits(signalling: Signalling) -> [bool; 64] {
    let code = signalling.code();
    let mut word = 0u32;
    for (index, &generator) in GENERATORS.iter().take(7).enumerate() {
        if code >> (7 - index) & 1 == 1 {
            word ^= generator;
        }
    }
    let mut out = [false; 64];
    for step in 0..32 {
        let bit = word >> (31 - step) & 1 == 1;
        out[2 * step] = bit ^ SCRAMBLE[2 * step];
        out[2 * step + 1] = (bit ^ (code & 1 == 1)) ^ SCRAMBLE[2 * step + 1];
    }
    out
}

#[must_use]
pub const fn bpsk(index: usize, bit: bool) -> Complex<f32> {
    let amplitude = std::f32::consts::FRAC_1_SQRT_2;
    let (real, imaginary) = match (index.is_multiple_of(2), bit) {
        (true, false) => (amplitude, amplitude),
        (true, true) => (-amplitude, -amplitude),
        (false, false) => (-amplitude, amplitude),
        (false, true) => (amplitude, -amplitude),
    };
    Complex::new(real, imaginary)
}

#[must_use]
pub const fn extended(signalling: Signalling) -> bool {
    signalling.code() & 0x80 != 0
}

#[must_use]
pub fn plsc(index: usize, bit: bool, extended: bool) -> Complex<f32> {
    let symbol = bpsk(index, bit);
    if extended {
        Complex::new(-symbol.im, symbol.re)
    } else {
        symbol
    }
}

/// The PLHEADER symbols a transmitter sends for `signalling`.
#[must_use]
pub fn known_header(signalling: Signalling) -> [Complex<f32>; HEADER] {
    let coded = signalling_bits(signalling);
    let jump = extended(signalling);
    let mut out = [Complex::new(0.0, 0.0); HEADER];
    for (index, symbol) in out.iter_mut().enumerate() {
        *symbol = match index.checked_sub(SOF.len()) {
            None => bpsk(index, SOF[index]),
            Some(step) => plsc(index, coded[step], jump),
        };
    }
    out
}

#[cfg(any(test, feature = "synth"))]
pub fn header(signalling: Signalling, out: &mut Vec<Complex<f32>>) {
    out.extend_from_slice(&known_header(signalling));
}

#[derive(Clone, Copy, Debug)]
pub struct SofFit {
    pub coherence: f32,
    pub reference: Complex<f32>,
}

#[must_use]
pub fn correlate_sof(symbols: &[Complex<f32>]) -> Option<SofFit> {
    if symbols.len() < SOF.len() {
        return None;
    }
    let mut stripped = [Complex::new(0.0f32, 0.0); SOF.len()];
    let mut energy = 0.0f32;
    for (index, &bit) in SOF.iter().enumerate() {
        stripped[index] = symbols[index] * bpsk(index, bit).conj();
        energy += symbols[index].norm_sqr();
    }
    let sum = stripped
        .iter()
        .fold(Complex::new(0.0f32, 0.0), |sum, &value| sum + value);
    Some(SofFit {
        coherence: sum.norm() / energy.max(1e-12).sqrt() / (SOF.len() as f32).sqrt(),
        reference: sum / sum.norm().max(1e-12),
    })
}

/// A whole PLHEADER matched as one: what it signals, how closely the 90 symbols follow it,
/// from 0 for noise to 1, and at what phase.
#[derive(Clone, Copy, Debug)]
pub struct HeaderFit {
    pub signalling: Signalling,
    pub coherence: f32,
    /// The phase at the header's middle.
    pub reference: Complex<f32>,
}

/// Where a header's start of frame, its signalling code and the header itself have their
/// middles, in symbols from its first.
const START_MIDDLE: f32 = (SOF_SYMBOLS - 1) as f32 / 2.0;
const CODE_MIDDLE: f32 = (SOF_SYMBOLS + HEADER - 1) as f32 / 2.0;
const MIDDLE: f32 = (HEADER - 1) as f32 / 2.0;

/// A header fitted by its start of frame and its signalling code each summed on its own. The
/// two sums are added by their sizes, so a carrier that turns between them, up to a quarter
/// cycle either way, costs the fit nothing; the phase is read where the turn leaves it at the
/// header's middle.
fn fit_parts(
    signalling: Signalling,
    start: Complex<f32>,
    code: Complex<f32>,
    energy: f32,
) -> HeaderFit {
    let step = code * start.conj();
    let rotation = if step.norm_sqr() > 0.0 {
        step.arg() / (CODE_MIDDLE - START_MIDDLE)
    } else {
        0.0
    };
    let middle = start * Complex::from_polar(1.0, rotation * (MIDDLE - START_MIDDLE))
        + code * Complex::from_polar(1.0, -rotation * (CODE_MIDDLE - MIDDLE));
    HeaderFit {
        signalling,
        coherence: (start.norm() + code.norm()) / (energy * HEADER as f32).sqrt().max(1e-12),
        reference: middle / middle.norm().max(1e-12),
    }
}

const PAIRS: usize = 32;

/// The signalling bits that pick a row of the 32-row Hadamard matrix, from its lowest index
/// bit up.
const ROW_BITS: [u8; 5] = [0x40, 0x20, 0x10, 0x08, 0x04];

fn hadamard(values: &mut [Complex<f32>; PAIRS]) {
    let mut span = 1;
    while span < PAIRS {
        for block in values.chunks_exact_mut(2 * span) {
            let (low, high) = block.split_at_mut(span);
            for (first, second) in low.iter_mut().zip(high) {
                (*first, *second) = (*first + *second, *first - *second);
            }
        }
        span *= 2;
    }
}

fn row_code(row: usize) -> u8 {
    ROW_BITS
        .iter()
        .enumerate()
        .filter(|&(bit, _)| row >> bit & 1 == 1)
        .fold(0, |code, (_, &mask)| code | mask)
}

/// Reads a PLHEADER by all 90 of its symbols, whatever their common phase: the start of frame
/// is summed and each of the 256 signalling words, the words by fast Hadamard transforms. It
/// holds 3 dB under the noise, where a start of frame followed by words read at its phase
/// does not, and a carrier that turns 0.02 radians a symbol across it. Past 0.035 the turn
/// from the start of frame to the code passes a quarter cycle and their sign is lost.
#[must_use]
pub fn fit_header(symbols: &[Complex<f32>]) -> Option<HeaderFit> {
    let symbols = symbols.get(..HEADER)?;
    let energy: f32 = symbols.iter().map(Complex::norm_sqr).sum();
    let start = symbols
        .iter()
        .zip(SOF)
        .enumerate()
        .fold(Complex::new(0.0f32, 0.0), |sum, (index, (&symbol, bit))| {
            sum + symbol * bpsk(index, bit).conj()
        });
    let stripped: [Complex<f32>; 64] = std::array::from_fn(|step| {
        let index = SOF.len() + step;
        symbols[index] * bpsk(index, SCRAMBLE[step]).conj()
    });
    let mut best = (f32::NEG_INFINITY, 0u8, Complex::new(0.0f32, 0.0));
    for (pilots, extended) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut rows: [Complex<f32>; PAIRS] = std::array::from_fn(|pair| {
            let (first, second) = (stripped[2 * pair], stripped[2 * pair + 1]);
            let joined = if pilots {
                first - second
            } else {
                first + second
            };
            let flipped = extended && GENERATORS[0] >> (PAIRS - 1 - pair) & 1 == 1;
            let turned = if extended {
                Complex::new(joined.im, -joined.re)
            } else {
                joined
            };
            if flipped { -turned } else { turned }
        });
        hadamard(&mut rows);
        for (row, &value) in rows.iter().enumerate() {
            let size = value.norm_sqr();
            if size > best.0 {
                let code = u8::from(extended) << 7 | row_code(row) | u8::from(pilots);
                best = (size, code, value);
            }
        }
    }
    let inverted = (best.2 * start.conj()).re < 0.0;
    let code = if inverted { -best.2 } else { best.2 };
    let signalling = Signalling::from_code(best.1 | u8::from(inverted) << 1);
    Some(fit_parts(signalling, start, code, energy))
}

/// How closely the header in `symbols` follows the one `signalling` names and at what phase,
/// the carrier turning up to 0.07 radians a symbol across it.
#[must_use]
pub fn fit_known(symbols: &[Complex<f32>], signalling: Signalling) -> Option<HeaderFit> {
    let symbols = symbols.get(..HEADER)?;
    let known = known_header(signalling);
    let (start, sync) = correlate(&symbols[..SOF_SYMBOLS], &known[..SOF_SYMBOLS]);
    let (code, rest) = correlate(&symbols[SOF_SYMBOLS..], &known[SOF_SYMBOLS..]);
    Some(fit_parts(signalling, start, code, sync + rest))
}

/// `symbols` summed against `known` over the length they share, and their energy. Four sums
/// run side by side, so one does not wait on the last and the loop vectorizes.
#[must_use]
pub fn correlate(symbols: &[Complex<f32>], known: &[Complex<f32>]) -> (Complex<f32>, f32) {
    const LANES: usize = 4;
    let shared = symbols.len().min(known.len());
    let (blocks, rest) = symbols[..shared].as_chunks::<LANES>();
    let (known_blocks, known_rest) = known[..shared].as_chunks::<LANES>();
    let mut sums = [Complex::new(0.0f32, 0.0); LANES];
    let mut energies = [0.0f32; LANES];
    for (block, known) in blocks.iter().zip(known_blocks) {
        for lane in 0..LANES {
            sums[lane] += block[lane] * known[lane].conj();
            energies[lane] += block[lane].norm_sqr();
        }
    }
    for (lane, (&symbol, known)) in rest.iter().zip(known_rest).enumerate() {
        sums[lane] += symbol * known.conj();
        energies[lane] += symbol.norm_sqr();
    }
    (
        sums[0] + sums[1] + sums[2] + sums[3],
        energies[0] + energies[1] + energies[2] + energies[3],
    )
}

#[must_use]
pub fn header_phase(symbols: &[Complex<f32>], signalling: Signalling) -> Option<f32> {
    if symbols.len() < HEADER {
        return None;
    }
    let coded = signalling_bits(signalling);
    let jump = extended(signalling);
    let mut sum = Complex::new(0.0f32, 0.0);
    for (index, &bit) in SOF.iter().enumerate() {
        sum += symbols[index] * bpsk(index, bit).conj();
    }
    for (step, &bit) in coded.iter().enumerate() {
        sum += symbols[SOF.len() + step] * plsc(SOF.len() + step, bit, jump).conj();
    }
    (sum.norm() > 1e-12).then(|| sum.arg())
}

/// Lags the header's rotation is averaged over: half its length, where the estimate is at its
/// steadiest and still reads 0.13 radians a symbol either way.
const ROTATION_LAGS: usize = HEADER / 2;

/// The rotation a header shows over its 90 symbols, in radians a symbol, once `signalling`
/// names them. Averaged over [`ROTATION_LAGS`] lags it holds to 0.003 at 2 dB, where the
/// turn from one symbol of the start of frame to the next is 0.2 out.
#[must_use]
pub fn header_rotation(symbols: &[Complex<f32>], signalling: Signalling) -> Option<f32> {
    let symbols = symbols.get(..HEADER)?;
    let mut stripped = known_header(signalling);
    for (known, &symbol) in stripped.iter_mut().zip(symbols) {
        *known = symbol * known.conj();
    }
    let sum = (1..=ROTATION_LAGS).fold(Complex::new(0.0f32, 0.0), |sum, lag| {
        let apart = stripped[lag..]
            .iter()
            .zip(&stripped)
            .fold(Complex::new(0.0f32, 0.0), |sum, (&late, early)| {
                sum + late * early.conj()
            });
        sum + apart / (HEADER - lag) as f32
    });
    (sum.norm() > 1e-12).then(|| 2.0 * sum.arg() / (ROTATION_LAGS + 1) as f32)
}

/// The header's signal power and the power of its error against the symbols `signalling`
/// puts there, once the header is derotated onto them.
#[must_use]
pub fn header_quality(symbols: &[Complex<f32>], signalling: Signalling) -> Option<(f32, f32)> {
    if symbols.len() < HEADER {
        return None;
    }
    let coded = signalling_bits(signalling);
    let jump = extended(signalling);
    let known = |index: usize| {
        if index < SOF.len() {
            bpsk(index, SOF[index])
        } else {
            plsc(index, coded[index - SOF.len()], jump)
        }
    };
    let gain = (0..HEADER)
        .map(|index| (symbols[index] * known(index).conj()).re)
        .sum::<f32>()
        / HEADER as f32;
    let error = (0..HEADER)
        .map(|index| (symbols[index] - known(index) * gain).norm_sqr())
        .sum::<f32>()
        / HEADER as f32;
    Some((gain * gain, error))
}

/// A descrambled pilot block summed against the symbol every pilot carries.
#[must_use]
pub fn pilot_sum(block: &[Complex<f32>]) -> Complex<f32> {
    block
        .iter()
        .fold(Complex::new(0.0f32, 0.0), |sum, &symbol| {
            sum + symbol * pilot_symbol().conj()
        })
}

#[must_use]
pub fn pilot_phase(block: &[Complex<f32>]) -> Option<f32> {
    let sum = pilot_sum(block);
    (sum.norm() > 1e-12).then(|| sum.arg())
}

#[must_use]
pub fn pilot_block_start(index: usize) -> usize {
    index * (PILOT_PERIOD * SLOT + PILOT_LENGTH) - PILOT_LENGTH
}

pub struct Scrambler {
    x: u32,
    y: u32,
}

impl Scrambler {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            x: 0x0_0001,
            y: 0x3_FFFF,
        }
    }

    pub fn reset(&mut self) {
        self.x = 0x0_0001;
        self.y = 0x3_FFFF;
    }

    fn parity(value: u32, mask: u32) -> bool {
        (value & mask).count_ones() % 2 == 1
    }

    pub fn next(&mut self) -> u8 {
        let xa = Self::parity(self.x, 0x8050);
        let xb = Self::parity(self.x, 0x0081);
        let xc = self.x & 1 == 1;
        self.x >>= 1;
        if xb {
            self.x |= 0x2_0000;
        }
        let ya = Self::parity(self.y, 0x04A1);
        let yb = Self::parity(self.y, 0xFF60);
        let yc = self.y & 1 == 1;
        self.y >>= 1;
        if ya {
            self.y |= 0x2_0000;
        }
        u8::from(xa ^ yb) << 1 | u8::from(xc ^ yc)
    }

    #[cfg(any(test, feature = "synth"))]
    pub fn scramble(&mut self, symbols: &mut [Complex<f32>]) {
        for symbol in symbols {
            *symbol = rotate(*symbol, self.next());
        }
    }

    pub fn descramble(&mut self, symbols: &mut [Complex<f32>]) {
        for symbol in symbols {
            *symbol = rotate(*symbol, 4 - self.next());
        }
    }
}

impl Default for Scrambler {
    fn default() -> Self {
        Self::new()
    }
}

#[must_use]
pub fn rotate(symbol: Complex<f32>, quarters: u8) -> Complex<f32> {
    match quarters % 4 {
        0 => symbol,
        1 => Complex::new(-symbol.im, symbol.re),
        2 => -symbol,
        _ => Complex::new(symbol.im, -symbol.re),
    }
}

#[must_use]
pub fn pilot_symbol() -> Complex<f32> {
    Complex::new(
        std::f32::consts::FRAC_1_SQRT_2,
        std::f32::consts::FRAC_1_SQRT_2,
    )
}

#[must_use]
pub fn pilot_blocks(slots: usize) -> usize {
    if slots == 0 {
        0
    } else {
        (slots - 1) / PILOT_PERIOD
    }
}

#[must_use]
pub fn frame_symbols(slots: usize, pilots: bool) -> usize {
    HEADER
        + slots * SLOT
        + if pilots {
            pilot_blocks(slots) * PILOT_LENGTH
        } else {
            0
        }
}

/// The pilot blocks of a frame of `slots` slots as sent, scrambled, one after the other. A
/// shorter frame sends the first of them.
#[must_use]
pub fn sent_pilots(slots: usize) -> Vec<Complex<f32>> {
    let mut scrambler = Scrambler::new();
    let mut sent = Vec::with_capacity(pilot_blocks(slots) * PILOT_LENGTH);
    let mut passed = 0;
    for block in 1..=pilot_blocks(slots) {
        let start = pilot_block_start(block);
        for _ in passed..start {
            scrambler.next();
        }
        sent.extend((0..PILOT_LENGTH).map(|_| rotate(pilot_symbol(), scrambler.next())));
        passed = start + PILOT_LENGTH;
    }
    sent
}

/// What a receiver knows was sent in each of a run of like frames: the header and, where the
/// frames carry them, the pilot blocks.
pub struct KnownFrames<'a> {
    header: [Complex<f32>; HEADER],
    pilots: &'a [Complex<f32>],
    span: usize,
}

impl<'a> KnownFrames<'a> {
    /// Frames of `slots` slots that `signalling` announces, their pilots the first of
    /// `sent`, which [`sent_pilots`] made.
    #[must_use]
    pub fn new(signalling: Signalling, slots: usize, sent: &'a [Complex<f32>]) -> Self {
        let blocks = if signalling.pilots {
            pilot_blocks(slots)
        } else {
            0
        };
        Self {
            header: known_header(signalling),
            pilots: &sent[..sent.len().min(blocks * PILOT_LENGTH)],
            span: frame_symbols(slots, signalling.pilots),
        }
    }

    /// Where each known stretch of the first `frames` frames starts, counted from the first
    /// header, and what was sent there.
    pub fn stretches(
        &self,
        frames: usize,
    ) -> impl Iterator<Item = (usize, &[Complex<f32>])> + Clone {
        (0..frames).flat_map(move |frame| {
            let start = frame * self.span;
            let pilots = self
                .pilots
                .chunks(PILOT_LENGTH)
                .enumerate()
                .map(move |(block, sent)| (start + HEADER + pilot_block_start(block + 1), sent));
            std::iter::once((start, &self.header[..])).chain(pilots)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_start_of_frame_word_matches_the_documented_constant() {
        let value = SOF
            .iter()
            .fold(0u32, |word, &bit| word << 1 | u32::from(bit));
        assert_eq!(value, 0x018D_2E82);
    }

    #[test]
    fn an_extended_header_carries_its_quarter_turn_after_the_sync_word() {
        for code in [128u8, 129, 130, 131] {
            let signalling = Signalling::from_code(code);
            assert!(extended(signalling));
            let mut symbols = Vec::new();
            header(signalling, &mut symbols);
            let plain = signalling_bits(signalling);
            for (step, &bit) in plain.iter().enumerate() {
                let turned = symbols[SOF.len() + step] * bpsk(SOF.len() + step, bit).conj();
                assert!(
                    (turned - Complex::new(0.0, 1.0)).norm() < 1e-5,
                    "code {code}"
                );
            }
            let fit = correlate_sof(&symbols).expect("a full sync word");
            assert!(fit.coherence > 0.99);
            assert_eq!(
                fit_header(&symbols).map(|header| header.signalling),
                Some(signalling),
                "code {code}"
            );
            assert!(header_phase(&symbols, signalling).expect("a phase").abs() < 1e-4);
        }
        let plain = Signalling::from_code(7 << 2 | 1);
        assert!(!extended(plain));
        let mut symbols = Vec::new();
        header(plain, &mut symbols);
        assert_eq!(
            fit_header(&symbols).map(|header| header.signalling),
            Some(plain)
        );
    }

    fn hiss(state: &mut u32) -> Complex<f32> {
        let mut uniform = || {
            *state ^= *state << 13;
            *state ^= *state >> 17;
            *state ^= *state << 5;
            (*state >> 8) as f32 / (1 << 24) as f32
        };
        let size = (-2.0 * uniform().max(1e-9).ln()).sqrt();
        Complex::from_polar(size, std::f32::consts::TAU * uniform())
    }

    #[test]
    fn every_header_is_read_as_one_at_any_phase() {
        for code in 0..=255u8 {
            let signalling = Signalling::from_code(code);
            let turn = Complex::from_polar(0.3, f32::from(code) * 0.71);
            let symbols = known_header(signalling).map(|symbol| symbol * turn);
            let fit = fit_header(&symbols).expect("a full header");
            assert_eq!(fit.signalling, signalling, "code {code}");
            assert!(fit.coherence > 0.999, "code {code}: {}", fit.coherence);
            assert!((fit.reference - turn / 0.3).norm() < 1e-3, "code {code}");
            let known = fit_known(&symbols, signalling).expect("a full header");
            assert!(
                (known.coherence - fit.coherence).abs() < 1e-4,
                "code {code}"
            );
            assert!(
                (known.reference - fit.reference).norm() < 1e-3,
                "code {code}"
            );
        }
        assert!(fit_header(&[Complex::new(1.0, 0.0); HEADER - 1]).is_none());
    }

    #[test]
    fn a_header_is_read_as_well_on_a_carrier_that_turns_across_it() {
        for offset in [-0.02f32, 0.0, 0.02] {
            let mut state = 0x1357_9bdfu32;
            let mut read = 0;
            let mut fits = 0.0;
            let mut off = 0.0f32;
            for trial in 0..200u8 {
                let signalling = Signalling::from_code(trial.wrapping_mul(37) | 4);
                let mut symbols = known_header(signalling);
                for (index, symbol) in symbols.iter_mut().enumerate() {
                    let phase = 0.4 + offset * (index as f32 - MIDDLE);
                    *symbol = *symbol * Complex::from_polar(1.0, phase) + hiss(&mut state);
                }
                let fit = fit_header(&symbols).expect("a full header");
                read += u32::from(fit.signalling == signalling);
                let known = fit_known(&symbols, signalling).expect("a full header");
                fits += known.coherence;
                off += (known.reference * Complex::from_polar(1.0, -0.4))
                    .arg()
                    .powi(2);
            }
            assert!(read >= 185, "{offset}: {read} of 200 read");
            assert!(
                (fits / 200.0 - 0.6).abs() < 0.05,
                "{offset}: {}",
                fits / 200.0
            );
            assert!(
                (off / 200.0).sqrt() < 0.2,
                "{offset}: {}",
                (off / 200.0).sqrt()
            );
        }
    }

    #[test]
    fn a_header_three_decibels_under_the_noise_is_still_read() {
        let mut state = 0x1357_9bdfu32;
        let mut read = 0;
        let mut fits = 0.0;
        for trial in 0..200u8 {
            let signalling = Signalling::from_code(trial.wrapping_mul(37) | 4);
            let symbols = known_header(signalling).map(|symbol| symbol + hiss(&mut state));
            let fit = fit_header(&symbols).expect("a full header");
            read += u32::from(fit.signalling == signalling);
            fits += fit.coherence;
        }
        assert!(read >= 190, "{read} of 200 read");
        assert!((fits / 200.0 - 0.58).abs() < 0.05, "{}", fits / 200.0);
    }

    #[test]
    fn the_whole_header_measures_a_rotation_through_noise() {
        let signalling = Signalling {
            modcod: 4,
            short: false,
            pilots: true,
        };
        for offset in [-0.1f32, -0.02, -0.003, 0.0, 0.004, 0.05, 0.1] {
            let mut state = 0x0bad_5eedu32;
            let mut whole = 0.0f32;
            for _ in 0..100 {
                let mut symbols = known_header(signalling);
                for (index, symbol) in symbols.iter_mut().enumerate() {
                    *symbol = *symbol * Complex::from_polar(1.0, 0.4 + offset * index as f32)
                        + hiss(&mut state) * 0.56;
                }
                let read = header_rotation(&symbols, signalling).expect("a rotation");
                whole += (read - offset).powi(2);
            }
            let whole = (whole / 100.0).sqrt();
            assert!(whole < 0.004, "{offset}: {whole}");
        }
        assert!(header_rotation(&[Complex::new(0.0, 0.0); HEADER], signalling).is_none());
    }

    #[test]
    fn noise_fits_no_header_well() {
        let mut state = 0x2468_ace1u32;
        let mut fits = 0;
        for _ in 0..2_000 {
            let noise: [Complex<f32>; HEADER] = std::array::from_fn(|_| hiss(&mut state));
            let fit = fit_header(&noise).expect("a full header");
            fits += u32::from(fit.coherence >= 0.5);
        }
        assert_eq!(fits, 0);
    }

    #[test]
    fn signalling_round_trips_through_its_code() {
        for modcod in 1..32u8 {
            for short in [false, true] {
                for pilots in [false, true] {
                    let signalling = Signalling {
                        modcod,
                        short,
                        pilots,
                    };
                    assert_eq!(Signalling::from_code(signalling.code()), signalling);
                }
            }
        }
    }

    #[test]
    fn a_clean_header_is_recognised_and_read_back() {
        for modcod in [4u8, 7, 11, 13, 17] {
            for short in [false, true] {
                for pilots in [false, true] {
                    let signalling = Signalling {
                        modcod,
                        short,
                        pilots,
                    };
                    let mut symbols = Vec::new();
                    header(signalling, &mut symbols);
                    assert_eq!(symbols.len(), HEADER);
                    let fit = correlate_sof(&symbols).expect("a full sync word");
                    assert!(fit.coherence > 0.99, "{}", fit.coherence);
                    let rotation = header_rotation(&symbols, signalling).expect("a rotation");
                    assert!(rotation.abs() < 1e-4);
                    assert_eq!(
                        fit_header(&symbols).map(|header| header.signalling),
                        Some(signalling)
                    );
                }
            }
        }
    }

    #[test]
    fn a_rotated_header_still_reads_its_signalling() {
        let signalling = Signalling {
            modcod: 7,
            short: false,
            pilots: true,
        };
        let mut symbols = Vec::new();
        header(signalling, &mut symbols);
        for quarters in 0..4u8 {
            let turned: Vec<Complex<f32>> = symbols
                .iter()
                .map(|&value| rotate(value, quarters))
                .collect();
            let fit = correlate_sof(&turned).expect("a full sync word");
            assert!((fit.reference.norm() - 1.0).abs() < 1e-3);
            assert!(fit.coherence > 0.99, "turn {quarters}: {}", fit.coherence);
            let aligned: Vec<Complex<f32>> = turned
                .iter()
                .map(|&value| value * fit.reference.conj())
                .collect();
            assert_eq!(
                fit_header(&aligned).map(|header| header.signalling),
                Some(signalling),
                "turn {quarters}"
            );
        }
    }

    #[test]
    fn noise_does_not_correlate_with_the_start_of_frame() {
        let mut state = 0x2468_ace0u32;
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
        let fit = correlate_sof(&noise).expect("a full block");
        assert!(fit.coherence < 0.6, "{}", fit.coherence);
    }

    #[test]
    fn scrambling_is_undone_by_descrambling() {
        let original: Vec<Complex<f32>> = (0..1_000)
            .map(|index| Complex::from_polar(1.0, index as f32 * 0.37))
            .collect();
        let mut symbols = original.clone();
        Scrambler::new().scramble(&mut symbols);
        assert!(
            symbols
                .iter()
                .zip(&original)
                .any(|(a, b)| (a - b).norm() > 0.1)
        );
        Scrambler::new().descramble(&mut symbols);
        for (restored, source) in symbols.iter().zip(&original) {
            assert!((restored - source).norm() < 1e-5);
        }
    }

    #[test]
    fn a_carrier_offset_is_measured_off_the_header() {
        let signalling = Signalling {
            modcod: 18,
            short: false,
            pilots: true,
        };
        let mut symbols = Vec::new();
        header(signalling, &mut symbols);
        for offset in [-0.02f32, -0.005, 0.0, 0.005, 0.02] {
            let turned: Vec<Complex<f32>> = symbols
                .iter()
                .enumerate()
                .map(|(index, &value)| value * Complex::from_polar(1.0, offset * index as f32))
                .collect();
            let fit = correlate_sof(&turned).expect("a full sync word");
            let rotation = header_rotation(&turned, signalling).expect("a rotation");
            assert!((rotation - offset).abs() < 1e-4, "{offset}");
            assert!(fit.coherence > 0.95, "{offset}: {}", fit.coherence);
            let aligned: Vec<Complex<f32>> = turned
                .iter()
                .enumerate()
                .map(|(index, &value)| {
                    value
                        * Complex::from_polar(1.0, -rotation * index as f32)
                        * fit.reference.conj()
                })
                .collect();
            assert_eq!(
                fit_header(&aligned).map(|header| header.signalling),
                Some(signalling),
                "{offset}"
            );
        }
    }

    #[test]
    fn the_whole_header_anchors_the_phase_once_the_signalling_is_known() {
        let signalling = Signalling {
            modcod: 24,
            short: false,
            pilots: true,
        };
        let mut symbols = Vec::new();
        header(signalling, &mut symbols);
        assert!(header_phase(&symbols, signalling).expect("a phase").abs() < 1e-4);
        for turn in [-2.0f32, -0.4, 0.4, 2.0] {
            let turned: Vec<Complex<f32>> = symbols
                .iter()
                .map(|&value| value * Complex::from_polar(1.0, turn))
                .collect();
            let phase = header_phase(&turned, signalling).expect("a phase");
            assert!((phase - turn).abs() < 1e-4, "{turn}: {phase}");
        }
    }

    #[test]
    fn a_clean_header_measures_no_error_and_a_damaged_one_does() {
        let signalling = Signalling {
            modcod: 16,
            short: false,
            pilots: true,
        };
        let mut symbols = Vec::new();
        header(signalling, &mut symbols);
        let (signal, error) = header_quality(&symbols, signalling).expect("a full header");
        assert!((signal - 1.0).abs() < 1e-4, "{signal}");
        assert!(error < 1e-6, "{error}");
        for (index, symbol) in symbols.iter_mut().enumerate() {
            let push = if index % 2 == 0 { 0.1 } else { -0.1 };
            *symbol *= Complex::new(1.0, push);
        }
        let (signal, error) = header_quality(&symbols, signalling).expect("a full header");
        assert!((signal - 1.0).abs() < 1e-4, "{signal}");
        assert!((error - 0.01).abs() < 1e-4, "{error}");
    }

    #[test]
    fn only_modcod_zero_is_a_dummy_frame() {
        for code in 0..4u8 {
            assert!(Signalling::from_code(code).is_dummy(), "code {code}");
        }
        for code in 4..=255u8 {
            assert!(!Signalling::from_code(code).is_dummy(), "code {code}");
        }
        assert_eq!(DUMMY_FRAME, 3_330);
    }

    #[test]
    fn a_pilot_block_starts_after_every_sixteen_slots_of_data() {
        assert_eq!(pilot_block_start(1), 16 * SLOT);
        assert_eq!(pilot_block_start(2), 32 * SLOT + PILOT_LENGTH);
        assert_eq!(pilot_block_start(3), 48 * SLOT + 2 * PILOT_LENGTH);
    }

    #[test]
    fn a_pilot_block_follows_every_sixteen_slots() {
        assert_eq!(pilot_blocks(16), 0);
        assert_eq!(pilot_blocks(17), 1);
        assert_eq!(pilot_blocks(32), 1);
        assert_eq!(pilot_blocks(33), 2);
        assert_eq!(frame_symbols(360, false), HEADER + 360 * SLOT);
        assert_eq!(
            frame_symbols(360, true),
            HEADER + 360 * SLOT + 22 * PILOT_LENGTH
        );
    }
}
