use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    array::{ArrayGeometry, MAX_ARRAY_LANES},
    channel::{Control, NumberSpec, SettingField},
};

pub const MAX_TRANSMIT_NULLS: usize = 3;
pub const MAX_TRANSMIT_TRIM_DB: f64 = 20.0;
/// Points of the pattern a transmit array reports, evenly around from forward.
pub const TRANSMIT_PATTERN_POINTS: usize = 72;
const DEFAULT_SPACING_M: f64 = 0.17;

/// How one transmitter is spread over an array's antennas.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default)]
pub struct TransmitArrayParams {
    pub geometry: ArrayGeometry,
    /// True azimuth the array's forward points at.
    pub forward_deg: f64,
    /// Where the beam points from forward while no bearing is wired.
    pub azimuth_deg: f64,
    /// Azimuths from forward the array stays silent towards.
    pub nulls_deg: Vec<f64>,
    /// Phase each element's chain adds against the first, in antenna order.
    pub trim_phase_deg: Vec<f64>,
    /// Gain each element's chain adds against the first, in antenna order.
    pub trim_gain_db: Vec<f64>,
    /// Where the calibration probe stands, from forward.
    pub probe_deg: f64,
}

impl Default for TransmitArrayParams {
    fn default() -> Self {
        Self {
            geometry: ArrayGeometry::Ula {
                spacing_m: DEFAULT_SPACING_M,
                axis_deg: 90.0,
            },
            forward_deg: 0.0,
            azimuth_deg: 0.0,
            nulls_deg: Vec::new(),
            trim_phase_deg: Vec::new(),
            trim_gain_db: Vec::new(),
            probe_deg: 0.0,
        }
    }
}

fn azimuth() -> NumberSpec {
    NumberSpec::new(0.0, 359.9, 0.1).unit("°")
}

fn per_element(spec: NumberSpec) -> Control {
    Control::numbers(spec, MAX_ARRAY_LANES as usize)
}

impl TransmitArrayParams {
    #[must_use]
    pub fn problem(&self) -> Option<&'static str> {
        let finite = |values: &[f64]| values.iter().all(|value| value.is_finite());
        let fits = |values: &[f64]| values.len() <= MAX_ARRAY_LANES as usize && finite(values);
        let checks = [
            (
                finite(&[self.forward_deg, self.azimuth_deg, self.probe_deg]),
                "Azimuth out of range",
            ),
            (
                self.nulls_deg.len() <= MAX_TRANSMIT_NULLS && finite(&self.nulls_deg),
                "Nulls out of range",
            ),
            (fits(&self.trim_phase_deg), "Phase trim out of range"),
            (
                fits(&self.trim_gain_db)
                    && self
                        .trim_gain_db
                        .iter()
                        .all(|db| db.abs() <= MAX_TRANSMIT_TRIM_DB),
                "Gain trim out of range",
            ),
        ];
        self.geometry.problem().or_else(|| {
            checks
                .into_iter()
                .find_map(|(holds, problem)| (!holds).then_some(problem))
        })
    }

    /// What element `index`'s chain adds against the first: its phase and its gain.
    #[must_use]
    pub fn trim(&self, index: usize) -> (f64, f64) {
        (
            self.trim_phase_deg.get(index).copied().unwrap_or(0.0),
            self.trim_gain_db.get(index).copied().unwrap_or(0.0),
        )
    }

    #[must_use]
    pub fn form() -> Vec<SettingField> {
        vec![
            SettingField::new("forward_deg", "Forward", azimuth())
                .title("True azimuth the array faces"),
            SettingField::new("azimuth_deg", "Azimuth", azimuth())
                .title("Beam direction from forward, while no bearing is wired"),
            SettingField::new(
                "nulls_deg",
                "Nulls",
                Control::numbers(azimuth(), MAX_TRANSMIT_NULLS),
            )
            .title("Azimuths from forward to stay silent towards")
            .quiet(Vec::<f64>::new()),
            SettingField::new("probe_deg", "Probe", azimuth())
                .title("Where the calibration probe stands, from forward")
                .section("Calibration"),
            SettingField::new(
                "trim_phase_deg",
                "Phase",
                per_element(NumberSpec::new(-180.0, 180.0, 0.1).unit("°")),
            )
            .title("Phase each element's chain adds against the first, in antenna order")
            .quiet(Vec::<f64>::new())
            .section("Calibration"),
            SettingField::new(
                "trim_gain_db",
                "Gain",
                per_element(
                    NumberSpec::new(-MAX_TRANSMIT_TRIM_DB, MAX_TRANSMIT_TRIM_DB, 0.1).unit("dB"),
                ),
            )
            .title("Gain each element's chain adds against the first, in antenna order")
            .quiet(Vec::<f64>::new())
            .section("Calibration"),
        ]
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct TransmitArrayNode {
    #[serde(default)]
    pub settings: TransmitArrayParams,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum TransmitArrayAction {
    /// Sends a pilot from each element in turn and measures it on the probe lane.
    Calibrate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CalProgress {
    pub step: u32,
    pub steps: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct TransmitArrayStatus {
    /// The transmit array node the transmitter sends through.
    pub node: String,
    /// The radio's transmit lane each antenna is, in antenna order.
    pub lanes: Vec<u32>,
    /// The beam as it is radiated: its pattern, its aim and what each antenna is fed.
    pub beam: crate::processor::view::PatternView,
    /// Whether the element chains were measured since the transmitter last moved.
    #[serde(default)]
    pub calibrated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calibrating: Option<CalProgress>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_parse_from_nothing_and_hold() {
        let params: TransmitArrayParams = serde_json::from_str("{}").expect("defaults");
        assert_eq!(params, TransmitArrayParams::default());
        assert_eq!(params.problem(), None);
        assert_eq!(params.trim(3), (0.0, 0.0));
    }

    #[test]
    fn what_it_cannot_hold_is_refused() {
        let base = TransmitArrayParams::default;
        for (bad, problem) in [
            (
                TransmitArrayParams {
                    azimuth_deg: f64::NAN,
                    ..base()
                },
                "Azimuth out of range",
            ),
            (
                TransmitArrayParams {
                    nulls_deg: vec![0.0; MAX_TRANSMIT_NULLS + 1],
                    ..base()
                },
                "Nulls out of range",
            ),
            (
                TransmitArrayParams {
                    trim_phase_deg: vec![f64::INFINITY],
                    ..base()
                },
                "Phase trim out of range",
            ),
            (
                TransmitArrayParams {
                    trim_gain_db: vec![0.0, MAX_TRANSMIT_TRIM_DB + 1.0],
                    ..base()
                },
                "Gain trim out of range",
            ),
            (
                TransmitArrayParams {
                    geometry: ArrayGeometry::Ula {
                        spacing_m: 0.0,
                        axis_deg: 0.0,
                    },
                    ..base()
                },
                "Spacing out of range",
            ),
        ] {
            assert_eq!(bad.problem(), Some(problem));
        }
    }

    #[test]
    fn every_form_field_is_a_setting() {
        let stored = serde_json::to_value(TransmitArrayParams::default()).expect("json");
        for field in TransmitArrayParams::form() {
            assert!(stored.get(&field.key).is_some(), "{}", field.key);
        }
    }
}
