mod aid;
mod detector;

use std::f64::consts::{FRAC_1_SQRT_2, TAU};

use num_complex::Complex;
use sdrmm_dsp::{LoopFilter, math::special::wrap_rad};

use aid::FrequencyAid;
pub use detector::PhaseDetector;
use detector::Reference;

use super::rotation::phasor;
use crate::constellation::Constellation;

pub const DAMPING: f64 = FRAC_1_SQRT_2;

pub const FREQ_LIMIT_CYCLES_PER_SYMBOL: f64 = 0.25;

#[derive(Clone, Debug)]
pub struct CarrierLoop {
    detector: PhaseDetector,
    filter: LoopFilter,
    loop_bw: f64,
    phase: f64,
    aid: Option<FrequencyAid>,
    reference: Reference,
}

impl CarrierLoop {
    #[must_use]
    pub fn new(detector: PhaseDetector, loop_bw: f64) -> Self {
        if let PhaseDetector::MthPower { m } = detector {
            assert!(m >= 2, "M-th power stripping needs an order of at least 2");
        }
        Self {
            detector,
            filter: LoopFilter::new(loop_bw, DAMPING, FREQ_LIMIT_CYCLES_PER_SYMBOL),
            loop_bw,
            phase: 0.0,
            aid: None,
            reference: Reference::default(),
        }
    }

    /// Adds a frequency aid of `gain` that pulls the loop in from far off and lets go once it
    /// holds lock.
    ///
    /// # Panics
    /// When the detector does not strip the modulation or `gain` is not a finite non-negative.
    #[must_use]
    pub fn with_frequency_aid(mut self, gain: f64) -> Self {
        let PhaseDetector::MthPower { m } = self.detector else {
            panic!("the frequency aid needs a modulation-stripping detector");
        };
        assert!(
            gain >= 0.0 && gain.is_finite(),
            "FLL gain {gain} is not one"
        );
        self.aid = (gain > 0.0).then(|| FrequencyAid::new(gain, m));
        self
    }

    /// Whether the frequency aid has let go of a loop that holds lock; `None` without an aid.
    #[cfg(test)]
    fn aid_released(&self) -> Option<bool> {
        self.aid.as_ref().map(FrequencyAid::locked)
    }

    #[must_use]
    pub fn advance(&mut self, y: Complex<f32>, table: &Constellation) -> Complex<f32> {
        let out = y * self.rotation();
        self.steer(out, table);
        out
    }

    #[must_use]
    pub fn rotation(&self) -> Complex<f32> {
        let (sin, cos) = (self.phase as f32).sin_cos();
        Complex::new(cos, -sin)
    }

    pub fn steer(&mut self, out: Complex<f32>, table: &Constellation) {
        self.steer_with(self.detector, out, table);
    }

    pub fn steer_with(
        &mut self,
        detector: PhaseDetector,
        out: Complex<f32>,
        table: &Constellation,
    ) {
        let stripped = match detector {
            PhaseDetector::MthPower { m } => Some(self.reference.strip(out, m, table)),
            PhaseDetector::DecisionDirected => None,
        };
        let error = stripped.map_or_else(|| detector.error(out, table), detector::Stripped::error);
        if let Some(aid) = &mut self.aid {
            let stripped = match stripped {
                Some(symbol) if symbol.order == aid.order() => symbol,
                _ => self.reference.strip(out, aid.order(), table),
            };
            aid.steer(&mut self.filter, stripped);
        }
        let inc = self.filter.advance(error);
        self.phase = wrap_rad(self.phase + inc);
    }

    pub fn smooth(
        &mut self,
        symbols: &mut [Complex<f32>],
        table: &Constellation,
        backward: &mut Vec<f64>,
    ) {
        let mut probe = self.clone();
        let mut phase_at_last = probe.phase;
        for &y in symbols.iter() {
            phase_at_last = probe.phase;
            let _ = probe.advance(y, table);
        }
        probe.turn_around(phase_at_last);
        backward.clear();
        backward.resize(symbols.len(), 0.0);
        for (k, &y) in symbols.iter().enumerate().rev() {
            backward[k] = probe.phase;
            let _ = probe.advance(y, table);
        }
        let Some(&first) = backward.first() else {
            return;
        };
        *self = probe;
        self.turn_around(first);
        let branch = TAU / f64::from(self.acquisition_order(table).max(1));
        for (y, &behind) in symbols.iter_mut().zip(backward.iter()) {
            let ahead = self.phase;
            let _ = self.advance(*y, table);
            let gap = wrap_rad(behind - ahead);
            let aligned = gap - branch * (gap / branch).round();
            *y *= phasor(-(ahead + 0.5 * aligned));
        }
    }

    fn turn_around(&mut self, phase: f64) {
        self.phase = phase;
        self.filter.reset(-self.filter.freq_norm());
        if let Some(aid) = &mut self.aid {
            aid.forget();
        }
    }

    #[must_use]
    pub fn loop_bw(&self) -> f64 {
        self.loop_bw
    }

    #[must_use]
    pub fn acquisition_order(&self, table: &Constellation) -> u32 {
        let symmetry = table.rotational_order();
        match self.detector {
            PhaseDetector::MthPower { m } => m.min(symmetry),
            PhaseDetector::DecisionDirected => symmetry,
        }
    }

    #[must_use]
    pub fn freq_cycles_per_symbol(&self) -> f64 {
        self.filter.freq_norm()
    }

    pub fn reset(&mut self) {
        self.filter.reset(0.0);
        self.phase = 0.0;
        if let Some(aid) = &mut self.aid {
            aid.reset();
        }
    }
}

#[cfg(test)]
mod tests {
    use sdrmm_modem_test_support::ber::perf::assert_no_alloc;

    use std::f64::consts::FRAC_PI_2;

    use super::*;
    use crate::{
        constellation::tables,
        linear::testutil::rotate,
        testutil::{add_noise, points},
    };

    fn residual_turns(y: Complex<f32>, table: &Constellation) -> f64 {
        f64::from((y * table.nearest(y).conj()).arg()).abs() / TAU
    }

    fn worst_residual_turns(out: &[Complex<f32>], table: &Constellation) -> f64 {
        out[out.len() * 3 / 4..]
            .iter()
            .map(|&y| residual_turns(y, table))
            .fold(0.0, f64::max)
    }

    #[test]
    fn both_detectors_acquire_a_static_phase_offset() {
        for (name, table, detector) in [
            (
                "qpsk mth-power",
                tables::psk(4).unwrap(),
                PhaseDetector::MthPower { m: 4 },
            ),
            (
                "qpsk decision-directed",
                tables::psk(4).unwrap(),
                PhaseDetector::DecisionDirected,
            ),
            (
                "16-qam decision-directed",
                tables::qam_square(16).unwrap(),
                PhaseDetector::DecisionDirected,
            ),
        ] {
            let mut wave = points(&table, 4_000, 0xca47);
            rotate(&mut wave, 0.0, 0.7);
            let mut loop_ = CarrierLoop::new(detector, 0.01);
            let out: Vec<Complex<f32>> = wave.iter().map(|&y| loop_.advance(y, &table)).collect();
            let residual = worst_residual_turns(&out, &table);
            assert!(residual < 0.01, "{name}: worst residual {residual} turns");
        }
    }

    #[test]
    fn the_integrator_reads_back_a_static_frequency_offset() {
        let table = tables::psk(4).unwrap();
        let offset = 1.5e-3;
        let mut wave = points(&table, 6_000, 0xf5e9);
        rotate(&mut wave, offset, 0.0);
        let mut loop_ = CarrierLoop::new(PhaseDetector::MthPower { m: 4 }, 0.01);
        let out: Vec<Complex<f32>> = wave.iter().map(|&y| loop_.advance(y, &table)).collect();
        assert!(worst_residual_turns(&out, &table) < 0.02);
        let measured = loop_.freq_cycles_per_symbol();
        assert!(
            (measured - offset).abs() < 0.1 * offset,
            "loop reads {measured}, injected {offset}"
        );
    }

    fn symbols_to_lock(out: &[Complex<f32>], table: &Constellation, tol: f64) -> Option<usize> {
        const WINDOW: usize = 200;
        let mut run = 0usize;
        for (k, &y) in out.iter().enumerate() {
            run = if residual_turns(y, table) < tol {
                run + 1
            } else {
                0
            };
            if run == WINDOW {
                return Some(k + 1 - WINDOW);
            }
        }
        None
    }

    #[test]
    fn the_frequency_aid_acquires_far_sooner_than_the_phase_loop_alone() {
        let table = tables::psk(4).unwrap();
        let lock_after = |aided: bool| {
            let mut wave = points(&table, 20_000, 0x7011);
            rotate(&mut wave, 0.1, 0.0);
            let base = CarrierLoop::new(PhaseDetector::MthPower { m: 4 }, 0.002);
            let mut loop_ = if aided {
                base.with_frequency_aid(0.01)
            } else {
                base
            };
            let out: Vec<Complex<f32>> = wave.iter().map(|&y| loop_.advance(y, &table)).collect();
            symbols_to_lock(&out, &table, 0.02)
        };
        let aided = lock_after(true).expect("the aided loop never locked");
        assert!(aided < 4_000, "the aided loop took {aided} symbols");
        assert_eq!(
            lock_after(false),
            None,
            "the plain loop acquired 0.1 cycles/symbol at a 0.002 loop bandwidth; \
             re-measure where the aid earns its keep"
        );
    }

    /// Times the quarter turn that best fits each block of `out` to `sent` changes.
    fn quarter_slips(sent: &[Complex<f32>], out: &[Complex<f32>]) -> usize {
        const BLOCK: usize = 512;
        let turns: Vec<i64> = sent
            .chunks(BLOCK)
            .zip(out.chunks(BLOCK))
            .map(|(sent, out)| {
                let fit: Complex<f32> = sent.iter().zip(out).map(|(&s, &y)| y * s.conj()).sum();
                (f64::from(fit.arg()) / FRAC_PI_2).round() as i64 & 3
            })
            .collect();
        turns.windows(2).filter(|pair| pair[0] != pair[1]).count()
    }

    #[test]
    fn a_locked_aided_loop_holds_its_quarter_turn() {
        let table = tables::psk(4).unwrap();
        let sent = points(&table, 200_000, 0x5a1d);
        let mut wave = sent.clone();
        rotate(&mut wave, 0.01, 0.3);
        add_noise(&mut wave, 0x0e1, 0.1);
        let mut loop_ =
            CarrierLoop::new(PhaseDetector::MthPower { m: 4 }, 0.004).with_frequency_aid(0.01);
        let out: Vec<Complex<f32>> = wave.iter().map(|&y| loop_.advance(y, &table)).collect();
        assert_eq!(loop_.aid_released(), Some(true));
        let settled = 20_000;
        assert_eq!(quarter_slips(&sent[settled..], &out[settled..]), 0);
    }

    #[test]
    fn an_origin_symbol_casts_no_vote() {
        let table = tables::ook().unwrap();
        let mut loop_ = CarrierLoop::new(PhaseDetector::DecisionDirected, 0.05);
        let before = loop_.freq_cycles_per_symbol();
        for _ in 0..100 {
            let _ = loop_.advance(Complex::new(0.0, 0.0), &table);
        }
        assert_eq!(loop_.freq_cycles_per_symbol(), before);
        assert!(
            (PhaseDetector::DecisionDirected.error(Complex::new(0.0, 0.0), &table)).abs() < 1e-18
        );
    }

    #[test]
    fn a_new_table_brings_its_own_reference() {
        let tables = [
            tables::psk(4).unwrap(),
            tables::psk_rotated(4, std::f64::consts::FRAC_PI_4).unwrap(),
        ];
        let mut loop_ = CarrierLoop::new(PhaseDetector::MthPower { m: 4 }, 0.01);
        for table in tables.iter().cycle().take(6) {
            loop_.reset();
            loop_.steer(table.points()[1], table);
            assert!(loop_.freq_cycles_per_symbol().abs() < 1e-6);
        }
    }

    #[test]
    fn vanishing_symbols_leave_the_loop_sound() {
        let table = tables::psk(4).unwrap();
        let mut loop_ =
            CarrierLoop::new(PhaseDetector::MthPower { m: 4 }, 0.01).with_frequency_aid(0.01);
        for level in [0.0, 1e-30, 1e-22, 1e-19, f32::MIN_POSITIVE] {
            let out = loop_.advance(Complex::new(level, -level), &table);
            assert!(out.is_finite());
            assert!(loop_.freq_cycles_per_symbol().is_finite());
        }
        let mut wave = points(&table, 4_000, 0xca47);
        rotate(&mut wave, 1e-3, 0.7);
        let out: Vec<Complex<f32>> = wave.iter().map(|&y| loop_.advance(y, &table)).collect();
        assert!(worst_residual_turns(&out, &table) < 0.02);
    }

    #[test]
    fn reset_returns_the_loop_to_a_cold_start() {
        let table = tables::psk(4).unwrap();
        let mut wave = points(&table, 2_000, 0x1e5);
        rotate(&mut wave, 1e-3, 0.4);
        let mut loop_ = CarrierLoop::new(PhaseDetector::MthPower { m: 4 }, 0.01);
        for &y in &wave {
            let _ = loop_.advance(y, &table);
        }
        assert!(loop_.freq_cycles_per_symbol().abs() > 1e-5);
        loop_.reset();
        assert_eq!(loop_.freq_cycles_per_symbol(), 0.0);
    }

    #[test]
    fn the_loop_allocates_nothing() {
        let table = tables::qam_square(16).unwrap();
        let mut dd = CarrierLoop::new(PhaseDetector::DecisionDirected, 0.01);
        let mut mth =
            CarrierLoop::new(PhaseDetector::MthPower { m: 4 }, 0.01).with_frequency_aid(0.01);
        let y = Complex::new(0.7f32, 0.3);
        let psk = tables::psk(4).unwrap();
        let _ = dd.advance(y, &table);
        let _ = mth.advance(y, &psk);
        assert_no_alloc("CarrierLoop::advance decision-directed", || {
            std::hint::black_box(dd.advance(y, &table));
        });
        assert_no_alloc("CarrierLoop::advance mth-power + FLL", || {
            std::hint::black_box(mth.advance(y, &psk));
        });
    }
}
