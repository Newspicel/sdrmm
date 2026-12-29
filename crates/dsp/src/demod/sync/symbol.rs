use std::f64::consts::{FRAC_1_SQRT_2, TAU};

use num_complex::Complex;

use super::{
    acquisition::{Acquisition, symbol_peak, symbol_peak_real},
    decisions::Decisions,
    farrow::{farrow, farrow_real},
};
use crate::demod::pll::loop_gains;

const ZERO: Complex<f32> = Complex::new(0.0, 0.0);
const TRACKING_RANGE: f64 = 0.05;
const FREE_RUN_MEMORY_SYMBOLS: f64 = 1024.0;
const INV_FREE_RUN_MEMORY: f64 = 1.0 / FREE_RUN_MEMORY_SYMBOLS;
const INV_TAU: f64 = 1.0 / TAU;
const SYMMETRY_TOLERANCE: f64 = 0.15;
/// The most samples the loop keeps between blocks while it tracks.
const TAIL: usize = 8;

/// A sample the timing loop runs on: complex baseband or one real rail. Each kind keeps its own
/// buffer so neither pays for the other's width.
trait Sample: Copy {
    fn interpolate(window: &[Self], mu: f32) -> Self;
    fn symbol_peak(window: &[Self], sps: f64) -> Option<f64>;
    fn iq(self) -> Complex<f32>;
    fn buffer(sync: &SymbolSync) -> &Vec<Self>;
    fn buffer_mut(sync: &mut SymbolSync) -> &mut Vec<Self>;
}

impl Sample for Complex<f32> {
    #[inline(always)]
    fn interpolate(window: &[Self], mu: f32) -> Self {
        farrow(window, mu)
    }

    fn symbol_peak(window: &[Self], sps: f64) -> Option<f64> {
        symbol_peak(window, sps)
    }

    #[inline(always)]
    fn iq(self) -> Complex<f32> {
        self
    }

    fn buffer(sync: &SymbolSync) -> &Vec<Self> {
        &sync.buf
    }

    fn buffer_mut(sync: &mut SymbolSync) -> &mut Vec<Self> {
        &mut sync.buf
    }
}

impl Sample for f32 {
    #[inline(always)]
    fn interpolate(window: &[Self], mu: f32) -> Self {
        farrow_real(window, mu)
    }

    fn symbol_peak(window: &[Self], sps: f64) -> Option<f64> {
        symbol_peak_real(window, sps)
    }

    #[inline(always)]
    fn iq(self) -> Complex<f32> {
        Complex::new(self, 0.0)
    }

    fn buffer(sync: &SymbolSync) -> &Vec<Self> {
        &sync.real_buf
    }

    fn buffer_mut(sync: &mut SymbolSync) -> &mut Vec<Self> {
        &mut sync.real_buf
    }
}

pub struct SymbolSync {
    nominal_sps: f64,
    min_sps: f64,
    max_sps: f64,
    sps: f64,
    free_run_sps: f64,
    step: f64,
    alpha_sps: f64,
    beta_sps: f64,
    pos: usize,
    frac: f64,
    consumed: usize,
    buf: Vec<Complex<f32>>,
    real_buf: Vec<f32>,
    at_symbol: bool,
    prev_symbol: Complex<f32>,
    mid: Complex<f32>,
    primed: bool,
    decisions: Option<Decisions>,
    acquisition: Option<Acquisition>,
}

impl SymbolSync {
    #[must_use]
    pub fn new(sps: f64, loop_bw: f64) -> Self {
        assert!(
            sps.is_finite() && sps >= 2.0,
            "sps must be at least 2 samples per symbol"
        );
        assert!(
            loop_bw.is_finite() && loop_bw > 0.0 && loop_bw < 1.0,
            "loop_bw must be in (0, 1) cycles per symbol"
        );
        let (alpha, beta) = loop_gains(loop_bw, FRAC_1_SQRT_2);
        let mut sync = Self {
            nominal_sps: sps,
            min_sps: sps * (1.0 - TRACKING_RANGE),
            max_sps: sps * (1.0 + TRACKING_RANGE),
            sps,
            free_run_sps: sps,
            step: sps,
            alpha_sps: alpha * sps,
            beta_sps: beta * sps,
            pos: 0,
            frac: 0.0,
            consumed: 0,
            buf: Vec::with_capacity(TAIL),
            real_buf: Vec::with_capacity(TAIL),
            at_symbol: true,
            prev_symbol: ZERO,
            mid: ZERO,
            primed: false,
            decisions: None,
            acquisition: None,
        };
        sync.reset();
        sync
    }

    #[must_use]
    pub fn with_levels(mut self, levels: &[f32]) -> Self {
        self.decisions = Some(Decisions::new(levels));
        self
    }

    /// Estimates the timing of each burst from its first `symbols` symbols before tracking it.
    /// Symbols of a burst come out once that many have arrived, or when a held run ends it
    /// first.
    #[must_use]
    pub fn with_acquisition(mut self, symbols: usize) -> Self {
        self.acquisition = Some(Acquisition::new(symbols, self.nominal_sps));
        self
    }

    /// Holds room for blocks of up to `block` samples of either kind while a burst is
    /// acquired, so the first one grows nothing. Call it once the acquisition is set.
    #[must_use]
    pub fn holding(mut self, block: usize) -> Self {
        self.hold(block);
        self
    }

    /// [`Self::holding`] on a loop already in place.
    pub fn hold(&mut self, block: usize) {
        let waiting = self.acquisition.map_or(0, |a| a.span + a.reach + block);
        self.buf.reserve(waiting);
        self.real_buf.reserve(waiting);
    }

    pub fn process(&mut self, input: &[Complex<f32>], out: &mut Vec<Complex<f32>>) {
        self.run(input, false, collect(out));
    }

    pub fn process_held(&mut self, input: &[Complex<f32>], out: &mut Vec<Complex<f32>>) {
        self.run(input, true, collect(out));
    }

    pub fn process_real(&mut self, input: &[f32], out: &mut Vec<f32>) {
        self.run(input, false, collect(out));
    }

    pub fn process_real_held(&mut self, input: &[f32], out: &mut Vec<f32>) {
        self.run(input, true, collect(out));
    }

    pub fn process_steered(
        &mut self,
        input: &[Complex<f32>],
        mut steer: impl FnMut(Complex<f32>) -> Option<f64>,
    ) {
        self.run(
            input,
            false,
            |y, at_symbol| {
                if at_symbol { steer(y) } else { None }
            },
        );
    }

    pub fn process_spaced(
        &mut self,
        input: &[Complex<f32>],
        steer: impl FnMut(Complex<f32>, bool) -> Option<f64>,
    ) {
        self.run(input, false, steer);
    }

    #[must_use]
    pub fn sps(&self) -> f64 {
        self.sps
    }

    pub fn reset(&mut self) {
        self.sps = self.nominal_sps;
        self.free_run_sps = self.nominal_sps;
        self.step = self.nominal_sps;
        self.pos = 1;
        self.frac = 0.0;
        self.consumed = 0;
        self.buf.clear();
        self.real_buf.clear();
        self.at_symbol = true;
        self.prev_symbol = ZERO;
        self.mid = ZERO;
        self.primed = false;
        if let Some(decisions) = &mut self.decisions {
            decisions.reset();
        }
        if let Some(acquisition) = &mut self.acquisition {
            acquisition.armed = true;
        }
    }

    fn run<T: Sample>(
        &mut self,
        input: &[T],
        hold: bool,
        mut on_sample: impl FnMut(T, bool) -> Option<f64>,
    ) {
        if hold {
            self.acquire_short_burst::<T>();
            self.step_through_buf(false, &mut on_sample);
        }
        if let Some(acquisition) = &mut self.acquisition {
            acquisition.armed |= hold;
        }
        let needs_acquire = self.acquisition.is_some_and(|a| a.armed && !hold);
        if needs_acquire {
            T::buffer_mut(self).extend_from_slice(input);
            let span = self.acquisition.map_or(0, |a| a.span);
            if self.ahead::<T>() < span {
                return;
            }
            self.acquire::<T>(span);
            self.step_through_buf(hold, &mut on_sample);
            self.drain_buf::<T>();
            return;
        }
        self.step_through_split(input, hold, &mut on_sample);
        self.retain_tail(input);
    }

    /// Times a burst that ended before the span filled over what arrived of it, so it does not
    /// come out on the clock the last burst left.
    fn acquire_short_burst<T: Sample>(&mut self) {
        let ahead = self.ahead::<T>();
        if self.acquisition.is_some_and(|a| a.times_short_burst(ahead)) {
            self.acquire::<T>(ahead);
        }
    }

    fn drain_buf<T: Sample>(&mut self) {
        let reach = self.acquisition.map_or(0, |a| a.reach);
        let drain = (self.pos - 1)
            .saturating_sub(reach)
            .saturating_sub(self.consumed)
            .min(T::buffer(self).len());
        T::buffer_mut(self).drain(..drain);
        self.consumed += drain;
    }

    fn retain_tail<T: Sample>(&mut self, input: &[T]) {
        let reach = self.acquisition.map_or(0, |a| a.reach);
        let keep_from = (self.pos - 1).saturating_sub(reach);
        let buf_len = T::buffer(self).len();
        let split = self.consumed + buf_len;
        if keep_from >= split {
            let skip = (keep_from - split).min(input.len());
            let buf = T::buffer_mut(self);
            buf.clear();
            buf.extend_from_slice(&input[skip..]);
            self.consumed = split + skip;
        } else {
            let drain = keep_from.saturating_sub(self.consumed).min(buf_len);
            let buf = T::buffer_mut(self);
            buf.drain(..drain);
            buf.extend_from_slice(input);
            self.consumed += drain;
        }
    }

    fn ahead<T: Sample>(&self) -> usize {
        (self.consumed + T::buffer(self).len()).saturating_sub(self.pos)
    }

    /// Moves the next symbol onto the nearest peak of the symbol-rate line over the `span`
    /// samples ahead. The rate starts over from the long-run one: whatever a noisy last burst
    /// left in the loop says nothing about this one's clock.
    fn acquire<T: Sample>(&mut self, span: usize) {
        if let Some(acquisition) = &mut self.acquisition {
            acquisition.armed = false;
        }
        let start = self.pos - self.consumed;
        let buf = T::buffer(self);
        let window = &buf[start..(start + span).min(buf.len())];
        let Some(peak) = T::symbol_peak(window, self.sps) else {
            return;
        };
        self.apply_peak(peak, start);
    }

    fn apply_peak(&mut self, peak: f64, start: usize) {
        let next = if self.at_symbol {
            self.frac
        } else {
            self.frac + 0.5 * self.step
        };
        let mut at = peak + ((next - peak) / self.sps).round() * self.sps;
        let earliest = 1.0 - start as f64;
        if at < earliest {
            at += self.sps;
        }
        let whole = at.floor();
        self.pos = self.pos.saturating_add_signed(whole as isize);
        self.frac = at - whole;
        self.at_symbol = true;
        self.primed = false;
        self.sps = self.free_run_sps;
        self.step = self.sps;
    }

    fn step_through_buf<T: Sample>(
        &mut self,
        hold: bool,
        on_sample: &mut impl FnMut(T, bool) -> Option<f64>,
    ) {
        while self.pos + 3 <= self.consumed + T::buffer(self).len() {
            let base = self.pos - self.consumed;
            let y = T::interpolate(&T::buffer(self)[base - 1..base + 3], self.frac as f32);
            self.consume_sample(y, hold, on_sample);
        }
    }

    /// The sample at buffer index `base`, its window reaching from the buffer into `input`.
    #[inline(always)]
    fn interpolate_across<T: Sample>(&self, base: usize, input: &[T]) -> T {
        let buf = T::buffer(self);
        if base + 3 <= buf.len() {
            return T::interpolate(&buf[base - 1..base + 3], self.frac as f32);
        }
        let w: [T; 4] = std::array::from_fn(|k| {
            let at = base - 1 + k;
            if at < buf.len() {
                buf[at]
            } else {
                input[at - buf.len()]
            }
        });
        T::interpolate(&w, self.frac as f32)
    }

    fn step_through_split<T: Sample>(
        &mut self,
        input: &[T],
        hold: bool,
        on_sample: &mut impl FnMut(T, bool) -> Option<f64>,
    ) {
        let split = self.consumed + T::buffer(self).len();
        let total = split + input.len();
        while self.pos <= split && self.pos + 3 <= total {
            let y = self.interpolate_across(self.pos - self.consumed, input);
            self.consume_sample(y, hold, on_sample);
        }
        if hold {
            while self.pos + 3 <= total {
                let y = self.interpolate_input(input, split);
                self.consume_sample(y, true, on_sample);
            }
            return;
        }
        if (!self.at_symbol || !self.primed) && self.pos + 3 <= total {
            let y = self.interpolate_input(input, split);
            self.consume_sample(y, false, on_sample);
        }
        if !self.at_symbol && self.pos + 3 <= total {
            let y = self.interpolate_input(input, split);
            self.consume_sample(y, false, on_sample);
        }
        self.track_through_input(input, split, on_sample);
    }

    #[inline(always)]
    fn interpolate_input<T: Sample>(&self, input: &[T], split: usize) -> T {
        let idx = self.pos - split;
        T::interpolate(&input[idx - 1..idx + 3], self.frac as f32)
    }

    /// The steady loop over `input` once the next sample is a primed symbol: symbol and
    /// midpoint in turn, without the per-sample branching of [`Self::consume_sample`].
    #[inline(always)]
    fn track_through_input<T: Sample>(
        &mut self,
        input: &[T],
        split: usize,
        on_sample: &mut impl FnMut(T, bool) -> Option<f64>,
    ) {
        let total = split + input.len();
        if self.decisions.is_none() {
            const SYMMETRY_DOT: f64 =
                -(1.0 - SYMMETRY_TOLERANCE) / (2.0 * (1.0 + SYMMETRY_TOLERANCE));
            let mut pos = self.pos;
            let mut frac = self.frac;
            let mut sps = self.sps;
            let mut free_run_sps = self.free_run_sps;
            let mut step = self.step;
            let mut prev_symbol = self.prev_symbol;
            let mut mid = self.mid;
            let min_sps = self.min_sps;
            let max_sps = self.max_sps;
            let alpha_sps = self.alpha_sps;
            let beta_sps = self.beta_sps;
            while pos + 3 <= total {
                let idx = pos - split;
                let y = T::interpolate(&input[idx - 1..idx + 3], frac as f32);
                let yq = y.iq();
                let err = if let Some(err) = on_sample(y, true) {
                    Some(err)
                } else {
                    let before = prev_symbol.norm_sqr();
                    let after = yq.norm_sqr();
                    if before <= 0.0 || after <= 0.0 {
                        step = free_run_sps;
                        None
                    } else {
                        let dot = f64::from(prev_symbol.re * yq.re + prev_symbol.im * yq.im);
                        let power = f64::from(before) + f64::from(after);
                        if dot <= SYMMETRY_DOT * power {
                            let raw = ((yq - prev_symbol) * mid.conj()).re;
                            Some(f64::from(raw) * (INV_TAU / (0.5 * power)))
                        } else {
                            step = sps;
                            None
                        }
                    }
                };
                if let Some(err) = err {
                    if err.is_finite() {
                        let err = err.clamp(-0.5, 0.5);
                        sps = (sps - beta_sps * err).clamp(min_sps, max_sps);
                        free_run_sps += (sps - free_run_sps) * INV_FREE_RUN_MEMORY;
                        step = sps - alpha_sps * err;
                    } else {
                        step = free_run_sps;
                    }
                }
                prev_symbol = yq;
                frac += 0.5 * step;
                let whole = frac as usize;
                frac -= whole as f64;
                pos += whole;
                if pos + 3 > total {
                    self.at_symbol = false;
                    break;
                }
                let idx = pos - split;
                let m = T::interpolate(&input[idx - 1..idx + 3], frac as f32);
                mid = m.iq();
                let _ = on_sample(m, false);
                frac += 0.5 * step;
                let whole = frac as usize;
                frac -= whole as f64;
                pos += whole;
            }
            self.pos = pos;
            self.frac = frac;
            self.sps = sps;
            self.free_run_sps = free_run_sps;
            self.step = step;
            self.prev_symbol = prev_symbol;
            self.mid = mid;
            return;
        }
        while self.pos + 3 <= total {
            let y = self.interpolate_input(input, split);
            if let Some(err) = on_sample(y, true) {
                self.steer(err);
            } else {
                self.retime(y.iq());
            }
            self.prev_symbol = y.iq();
            self.advance();
            if self.pos + 3 > total {
                self.at_symbol = false;
                break;
            }
            let m = self.interpolate_input(input, split);
            self.mid = m.iq();
            let _ = on_sample(m, false);
            self.advance();
        }
    }

    #[inline(always)]
    fn consume_sample<T: Sample>(
        &mut self,
        y: T,
        hold: bool,
        on_sample: &mut impl FnMut(T, bool) -> Option<f64>,
    ) {
        if self.at_symbol {
            let steered = on_sample(y, true);
            if hold {
                self.step = self.free_run_sps;
                if let Some(decisions) = &mut self.decisions {
                    decisions.hold();
                }
            } else if let Some(err) = steered.filter(|_| self.primed) {
                self.steer(err);
            } else if self.primed {
                self.retime(y.iq());
            }
            self.prev_symbol = y.iq();
            self.primed = true;
        } else {
            self.mid = y.iq();
            let _ = on_sample(y, false);
        }
        self.at_symbol = !self.at_symbol;
        self.advance();
    }

    #[inline(always)]
    fn advance(&mut self) {
        self.frac += 0.5 * self.step;
        let whole = self.frac.floor();
        self.frac -= whole;
        self.pos += whole as usize;
    }

    fn retime(&mut self, symbol: Complex<f32>) {
        if let Some(decisions) = &mut self.decisions {
            let decided = decisions.error(symbol.re, self.prev_symbol.re);
            if decisions.trusted() {
                decisions.mark_acquired();
                match decided {
                    Some(err) => self.steer(err),
                    None => self.step = self.free_run_sps,
                }
                return;
            }
        }
        let (before, after) = (self.prev_symbol.norm_sqr(), symbol.norm_sqr());
        if before <= 0.0 || after <= 0.0 {
            self.step = self.free_run_sps;
            return;
        }
        let Some(centre) = self.transition(symbol, before, after) else {
            self.step = self.sps;
            return;
        };
        let raw = ((symbol - self.prev_symbol) * (self.mid - centre).conj()).re;
        let power = f64::from(before) + f64::from(after);
        self.steer(f64::from(raw) * (INV_TAU / (0.5 * power)));
    }

    fn transition(&self, symbol: Complex<f32>, before: f32, after: f32) -> Option<Complex<f32>> {
        const SYMMETRY_DOT: f64 = -(1.0 - SYMMETRY_TOLERANCE) / (2.0 * (1.0 + SYMMETRY_TOLERANCE));
        if !self.decisions.as_ref().is_some_and(Decisions::acquiring) {
            let dot = f64::from(self.prev_symbol.re * symbol.re + self.prev_symbol.im * symbol.im);
            let power = f64::from(before) + f64::from(after);
            return (dot <= SYMMETRY_DOT * power).then_some(ZERO);
        }
        let crossing = (symbol * self.prev_symbol.conj()).re < 0.0;
        crossing.then(|| (symbol + self.prev_symbol) * 0.5)
    }

    /// Pulls the clock by a timing error; one that is not a number free-runs the next step, so
    /// a NaN can never stall the loop on the sample it reached.
    #[inline(always)]
    fn steer(&mut self, err: f64) {
        if !err.is_finite() {
            self.step = self.free_run_sps;
            return;
        }
        let err = err.clamp(-0.5, 0.5);
        self.sps = (self.sps - self.beta_sps * err).clamp(self.min_sps, self.max_sps);
        self.free_run_sps += (self.sps - self.free_run_sps) * INV_FREE_RUN_MEMORY;
        self.step = self.sps - self.alpha_sps * err;
    }
}

/// A sample sink that keeps the symbols and leaves the loop to its own detector.
fn collect<T>(out: &mut Vec<T>) -> impl FnMut(T, bool) -> Option<f64> + '_ {
    move |y, at_symbol| {
        if at_symbol {
            out.push(y);
        }
        None
    }
}

#[cfg(test)]
mod tests;
