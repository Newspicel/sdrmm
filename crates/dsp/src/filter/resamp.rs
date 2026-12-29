mod clock;
mod prototype;

use clock::{Clock, FREE_PHASES};
use num_complex::Complex;
pub(crate) use prototype::{Prototype, taps_per_phase, upsampling_taps};

use crate::filter::fir::{DelayLine, Isa, StreamFir, plane_interpolated, reversed_branch};

/// Branch lengths round up to this, a whole number of kernel lanes.
const TAP_MULTIPLE: usize = 8;
/// The cutoff of a resampler that keeps the whole band, as a share of the lower rate.
const WHOLE_BAND_CUTOFF: f64 = 0.45;

/// A ratio asked of a resampler whose clock was cut for one ratio, or that is not positive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("this resampler cannot take that ratio")]
pub struct FixedRatio;

#[derive(Clone, Debug)]
pub struct FracResampler {
    rows: Vec<f32>,
    slopes: Vec<f32>,
    taps_per_phase: usize,
    clock: Clock,
    position: usize,
    re: DelayLine<f32>,
    im: DelayLine<f32>,
    decimator: Option<StreamFir<Complex<f32>, f32>>,
    isa: Isa,
}

impl FracResampler {
    #[must_use]
    pub fn new(ratio: f64) -> Self {
        Self::shaped(ratio, None, Prototype::Blackman)
    }

    #[must_use]
    pub fn keeping(ratio: f64, keep: f64) -> Self {
        Self::shaped(ratio, Some(keep), Prototype::Blackman)
    }

    /// [`Self::new`] or, given a band to keep, [`Self::keeping`], cut from a Kaiser prototype that
    /// holds `attenuation_db` beyond half the output rate.
    #[must_use]
    pub fn rejecting(ratio: f64, keep: Option<f64>, attenuation_db: f64) -> Self {
        Self::shaped(ratio, keep, Prototype::Kaiser(attenuation_db))
    }

    /// A resampler to a higher rate that keeps the band to `edge` of the input rate flat and holds
    /// every image of it `attenuation_db` down.
    pub(crate) fn upsampling(ratio: f64, edge: f64, attenuation_db: f64) -> Self {
        assert!(
            ratio.is_finite() && ratio > 1.0,
            "ratio must raise the rate"
        );
        let prototype = Prototype::Kaiser(attenuation_db);
        Self::design(ratio, 0.5, upsampling_taps(edge, prototype), prototype)
    }

    fn shaped(ratio: f64, keep: Option<f64>, prototype: Prototype) -> Self {
        assert!(ratio.is_finite() && ratio > 0.0, "ratio must be positive");
        let full = taps_per_phase(ratio, prototype);
        let whole = || Self::design(ratio, WHOLE_BAND_CUTOFF * ratio.min(1.0), full, prototype);
        let Some(keep) = keep.filter(|&keep| ratio < 1.0 && keep > 0.0 && keep < 1.0) else {
            return whole();
        };
        let taps = prototype.taps(ratio * (1.0 - keep));
        if taps >= full {
            return whole();
        }
        Self::design(ratio, 0.5 * ratio, taps, prototype)
    }

    /// A resampler for a ratio near one that [`Self::set_ratio`] moves while it runs, as a
    /// receiver trims its sample clock to a transmitter's. It keeps the band to `keep` of the
    /// rate; past that it rolls off to half the rate.
    #[must_use]
    pub fn trimmable(keep: f64) -> Self {
        assert!(keep > 0.0 && keep < 1.0, "keep must be a share of the band");
        let edge = 0.5 * keep;
        let taps = Prototype::Blackman.taps(0.5 - edge);
        Self::built(
            Clock::Free {
                step: 1.0,
                fraction: 0.0,
            },
            f64::midpoint(edge, 0.5),
            taps,
            Prototype::Blackman,
        )
    }

    /// Moves a [`Self::trimmable`] resampler to a new output-to-input `ratio` from its next
    /// output on. A resampler on an exact clock keeps the ratio it was cut for.
    pub fn set_ratio(&mut self, ratio: f64) -> Result<(), FixedRatio> {
        match &mut self.clock {
            Clock::Free { step, .. } if ratio.is_finite() && ratio > 0.0 => {
                *step = ratio.recip();
                Ok(())
            }
            _ => Err(FixedRatio),
        }
    }

    fn design(ratio: f64, cutoff: f64, taps: usize, prototype: Prototype) -> Self {
        let clock = Clock::for_ratio(ratio, taps.next_multiple_of(TAP_MULTIPLE));
        Self::built(clock, cutoff, taps, prototype)
    }

    fn built(clock: Clock, cutoff: f64, taps: usize, prototype: Prototype) -> Self {
        let taps_per_phase = taps.next_multiple_of(TAP_MULTIPLE);
        let phases = clock.phases();
        let proto = prototype.lowpass(phases * taps + 1, cutoff / phases as f64);
        let mut rows = vec![0.0f32; (phases + 1) * taps_per_phase];
        for (phase, row) in rows.chunks_exact_mut(taps_per_phase).enumerate() {
            reversed_branch(&proto, phases, phase, &mut row[taps_per_phase - taps..]);
        }
        let slopes = match clock {
            Clock::Exact { .. } => Vec::new(),
            Clock::Free { .. } => rows[taps_per_phase..]
                .iter()
                .zip(&rows)
                .map(|(upper, lower)| upper - lower)
                .collect(),
        };
        let decimator = Self::decimator(&clock, &proto);
        let history = if decimator.is_some() {
            0
        } else {
            taps_per_phase - 1
        };
        Self {
            rows,
            slopes,
            taps_per_phase,
            clock,
            position: taps_per_phase - 1,
            re: DelayLine::new(history, 1, 0),
            im: DelayLine::new(history, 1, 0),
            decimator,
            isa: Isa::detect(),
        }
    }

    /// A one-branch exact clock runs as a plain decimator over the whole prototype, whose
    /// symmetry lets the kernel fold it.
    fn decimator(clock: &Clock, proto: &[f32]) -> Option<StreamFir<Complex<f32>, f32>> {
        match *clock {
            Clock::Exact {
                phases: 1,
                whole,
                rest: 0,
                ..
            } if whole >= 1 && whole <= proto.len() => Some(StreamFir::new(proto, whole)),
            _ => None,
        }
    }

    pub fn reset(&mut self) {
        self.position = self.taps_per_phase - 1;
        self.clock.reset();
        self.re.reset();
        self.im.reset();
        if let Some(decimator) = &mut self.decimator {
            decimator.reset();
        }
    }

    pub fn process(&mut self, input: &[Complex<f32>], out: &mut Vec<Complex<f32>>) {
        if let Some(decimator) = &mut self.decimator {
            decimator.process(input, out);
            return;
        }
        out.clear();
        for chunk in input.chunks(self.re.room()) {
            DelayLine::push_complex_planes(&mut self.re, &mut self.im, chunk);
            match self.clock {
                Clock::Exact { .. } => self.emit_exact(out),
                Clock::Free { .. } => self.emit_free(out),
            }
            let tpp = self.taps_per_phase;
            let consumed = self.position.saturating_sub(tpp - 1).min(self.re.len());
            self.re.consume(consumed);
            self.im.consume(consumed);
            self.position -= consumed;
        }
    }

    fn emit_exact(&mut self, out: &mut Vec<Complex<f32>>) {
        let Clock::Exact {
            phases,
            whole,
            rest,
            phase,
        } = self.clock
        else {
            return;
        };
        let advance = whole * phases + rest;
        let ticks = self.position * phases + phase;
        let count = (self.re.len() * phases)
            .saturating_sub(ticks)
            .div_ceil(advance);
        let first = out.len();
        out.reserve(count);
        let dst = &mut out.spare_capacity_mut()[..count];
        let tpp = self.taps_per_phase;
        let (re, im) = (self.re.rows_from(0), self.im.rows_from(0));
        let bound = re.len().min(im.len());
        let re_ptr = re.as_ptr();
        let im_ptr = im.as_ptr();
        let out_ptr = dst.as_mut_ptr().cast::<Complex<f32>>();
        for lead in 0..phases.min(count) {
            let lead_ticks = ticks + lead * advance;
            let outputs = (count - lead).div_ceil(phases);
            let row = lead_ticks % phases;
            let taps = &self.rows[row * tpp..(row + 1) * tpp];
            let window = lead_ticks / phases + 1 - tpp;
            let last_window = window + (outputs - 1) * advance;
            let last_slot = lead + (outputs - 1) * phases;
            assert!(last_window + tpp <= bound);
            assert!(last_slot < count);
            unsafe {
                self.isa.plane_dot_strided(
                    re_ptr.add(window),
                    im_ptr.add(window),
                    advance,
                    taps,
                    outputs,
                    out_ptr.add(lead),
                    phases,
                );
            }
        }
        unsafe {
            out.set_len(first + count);
        }
        let ticks = ticks + count * advance;
        self.position = ticks / phases;
        self.clock = Clock::Exact {
            phases,
            whole,
            rest,
            phase: ticks % phases,
        };
    }

    fn emit_free(&mut self, out: &mut Vec<Complex<f32>>) {
        let Clock::Free {
            step,
            ref mut fraction,
        } = self.clock
        else {
            return;
        };
        let tpp = self.taps_per_phase;
        let avail = self.re.len();
        if self.position >= avail {
            return;
        }
        let estimate = (((avail - self.position) as f64 / step).ceil() as usize).max(1) + 2;
        out.reserve(estimate);
        let re = self.re.rows_from(0);
        let im = self.im.rows_from(0);
        while self.position < avail {
            let phase = *fraction * FREE_PHASES as f64;
            let row = phase as usize;
            let mu = (phase - row as f64) as f32;
            let taps = row * tpp..(row + 1) * tpp;
            let window = self.position + 1 - tpp;
            out.push(plane_interpolated(
                self.isa,
                &re[window..window + tpp],
                &im[window..window + tpp],
                &self.rows[taps.clone()],
                &self.slopes[taps],
                mu,
            ));
            *fraction += step;
            let advance = *fraction as usize;
            self.position += advance;
            *fraction -= advance as f64;
        }
    }
}

#[cfg(test)]
mod tests;
