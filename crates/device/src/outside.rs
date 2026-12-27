use std::time::{Duration, Instant};

use sdrmm_wire::DeviceSettings;

/// How long after this client asked for something a report may still be the echo of an older ask.
const SETTLE: Duration = Duration::from_secs(1);
/// What a server rounds a frequency or a rate by.
const TOLERANCE_HZ: f64 = 1.0;

/// Where a radio shared with other clients last said it is, apart from what this client asked.
#[derive(Clone, Copy, Debug, Default)]
pub struct OutsideTuning {
    center_hz: Option<f64>,
    sample_rate: Option<f64>,
    asked: Option<Instant>,
}

impl OutsideTuning {
    /// What a client that just sent its whole setup starts from.
    #[must_use]
    pub const fn asked_all(at: Instant) -> Self {
        Self {
            center_hz: None,
            sample_rate: None,
            asked: Some(at),
        }
    }

    /// Drops what was reported before this client asks for `delta`.
    pub const fn ask(&mut self, delta: &DeviceSettings, at: Instant) {
        if delta.center_hz.is_some() {
            self.center_hz = None;
            self.asked = Some(at);
        }
        if delta.sample_rate.is_some() {
            self.sample_rate = None;
            self.asked = Some(at);
        }
    }

    pub const fn report_center(&mut self, hz: f64) {
        self.center_hz = Some(hz);
    }

    pub const fn report_rate(&mut self, rate: f64) {
        self.sample_rate = Some(rate);
    }

    /// The centre and rate the radio reports that `held` does not have, once echoes are over.
    #[must_use]
    pub fn beyond(&self, held: &DeviceSettings, now: Instant) -> Option<DeviceSettings> {
        if self
            .asked
            .is_some_and(|asked| now.saturating_duration_since(asked) < SETTLE)
        {
            return None;
        }
        let center_hz = differing(self.center_hz, held.center_hz);
        let sample_rate = differing(self.sample_rate, held.sample_rate);
        (center_hz.is_some() || sample_rate.is_some()).then(|| DeviceSettings {
            center_hz,
            sample_rate,
            ..DeviceSettings::default()
        })
    }
}

fn differing(reported: Option<f64>, held: Option<f64>) -> Option<f64> {
    reported.filter(|now| held.is_none_or(|held| (held - now).abs() > TOLERANCE_HZ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(center_hz: f64) -> DeviceSettings {
        DeviceSettings {
            center_hz: Some(center_hz),
            sample_rate: Some(2e6),
            ..DeviceSettings::default()
        }
    }

    #[test]
    fn an_echo_of_our_own_settings_is_no_move() {
        let start = Instant::now();
        let mut outside = OutsideTuning::default();
        outside.ask(&at(101e6), start);
        outside.report_center(100e6);
        assert_eq!(
            outside.beyond(&at(101e6), start),
            None,
            "an older echo may still be on its way"
        );
        outside.report_center(101e6);
        outside.report_rate(2e6);
        assert_eq!(outside.beyond(&at(101e6), start + SETTLE), None);
    }

    #[test]
    fn another_clients_retune_names_only_what_moved() {
        let start = Instant::now();
        let mut outside = OutsideTuning::asked_all(start);
        outside.report_rate(2e6);
        outside.report_center(433e6);
        let moved = outside
            .beyond(&at(100e6), start + SETTLE)
            .expect("the radio moved");
        assert_eq!((moved.center_hz, moved.sample_rate), (Some(433e6), None));
        assert_eq!(outside.beyond(&at(433e6), start + SETTLE), None);
    }

    #[test]
    fn asking_for_a_rate_keeps_a_reported_centre() {
        let start = Instant::now();
        let mut outside = OutsideTuning::default();
        outside.report_center(433e6);
        let rate = DeviceSettings {
            sample_rate: Some(4e6),
            ..DeviceSettings::default()
        };
        outside.ask(&rate, start);
        let moved = outside.beyond(&at(100e6), start + SETTLE);
        assert_eq!(moved.and_then(|moved| moved.center_hz), Some(433e6));
    }
}
