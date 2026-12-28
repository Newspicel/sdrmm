use std::time::Duration;

use super::Watch;
use crate::spectrum::Cadence;

/// Sample time over which the load is averaged.
const WINDOW_SECONDS: f64 = 0.5;
/// Busy share of the thread above which the display gives way.
const HEAVY: f64 = 0.85;
/// Busy share the next step up may reach.
const LIGHT: f64 = 0.7;
/// Windows in a row that must be light before a step up.
const CALM_WINDOWS: u32 = 4;
const LATE: Duration = Duration::from_millis(50);
const VERY_LATE: Duration = Duration::from_millis(100);
const ON_TIME: Duration = Duration::from_millis(25);
/// Blocks in a row that must be late, since a radio may hand over many at once.
const LATE_BLOCKS: u32 = 8;

/// What one turn of the DSP thread cost.
#[derive(Clone, Copy, Debug)]
pub(super) struct Turn {
    /// How long the samples it took last.
    pub(super) span: f64,
    pub(super) busy: f64,
    /// The part of `busy` that went to the display.
    pub(super) display: f64,
    /// How long the samples had waited.
    pub(super) age: Duration,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Step {
    #[default]
    Full,
    /// Transforms side by side.
    Unlapped,
    /// One transform a frame.
    Single,
}

/// Averages less for viewers while the DSP thread cannot keep up, so decoders keep their
/// samples. Statistics keep every sample, and a scan keeps its pace.
#[derive(Debug, Default)]
pub(super) struct Relief {
    step: Step,
    /// How many times the transforms of this step the next one up runs.
    dearer: f64,
    span: f64,
    busy: f64,
    display: f64,
    on_time: bool,
    late: u32,
    very_late: u32,
    calm: u32,
}

impl Relief {
    pub(super) fn cadence(
        &mut self,
        full: Cadence,
        sample_rate: f64,
        size: usize,
        watch: Watch,
    ) -> Cadence {
        let at = |step| match (step, watch) {
            (Step::Unlapped, Watch::Viewer(_) | Watch::Shared(_))
            | (Step::Single, Watch::Shared(_)) => full.unlapped(sample_rate, size),
            (Step::Single, Watch::Viewer(_)) => full.single(sample_rate, size),
            _ => full,
        };
        let now = at(self.step);
        let up = at(match self.step {
            Step::Single => Step::Unlapped,
            Step::Unlapped | Step::Full => Step::Full,
        });
        self.dearer = now.hop as f64 / up.hop.max(1) as f64;
        now
    }

    /// Whether those who `watch` get less than they asked for.
    pub(super) const fn eases(&self, watch: Watch) -> bool {
        matches!(watch, Watch::Viewer(_) | Watch::Shared(_)) && !matches!(self.step, Step::Full)
    }

    pub(super) fn observe(&mut self, turn: Turn) {
        let count = |blocks: u32, late: bool| if late { blocks + 1 } else { 0 };
        self.late = count(self.late, turn.age > LATE);
        self.very_late = count(self.very_late, turn.age > VERY_LATE);
        if self.very_late == LATE_BLOCKS {
            self.enter(Step::Single);
        } else if self.late == LATE_BLOCKS {
            self.enter(self.step.max(Step::Unlapped));
        }
        if self.span == 0.0 {
            self.on_time = true;
        }
        self.span += turn.span;
        self.busy += turn.busy;
        self.display += turn.display;
        self.on_time &= turn.age <= ON_TIME;
        if self.span >= WINDOW_SECONDS {
            self.judge();
            self.span = 0.0;
            self.busy = 0.0;
            self.display = 0.0;
        }
    }

    fn judge(&mut self) {
        let load = self.busy / self.span;
        if load > HEAVY {
            self.enter(match self.step {
                Step::Full => Step::Unlapped,
                Step::Unlapped | Step::Single => Step::Single,
            });
            return;
        }
        let above = load + self.display / self.span * (self.dearer - 1.0).max(0.0);
        if !self.on_time || above > LIGHT {
            self.calm = 0;
            return;
        }
        self.calm += 1;
        if self.calm >= CALM_WINDOWS {
            self.enter(match self.step {
                Step::Single => Step::Unlapped,
                Step::Unlapped | Step::Full => Step::Full,
            });
        }
    }

    fn enter(&mut self, step: Step) {
        self.step = step;
        self.calm = 0;
    }
}

#[cfg(test)]
mod tests {
    use sdrmm_test_support::assert_no_alloc;
    use sdrmm_wire::SpectrumOverlap;

    use super::*;

    const RATE: f64 = 2.4e6;
    const SIZE: usize = 4_096;
    const VIEWER: Watch = Watch::Viewer(SpectrumOverlap::Auto);

    fn full() -> Cadence {
        Cadence::new(RATE, SIZE, 128e6)
    }

    /// Runs a second whose decoders take `others` of the thread and whose full display would
    /// take `display`.
    fn second(relief: &mut Relief, watch: Watch, others: f64, display: f64) -> Cadence {
        let span = 2_048.0 / RATE;
        let mut cadence = full();
        for _ in 0..(1.0 / span) as usize {
            cadence = relief.cadence(full(), RATE, SIZE, watch);
            let display = display * full().hop as f64 / cadence.hop as f64;
            relief.observe(Turn {
                span,
                busy: (others + display) * span,
                display: display * span,
                age: Duration::from_millis(1),
            });
        }
        cadence
    }

    fn turn(age_ms: u64) -> Turn {
        Turn {
            span: 2_048.0 / RATE,
            busy: 1e-4,
            display: 1e-5,
            age: Duration::from_millis(age_ms),
        }
    }

    #[test]
    fn a_thread_that_keeps_up_shows_all_that_was_asked() {
        let mut relief = Relief::default();
        for _ in 0..5 {
            assert_eq!(second(&mut relief, VIEWER, 0.5, 0.3), full());
        }
        assert!(!relief.eases(VIEWER));
    }

    #[test]
    fn an_overloaded_thread_eases_in_steps_and_settles() {
        let mut relief = Relief::default();
        second(&mut relief, VIEWER, 0.8, 0.4);
        let eased = second(&mut relief, VIEWER, 0.8, 0.4);
        assert!(relief.eases(VIEWER));
        assert_eq!(eased.averages, 1);
        for _ in 0..20 {
            assert_eq!(second(&mut relief, VIEWER, 0.8, 0.4), eased, "it swings");
        }
    }

    #[test]
    fn what_was_eased_comes_back_once_there_is_room() {
        let mut relief = Relief::default();
        second(&mut relief, VIEWER, 1.5, 0.1);
        assert!(relief.eases(VIEWER));
        for _ in 0..6 {
            second(&mut relief, VIEWER, 0.4, 0.1);
        }
        assert!(!relief.eases(VIEWER));
        assert_eq!(second(&mut relief, VIEWER, 0.4, 0.1), full());
    }

    #[test]
    fn samples_that_stay_late_ease_at_once_but_one_burst_does_not() {
        let mut relief = Relief::default();
        for age in [60, 60, 60, 1, 60, 60, 60, 1] {
            relief.observe(turn(age));
        }
        assert!(!relief.eases(VIEWER));
        for _ in 0..LATE_BLOCKS {
            relief.observe(turn(60));
        }
        assert_eq!(relief.step, Step::Unlapped);
        for _ in 0..LATE_BLOCKS {
            relief.observe(turn(120));
        }
        assert_eq!(relief.step, Step::Single);
    }

    #[test]
    fn statistics_and_scans_keep_what_they_read() {
        let relief = || Relief {
            step: Step::Single,
            ..Relief::default()
        };
        for watch in [
            Watch::Background,
            Watch::Scan(SpectrumOverlap::Auto),
            Watch::Nobody,
        ] {
            assert_eq!(relief().cadence(full(), RATE, SIZE, watch), full());
        }
        let shared = relief().cadence(full(), RATE, SIZE, Watch::Shared(SpectrumOverlap::Auto));
        assert_eq!(shared, full().unlapped(RATE, SIZE));
        let viewer = relief().cadence(full(), RATE, SIZE, VIEWER);
        assert_eq!((viewer.hop, viewer.averages), (80_000, 1));
    }

    #[test]
    fn easing_allocates_nothing() {
        let mut relief = Relief::default();
        assert_no_alloc("easing the display", || {
            second(&mut relief, VIEWER, 1.5, 0.1);
        });
    }
}
