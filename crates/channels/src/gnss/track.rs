//! One satellite's code and carrier tracking, bit sync, subframe sync and its transmit time.

use std::f64::consts::{PI, TAU};

use num_complex::Complex;
use sdrmm_decoder::Tally;
use sdrmm_dsp::LockGate;

use super::acquire::{Found, RATE};
use super::code::{CHIPS, padded_code};
use super::nav::{Ephemeris, EphemerisCollector, SUBFRAME_BITS, Subframe, decode_subframe};

pub(super) const CHIP_RATE: f64 = 1.023e6;
pub(super) const L1_HZ: f64 = 1_575.42e6;
const MS_PER_BIT: u64 = 20;
/// Phase lock over about 64 code periods: it closes near 29 dB-Hz and opens near 25 dB-Hz.
const LOCK: LockGate = LockGate::new(1.0 / 64.0, 0.3, 0.15);
const BIT_SYNC_TRANSITIONS: u16 = 40;
const BIT_SYNC_SHARE: f32 = 0.6;
const WINDOW_MS: u32 = 200;
/// Phase lock indicator below which a window counts as unlocked, about 26 dB-Hz.
const LOCKED: f64 = 0.25;
const LOST_WINDOWS: u8 = 3;
const DAMPING: f64 = std::f64::consts::FRAC_1_SQRT_2;
const AMPLITUDE_ALPHA: f32 = 0.01;
const LANES: usize = 8;

/// Noise bandwidths in hertz while phase lock is open and while it holds.
#[derive(Clone, Copy)]
struct Loops {
    frequency: f64,
    phase: f64,
    code: f64,
}

const PULL_IN: Loops = Loops {
    frequency: 10.0,
    phase: 20.0,
    code: 4.0,
};

const STEADY: Loops = Loops {
    frequency: 0.0,
    phase: 15.0,
    code: 1.0,
};

/// What one code period produced for the caller to report.
pub(super) enum Step {
    Nothing,
    Subframe(Subframe),
    Lost,
}

#[derive(Clone, Copy, Default)]
struct Moments {
    m2: f64,
    m4: f64,
    in_phase: f64,
    count: u32,
    weak: u8,
}

#[derive(Clone, Copy, Default)]
struct BitSync {
    previous_sign: bool,
    transitions: [u16; MS_PER_BIT as usize],
    total: u16,
    phase: Option<u64>,
    sum: f32,
    first_bit_ms: Option<u64>,
}

pub(super) struct Tracker {
    pub prn: u8,
    code: [f32; CHIPS + 2],
    period_start: f64,
    carrier_hz: f64,
    carrier_phase: f64,
    previous_prompt: Option<Complex<f32>>,
    amplitude: f32,
    prompt: Complex<f32>,
    ms: u64,
    pub cn0_db_hz: f32,
    moments: Moments,
    sync: BitSync,
    lock: LockGate,
    bits: [bool; SUBFRAME_BITS],
    bit_count: u64,
    /// The bit count at which the subframe after the last one read ends.
    subframe_due: Option<u64>,
    /// Subframes that failed parity on that grid, and the one a lost lock cut.
    pub lost: Tally,
    anchor: Option<(u64, f64)>,
    collector: EphemerisCollector,
    pub ephemeris: Option<Ephemeris>,
}

impl Tracker {
    /// Starts on the first code period that begins at or after absolute sample `from`.
    pub fn new(found: Found, from: u64) -> Self {
        let mut tracker = Self {
            prn: found.prn,
            code: padded_code(found.prn),
            period_start: found.code_start,
            carrier_hz: found.doppler_hz,
            carrier_phase: 0.0,
            previous_prompt: None,
            amplitude: 0.0,
            prompt: Complex::default(),
            ms: 0,
            cn0_db_hz: found.cn0_db_hz,
            moments: Moments::default(),
            sync: BitSync::default(),
            lock: LOCK,
            bits: [false; SUBFRAME_BITS],
            bit_count: 0,
            subframe_due: None,
            lost: Tally::default(),
            anchor: None,
            collector: EphemerisCollector::default(),
            ephemeris: None,
        };
        let period = tracker.period_samples();
        let behind = (from as f64 - tracker.period_start) / period;
        tracker.period_start += behind.ceil().max(0.0) * period;
        tracker
    }

    fn chip_step(&self) -> f64 {
        CHIP_RATE * (1.0 + self.carrier_hz / L1_HZ) / RATE
    }

    fn period_samples(&self) -> f64 {
        CHIPS as f64 / self.chip_step()
    }

    pub fn doppler_hz(&self) -> f64 {
        self.carrier_hz
    }

    /// Code phase in chips at absolute sample `at`.
    pub fn code_phase_chips(&self, at: f64) -> f64 {
        ((at - self.period_start) * self.chip_step()).rem_euclid(CHIPS as f64)
    }

    /// GPS seconds of week the signal arriving at absolute sample `at` left the satellite.
    pub fn transmit_s(&self, at: f64) -> Option<f64> {
        const WEEK_S: f64 = 604_800.0;
        let (anchor_ms, anchor_s) = self.anchor?;
        let periods = self.ms as f64 - anchor_ms as f64;
        let ahead = (self.period_start - at) * self.chip_step() / CHIP_RATE;
        Some((anchor_s + periods * 1e-3 - ahead).rem_euclid(WEEK_S))
    }

    /// The next period's end in absolute samples, the sample it needs last.
    pub fn needs_until(&self) -> f64 {
        self.period_start + self.period_samples() + 1.0
    }

    /// Integrates one code period from `history`, whose first sample is absolute `origin`.
    pub fn step(&mut self, history: &[Complex<f32>], origin: u64) -> Step {
        let first = self.period_start.ceil();
        let offset = (first - origin as f64).max(0.0) as usize;
        let phase = (first - self.period_start) * self.chip_step();
        let count = ((CHIPS as f64 - phase) / self.chip_step()).ceil() as usize;
        let Some(samples) = history.get(offset..offset + count) else {
            return self.lose();
        };
        let lead = TAU * self.carrier_hz * (first - self.period_start) / RATE;
        let [early, prompt, late] = self.correlate(samples, phase, self.carrier_phase + lead);
        self.hold_prompt(prompt);
        let period = self.period_samples();
        let loops = if self.lock.locked() { STEADY } else { PULL_IN };
        self.steer_carrier(prompt, period, loops);
        self.steer_code(early, late, loops);
        self.lock.update(phase_lock(prompt));
        self.period_start += period;
        self.ms += 1;
        if self.measure(prompt) {
            return self.lose();
        }
        self.demodulate(prompt)
    }

    fn lose(&mut self) -> Step {
        if self.subframe_due.is_some() {
            self.lost.skip(1);
        }
        Step::Lost
    }

    /// The last prompt over its running amplitude: the BPSK nav bits once the PLL holds.
    pub fn prompt(&self) -> Complex<f32> {
        self.prompt
    }

    fn hold_prompt(&mut self, prompt: Complex<f32>) {
        let size = prompt.norm();
        self.amplitude = if self.amplitude > 0.0 {
            self.amplitude + AMPLITUDE_ALPHA * (size - self.amplitude)
        } else {
            size
        };
        self.prompt = prompt / self.amplitude.max(f32::MIN_POSITIVE);
    }

    /// The carrier turns in lanes a block apart, and each block's chips are looked up before
    /// they multiply, so all but the look-up runs in vectors.
    fn correlate(&self, samples: &[Complex<f32>], phase: f64, carrier: f64) -> [Complex<f32>; 3] {
        #[cfg(target_arch = "aarch64")]
        if samples.len() >= 4 {
            return self.correlate_neon(samples, phase, carrier);
        }
        let step = self.chip_step();
        let turn = -TAU * self.carrier_hz / RATE;
        let lane = |k: usize| {
            let (sin, cos) = (turn * k as f64 - carrier).sin_cos();
            (cos as f32, sin as f32)
        };
        let mut cos: [f32; LANES] = std::array::from_fn(|k| lane(k).0);
        let mut sin: [f32; LANES] = std::array::from_fn(|k| lane(k).1);
        let (block_sin, block_cos) = (turn * LANES as f64).sin_cos();
        let (block_cos, block_sin) = (block_cos as f32, block_sin as f32);
        let mut sums = [[[0.0f32; LANES]; 2]; 3];
        for (block, samples) in samples.chunks(LANES).enumerate() {
            let (mut re, mut im) = ([0.0f32; LANES], [0.0f32; LANES]);
            for (k, sample) in samples.iter().enumerate() {
                re[k] = sample.re * cos[k] - sample.im * sin[k];
                im[k] = sample.re * sin[k] + sample.im * cos[k];
            }
            let start = phase + (block * LANES) as f64 * step;
            let halves: [usize; LANES] =
                std::array::from_fn(|k| (2.0 * (start + k as f64 * step)) as usize);
            for (tap, sums) in sums.iter_mut().enumerate() {
                let chips = halves.map(|half| self.code[((half + 3 - tap) / 2).min(CHIPS + 1)]);
                for k in 0..LANES {
                    sums[0][k] += re[k] * chips[k];
                    sums[1][k] += im[k] * chips[k];
                }
            }
            for k in 0..LANES {
                let turned = cos[k] * block_cos - sin[k] * block_sin;
                sin[k] = cos[k] * block_sin + sin[k] * block_cos;
                cos[k] = turned;
            }
        }
        sums.map(|[re, im]| Complex::new(re.iter().sum(), im.iter().sum()))
    }

    #[cfg(target_arch = "aarch64")]
    fn correlate_neon(
        &self,
        samples: &[Complex<f32>],
        phase: f64,
        carrier: f64,
    ) -> [Complex<f32>; 3] {
        use std::arch::aarch64::{
            vaddvq_f32, vdupq_n_f32, vfmaq_f32, vfmsq_f32, vld1q_f32, vld2q_f32, vmulq_f32,
        };
        let step = self.chip_step();
        let half_step = 2.0 * step;
        let turn = -TAU * self.carrier_hz / RATE;
        let mut init_cos = [0.0f32; 4];
        let mut init_sin = [0.0f32; 4];
        for k in 0..4 {
            let (s, c) = (turn * k as f64 - carrier).sin_cos();
            init_cos[k] = c as f32;
            init_sin[k] = s as f32;
        }
        let (bs, bc) = (turn * 4.0).sin_cos();
        let n4 = samples.len() & !3;
        let sp = samples.as_ptr().cast::<f32>();
        let mut half_at = 2.0 * phase;
        let mut out = [Complex::default(); 3];
        unsafe {
            let mut vcos = vld1q_f32(init_cos.as_ptr());
            let mut vsin = vld1q_f32(init_sin.as_ptr());
            let vbc = vdupq_n_f32(bc as f32);
            let vbs = vdupq_n_f32(bs as f32);
            let mut er = vdupq_n_f32(0.0);
            let mut ei = vdupq_n_f32(0.0);
            let mut pr = vdupq_n_f32(0.0);
            let mut pi = vdupq_n_f32(0.0);
            let mut lr = vdupq_n_f32(0.0);
            let mut li = vdupq_n_f32(0.0);
            let mut i = 0;
            while i < n4 {
                let z = vld2q_f32(sp.add(2 * i));
                let re = vfmsq_f32(vmulq_f32(z.0, vcos), z.1, vsin);
                let im = vfmaq_f32(vmulq_f32(z.0, vsin), z.1, vcos);
                let h0 = half_at as usize;
                let h1 = (half_at + half_step) as usize;
                let h2 = (half_at + 2.0 * half_step) as usize;
                let h3 = (half_at + 3.0 * half_step) as usize;
                half_at += 4.0 * half_step;
                let ce = [
                    self.code[usize::midpoint(h0, 3).min(CHIPS + 1)],
                    self.code[usize::midpoint(h1, 3).min(CHIPS + 1)],
                    self.code[usize::midpoint(h2, 3).min(CHIPS + 1)],
                    self.code[usize::midpoint(h3, 3).min(CHIPS + 1)],
                ];
                let cp = [
                    self.code[usize::midpoint(h0, 2).min(CHIPS + 1)],
                    self.code[usize::midpoint(h1, 2).min(CHIPS + 1)],
                    self.code[usize::midpoint(h2, 2).min(CHIPS + 1)],
                    self.code[usize::midpoint(h3, 2).min(CHIPS + 1)],
                ];
                let cl = [
                    self.code[((h0 + 1) >> 1).min(CHIPS + 1)],
                    self.code[((h1 + 1) >> 1).min(CHIPS + 1)],
                    self.code[((h2 + 1) >> 1).min(CHIPS + 1)],
                    self.code[((h3 + 1) >> 1).min(CHIPS + 1)],
                ];
                let vce = vld1q_f32(ce.as_ptr());
                let vcp = vld1q_f32(cp.as_ptr());
                let vcl = vld1q_f32(cl.as_ptr());
                er = vfmaq_f32(er, re, vce);
                ei = vfmaq_f32(ei, im, vce);
                pr = vfmaq_f32(pr, re, vcp);
                pi = vfmaq_f32(pi, im, vcp);
                lr = vfmaq_f32(lr, re, vcl);
                li = vfmaq_f32(li, im, vcl);
                let nc = vfmsq_f32(vmulq_f32(vcos, vbc), vsin, vbs);
                let ns = vfmaq_f32(vmulq_f32(vcos, vbs), vsin, vbc);
                vcos = nc;
                vsin = ns;
                i += 4;
            }
            out[0] = Complex::new(vaddvq_f32(er), vaddvq_f32(ei));
            out[1] = Complex::new(vaddvq_f32(pr), vaddvq_f32(pi));
            out[2] = Complex::new(vaddvq_f32(lr), vaddvq_f32(li));
        }
        for (offset, sample) in samples[n4..].iter().enumerate() {
            let k = n4 + offset;
            let (s, c) = (turn * k as f64 - carrier).sin_cos();
            let (c, s) = (c as f32, s as f32);
            let re = sample.re * c - sample.im * s;
            let im = sample.re * s + sample.im * c;
            let half = (2.0 * (phase + k as f64 * step)) as usize;
            for (tap, acc) in out.iter_mut().enumerate() {
                let chip = self.code[((half + 3 - tap) >> 1).min(CHIPS + 1)];
                acc.re += re * chip;
                acc.im += im * chip;
            }
        }
        out
    }

    /// Costas PLL with an FLL assist while phase lock is open, both data-insensitive.
    fn steer_carrier(&mut self, prompt: Complex<f32>, period: f64, loops: Loops) {
        let dt = period / RATE;
        let phase_error = wrap_half(f64::from(prompt.im).atan2(f64::from(prompt.re)));
        let natural = loops.phase / 0.53;
        let mut frequency = natural * natural * dt / TAU * phase_error;
        if let Some(previous) = self.previous_prompt
            && loops.frequency > 0.0
        {
            let cross = f64::from(previous.re * prompt.im - prompt.re * previous.im);
            let dot = f64::from(previous.re * prompt.re + previous.im * prompt.im);
            if dot != 0.0 {
                frequency += 4.0 * loops.frequency * dt * (cross / dot).atan() / (TAU * dt);
            }
        }
        self.previous_prompt = Some(prompt);
        self.carrier_phase = wrap(
            self.carrier_phase
                + TAU * self.carrier_hz * dt
                + 2.0 * DAMPING * natural * dt * phase_error,
        );
        self.carrier_hz += frequency;
    }

    /// First-order early-minus-late envelope DLL, carrier aided through `chip_step`.
    fn steer_code(&mut self, early: Complex<f32>, late: Complex<f32>, loops: Loops) {
        let (early, late) = (f64::from(early.norm()), f64::from(late.norm()));
        if early + late <= 0.0 {
            return;
        }
        let error_chips = 0.5 * (early - late) / (early + late);
        let gain = 4.0 * loops.code * 1e-3;
        self.period_start -= gain * error_chips / self.chip_step();
    }

    /// Updates C/N0 by the M2M4 moments estimator and reports a lost lock when the phase lock
    /// indicator, the in-phase share of prompt power, stays low.
    fn measure(&mut self, prompt: Complex<f32>) -> bool {
        let power = f64::from(prompt.norm_sqr());
        let m = &mut self.moments;
        m.m2 += power;
        m.m4 += power * power;
        m.in_phase += f64::from(prompt.re * prompt.re - prompt.im * prompt.im);
        m.count += 1;
        if m.count < WINDOW_MS {
            return false;
        }
        let m2 = m.m2 / f64::from(m.count);
        let m4 = m.m4 / f64::from(m.count);
        let signal = (2.0 * m2 * m2 - m4).max(0.0).sqrt();
        let noise = (m2 - signal).max(f64::MIN_POSITIVE);
        self.cn0_db_hz = (10.0 * (signal / noise * 1_000.0).max(1.0).log10()) as f32;
        let lock = m.in_phase / m.m2.max(f64::MIN_POSITIVE);
        let weak = if lock < LOCKED { m.weak + 1 } else { 0 };
        *m = Moments {
            weak,
            ..Moments::default()
        };
        weak >= LOST_WINDOWS
    }

    fn demodulate(&mut self, prompt: Complex<f32>) -> Step {
        let index = self.ms - 1;
        let sign = prompt.re > 0.0;
        let sync = &mut self.sync;
        let Some(phase) = sync.phase else {
            if self.lock.locked() && sign != sync.previous_sign {
                sync.transitions[(index % MS_PER_BIT) as usize] += 1;
                sync.total += 1;
            }
            sync.previous_sign = sign;
            if sync.total >= BIT_SYNC_TRANSITIONS {
                self.lock_bits();
            }
            return Step::Nothing;
        };
        if index % MS_PER_BIT == phase {
            sync.first_bit_ms.get_or_insert(index);
            sync.sum = 0.0;
        }
        if sync.first_bit_ms.is_none() {
            return Step::Nothing;
        }
        sync.sum += prompt.re;
        if (index + 1) % MS_PER_BIT != phase {
            return Step::Nothing;
        }
        let bit = sync.sum > 0.0;
        self.push_bit(bit)
    }

    fn lock_bits(&mut self) {
        let sync = &mut self.sync;
        let (best, &count) = sync
            .transitions
            .iter()
            .enumerate()
            .max_by_key(|(_, count)| **count)
            .unwrap_or((0, &0));
        if f32::from(count) >= BIT_SYNC_SHARE * f32::from(sync.total) {
            sync.phase = Some(best as u64);
        } else {
            *sync = BitSync::default();
        }
    }

    fn push_bit(&mut self, bit: bool) -> Step {
        let slot = (self.bit_count % SUBFRAME_BITS as u64) as usize;
        self.bits[slot] = bit;
        self.bit_count += 1;
        if self.bit_count < SUBFRAME_BITS as u64 {
            return Step::Nothing;
        }
        let oldest = (self.bit_count % SUBFRAME_BITS as u64) as usize;
        let mut ordered = [false; SUBFRAME_BITS];
        let (newer, older) = self.bits.split_at(oldest);
        ordered[..older.len()].copy_from_slice(older);
        ordered[older.len()..].copy_from_slice(newer);
        let Some(subframe) = decode_subframe(&ordered) else {
            if self.subframe_due == Some(self.bit_count) {
                self.subframe_due = Some(self.bit_count + SUBFRAME_BITS as u64);
                self.lost.reject(1);
            }
            return Step::Nothing;
        };
        self.subframe_due = Some(self.bit_count + SUBFRAME_BITS as u64);
        let first_bit = self.bit_count - SUBFRAME_BITS as u64;
        let first_ms = self.sync.first_bit_ms.unwrap_or(0) + first_bit * MS_PER_BIT;
        self.anchor = Some((first_ms, f64::from(subframe.start_tow_s())));
        if let Some(ephemeris) = self.collector.offer(&subframe) {
            self.ephemeris = Some(ephemeris);
        }
        Step::Subframe(subframe)
    }
}

/// Where a prompt lies: one on the data axis, minus one across it, so noise averages zero.
fn phase_lock(prompt: Complex<f32>) -> f32 {
    let power = prompt.norm_sqr();
    if power > 0.0 {
        (prompt.re * prompt.re - prompt.im * prompt.im) / power
    } else {
        0.0
    }
}

fn wrap(phase: f64) -> f64 {
    (phase + PI).rem_euclid(TAU) - PI
}

fn wrap_half(phase: f64) -> f64 {
    (phase + PI / 2.0).rem_euclid(PI) - PI / 2.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gnss::acquire::SAMPLES_PER_MS;
    use crate::gnss::nav::tests::empty_subframe;
    use crate::gnss::synth::satellite;
    use crate::gnss::{GnssChannel, GnssParams};
    use sdrmm_decoder::{Channel, ChannelOutputs};
    use sdrmm_decoder_test_support::{Tallied, complex_noise};

    const WINDOW: usize = 3 * SAMPLES_PER_MS;

    fn found(prn: u8, doppler_hz: f64, code_start: f64) -> Found {
        Found {
            prn,
            doppler_hz,
            code_start,
            cn0_db_hz: 45.0,
        }
    }

    /// Steps `tracker` through `iq`; whether it kept the signal to the end.
    fn kept(tracker: &mut Tracker, iq: &[Complex<f32>]) -> bool {
        let mut origin = 0;
        while origin + WINDOW <= iq.len() {
            while tracker.needs_until() < (origin + WINDOW) as f64 {
                let history = &iq[origin..origin + WINDOW];
                if matches!(tracker.step(history, origin as u64), Step::Lost) {
                    return false;
                }
            }
            origin += SAMPLES_PER_MS;
        }
        true
    }

    /// Keys alternating navigation bits onto `iq`, a bit edge `lead` code periods in.
    fn key_bits(iq: &mut [Complex<f32>], doppler_hz: f64, code_start: f64, lead: i64) {
        let periods_per_sample = CHIP_RATE * (1.0 + doppler_hz / L1_HZ) / RATE / CHIPS as f64;
        for (n, sample) in iq.iter_mut().enumerate() {
            let period = ((n as f64 - code_start) * periods_per_sample).floor() as i64;
            if (period - lead).div_euclid(MS_PER_BIT as i64) % 2 != 0 {
                *sample = -*sample;
            }
        }
    }

    #[test]
    fn the_correlators_match_a_sample_by_sample_sum() {
        let mut tracker = Tracker::new(found(21, -3_456.7, 11.6), 0);
        tracker.carrier_phase = 1.3;
        for (seed, phase) in [0.0, 0.31, 0.4999].into_iter().enumerate() {
            let count = ((CHIPS as f64 - phase) / tracker.chip_step()).ceil() as usize;
            let iq = complex_noise(seed as u32 + 1, 0.5, count);
            let mut want = [Complex::<f64>::default(); 3];
            for (k, sample) in iq.iter().enumerate() {
                let chip = phase + k as f64 * tracker.chip_step();
                let angle = -1.3 - TAU * tracker.carrier_hz / RATE * k as f64;
                let base =
                    sdrmm_dsp::math::complex::widen(*sample) * Complex::from_polar(1.0, angle);
                for (sum, lead) in want.iter_mut().zip([1.5, 1.0, 0.5]) {
                    *sum += base * f64::from(tracker.code[(chip + lead) as usize]);
                }
            }
            let got = tracker.correlate(&iq, phase, tracker.carrier_phase);
            for (got, want) in got.into_iter().zip(want) {
                let error = (sdrmm_dsp::math::complex::widen(got) - want).norm();
                assert!(error < 2e-3, "{got} is not {want}");
            }
        }
    }

    fn damaged_subframe(id: u8) -> Vec<bool> {
        let mut bits = empty_subframe(id);
        bits[35] = !bits[35];
        bits
    }

    #[test]
    fn pulls_in_from_acquisition_errors_and_follows_code_and_carrier() {
        let iq = satellite(13, 2_345.0, 100.3, 1_500);
        let mut tracker = Tracker::new(found(13, 2_345.0 - 90.0, 100.3 + 0.4), 0);
        assert!(kept(&mut tracker, &iq));
        assert!(
            (tracker.doppler_hz() - 2_345.0).abs() < 1.0,
            "{}",
            tracker.doppler_hz()
        );
        let at = 1_400.0 * SAMPLES_PER_MS as f64;
        let chip_rate = CHIP_RATE * (1.0 + 2_345.0 / L1_HZ);
        let truth = ((at - 100.3) / RATE * chip_rate).rem_euclid(CHIPS as f64);
        let error = tracker.code_phase_chips(at) - truth;
        assert!(error.abs() < 0.02, "code off by {error} chips");
        assert!(tracker.cn0_db_hz > 50.0, "{}", tracker.cn0_db_hz);
    }

    #[test]
    fn a_vanished_signal_is_reported_lost() {
        let noise = complex_noise(4, 0.5, 800 * SAMPLES_PER_MS);
        let mut tracker = Tracker::new(found(3, 0.0, 0.0), 0);
        assert!(!kept(&mut tracker, &noise));
        assert!(!tracker.lock.locked(), "noise closed the phase lock");
        assert!(tracker.lost.is_empty(), "{:?}", tracker.lost);
    }

    #[test]
    fn phase_lock_closes_on_a_satellite_at_33_db_hz() {
        let mut iq = complex_noise(9, 0.5, 1_500 * SAMPLES_PER_MS);
        for (sample, signal) in iq.iter_mut().zip(satellite(21, -1_200.0, 55.5, 1_500)) {
            *sample += signal * 0.0128;
        }
        let mut tracker = Tracker::new(found(21, -1_200.0 - 40.0, 55.5 + 0.3), 0);
        assert!(kept(&mut tracker, &iq));
        assert!(tracker.lock.locked(), "level {}", tracker.lock.level());
        assert!(
            (tracker.doppler_hz() + 1_200.0).abs() < 3.0,
            "{}",
            tracker.doppler_hz()
        );
    }

    #[test]
    fn a_carrier_step_opens_the_lock_and_is_pulled_back_in() {
        const STEP_AT: usize = 1_000 * SAMPLES_PER_MS;
        const STEP_HZ: f64 = 60.0;
        let mut iq = satellite(13, 2_345.0, 100.3, 2_500);
        for (n, sample) in iq[STEP_AT..].iter_mut().enumerate() {
            let turn = TAU * STEP_HZ * n as f64 / RATE;
            *sample *= Complex::new(turn.cos() as f32, turn.sin() as f32);
        }
        let mut tracker = Tracker::new(found(13, 2_345.0, 100.3), 0);
        assert!(kept(&mut tracker, &iq[..STEP_AT]));
        assert!(tracker.lock.locked());
        assert!(kept(&mut tracker, &iq));
        assert!(tracker.lock.locked());
        let error = tracker.doppler_hz() - 2_345.0 - STEP_HZ;
        assert!(error.abs() < 1.0, "carrier off by {error} Hz");
    }

    #[test]
    fn navigation_bits_are_read_once_phase_lock_closes() {
        let (doppler, start) = (2_345.0, 100.3);
        let mut iq = satellite(13, doppler, start, 2_000);
        key_bits(&mut iq, doppler, start, 13);
        let mut tracker = Tracker::new(found(13, doppler - 90.0, start + 0.4), 0);
        assert!(kept(&mut tracker, &iq));
        assert!(tracker.lock.locked());
        assert_eq!(tracker.sync.phase, Some(13));
        let read = &tracker.bits[..tracker.bit_count as usize];
        assert!(read.len() >= 40, "{} bits", read.len());
        assert!(read.windows(2).all(|pair| pair[0] != pair[1]), "{read:?}");
    }

    #[test]
    fn a_subframe_that_fails_parity_on_the_grid_is_counted_lost() {
        let mut tracker = Tracker::new(found(3, 0.0, 0.0), 0);
        let sent = [
            vec![false; 137],
            empty_subframe(1),
            damaged_subframe(2),
            empty_subframe(3),
        ];
        let read: Vec<u8> = sent
            .iter()
            .flatten()
            .filter_map(|&bit| match tracker.push_bit(bit) {
                Step::Subframe(subframe) => Some(subframe.id),
                _ => None,
            })
            .collect();
        assert_eq!(read, [1, 3]);
        assert_eq!(tracker.lost, Tally::new(1, 0));
    }

    #[test]
    fn the_channel_books_a_failed_subframe_and_the_one_a_lost_lock_cuts() {
        let mut tracker = Tracker::new(found(3, 0.0, 0.0), 0);
        for bit in empty_subframe(1).into_iter().chain(damaged_subframe(2)) {
            let _ = tracker.push_bit(bit);
        }
        let mut channel = Tallied::new(GnssChannel::build(GnssParams::default()));
        channel.channel.trackers.push(tracker);
        let silence = vec![Complex::default(); 700 * SAMPLES_PER_MS];
        channel.process(&silence, &mut ChannelOutputs::default());
        assert!(channel.channel.trackers.is_empty());
        assert_eq!(channel.losses(), Tally::new(1, 1));
    }
}
