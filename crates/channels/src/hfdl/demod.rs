use std::f32::consts::{PI, TAU};

use num_complex::Complex;
use sdrmm_dsp::{SoftViterbi, fast_arg};
use sdrmm_modem::{
    constellation::{Constellation, ConstellationError, demap::max_log_llrs, tables},
    soft::Llr,
};

use super::{
    fec::{self, A, SEGMENT_SYMBOLS, SEQUENCE_LEN, SETTINGS, Setting, T, TRAINING_LEN},
    lms::{EQ_TAPS, Lms},
    pdu,
};

pub const SYMBOL_RATE: f64 = 1_800.0;
const CORR_A1: f32 = 0.4;
const M1_THRESHOLD: f32 = 0.4;
const M1_CHUNK: usize = 16;
const PREAMBLE_TRAINING_SEGMENTS: usize = 9;
const PREAMBLE_SYMS: usize =
    3 * SEQUENCE_LEN + TRAINING_LEN + PREAMBLE_TRAINING_SEGMENTS * TRAINING_LEN;
const SEGMENT_TOTAL: usize = SEGMENT_SYMBOLS + TRAINING_LEN;
const M1_OFFSET_SYMS: f64 = 254.0;
const M1_END_SYMS: f64 = 384.0;
const TAIL_SYMS: f64 = 6.0;
const EQ_LOOKAHEAD: usize = EQ_TAPS / 2;
const EQ_MU: f32 = 0.10;
const DECISION_MU: f32 = 0.03;
const NOISE_FLOOR: f32 = 0.01;
const LOOP_FREQ_GAIN: f32 = 0.002;
const LOOP_PHASE_GAIN: f32 = 0.08;
const NOISE_FALL: f32 = 0.01;
const NOISE_RISE: f32 = 1e-5;
const TRIGGER_OVER_NOISE: f32 = 4.0;
const HUNT_SPAN_SYMS: f64 = 130.0;
const PEAK_STEPS: [f64; 6] = [-2.0, -1.0, -0.5, 0.5, 1.0, 2.0];
const FIT_STEP: f64 = 0.25;
const FIT_MIN_HALF_WIDTH: f64 = 4.0;
const FIT_HALF_WIDTH_SYMS: f64 = 0.6;
const MISS_SKIP: f64 = 64.0;
const KEEP_SYMS: f64 = 4.0;
const RESCUE_TIMING: [f64; 10] = [-1.0, -0.5, 0.5, 1.0, -1.5, 1.5, -2.0, 2.0, -3.0, 3.0];
const RESCUE_CARRIER: [f32; 9] = [
    0.0, -0.007, 0.007, -0.017, 0.017, -0.03, 0.03, -0.045, 0.045,
];
/// The variance the max-log demapper divides by; each segment's weight then scales the LLRs.
const LLR_VARIANCE: f64 = 2.0;
const MAX_BITS_PER_SYMBOL: usize = 3;

pub struct Burst {
    pub bps: u32,
    pub bits_per_symbol: u32,
    pub points: Vec<Complex<f32>>,
    pub payload: Vec<u8>,
    pub fec_corrected: u32,
    pub freq_skew_hz: f32,
    pub snr_db: Option<f32>,
}

#[derive(Clone, Copy)]
enum State {
    Hunt,
    Collect {
        a1_pos: f64,
        theta: f32,
        plan: Option<(Setting, usize)>,
    },
}

enum Detection {
    Pending,
    Found(Setting, usize),
    Missed,
}

#[derive(Clone, Copy)]
struct Carrier {
    a1_pos: f64,
    theta: f32,
    phase: f32,
    gain: f32,
}

struct Walk {
    eq: Lms,
    tap_pos: f64,
    loop_phase: f32,
    loop_freq: f32,
    signal_power: f64,
    error_power: f64,
    segment_error: f32,
}

struct Tracking {
    loop_freq: f32,
    signal_power: f64,
    error_power: f64,
}

/// The buffers one decoding pass fills, kept between passes so a rescue allocates nothing.
#[derive(Default)]
struct Pass {
    soft: Vec<f32>,
    points: Vec<Complex<f32>>,
    deleaved: Vec<f32>,
    bits: Vec<u8>,
    recoded: Vec<u8>,
    payload: Vec<u8>,
}

/// What a pass measured; its symbols and payload stay in [`Pass`] until made a [`Burst`].
#[derive(Clone, Copy)]
struct Outcome {
    setting: Setting,
    fec_corrected: u32,
    freq_skew_hz: f32,
    snr_db: Option<f32>,
    intact: bool,
}

pub struct HfdlDemod {
    sps: f64,
    buf: Vec<Complex<f32>>,
    start_abs: f64,
    cursor: f64,
    noise: f32,
    state: State,
    viterbi: SoftViterbi,
    psk: [Constellation; MAX_BITS_PER_SYMBOL],
    pass: Pass,
}

impl HfdlDemod {
    pub fn new(channel_rate: f64) -> Result<Self, ConstellationError> {
        Ok(Self {
            sps: channel_rate / SYMBOL_RATE,
            buf: Vec::new(),
            start_abs: 0.0,
            cursor: 0.0,
            noise: 1e-6,
            state: State::Hunt,
            viterbi: SoftViterbi::new(7, 0o133, 0o171),
            psk: [tables::psk(2)?, tables::psk(4)?, tables::psk(8)?],
            pass: Pass::default(),
        })
    }

    /// The Gray PSK table of a burst with `bits_per_symbol` bits a symbol.
    pub fn constellation(&self, bits_per_symbol: u32) -> Option<&Constellation> {
        (bits_per_symbol as usize)
            .checked_sub(1)
            .and_then(|index| self.psk.get(index))
    }

    fn sample(&self, abs_pos: f64) -> Option<Complex<f32>> {
        let rel = abs_pos - self.start_abs;
        if rel < 0.0 {
            return None;
        }
        let index = rel.floor() as usize;
        let next = self.buf.get(index + 1)?;
        let frac = (rel - index as f64) as f32;
        Some(self.buf[index] * (1.0 - frac) + next * frac)
    }

    fn a_diff_correlate(&self, pos: f64) -> Option<(f32, f32)> {
        let mut corr = Complex::new(0.0f32, 0.0);
        let mut norm = 0.0f32;
        let mut prev = self.sample(pos)?;
        for j in 1..SEQUENCE_LEN {
            let s = self.sample(pos + j as f64 * self.sps)?;
            let d = s * prev.conj();
            prev = s;
            let sign = if A[j] == A[j - 1] { 1.0 } else { -1.0 };
            corr += d * sign;
            norm += d.norm_sqr().sqrt();
        }
        if norm < 1e-9 {
            return None;
        }
        Some((corr.norm_sqr().sqrt() / norm, corr.arg()))
    }

    fn coherent(&self, pos: f64, bits: &[u8], theta: f32) -> Option<Complex<f32>> {
        let mut corr = Complex::new(0.0f32, 0.0);
        for (j, &bit) in bits.iter().enumerate() {
            let derot = self.sample(pos + j as f64 * self.sps)?
                * Complex::from_polar(1.0, -theta * j as f32);
            corr += if bit == 1 { -derot } else { derot };
        }
        Some(corr)
    }

    fn m1_metric(&self, pos: f64, setting: &Setting, theta: f32) -> Option<f32> {
        let mut total = 0.0f32;
        let mut energy = 0.0f32;
        let mut corr = Complex::new(0.0f32, 0.0);
        for j in 0..SEQUENCE_LEN {
            let s = self.sample(pos + j as f64 * self.sps)?;
            energy += s.norm_sqr();
            let derot = s * Complex::from_polar(1.0, -theta * j as f32);
            corr += if fec::m1_chip(setting, j) == 1 {
                -derot
            } else {
                derot
            };
            if (j + 1) % M1_CHUNK == 0 || j + 1 == SEQUENCE_LEN {
                total += corr.norm_sqr().sqrt();
                corr = Complex::new(0.0, 0.0);
            }
        }
        Some(total / (energy * SEQUENCE_LEN as f32).sqrt().max(1e-12))
    }

    fn a1_fit(&self, pos: f64, theta0: f32) -> Option<(f64, f32)> {
        let mut best: Option<(f32, f64, f32)> = None;
        let half = (FIT_HALF_WIDTH_SYMS * self.sps).max(FIT_MIN_HALF_WIDTH);
        let mut offset = -half;
        while offset <= half {
            let candidate = pos + offset;
            offset += FIT_STEP;
            if candidate < self.start_abs {
                continue;
            }
            let Some((cost, slope)) = self.a1_line_fit(candidate, theta0)? else {
                continue;
            };
            if best.is_none_or(|(c, _, _)| cost < c) {
                best = Some((cost, candidate, theta0 + slope));
            }
        }
        best.map(|(_, position, theta)| (position, theta))
    }

    #[expect(
        clippy::option_option,
        reason = "None is out of samples, Some(None) is no fit"
    )]
    fn a1_line_fit(&self, candidate: f64, theta0: f32) -> Option<Option<(f32, f32)>> {
        let mut residual = [0.0f32; SEQUENCE_LEN];
        let mut weight = [0.0f32; SEQUENCE_LEN];
        let mut prev = 0.0f32;
        for k in 0..SEQUENCE_LEN {
            let s = self.sample(candidate + k as f64 * self.sps)?;
            let sign = if A[k] == 1 { -1.0f32 } else { 1.0 };
            let mut phase = (s * Complex::from_polar(sign, -theta0 * k as f32)).arg();
            while phase - prev > PI {
                phase -= 2.0 * PI;
            }
            while phase - prev < -PI {
                phase += 2.0 * PI;
            }
            prev = phase;
            residual[k] = phase;
            weight[k] = s.norm_sqr();
        }
        Some(weighted_line_fit(&residual, &weight))
    }

    fn hunt(&mut self) -> Option<(f64, f32)> {
        let span = HUNT_SPAN_SYMS * self.sps;
        let end_abs = self.start_abs + self.buf.len() as f64 - span - 2.0;
        while self.cursor < end_abs {
            let pos = self.cursor;
            self.cursor += 1.0;
            let rel = (pos - self.start_abs) as usize;
            let power = self.buf[rel].norm_sqr();
            if power < self.noise {
                self.noise += NOISE_FALL * (power - self.noise);
            } else {
                self.noise += NOISE_RISE * (power - self.noise);
            }
            if power < self.noise * TRIGGER_OVER_NOISE {
                continue;
            }
            if let Some((metric, theta)) = self.a_diff_correlate(pos)
                && metric > CORR_A1
            {
                return Some(self.refine_trigger(pos, metric, theta));
            }
        }
        None
    }

    fn refine_trigger(&self, pos: f64, metric: f32, theta: f32) -> (f64, f32) {
        let mut best = (metric, pos);
        for step in PEAK_STEPS {
            if let Some((m, _)) = self.a_diff_correlate(pos + step)
                && m > best.0
            {
                best = (m, pos + step);
            }
        }
        let theta2 = self
            .a_diff_correlate(best.1)
            .map_or(theta, |(_, refined)| refined);
        self.a1_fit(best.1, theta2).unwrap_or((best.1, theta2))
    }

    fn acquire(&self, a1_pos: f64, theta0: f32, setting: &Setting) -> Option<Carrier> {
        let c1 = self.coherent(a1_pos, &A, theta0)?;
        let c2 = self.coherent(a1_pos + SEQUENCE_LEN as f64 * self.sps, &A, theta0)?;
        let dphi = (c2 * c1.conj()).arg();
        let theta = theta0 + dphi / SEQUENCE_LEN as f32;
        let c1r = self.coherent(a1_pos, &A, theta)?;
        let flip = if c1r.re < 0.0 { -1.0f32 } else { 1.0 };
        let phase = (c1r * flip).arg();
        let amp = (c1r.norm() / SEQUENCE_LEN as f32).max(1e-9);
        let m1_pos = a1_pos + M1_OFFSET_SYMS * self.sps;
        if self.m1_metric(m1_pos, setting, theta)? < M1_THRESHOLD {
            return None;
        }
        Some(Carrier {
            a1_pos,
            theta,
            phase,
            gain: flip / amp,
        })
    }

    fn derotated(&self, carrier: &Carrier, pos: f64, extra: f32) -> Option<Complex<f32>> {
        let y = self.sample(pos)?;
        let rel = ((pos - carrier.a1_pos) / self.sps) as f32;
        Some(y * Complex::from_polar(carrier.gain, -carrier.theta * rel - carrier.phase - extra))
    }

    fn start_walk(&self, carrier: &Carrier) -> Option<Walk> {
        let seg0 = carrier.a1_pos + (3 * SEQUENCE_LEN + TRAINING_LEN) as f64 * self.sps;
        let mut walk = Walk {
            eq: Lms::new(),
            tap_pos: seg0 - EQ_LOOKAHEAD as f64 * self.sps,
            loop_phase: 0.0,
            loop_freq: 0.0,
            signal_power: 0.0,
            error_power: 0.0,
            segment_error: 0.0,
        };
        for _ in 0..EQ_TAPS {
            walk.eq
                .push(self.derotated(carrier, walk.tap_pos, walk.loop_phase)?);
            walk.tap_pos += self.sps;
        }
        Some(walk)
    }

    fn symbol(
        &self,
        carrier: &Carrier,
        walk: &mut Walk,
        step: f32,
        train: Option<u8>,
        measure: bool,
    ) -> Option<Complex<f32>> {
        let y = walk.eq.exec();
        let phase_error = if let Some(bit) = train {
            let d = Complex::new(if bit == 1 { -1.0 } else { 1.0 }, 0.0);
            walk.eq.step(d, y, EQ_MU);
            walk.segment_error += (y - d).norm_sqr() / TRAINING_LEN as f32;
            if measure {
                walk.signal_power += f64::from(d.norm_sqr());
                walk.error_power += f64::from((y - d).norm_sqr());
            }
            fast_arg(y * d.conj())
        } else {
            let angle = fast_arg(y);
            let nearest = (angle / step).round() * step;
            walk.eq
                .step(Complex::from_polar(1.0, nearest), y, DECISION_MU);
            angle - nearest
        };
        walk.loop_freq += LOOP_FREQ_GAIN * phase_error;
        walk.loop_phase += walk.loop_freq + LOOP_PHASE_GAIN * phase_error;
        walk.eq
            .push(self.derotated(carrier, walk.tap_pos, walk.loop_phase)?);
        walk.tap_pos += self.sps;
        Some(y)
    }

    fn train(&self, carrier: &Carrier, walk: &mut Walk, step: f32, measure: bool) -> Option<()> {
        walk.segment_error = 0.0;
        for &bit in &T {
            self.symbol(carrier, walk, step, Some(bit), measure)?;
        }
        Some(())
    }

    fn equalize(&self, carrier: &Carrier, setting: &Setting, pass: &mut Pass) -> Option<Tracking> {
        let table = self.constellation(setting.bits_per_symbol)?;
        let bits = table.bits_per_symbol();
        let mut walk = self.start_walk(carrier)?;
        let step = TAU / table.len() as f32;
        for _ in 0..PREAMBLE_TRAINING_SEGMENTS {
            self.train(carrier, &mut walk, step, false)?;
        }
        pass.soft.clear();
        pass.points.clear();
        let mut llrs = [Llr(0.0); MAX_BITS_PER_SYMBOL];
        let mut data_index = 0usize;
        for _ in 0..setting.data_segments() {
            let before = walk.segment_error;
            let start = pass.soft.len();
            for _ in 0..SEGMENT_SYMBOLS {
                let y = self.symbol(carrier, &mut walk, step, None, false)?;
                let point = if fec::scramble_flip(data_index) {
                    -y
                } else {
                    y
                };
                data_index += 1;
                pass.points.push(point);
                let slots = llrs.get_mut(..bits)?;
                max_log_llrs(point, table, LLR_VARIANCE, slots);
                pass.soft.extend(slots.iter().rev().map(|llr| llr.0));
            }
            self.train(carrier, &mut walk, step, true)?;
            let weight = 2.0 / (before + walk.segment_error).max(2.0 * NOISE_FLOOR);
            for value in &mut pass.soft[start..] {
                *value *= weight;
            }
        }
        Some(Tracking {
            loop_freq: walk.loop_freq,
            signal_power: walk.signal_power,
            error_power: walk.error_power,
        })
    }

    /// Runs one pass at the given timing and carrier, leaving its symbols and payload in
    /// `self.pass`.
    fn finish(&mut self, a1_pos: f64, theta0: f32, setting: Setting) -> Option<Outcome> {
        let carrier = self.acquire(a1_pos, theta0, &setting)?;
        let mut pass = std::mem::take(&mut self.pass);
        let tracking = self.equalize(&carrier, &setting, &mut pass);
        let fec_corrected = tracking
            .is_some()
            .then(|| pass.decode(&mut self.viterbi, &setting));
        self.pass = pass;
        let (tracking, fec_corrected) = (tracking?, fec_corrected?);
        let rotation = carrier.theta + tracking.loop_freq;
        let snr_db = (tracking.signal_power > 0.0 && tracking.error_power > 0.0)
            .then(|| 10.0 * (tracking.signal_power / tracking.error_power).log10() as f32);
        Some(Outcome {
            setting,
            fec_corrected,
            freq_skew_hz: (f64::from(rotation) * SYMBOL_RATE / std::f64::consts::TAU) as f32,
            snr_db,
            intact: pdu::intact(&self.pass.payload),
        })
    }

    fn burst(&self, outcome: Outcome) -> Burst {
        Burst {
            bps: outcome.setting.bps,
            bits_per_symbol: outcome.setting.bits_per_symbol,
            points: self.pass.points.clone(),
            payload: self.pass.payload.clone(),
            fec_corrected: outcome.fec_corrected,
            freq_skew_hz: outcome.freq_skew_hz,
            snr_db: outcome.snr_db,
        }
    }

    fn detect_setting(&self, a1_pos: f64, theta: f32) -> Detection {
        if self.sample(a1_pos + M1_END_SYMS * self.sps).is_none() {
            return Detection::Pending;
        }
        let m1_pos = a1_pos + M1_OFFSET_SYMS * self.sps;
        let mut best: Option<(f32, Setting)> = None;
        for setting in &SETTINGS {
            if let Some(metric) = self.m1_metric(m1_pos, setting, theta)
                && best.is_none_or(|(b, _)| metric > b)
            {
                best = Some((metric, *setting));
            }
        }
        match best {
            Some((metric, setting)) if metric > M1_THRESHOLD => Detection::Found(
                setting,
                PREAMBLE_SYMS + setting.data_segments() * SEGMENT_TOTAL,
            ),
            _ => Detection::Missed,
        }
    }

    /// Decodes at the fitted timing and carrier, then at each rescue offset until a pass is
    /// intact. With none intact it keeps the first pass that decoded at all.
    fn finish_with_rescue(&mut self, a1_pos: f64, theta: f32, setting: Setting) -> Option<Burst> {
        let mut fallback = None;
        for (dt, dth) in std::iter::once((0.0, 0.0)).chain(rescue_offsets()) {
            let Some(outcome) = self.finish(a1_pos + dt, theta + dth, setting) else {
                continue;
            };
            if outcome.intact {
                return Some(self.burst(outcome));
            }
            if fallback.is_none() {
                fallback = Some(self.burst(outcome));
            }
        }
        fallback
    }

    fn step_state(&mut self, state: State, out: &mut Vec<Burst>) -> Option<State> {
        match state {
            State::Hunt => {
                let (a1_pos, theta) = self.hunt()?;
                Some(State::Collect {
                    a1_pos,
                    theta,
                    plan: None,
                })
            }
            State::Collect {
                a1_pos,
                theta,
                plan,
            } => self.collect(a1_pos, theta, plan, out),
        }
    }

    fn collect(
        &mut self,
        a1_pos: f64,
        theta: f32,
        plan: Option<(Setting, usize)>,
        out: &mut Vec<Burst>,
    ) -> Option<State> {
        let pending = State::Collect {
            a1_pos,
            theta,
            plan,
        };
        let (setting, total) = match plan {
            Some(plan) => plan,
            None => match self.detect_setting(a1_pos, theta) {
                Detection::Pending => {
                    self.state = pending;
                    return None;
                }
                Detection::Missed => {
                    self.cursor = a1_pos + MISS_SKIP;
                    return Some(State::Hunt);
                }
                Detection::Found(setting, total) => (setting, total),
            },
        };
        let end = a1_pos + (total as f64 + TAIL_SYMS) * self.sps;
        if self.sample(end).is_none() {
            self.state = State::Collect {
                a1_pos,
                theta,
                plan: Some((setting, total)),
            };
            return None;
        }
        out.extend(self.finish_with_rescue(a1_pos, theta, setting));
        self.cursor = end;
        Some(State::Hunt)
    }

    pub fn process(&mut self, input: &[Complex<f32>], out: &mut Vec<Burst>) {
        self.buf.extend_from_slice(input);
        loop {
            let state = std::mem::replace(&mut self.state, State::Hunt);
            match self.step_state(state, out) {
                Some(next) => self.state = next,
                None => break,
            }
        }
        self.drop_consumed();
    }

    fn drop_consumed(&mut self) {
        let active = match &self.state {
            State::Collect { a1_pos, .. } => *a1_pos - KEEP_SYMS * self.sps,
            State::Hunt => self.cursor - KEEP_SYMS * self.sps,
        };
        let keep_from = (active - self.start_abs).max(0.0) as usize;
        if keep_from > 0 && keep_from <= self.buf.len() {
            self.buf.drain(..keep_from);
            self.start_abs += keep_from as f64;
        }
    }
}

/// The rescue offsets in trial order: every timing at the fitted carrier first, since a
/// symbol-spaced equalizer cannot absorb a timing miss but its loop tracks a small carrier one.
fn rescue_offsets() -> impl Iterator<Item = (f64, f32)> {
    RESCUE_CARRIER
        .into_iter()
        .flat_map(|dth| RESCUE_TIMING.into_iter().map(move |dt| (dt, dth)))
}

impl Pass {
    /// Deinterleaves and Viterbi decodes `soft` into `payload`, returning the coded bits
    /// the decoder overruled.
    fn decode(&mut self, viterbi: &mut SoftViterbi, setting: &Setting) -> u32 {
        fec::deinterleave_into(&self.soft, setting, &mut self.deleaved);
        if setting.rate_quarter {
            fec::merge_repeats(&mut self.deleaved);
        }
        viterbi.decode_into(&self.deleaved, &mut self.bits);
        viterbi.encode_into(&self.bits, &mut self.recoded);
        let corrected = self
            .recoded
            .iter()
            .zip(&self.deleaved)
            .filter(|&(&chip, &soft)| (chip == 1) != (soft > 0.0))
            .count();
        self.payload.clear();
        self.payload.extend(self.bits.chunks(8).map(|byte| {
            byte.iter()
                .enumerate()
                .fold(0u8, |acc, (i, &bit)| acc | (bit << i))
        }));
        u32::try_from(corrected).unwrap_or(u32::MAX)
    }
}

fn weighted_line_fit(residual: &[f32], weight: &[f32]) -> Option<(f32, f32)> {
    let total: f32 = weight.iter().sum();
    if total < 1e-12 {
        return None;
    }
    let k_mean = weight
        .iter()
        .enumerate()
        .map(|(k, &w)| w * k as f32)
        .sum::<f32>()
        / total;
    let r_mean = weight
        .iter()
        .zip(residual)
        .map(|(&w, &r)| w * r)
        .sum::<f32>()
        / total;
    let mut num = 0.0f32;
    let mut den = 0.0f32;
    for (k, (&w, &r)) in weight.iter().zip(residual).enumerate() {
        let dk = k as f32 - k_mean;
        num += w * dk * (r - r_mean);
        den += w * dk * dk;
    }
    if den < 1e-12 {
        return None;
    }
    let slope = num / den;
    let intercept = r_mean - slope * k_mean;
    let mut cost = 0.0f32;
    for (k, (&w, &r)) in weight.iter().zip(residual).enumerate() {
        let e = r - intercept - slope * k as f32;
        cost += w * e * e;
    }
    Some((cost / total, slope))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rescue_tries_every_timing_before_moving_the_carrier() {
        let offsets: Vec<(f64, f32)> = rescue_offsets().collect();
        assert_eq!(offsets.len(), RESCUE_TIMING.len() * RESCUE_CARRIER.len());
        let (fitted, moved) = offsets.split_at(RESCUE_TIMING.len());
        assert_eq!(
            fitted.iter().map(|&(dt, _)| dt).collect::<Vec<_>>(),
            RESCUE_TIMING
        );
        assert!(fitted.iter().all(|&(_, dth)| dth.abs() < f32::EPSILON));
        assert!(moved.iter().all(|&(_, dth)| dth.abs() > f32::EPSILON));
    }
}
