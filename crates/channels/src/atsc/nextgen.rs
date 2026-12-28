//! ATSC 3.0 receiver at 6.912 MS/s: bootstrap, Preamble and L1, then the data symbols of
//! every subframe, the selected PLP's cells to transport stream packets.

mod coarse;
pub mod equalize;
mod l1;
mod plan;
mod plp;
mod report;
mod stream;
mod symbols;
pub mod sync;

use std::{f64::consts::TAU, fmt};

use num_complex::Complex32;
use sdrmm_dsp::math::fft::Transform;
use sdrmm_modem::{
    atsc3::{
        FftSize,
        bootstrap::{BootstrapError, PreambleStructure, ShiftDetector, SystemBandwidth, Version},
        frame::{LayoutError, PreambleLayout, PreambleSpec},
        frequency::{FrequencyInterleaver, InterleaveError},
        l1fec::{self, L1Mode},
        signalling::{self, L1Basic, Papr},
        time::TimeError,
    },
    dvb::PACKET,
};

use self::{
    coarse::CoarseFrequency,
    equalize::{Equalizer, Grid, MAX_FFT},
    l1::L1Reader,
    plan::Plan,
    plp::PlpPath,
    stream::Stream,
    sync::{BootstrapSearch, PART_A, SYMBOL, SYMBOLS},
};

/// The `bsr_coefficient` of a 6 MHz channel at 6.912 MS/s.
const COEFFICIENT: u8 = 2;
/// The most data cells one symbol carries.
const MAX_CELLS: usize = 27_649;
/// The most Preamble symbols.
const MAX_PREAMBLE: usize = 8;
/// Samples before a frame's expected end the next bootstrap search starts, for a frame
/// that ends early by a timing drift.
const SEARCH_LEAD: u64 = 4_096;
/// The longest symbol: 32K with the longest guard and excess samples to spare.
const LONGEST_SYMBOL: usize = MAX_FFT + 4_864 + 8_192;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    Bootstrap(BootstrapError),
    Layout(LayoutError),
    Interleave(InterleaveError),
    L1Fec(l1fec::L1Error),
    Signalling(signalling::L1Error),
    Time(TimeError),
    Unsupported(&'static str),
    Tables,
    Length,
    NonFinite,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bootstrap(error) => write!(f, "bootstrap: {error}"),
            Self::Layout(error) => write!(f, "frame: {error}"),
            Self::Interleave(error) => write!(f, "frequency interleaver: {error}"),
            Self::L1Fec(error) => write!(f, "L1 FEC: {error}"),
            Self::Signalling(error) => write!(f, "L1: {error}"),
            Self::Time(error) => write!(f, "{error}"),
            Self::Unsupported(what) => write!(f, "{what} not supported"),
            Self::Tables => f.write_str("code tables inconsistent"),
            Self::Length => f.write_str("cell counts disagree"),
            Self::NonFinite => f.write_str("input not finite"),
        }
    }
}

impl std::error::Error for DecodeError {}

#[derive(Clone, Copy, Debug)]
enum State {
    Search,
    Bootstrap {
        start: u64,
    },
    Preamble {
        next: u64,
        structure: PreambleStructure,
        symbol: usize,
    },
    Subframe {
        next: u64,
        subframe: usize,
        symbol: usize,
        cell: usize,
    },
}

/// The per symbol work buffers, sized once for the largest symbol.
struct Buffers {
    window: Vec<Complex32>,
    bootstrap: Vec<Complex32>,
    carriers: Vec<Complex32>,
    carrier_csi: Vec<f32>,
    cells: Vec<Complex32>,
    csi: Vec<f32>,
    preamble: Vec<Complex32>,
    preamble_csi: Vec<f32>,
}

impl Buffers {
    fn new() -> Self {
        Self {
            window: vec![Complex32::ZERO; MAX_FFT],
            bootstrap: vec![Complex32::ZERO; SYMBOLS * SYMBOL],
            carriers: vec![Complex32::ZERO; MAX_CELLS],
            carrier_csi: vec![0.0; MAX_CELLS],
            cells: vec![Complex32::ZERO; MAX_CELLS],
            csi: vec![0.0; MAX_CELLS],
            preamble: Vec::with_capacity(MAX_PREAMBLE * MAX_CELLS),
            preamble_csi: Vec::with_capacity(MAX_PREAMBLE * MAX_CELLS),
        }
    }
}

/// One FFT size's transform and frequency interleaver.
struct Size {
    transform: Transform<f32>,
    interleaver: FrequencyInterleaver,
}

pub struct Receiver {
    stream: Stream,
    search: BootstrapSearch,
    detector: ShiftDetector,
    coarse: CoarseFrequency,
    sizes: [Size; 3],
    buffers: Buffers,
    equalizer: Equalizer,
    l1: L1Reader,
    basic: Option<L1Basic>,
    first_symbol: PreambleLayout,
    preamble: PreambleLayout,
    plan: Plan,
    plp: PlpPath,
    state: State,
    locked: bool,
    frames: u32,
    errors: u32,
    last_error: Option<DecodeError>,
}

impl Receiver {
    /// `beside` runs the error correction on a thread of its own.
    pub fn new(plp: Option<u8>, beside: bool) -> Result<Self, DecodeError> {
        let size = |fft: FftSize| Size {
            transform: Transform::forward(fft.points()),
            interleaver: FrequencyInterleaver::new(fft),
        };
        Ok(Self {
            stream: Stream::new(2 * LONGEST_SYMBOL + BootstrapSearch::LOOKBACK),
            search: BootstrapSearch::new(),
            detector: ShiftDetector::new(Version::ATSC3, COEFFICIENT)
                .map_err(DecodeError::Bootstrap)?,
            coarse: CoarseFrequency::new().map_err(DecodeError::Bootstrap)?,
            sizes: [size(FftSize::K8), size(FftSize::K16), size(FftSize::K32)],
            buffers: Buffers::new(),
            equalizer: Equalizer::new(),
            l1: L1Reader::new()?,
            basic: None,
            first_symbol: PreambleLayout::reserved(),
            preamble: PreambleLayout::reserved(),
            plan: Plan::new(),
            plp: PlpPath::new(plp, beside)?,
            state: State::Search,
            locked: false,
            frames: 0,
            errors: 0,
            last_error: None,
        })
    }

    pub fn select(&mut self, plp: Option<u8>) {
        self.plp.select(plp);
    }

    pub fn reset(&mut self) {
        self.stream.reset();
        self.search.reset(self.stream.end());
        self.equalizer.forget();
        self.plp.reset();
        self.state = State::Search;
        self.locked = false;
    }

    /// Resets for another signal, dropping what the last one still had in decoding.
    pub fn restart(&mut self) {
        self.reset();
        self.plp.restart();
    }

    /// Hands out what is still in decoding, as the input ends.
    pub fn finish(&mut self, packets: &mut Vec<[u8; PACKET]>) {
        self.plp.finish();
        self.plp.drain(packets);
    }

    #[must_use]
    pub const fn locked(&self) -> bool {
        self.locked
    }

    pub fn push(&mut self, iq: &[Complex32], packets: &mut Vec<[u8; PACKET]>) {
        if iq.iter().any(|sample| !sample.norm_sqr().is_finite()) {
            self.fail(DecodeError::NonFinite);
            self.reset();
            return;
        }
        self.plp.drain(packets);
        let mut rest = iq;
        while !rest.is_empty() {
            let taken = self.stream.extend(rest);
            rest = &rest[taken..];
            while self.step(packets) {}
            self.stream.release(self.keep_from());
            if taken == 0 && self.stream.extend(rest) == 0 {
                self.fail(DecodeError::Length);
                self.reset();
            }
        }
    }

    /// The oldest stream position the current state may still read.
    fn keep_from(&self) -> u64 {
        match self.state {
            State::Search => self
                .search
                .position()
                .saturating_sub(BootstrapSearch::LOOKBACK as u64),
            State::Bootstrap { start } => start,
            State::Preamble { next, .. } | State::Subframe { next, .. } => {
                next.saturating_sub(SEARCH_LEAD)
            }
        }
    }

    /// Takes one step; false when it waits for samples.
    fn step(&mut self, packets: &mut Vec<[u8; PACKET]>) -> bool {
        let outcome = match self.state {
            State::Search => Ok(self.hunt()),
            State::Bootstrap { start } => self.bootstrap(start),
            State::Preamble {
                next,
                structure,
                symbol,
            } => self.preamble_symbol(next, structure, symbol),
            State::Subframe {
                next,
                subframe,
                symbol,
                cell,
            } => self.data_symbol(next, subframe, symbol, cell, packets),
        };
        outcome.unwrap_or_else(|error| {
            self.fail(error);
            let restart = match self.state {
                State::Bootstrap { start } => start + 1,
                State::Preamble { next, .. } | State::Subframe { next, .. } => next,
                State::Search => self.search.position(),
            };
            self.search.reset(restart.max(self.stream.origin()));
            self.plp.reset();
            self.state = State::Search;
            true
        })
    }

    fn fail(&mut self, error: DecodeError) {
        self.errors = self.errors.wrapping_add(1);
        self.last_error = Some(error);
        self.locked = false;
    }

    fn hunt(&mut self) -> bool {
        if self.search.position() < self.stream.origin() {
            self.search.reset(self.stream.origin());
        }
        let Some(found) = self.search.push(self.stream.from(self.search.position())) else {
            return false;
        };
        self.stream.retune(found.start, f64::from(found.frequency));
        self.state = State::Bootstrap { start: found.start };
        true
    }

    fn bootstrap(&mut self, start: u64) -> Result<bool, DecodeError> {
        if !self.stream.window(start, &mut self.buffers.bootstrap) {
            return Ok(false);
        }
        let shift = self
            .coarse
            .offset(&self.buffers.bootstrap[..SYMBOL])
            .unwrap_or(0);
        if shift != 0 {
            let frequency = self.stream.frequency() + TAU * shift as f64 / PART_A as f64;
            self.stream.retune(start, frequency);
            self.stream.window(start, &mut self.buffers.bootstrap);
        }
        let decoded = self
            .detector
            .decode(&self.buffers.bootstrap)
            .map_err(DecodeError::Bootstrap)?;
        let signalling = decoded.signalling;
        if signalling.bsr_coefficient != COEFFICIENT
            || signalling.system_bandwidth != SystemBandwidth::Mhz6
        {
            return Err(DecodeError::Unsupported("channel other than 6 MHz"));
        }
        let structure = signalling
            .preamble()
            .ok_or(DecodeError::Unsupported("preamble structure"))?;
        self.buffers.preamble.clear();
        self.buffers.preamble_csi.clear();
        self.state = State::Preamble {
            next: start + (SYMBOLS * SYMBOL) as u64,
            structure,
            symbol: 0,
        };
        Ok(true)
    }
}

/// How far before the end of the guard interval each FFT window opens, so an early echo or
/// a timing drift stays inside the guard.
const fn backoff(guard: usize) -> usize {
    guard / 4
}

const fn size_index(fft: FftSize) -> usize {
    match fft {
        FftSize::K8 => 0,
        FftSize::K16 => 1,
        FftSize::K32 => 2,
    }
}

fn basic_mode(structure: PreambleStructure) -> Result<L1Mode, DecodeError> {
    L1Mode::from_signalled(structure.l1_basic_mode.saturating_sub(1))
        .ok_or(DecodeError::Unsupported("L1-Basic mode"))
}

fn preamble_spec(structure: PreambleStructure, basic: Option<&L1Basic>) -> PreambleSpec {
    PreambleSpec {
        config: structure.config,
        symbols: basic.map_or(1, |basic| usize::from(basic.preamble_symbols)),
        reduction: basic.map_or(0, |basic| basic.preamble_reduced_carriers),
        tone_reservation: basic
            .is_some_and(|basic| matches!(basic.papr, Papr::ToneReservation | Papr::Both)),
    }
}

#[cfg(test)]
mod tests;
