//! A/322 6.3 constellations: QPSK, the quadrant-symmetric 2D non-uniform 16, 64 and 256QAM and
//! the separable 1D non-uniform 1024 and 4096QAM of annex C, with a mapper, an exact max-log
//! soft demapper and a hard decision.
//!
//! Soft bits follow the LDPC decoder's sign: `ln P(0) / P(1)`, positive for a 0 bit. The annex C
//! positions are used as tabulated; each table already has unit mean power to four decimals.

mod axis;
mod quadrant;
#[expect(
    clippy::approx_constant,
    reason = "annex C positions that happen to sit near named constants"
)]
mod tables;
#[cfg(test)]
mod tests;

use std::{
    error::Error,
    f32::consts::FRAC_1_SQRT_2,
    fmt,
    sync::{Arc, OnceLock},
};

use num_complex::Complex;

use super::{CodeRate, Modulation, interleave::BitInterleaver};
use axis::Axis;
use quadrant::Quadrant;

/// The widest label, 4096QAM.
pub const MAX_BITS: usize = 12;

/// One cache slot per constellation and code rate.
const SLOTS: usize = 6 * 12;

static SHARED: [OnceLock<Arc<Constellation>>; SLOTS] = [const { OnceLock::new() }; SLOTS];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConstellationError {
    Length {
        expected: usize,
        got: usize,
    },
    /// The bit interleaver was built for another constellation.
    Modulation,
}

impl fmt::Display for ConstellationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Length { expected, got } => write!(f, "expected {expected} values, got {got}"),
            Self::Modulation => write!(f, "interleaver and constellation differ in modulation"),
        }
    }
}

impl Error for ConstellationError {}

/// One constellation at one code rate: its points by label and the demapper that inverts them.
#[derive(Clone, Debug, PartialEq)]
pub struct Constellation {
    modulation: Modulation,
    rate: CodeRate,
    points: Box<[Complex<f32>]>,
    shape: Shape,
}

#[derive(Clone, Debug, PartialEq)]
enum Shape {
    Quadrant(Quadrant),
    Axes(Axis),
}

impl Constellation {
    #[must_use]
    pub fn new(modulation: Modulation, rate: CodeRate) -> Self {
        let shape = match modulation {
            Modulation::Qpsk => Shape::Quadrant(Quadrant::new(&[[FRAC_1_SQRT_2; 2]])),
            Modulation::Qam16 => Shape::Quadrant(Quadrant::new(&tables::QAM16[rate as usize])),
            Modulation::Qam64 => Shape::Quadrant(Quadrant::new(&tables::QAM64[rate as usize])),
            Modulation::Qam256 => Shape::Quadrant(Quadrant::new(&tables::QAM256[rate as usize])),
            Modulation::Qam1024 => Shape::Axes(Axis::new(&tables::QAM1024[rate as usize])),
            Modulation::Qam4096 => Shape::Axes(Axis::new(&tables::QAM4096[rate as usize])),
        };
        let points = (0..1u16 << modulation.bits())
            .map(|word| match &shape {
                Shape::Quadrant(q) => q.point(word),
                Shape::Axes(a) => a.point(word),
            })
            .collect();
        Self {
            modulation,
            rate,
            points,
            shape,
        }
    }

    /// The constellation built once per process and shared.
    #[must_use]
    pub fn shared(modulation: Modulation, rate: CodeRate) -> Arc<Self> {
        let build = || Arc::new(Self::new(modulation, rate));
        match SHARED.get(modulation as usize * 12 + rate as usize) {
            Some(cell) => Arc::clone(cell.get_or_init(build)),
            None => build(),
        }
    }

    #[must_use]
    pub fn modulation(&self) -> Modulation {
        self.modulation
    }

    #[must_use]
    pub fn rate(&self) -> CodeRate {
        self.rate
    }

    #[must_use]
    pub fn bits(&self) -> usize {
        self.modulation.bits()
    }

    /// Every point, indexed by its label `(y_0 .. y_eta-1)` read with `y_0` as MSB.
    #[must_use]
    pub fn points(&self) -> &[Complex<f32>] {
        &self.points
    }

    #[must_use]
    pub fn point(&self, label: u16) -> Complex<f32> {
        self.points[usize::from(label) & (self.points.len() - 1)]
    }

    /// Maps bits, `bits()` per cell and `y_0` first, to cells.
    pub fn map(&self, bits: &[bool], cells: &mut [Complex<f32>]) -> Result<(), ConstellationError> {
        let width = self.bits();
        check(bits.len(), cells.len() * width)?;
        for (cell, word) in cells.iter_mut().zip(bits.chunks_exact(width)) {
            let label = word.iter().fold(0u16, |l, &b| l << 1 | u16::from(b));
            *cell = self.point(label);
        }
        Ok(())
    }

    /// The label of the point nearest `cell`.
    #[must_use]
    pub fn nearest(&self, cell: Complex<f32>) -> u16 {
        match &self.shape {
            Shape::Quadrant(q) => q.nearest(cell),
            Shape::Axes(a) => a.nearest(cell),
        }
    }

    #[must_use]
    pub fn nearest_point(&self, cell: Complex<f32>) -> Complex<f32> {
        self.point(self.nearest(cell))
    }

    /// Max-log soft bits of one equalized cell in label order, the first `bits()` used.
    /// `precision` is the inverse noise variance `|h|^2 / N0` of the cell; a cell or precision
    /// that is not finite gives erasures.
    #[must_use]
    pub fn soft(&self, cell: Complex<f32>, precision: f32) -> [f32; MAX_BITS] {
        let mut out = [0.0; MAX_BITS];
        if !(cell.re.is_finite() && cell.im.is_finite() && precision.is_finite()) {
            return out;
        }
        match &self.shape {
            Shape::Quadrant(q) => q.soft(cell, &mut out),
            Shape::Axes(a) => a.soft(cell, &mut out),
        }
        for llr in &mut out {
            *llr *= precision;
        }
        out
    }

    /// Soft bits of consecutive cells, in transmitted order.
    pub fn soft_cells(
        &self,
        cells: &[Complex<f32>],
        precision: f32,
        llrs: &mut [f32],
    ) -> Result<(), ConstellationError> {
        let width = self.bits();
        check(llrs.len(), cells.len() * width)?;
        for (&cell, out) in cells.iter().zip(llrs.chunks_exact_mut(width)) {
            out.copy_from_slice(&self.soft(cell, precision)[..width]);
        }
        Ok(())
    }

    /// Demaps one FEC frame of cells straight into code word order, the bit deinterleaver
    /// folded into the store.
    pub fn soft_frame(
        &self,
        cells: &[Complex<f32>],
        precision: f32,
        interleaver: &BitInterleaver,
        codeword: &mut [f32],
    ) -> Result<(), ConstellationError> {
        self.check_frame(cells.len(), interleaver, codeword.len())?;
        self.scatter(cells, |_| precision, interleaver, codeword);
        Ok(())
    }

    /// As [`Self::soft_frame`], each cell with its own precision.
    pub fn soft_frame_weighted(
        &self,
        cells: &[Complex<f32>],
        precisions: &[f32],
        interleaver: &BitInterleaver,
        codeword: &mut [f32],
    ) -> Result<(), ConstellationError> {
        self.check_frame(cells.len(), interleaver, codeword.len())?;
        check(precisions.len(), cells.len())?;
        self.scatter(cells, |s| precisions[s], interleaver, codeword);
        Ok(())
    }

    fn check_frame(
        &self,
        cells: usize,
        interleaver: &BitInterleaver,
        bits: usize,
    ) -> Result<(), ConstellationError> {
        if interleaver.modulation() != self.modulation {
            return Err(ConstellationError::Modulation);
        }
        check(cells, interleaver.cells())?;
        check(bits, interleaver.len())
    }

    fn scatter(
        &self,
        cells: &[Complex<f32>],
        precision: impl Fn(usize) -> f32,
        interleaver: &BitInterleaver,
        codeword: &mut [f32],
    ) {
        let width = self.bits();
        let targets = interleaver.sources().chunks_exact(width);
        for (s, (&cell, targets)) in cells.iter().zip(targets).enumerate() {
            let llrs = self.soft(cell, precision(s));
            for (&target, &llr) in targets.iter().zip(&llrs) {
                codeword[usize::from(target)] = llr;
            }
        }
    }
}

fn check(got: usize, expected: usize) -> Result<(), ConstellationError> {
    if got == expected {
        Ok(())
    } else {
        Err(ConstellationError::Length { expected, got })
    }
}

/// The soft bit from the nearest distances with the bit at 0 and at 1.
fn llr(zero: f32, one: f32) -> f32 {
    one - zero
}

/// The soft sign bit of one axis: 0 for the side `x` lies on, `near` away, 1 for the other
/// side, `far` away.
fn signed(x: f32, near: f32, far: f32) -> f32 {
    if x >= 0.0 {
        llr(near, far)
    } else {
        llr(far, near)
    }
}
