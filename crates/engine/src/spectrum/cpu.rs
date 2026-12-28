use std::{
    collections::BTreeMap,
    sync::Mutex,
    time::{Duration, Instant},
};

use num_complex::Complex;
use sdrmm_dsp::{PowerAverage, SpectrumAnalyzer};

use super::{
    CPU_BUDGET, Cadence, SpectrumFrame, Timed, Tuning, cpu_analyzer, history::SpectrumHistory,
    lean_budget, timed,
};

/// Share of one core the display's transforms may take, so a slow core overlaps less.
const CPU_SHARE: f64 = 0.05;
/// How long the probe warms up, so it does not time a core still raising its clock.
const PROBE_WARM_UP: Duration = Duration::from_millis(2);
const PROBE_RUNS: usize = 15;

/// Averages overlapping transforms on the calling thread, in linear power.
pub(crate) struct CpuSpectrum {
    history: SpectrumHistory,
    analyzer: SpectrumAnalyzer,
    average: PowerAverage,
    db: Vec<f32>,
    tuning: Option<Tuning>,
    last: Option<SpectrumFrame>,
    budget: f64,
}

impl CpuSpectrum {
    pub(crate) fn new(size: usize, budget: f64) -> Self {
        Self {
            history: SpectrumHistory::new(size),
            analyzer: cpu_analyzer(size),
            average: PowerAverage::new(size),
            db: vec![0.0; size],
            tuning: None,
            last: None,
            budget,
        }
    }

    /// Transformed samples per second this spectrum may spend on the display.
    pub(crate) const fn budget(&self) -> f64 {
        self.budget
    }

    #[cfg(feature = "gpu-fft")]
    pub(crate) const fn size(&self) -> usize {
        self.db.len()
    }

    pub(crate) fn push(
        &mut self,
        samples: &[Complex<f32>],
        index: u64,
        tuning: Tuning,
        cadence: Cadence,
        publish: &mut impl FnMut(SpectrumFrame, &[f32]),
    ) {
        if self.tuning != Some(tuning) {
            self.average.reset();
            self.tuning = Some(tuning);
            self.last = None;
        }
        let Self {
            history,
            analyzer,
            average,
            db,
            last,
            ..
        } = self;
        history.push(samples, index, cadence.hop, |window, timestamp| {
            analyzer.accumulate(window, average);
            let frame = tuning.frame(timestamp);
            *last = Some(frame);
            if average.count() >= cadence.averages.max(1) {
                average.take_db(db);
                *last = None;
                publish(frame, db);
            }
        });
    }

    pub(crate) fn restart(&mut self, publish: &mut impl FnMut(SpectrumFrame, &[f32])) {
        self.history.reset();
        self.flush(publish);
    }

    pub(crate) fn idle(
        &mut self,
        cadence: Cadence,
        publish: &mut impl FnMut(SpectrumFrame, &[f32]),
    ) {
        if self.history.settling(cadence.hop) {
            self.flush(publish);
        }
    }

    fn flush(&mut self, publish: &mut impl FnMut(SpectrumFrame, &[f32])) {
        if let Some(frame) = self.last.take()
            && self.average.count() > 0
        {
            self.average.take_db(&mut self.db);
            publish(frame, &self.db);
        }
        self.average.reset();
    }
}

/// Times this core's transform of `size` and returns the display budget it affords.
pub(crate) fn cpu_budget(size: usize) -> f64 {
    static BUDGETS: Timed<f64> = Mutex::new(BTreeMap::new());
    timed(&BUDGETS, size, || {
        let transform = transform_time(size);
        let budget = budget_for(size, transform);
        tracing::info!(
            size,
            transform_us = transform.as_secs_f64() * 1e6,
            budget,
            "CPU spectrum budget"
        );
        Some(budget)
    })
    .unwrap_or_else(|| lean_budget(size))
}

/// What [`CPU_SHARE`] of a core takes at `transform` each, within [`CPU_BUDGET`] and never
/// below the lean cadence.
fn budget_for(size: usize, transform: Duration) -> f64 {
    let floor = lean_budget(size);
    let affordable = CPU_SHARE * size as f64 / transform.as_secs_f64().max(1e-9);
    affordable.min(CPU_BUDGET).max(floor)
}

fn transform_time(size: usize) -> Duration {
    let mut analyzer = cpu_analyzer(size);
    let mut average = PowerAverage::new(size);
    let window: Vec<_> = (0..size)
        .map(|index| Complex::new((index % 127) as f32 / 127.0, (index % 257) as f32 / 257.0))
        .collect();
    let mut time = || {
        let start = Instant::now();
        analyzer.accumulate(std::hint::black_box(&window), &mut average);
        start.elapsed()
    };
    let started = Instant::now();
    let mut fastest = time();
    while started.elapsed() < PROBE_WARM_UP {
        fastest = fastest.min(time());
    }
    (0..PROBE_RUNS).fold(fastest, |fastest, _| fastest.min(time()))
}

#[cfg(test)]
mod tests {
    use sdrmm_test_support::assert_no_alloc;

    use super::*;

    const SIZE: usize = 64;

    fn tuning(center_hz: f64) -> Tuning {
        Tuning {
            center_hz,
            span_hz: 2_048_000.0,
        }
    }

    fn tone(len: usize, amplitude: f32) -> Vec<Complex<f32>> {
        (0..len)
            .map(|n| Complex::from_polar(amplitude, 0.4 * n as f32))
            .collect()
    }

    fn frames(
        spectrum: &mut CpuSpectrum,
        samples: &[Complex<f32>],
        tuning: Tuning,
        cadence: Cadence,
    ) -> Vec<(SpectrumFrame, f32)> {
        let mut out = Vec::new();
        spectrum.push(samples, 0, tuning, cadence, &mut |frame, db| {
            out.push((frame, db.iter().copied().fold(f32::MIN, f32::max)));
        });
        out
    }

    #[test]
    fn publishes_once_every_wanted_transforms() {
        let mut spectrum = CpuSpectrum::new(SIZE, CPU_BUDGET);
        let cadence = Cadence {
            hop: SIZE,
            averages: 2,
        };
        let published = frames(&mut spectrum, &tone(SIZE * 4, 1.0), tuning(1e8), cadence);
        let stamps: Vec<_> = published.iter().map(|(frame, _)| frame.timestamp).collect();
        assert_eq!(stamps, [SIZE as u64 * 2, SIZE as u64 * 4]);
        assert!(published.iter().all(|(_, peak)| peak.abs() < 1.0));
    }

    #[test]
    fn a_retune_starts_the_average_over() {
        let mut spectrum = CpuSpectrum::new(SIZE, CPU_BUDGET);
        let cadence = Cadence {
            hop: SIZE,
            averages: 2,
        };
        assert!(frames(&mut spectrum, &tone(SIZE, 1.0), tuning(1e8), cadence).is_empty());
        let published = frames(&mut spectrum, &tone(SIZE * 2, 0.01), tuning(2e8), cadence);
        assert_eq!(published.len(), 1);
        assert!((published[0].1 - -40.0).abs() < 1.0, "{}", published[0].1);
    }

    #[test]
    fn a_gap_publishes_what_was_averaged_so_far() {
        let mut spectrum = CpuSpectrum::new(SIZE, CPU_BUDGET);
        let cadence = Cadence {
            hop: SIZE,
            averages: 16,
        };
        let mut published = Vec::new();
        let mut publish = |frame: SpectrumFrame, _: &[f32]| published.push(frame.timestamp);
        spectrum.restart(&mut publish);
        spectrum.push(&tone(SIZE, 1.0), 0, tuning(1e8), cadence, &mut publish);
        spectrum.restart(&mut publish);
        spectrum.restart(&mut publish);
        assert_eq!(published, [SIZE as u64]);
    }

    #[test]
    fn a_short_hop_overlaps_transforms() {
        let mut spectrum = CpuSpectrum::new(SIZE, CPU_BUDGET);
        let cadence = Cadence {
            hop: SIZE / 4,
            averages: 4,
        };
        let published = frames(&mut spectrum, &tone(SIZE * 4, 1.0), tuning(1e8), cadence);
        assert_eq!(published.len(), 4);
    }

    #[test]
    fn averaging_does_not_allocate() {
        let mut spectrum = CpuSpectrum::new(4_096, CPU_BUDGET);
        let input = tone(4_096 * 4, 0.5);
        let cadence = Cadence {
            hop: 1_024,
            averages: 4,
        };
        let mut publish = |_: SpectrumFrame, db: &[f32]| {
            std::hint::black_box(db);
        };
        spectrum.push(&input, 0, tuning(1e8), cadence, &mut publish);
        assert_no_alloc("spectrum averaging", || {
            spectrum.push(&input, 0, tuning(1e8), cadence, &mut publish);
        });
    }

    #[test]
    fn a_slow_core_stays_within_its_share_down_to_the_lean_cadence() {
        let size = 32_768;
        let rate = 20e6;
        let share = |transform: Duration| {
            let cadence = Cadence::new(rate, size, budget_for(size, transform));
            let share = rate / cadence.hop as f64 * transform.as_secs_f64();
            (cadence.averages, share)
        };
        let (averages, taken) = share(Duration::from_micros(150));
        assert!((8..16).contains(&averages), "{averages} averages");
        assert!(taken <= CPU_SHARE * 1.001, "{taken}");
        let (averages, _) = share(Duration::from_millis(5));
        assert_eq!(averages, crate::spectrum::LEAN_AVERAGES);
    }

    #[test]
    fn a_fast_core_overlaps_up_to_the_cap() {
        let size = 4_096;
        let budget = budget_for(size, Duration::from_micros(1));
        assert!((budget - CPU_BUDGET).abs() < 1.0, "{budget}");
        assert_eq!(Cadence::new(2_400_000.0, size, budget).averages, 64);
    }

    #[test]
    fn the_budget_lies_between_the_floor_and_the_cap() {
        let size = 4_096;
        let budget = cpu_budget(size);
        let floor = lean_budget(size);
        assert_eq!(budget, cpu_budget(size), "timed once");
        assert!((floor..=CPU_BUDGET).contains(&budget), "{budget}");
    }
}
