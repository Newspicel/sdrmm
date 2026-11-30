use std::{
    collections::HashSet,
    sync::Arc,
    time::{Duration, Instant},
};

use sdrmm_device::{Stop, usb::BusWatch};

use crate::{
    Engine,
    supervise::{STOP_POLL, Service},
};

/// Decides when a hotplug tick is allowed to enumerate radios.
///
/// Enumeration runs vendor modules that open USB devices, so it is kept for the only moment that
/// can reveal something new without anyone asking: a change in the attached USB devices. Radios
/// that answer over the network are found when the device list is actually requested.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Probe {
    /// Nothing is known yet, so this one only establishes what is attached.
    First,
    /// A radio was plugged or unplugged: whoever is looking at the device list wants to know,
    /// whether or not the cheap search can already name what changed.
    BusChanged,
}

#[derive(Debug, Default)]
pub(crate) struct ProbeGate {
    usb: Option<u64>,
    probed: bool,
}

impl ProbeGate {
    pub(crate) fn should_probe(&mut self, usb: Option<u64>, woken: bool) -> Option<Probe> {
        let reason = match self.probed {
            false => Some(Probe::First),
            true if woken || usb != self.usb => Some(Probe::BusChanged),
            true => None,
        };
        if reason.is_some() {
            self.usb = usb;
            self.probed = true;
        }
        reason
    }
}

pub(crate) const SINK_POLL: Duration = Duration::from_secs(1);

pub(crate) fn probe_is_due(woken: bool, due: Option<Instant>, now: Instant) -> bool {
    woken || due.is_none_or(|at| now >= at)
}

/// Paces the hotplug thread: it wakes on the interval for the housekeeping every tick does, and
/// at once when a radio is plugged or unplugged.
pub(crate) enum Pace {
    Watched(BusWatch),
    Polled,
}

impl Pace {
    pub(crate) fn start() -> Self {
        BusWatch::start().map_or(Self::Polled, Self::Watched)
    }

    /// Waits for the next tick and reports whether the bus is why it came early, or `None` once
    /// a stop is asked for.
    pub(crate) fn wait(&self, stop: &Stop, interval: Duration) -> Option<bool> {
        let Self::Watched(watch) = self else {
            return stop.sleep(interval).then_some(false);
        };
        let deadline = Instant::now() + interval;
        while !stop.requested() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Some(false);
            }
            if watch.wait(left.min(STOP_POLL)).is_some() {
                return Some(true);
            }
        }
        None
    }
}

/// Probes the bus when a radio may have come or gone, and polls every sink on each tick between.
pub(crate) struct Prober {
    interval: Duration,
    pace: Pace,
    known: Option<Vec<String>>,
    missing_once: HashSet<u32>,
    gate: ProbeGate,
    probe_due: Option<Instant>,
    started: bool,
}

impl Prober {
    pub(crate) fn new(interval: Duration) -> Self {
        Self {
            interval,
            pace: Pace::start(),
            known: None,
            missing_once: HashSet::new(),
            gate: ProbeGate::default(),
            probe_due: None,
            started: false,
        }
    }
}

impl Service for Prober {
    type Wake = bool;

    fn wait(&mut self, stop: &Stop) -> Option<bool> {
        if !std::mem::replace(&mut self.started, true) {
            return Some(false);
        }
        self.pace.wait(stop, self.interval.min(SINK_POLL))
    }

    fn tick(&mut self, engine: &Arc<Engine>, woken: bool) {
        let now = Instant::now();
        if probe_is_due(woken, self.probe_due, now) {
            engine.hotplug_tick(
                &mut self.known,
                &mut self.missing_once,
                &mut self.gate,
                woken,
            );
            self.probe_due = Some(now + self.interval);
        } else {
            engine.sink_tick();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bus_is_probed_first_on_its_interval_and_when_it_wakes_the_thread() {
        let now = Instant::now();
        let later = now + Duration::from_secs(5);
        assert!(probe_is_due(false, None, now));
        assert!(!probe_is_due(false, Some(later), now));
        assert!(probe_is_due(true, Some(later), now));
        assert!(probe_is_due(false, Some(later), later));
    }

    #[test]
    fn the_first_tick_always_probes() {
        let mut gate = ProbeGate::default();
        assert_eq!(gate.should_probe(Some(1), false), Some(Probe::First));
    }

    #[test]
    fn an_unchanged_bus_is_left_alone() {
        let mut gate = ProbeGate::default();
        assert_eq!(gate.should_probe(Some(1), false), Some(Probe::First));
        assert_eq!(gate.should_probe(Some(1), false), None);
        assert_eq!(gate.should_probe(Some(1), false), None);
    }

    #[test]
    fn a_plugged_or_unplugged_radio_probes_at_once() {
        let mut gate = ProbeGate::default();
        assert_eq!(gate.should_probe(Some(1), false), Some(Probe::First));
        assert_eq!(gate.should_probe(Some(2), false), Some(Probe::BusChanged));
        assert_eq!(gate.should_probe(Some(1), false), Some(Probe::BusChanged));
    }

    #[test]
    fn a_bus_event_probes_even_where_the_fingerprint_cannot_tell() {
        let mut gate = ProbeGate::default();
        assert_eq!(gate.should_probe(None, false), Some(Probe::First));
        assert_eq!(gate.should_probe(None, false), None);
        assert_eq!(gate.should_probe(None, true), Some(Probe::BusChanged));
    }

    #[test]
    fn a_polled_pace_sleeps_out_its_interval() {
        let start = std::time::Instant::now();
        assert_eq!(
            Pace::Polled.wait(&Stop::default(), Duration::from_millis(50)),
            Some(false)
        );
        assert!(start.elapsed() >= Duration::from_millis(50));
    }

    #[test]
    fn a_stopped_pace_ends_its_wait() {
        let stop = Stop::default();
        stop.request();
        assert_eq!(Pace::Polled.wait(&stop, Duration::from_secs(60)), None);
    }
}
