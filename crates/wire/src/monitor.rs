use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    EventAudio, IdentSignal,
    decode::EventKind,
    labelled,
    limits::Bounds,
    present::{
        EventPayload, Field, Presentation, Unit, count, face_fields, fields, number, text_of,
    },
};

pub const SWEEP_DWELL_MS: Bounds<u32> = Bounds::new(200, 60_000);
/// The most bins one sweep event carries.
/// How far over the noise floor one bin stands to count as a signal by itself. Noise alone
/// peaks some 18 dB over the floor among the bins of a wide transform.
pub const SWEEP_SIGNAL_MARGIN_DB: f32 = 24.0;
pub const MAX_SWEEP_POINTS: usize = 1_024;
/// The most bins a swept band is cut into, whatever its width.
pub const MAX_BAND_BINS: u32 = 65_536;
const MIN_SWEEP_STEP_HZ: f64 = 1_000.0;
const MHZ: f64 = 1e6;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct SpectrumMonitorNode {
    #[serde(skip)]
    pub keep_clips: bool,
    #[serde(default = "default_min_confidence")]
    #[schema(minimum = 0, maximum = 1)]
    pub min_confidence: f32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_protocols: Vec<String>,
    #[serde(default = "enabled")]
    pub report_unidentified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_hz: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_hz: Option<f64>,
    /// How long a window with a signal is held while the band is stepped.
    #[serde(default = "default_dwell_ms")]
    #[schema(minimum = 200, maximum = 60000)]
    pub dwell_ms: u32,
    /// Lets a radio that sweeps in firmware measure the band before it is stepped.
    #[serde(default = "enabled")]
    pub hardware_sweep: bool,
}

const fn default_min_confidence() -> f32 {
    0.7
}

const fn default_dwell_ms() -> u32 {
    1_000
}

const fn enabled() -> bool {
    true
}

impl Default for SpectrumMonitorNode {
    fn default() -> Self {
        Self {
            keep_clips: false,
            min_confidence: default_min_confidence(),
            disabled_protocols: Vec::new(),
            report_unidentified: true,
            start_hz: None,
            stop_hz: None,
            dwell_ms: default_dwell_ms(),
            hardware_sweep: true,
        }
    }
}

impl SpectrumMonitorNode {
    pub fn valid(&self) -> bool {
        let finite = |edge: Option<f64>| edge.is_none_or(|hz| hz.is_finite() && hz >= 0.0);
        (0.0..=1.0).contains(&self.min_confidence)
            && SWEEP_DWELL_MS.contains(self.dwell_ms)
            && finite(self.start_hz)
            && finite(self.stop_hz)
            && self
                .start_hz
                .zip(self.stop_hz)
                .is_none_or(|(start, stop)| start < stop)
    }

    #[must_use]
    pub fn covers(&self, frequency_hz: f64) -> bool {
        self.start_hz.is_none_or(|start| frequency_hz >= start)
            && self.stop_hz.is_none_or(|stop| frequency_hz <= stop)
    }

    /// The band it is set to cover, when both edges are set.
    #[must_use]
    pub fn band(&self) -> Option<(f64, f64)> {
        self.start_hz.zip(self.stop_hz)
    }

    #[must_use]
    pub fn decodes(&self, kind: &str) -> bool {
        !self
            .disabled_protocols
            .iter()
            .any(|disabled| disabled == kind)
    }
}

/// The bin width a band `span_hz` wide is swept in: the finest of 1, 2 and 5 times a power of
/// ten that keeps the band within [`MAX_BAND_BINS`].
#[must_use]
pub fn sweep_step_hz(span_hz: f64) -> f64 {
    let least = (span_hz / f64::from(MAX_BAND_BINS)).max(MIN_SWEEP_STEP_HZ);
    let decade = 10f64.powf(least.log10().floor());
    [1.0, 2.0, 5.0]
        .into_iter()
        .map(|times| times * decade)
        .find(|step| *step >= least)
        .unwrap_or(10.0 * decade)
}

/// Peak power across one stretch of a swept band. A firmware sweep and a stepped one send the
/// same payload.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct BandSweep {
    /// Counts the passes over the band. A new number says the pass before is over.
    pub round: u64,
    pub start_hz: f64,
    pub stop_hz: f64,
    /// Lower edge of the first bin. Bins sit on a grid of `step_hz` counted from 0 Hz.
    pub first_hz: f64,
    pub step_hz: f64,
    /// Peak of each bin in dBFS.
    pub db: Vec<f32>,
    /// The noise floor the peaks stand on, in dBFS.
    #[serde(default)]
    pub floor_db: f32,
    #[serde(default)]
    pub firmware: bool,
    /// The radio could not be moved, so only the window it stands on is covered.
    #[serde(default)]
    pub standing: bool,
}

impl BandSweep {
    /// Upper edge of the last bin.
    #[must_use]
    pub fn last_hz(&self) -> f64 {
        self.first_hz + self.step_hz * self.db.len() as f64
    }

    #[must_use]
    pub fn holds(&self, hz: f64) -> bool {
        (self.first_hz..self.last_hz()).contains(&hz)
    }

    /// Whether a bin at `db` stands over the noise as a signal.
    #[must_use]
    pub fn busy(&self, db: f32) -> bool {
        db >= self.floor_db + SWEEP_SIGNAL_MARGIN_DB
    }

    #[must_use]
    pub fn peak_db(&self) -> Option<f32> {
        self.db
            .iter()
            .copied()
            .filter(|db| db.is_finite())
            .reduce(f32::max)
    }

    #[must_use]
    pub const fn how(&self) -> SweepHow {
        if self.firmware {
            SweepHow::Firmware
        } else if self.standing {
            SweepHow::Standing
        } else {
            SweepHow::Stepping
        }
    }
}

impl EventPayload for BandSweep {
    fn present(&self, _kind: &EventKind) -> Presentation {
        Presentation {
            fields: fields(&[
                ("round", "Round", count(u32::try_from(self.round).ok())),
                ("from", "From", number(Some(self.first_hz), Unit::Hz, 0)),
                ("to", "To", number(Some(self.last_hz()), Unit::Hz, 0)),
                ("peak", "Peak", number(self.peak_db(), Unit::Dbfs, 1)),
            ]),
            ..Presentation::of(format!(
                "round {} · {:.3} to {:.3} MHz",
                self.round,
                self.first_hz / MHZ,
                self.last_hz() / MHZ
            ))
        }
    }

    fn merge(&mut self, newer: &Self) {
        self.clone_from(newer);
    }
}

/// How a Spectrum monitor covers its band.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SweepHow {
    #[default]
    Standing,
    Stepping,
    Firmware,
}

labelled! {
    SweepHow {
        Standing => "standing": "Covers the window the Device stands on",
        Stepping => "stepping": "Moves the Device across the band",
        Firmware => "firmware": "The radio sweeps the band itself",
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct SpectrumMonitorStatus {
    pub node: String,
    pub how: SweepHow,
    pub round: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_hz: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_hz: Option<f64>,
    /// Middle of the stretch measured last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_hz: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub readouts: Vec<Field>,
}

impl SpectrumMonitorStatus {
    #[must_use]
    pub fn of(node: &str, sweep: &BandSweep) -> Self {
        Self {
            node: node.to_owned(),
            how: sweep.how(),
            round: sweep.round,
            start_hz: Some(sweep.start_hz),
            stop_hz: Some(sweep.stop_hz),
            at_hz: Some(f64::midpoint(sweep.first_hz, sweep.last_hz())),
            readouts: Vec::new(),
        }
    }

    #[must_use]
    pub fn with_readouts(mut self) -> Self {
        use crate::SettingChoice;
        let swept = self.at_hz.is_some();
        self.readouts = face_fields(&[
            (
                "round",
                "Round",
                count(u32::try_from(self.round).ok().filter(|_| swept)),
            ),
            ("at", "At", number(self.at_hz, Unit::Hz, 0)),
            (
                "how",
                "Sweep",
                swept.then(|| text_of(self.how.choice_label())).flatten(),
            ),
        ]);
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct EventOrigin {
    pub node: String,
    pub transmission: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TransmissionState {
    Started,
    Completed,
    Continued,
    Interrupted,
    Problem,
}

impl TransmissionState {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::Completed => "completed",
            Self::Continued => "continued",
            Self::Interrupted => "interrupted",
            Self::Problem => "problem",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Transmission {
    pub id: u64,
    pub state: TransmissionState,
    pub signal: IdentSignal,
    pub start_sample: u64,
    pub end_sample: u64,
    pub sample_rate_hz: f64,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decoder: Option<String>,
    #[serde(default)]
    pub decoder_confirmed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<EventAudio>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// What a transcriber heard in the clip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript: Option<String>,
}

impl Transmission {
    pub fn summary(&self) -> String {
        let state = self.state.label();
        if self.state == TransmissionState::Problem {
            return format!("{state} · {}", self.error.as_deref().unwrap_or("unknown"));
        }
        let decoder = self
            .decoder
            .as_deref()
            .unwrap_or(self.signal.modulation.label());
        let mut summary = format!("{state} · {decoder}");
        if let Some(error) = &self.error {
            summary.push_str(" · ");
            summary.push_str(error);
        }
        if let Some(transcript) = self.transcript.as_deref().map(str::trim)
            && !transcript.is_empty()
        {
            summary.push_str(" · ");
            summary.push_str(transcript);
        }
        summary
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_settings_receive_the_confidence_default() {
        let settings: SpectrumMonitorNode =
            serde_json::from_str(r#"{"record_audio":true}"#).unwrap();
        assert!(
            !settings.keep_clips,
            "clips follow the events wire, not a setting"
        );
        assert!(
            serde_json::to_value(&settings)
                .unwrap()
                .get("record_audio")
                .is_none()
        );
        assert_eq!(settings.min_confidence, 0.7);
        assert!(settings.disabled_protocols.is_empty());
        assert!(settings.report_unidentified);
    }

    #[test]
    fn old_settings_receive_the_sweep_defaults() {
        let settings: SpectrumMonitorNode = serde_json::from_str("{}").unwrap();
        assert_eq!(settings.dwell_ms, 1_000);
        assert!(settings.hardware_sweep);
        assert_eq!(settings.band(), None);
    }

    #[test]
    fn a_dwell_out_of_bounds_is_refused() {
        let dwell = |dwell_ms| SpectrumMonitorNode {
            dwell_ms,
            ..Default::default()
        };
        assert!(dwell(200).valid() && dwell(60_000).valid());
        assert!(!dwell(199).valid() && !dwell(60_001).valid());
    }

    #[test]
    fn a_band_is_cut_into_round_bins_within_the_limit() {
        assert_eq!(sweep_step_hz(2_000_000.0), 1_000.0);
        assert_eq!(sweep_step_hz(65_536_000.0), 1_000.0);
        assert_eq!(sweep_step_hz(100_000_000.0), 2_000.0);
        assert_eq!(sweep_step_hz(1_676_000_000.0), 50_000.0);
        assert_eq!(sweep_step_hz(6_000_000_000.0), 100_000.0);
        for span_hz in [1.0, 3.3e6, 4.4e8, 7.25e9] {
            let step = sweep_step_hz(span_hz);
            assert!(span_hz / step <= f64::from(MAX_BAND_BINS), "{span_hz}");
        }
    }

    #[test]
    fn a_sweep_tells_its_stretch_and_how_it_was_taken() {
        let sweep = BandSweep {
            round: 3,
            start_hz: 88e6,
            stop_hz: 108e6,
            first_hz: 88e6,
            step_hz: 1_000.0,
            db: vec![-90.0, -42.5, f32::NEG_INFINITY],
            floor_db: -90.0,
            ..BandSweep::default()
        };
        assert!(sweep.busy(-66.0) && !sweep.busy(-66.5));
        assert_eq!(sweep.last_hz(), 88_003_000.0);
        assert!(sweep.holds(88_002_999.0) && !sweep.holds(88_003_000.0));
        assert_eq!(sweep.peak_db(), Some(-42.5));
        assert_eq!(sweep.how(), SweepHow::Stepping);
        let status = SpectrumMonitorStatus::of("monitor", &sweep).with_readouts();
        assert_eq!(status.at_hz, Some(88_001_500.0));
        assert_eq!(
            sweep.present(&EventKind::SWEEP).summary,
            "round 3 · 88.000 to 88.003 MHz"
        );
    }

    #[test]
    fn a_monitor_face_keeps_its_readouts_before_the_first_sweep() {
        let status = SpectrumMonitorStatus::default().with_readouts();
        let keys: Vec<&str> = status.readouts.iter().map(|f| f.key.as_str()).collect();
        assert_eq!(keys, ["round", "at", "how"]);
    }

    #[test]
    fn every_protocol_decodes_until_disabled() {
        let mut settings = SpectrumMonitorNode::default();
        assert!(settings.decodes("dmr"));
        settings.disabled_protocols.push("dmr".to_owned());
        assert!(!settings.decodes("dmr"));
        assert!(settings.decodes("nfm"));
    }

    #[test]
    fn range_limits_covered_frequencies() {
        let mut settings = SpectrumMonitorNode::default();
        assert!(settings.covers(1.0) && settings.covers(1e9));
        settings.start_hz = Some(446e6);
        assert!(!settings.covers(445.9e6));
        assert!(settings.covers(1e9));
        settings.stop_hz = Some(446.2e6);
        assert!(settings.covers(446.1e6));
        assert!(!settings.covers(446.3e6));
    }

    #[test]
    fn range_must_be_ordered_and_finite() {
        let range = |start_hz, stop_hz| SpectrumMonitorNode {
            start_hz,
            stop_hz,
            ..Default::default()
        };
        assert!(range(Some(1e6), Some(2e6)).valid());
        assert!(range(Some(1e6), None).valid());
        assert!(range(None, Some(2e6)).valid());
        assert!(!range(Some(2e6), Some(1e6)).valid());
        assert!(!range(Some(1e6), Some(1e6)).valid());
        assert!(!range(Some(f64::NAN), None).valid());
        assert!(!range(None, Some(-1.0)).valid());
    }

    #[test]
    fn confidence_must_be_finite_and_within_zero_and_one() {
        for min_confidence in [-0.1, 1.1, f32::NAN, f32::INFINITY] {
            assert!(
                !SpectrumMonitorNode {
                    min_confidence,
                    ..Default::default()
                }
                .valid()
            );
        }
        for min_confidence in [0.0, 0.7, 1.0] {
            assert!(
                SpectrumMonitorNode {
                    min_confidence,
                    ..Default::default()
                }
                .valid()
            );
        }
    }
}
