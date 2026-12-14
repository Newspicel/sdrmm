use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::{
    MAX_SIGNAL_MAP_BANDWIDTH_HZ, MAX_SIGNAL_MAP_OFFSET_HZ,
    channel::{Control, NumberSpec, SettingField},
    decode::EventKind,
    present::{EventPayload, Field, Presentation, Unit, face_fields, fields, number, text_of},
    sky::{HYDROGEN_LINE_HZ, SkyPointing, SkyUnit, pointing_fields},
};

pub const MAX_SPECTRUM_POINTS: usize = 1_024;
pub const MIN_INTEGRATION_S: u32 = 1;
pub const MAX_INTEGRATION_S: u32 = 86_400;
pub const MAX_BASELINE_ORDER: u8 = 7;
pub const MIN_LINE_HZ: f64 = 1e6;
pub const MAX_LINE_HZ: f64 = 300e9;
pub const MIN_LINE_WINDOW_KM_S: f64 = 5.0;
pub const MAX_LINE_WINDOW_KM_S: f64 = 2_000.0;
pub const MAX_LOAD_K: f64 = 5_000.0;
pub const MAX_SYSTEM_K: f64 = 100_000.0;
const BASELINE_ORDERS: [u8; 6] = [0, 1, 2, 3, 5, MAX_BASELINE_ORDER];
const HYDROXYL_LINES_HZ: [f64; 4] = [1_612.231e6, 1_665.401_8e6, 1_667.359e6, 1_720.53e6];
const KHZ: f64 = 1_000.0;
const MHZ: f64 = 1e6;
const TURN: f64 = 360.0;
const ZENITH: f64 = 90.0;
const CALIBRATION: &str = "Calibration";
const POINTING: &str = "Pointing";

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default)]
pub struct SpectrometerParams {
    pub offset_hz: i64,
    /// Unset integrates the whole lane.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bandwidth_hz: Option<u64>,
    /// Rest frequency of the line the velocity axis is laid on.
    pub rest_hz: f64,
    /// Half width around the line that the baseline fit leaves out.
    pub window_km_s: f64,
    pub integration_s: u32,
    pub baseline_order: u8,
    pub hot_k: f64,
    pub cold_k: f64,
    /// Unset measures it from the hot load and the reference.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_k: Option<f64>,
    /// Where a dish without a rotator points.
    pub azimuth_deg: f64,
    pub elevation_deg: f64,
}

impl Default for SpectrometerParams {
    fn default() -> Self {
        Self {
            offset_hz: 0,
            bandwidth_hz: None,
            rest_hz: HYDROGEN_LINE_HZ,
            window_km_s: 150.0,
            integration_s: 60,
            baseline_order: 1,
            hot_k: 290.0,
            cold_k: 10.0,
            system_k: None,
            azimuth_deg: 0.0,
            elevation_deg: ZENITH,
        }
    }
}

impl SpectrometerParams {
    #[must_use]
    pub fn problem(&self) -> Option<&'static str> {
        let checks = [
            (
                self.offset_hz.unsigned_abs() <= MAX_SIGNAL_MAP_OFFSET_HZ.unsigned_abs(),
                "Offset out of range",
            ),
            (
                self.bandwidth_hz
                    .is_none_or(|width| (1..=MAX_SIGNAL_MAP_BANDWIDTH_HZ).contains(&width)),
                "Width out of range",
            ),
            (
                (MIN_LINE_HZ..=MAX_LINE_HZ).contains(&self.rest_hz),
                "Line out of range",
            ),
            (
                (MIN_LINE_WINDOW_KM_S..=MAX_LINE_WINDOW_KM_S).contains(&self.window_km_s),
                "Window out of range",
            ),
            (
                (MIN_INTEGRATION_S..=MAX_INTEGRATION_S).contains(&self.integration_s),
                "Integrate out of range",
            ),
            (
                self.baseline_order <= MAX_BASELINE_ORDER,
                "Baseline out of range",
            ),
            (
                (0.0..=MAX_LOAD_K).contains(&self.cold_k),
                "Cold out of range",
            ),
            (
                self.hot_k > self.cold_k && self.hot_k <= MAX_LOAD_K,
                "Hot must be above Cold",
            ),
            (
                self.system_k
                    .is_none_or(|kelvin| kelvin > 0.0 && kelvin <= MAX_SYSTEM_K),
                "Tsys out of range",
            ),
            ((0.0..TURN).contains(&self.azimuth_deg), "Az out of range"),
            (
                (0.0..=ZENITH).contains(&self.elevation_deg),
                "El out of range",
            ),
        ];
        checks.iter().find(|(ok, _)| !ok).map(|(_, text)| *text)
    }

    #[must_use]
    pub fn valid(&self) -> bool {
        self.problem().is_none()
    }

    #[must_use]
    pub fn form() -> Vec<SettingField> {
        let mut form = Self::band_form();
        form.extend(Self::calibration_form());
        form.extend(Self::pointing_form());
        form
    }

    fn band_form() -> Vec<SettingField> {
        let max_offset = MAX_SIGNAL_MAP_OFFSET_HZ as f64;
        vec![
            SettingField::new(
                "offset_hz",
                "Offset",
                NumberSpec::new(-max_offset, max_offset, 100.0).scaled(KHZ, "kHz"),
            )
            .title("From the lane centre")
            .quiet(0),
            SettingField::new(
                "bandwidth_hz",
                "Width",
                NumberSpec::new(1.0, MAX_SIGNAL_MAP_BANDWIDTH_HZ as f64, 100.0)
                    .scaled(KHZ, "kHz")
                    .optional("full"),
            )
            .title("Band it integrates, empty for the whole lane")
            .quiet(Value::Null),
            SettingField::new(
                "rest_hz",
                "Line",
                NumberSpec::new(MIN_LINE_HZ, MAX_LINE_HZ, 1.0)
                    .scaled(MHZ, "MHz")
                    .presets(&Self::lines(), line_name),
            )
            .title("Rest frequency the velocity axis is laid on"),
            SettingField::new(
                "window_km_s",
                "Window",
                NumberSpec::new(MIN_LINE_WINDOW_KM_S, MAX_LINE_WINDOW_KM_S, 5.0).unit("km/s"),
            )
            .title("Half width around the line that the baseline leaves out"),
            SettingField::new(
                "integration_s",
                "Integrate",
                NumberSpec::new(
                    f64::from(MIN_INTEGRATION_S),
                    f64::from(MAX_INTEGRATION_S),
                    1.0,
                )
                .unit("s"),
            )
            .title("Length of one reading"),
            SettingField::new(
                "baseline_order",
                "Baseline",
                Control::values(&BASELINE_ORDERS, |order| match order {
                    0 => "Flat".to_owned(),
                    order => format!("Order {order}"),
                }),
            )
            .title("Polynomial fitted off the line and removed"),
        ]
    }

    fn calibration_form() -> Vec<SettingField> {
        let kelvin = |max: f64| NumberSpec::new(0.0, max, 1.0).unit("K");
        vec![
            SettingField::new("hot_k", "Hot", kelvin(MAX_LOAD_K))
                .title("Temperature of the hot load, such as the ground")
                .section(CALIBRATION),
            SettingField::new("cold_k", "Cold", kelvin(MAX_LOAD_K))
                .title("Sky temperature where the reference is taken")
                .section(CALIBRATION),
            SettingField::new(
                "system_k",
                "Tsys",
                NumberSpec::new(1.0, MAX_SYSTEM_K, 1.0)
                    .unit("K")
                    .optional("measured"),
            )
            .title("System temperature, empty to measure it from the hot load")
            .quiet(Value::Null)
            .section(CALIBRATION),
        ]
    }

    fn pointing_form() -> Vec<SettingField> {
        let fixed = "Where a dish without a rotator points";
        vec![
            SettingField::new(
                "azimuth_deg",
                "Az",
                NumberSpec::new(0.0, TURN - 1.0, 1.0).unit("°"),
            )
            .title(fixed)
            .section(POINTING),
            SettingField::new(
                "elevation_deg",
                "El",
                NumberSpec::new(0.0, ZENITH, 1.0).unit("°"),
            )
            .title(fixed)
            .section(POINTING),
        ]
    }

    fn lines() -> Vec<f64> {
        std::iter::once(HYDROGEN_LINE_HZ)
            .chain(HYDROXYL_LINES_HZ)
            .collect()
    }
}

fn line_name(rest_hz: f64) -> String {
    if rest_hz == HYDROGEN_LINE_HZ {
        "Hydrogen".to_owned()
    } else {
        format!("OH {:.0}", rest_hz / MHZ)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct SpectrometerNode {
    #[serde(default)]
    pub settings: SpectrometerParams,
    /// The operator started it; the server keeps it integrating across restarts and switches.
    #[serde(default)]
    pub running: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SpectrometerAction {
    /// Starts the integration again and forgets the last reading.
    Clear,
    /// Keeps the running integration as the off source reference.
    Reference,
    /// Keeps the running integration as the hot load.
    Hot,
    /// Drops the reference and the hot load.
    Forget,
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::IntoParams,
)]
#[into_params(parameter_in = Query)]
pub struct SpectrumQuery {
    #[serde(default)]
    pub take: SpectrumTake,
}

/// Which spectrum of a spectrometer a download takes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SpectrumTake {
    /// The one its face shows: the integration under way, or the last one between two.
    #[default]
    Shown,
    /// The last integration that ran its full length.
    Finished,
}

/// A flat spectrum on its frequency axis and on the velocity axis of its line.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct SkySpectrum {
    pub first_hz: f64,
    pub step_hz: f64,
    /// A bin nothing measured, such as the radio's own carrier, is empty.
    pub values: Vec<Option<f32>>,
    pub unit: SkyUnit,
    pub first_km_s: f64,
    pub step_km_s: f64,
    /// Velocities are against the local standard of rest, not against the antenna.
    pub lsr: bool,
    /// Bins the baseline fit left out.
    pub line_from: u32,
    pub line_to: u32,
}

/// One finished integration: where the antenna pointed and what stood in the band.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct SkyReading {
    pub frequency_hz: f64,
    pub bandwidth_hz: f64,
    pub rest_hz: f64,
    pub integration_s: f64,
    pub unit: SkyUnit,
    pub power_dbfs: f32,
    /// Band level over the reference, off the line. Needs a reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuum: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub velocity_km_s: Option<f64>,
    /// Area under the line, in its unit times km/s.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integral: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub noise: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_k: Option<f64>,
    #[serde(default)]
    pub lsr: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointing: Option<SkyPointing>,
}

impl SkyReading {
    fn area(&self) -> Option<String> {
        self.integral.map(|integral| {
            format!(
                "{:.1} {} km/s",
                self.unit.shown(integral),
                self.unit.label()
            )
        })
    }

    fn measured(
        &self,
    ) -> [(
        &'static str,
        &'static str,
        Option<crate::present::FieldValue>,
    ); 7] {
        [
            (
                "integration",
                "Integrated",
                number(
                    Some(self.integration_s).filter(|seconds| *seconds > 0.0),
                    Unit::Seconds,
                    0,
                ),
            ),
            ("system", "Tsys", number(self.system_k, Unit::Kelvin, 0)),
            ("peak", "Peak", self.unit.field(self.peak)),
            (
                "velocity",
                "Velocity",
                number(self.velocity_km_s, Unit::KilometresPerSecond, 1),
            ),
            ("integral", "Line", self.area().and_then(text_of)),
            ("noise", "Noise", self.unit.field(self.noise)),
            ("continuum", "Continuum", self.unit.field(self.continuum)),
        ]
    }

    fn summary(&self) -> String {
        let place = self
            .pointing
            .map_or_else(String::new, |pointing| format!("{}: ", pointing.galactic()));
        match (self.peak, self.velocity_km_s) {
            (Some(peak), Some(velocity)) => format!(
                "{place}{:.1} {} at {velocity:.1} km/s",
                self.unit.shown(peak),
                self.unit.label()
            ),
            _ => format!("{place}{:.1} dBFS", self.power_dbfs),
        }
    }
}

impl EventPayload for SkyReading {
    fn present(&self, _kind: &EventKind) -> Presentation {
        let pointing = self.pointing;
        let mut rows = self.measured().to_vec();
        rows.extend(pointing_fields(pointing.as_ref()));
        rows.push((
            "azimuth",
            "Az",
            number(pointing.map(|at| at.azimuth_deg), Unit::Degrees, 1),
        ));
        rows.push((
            "elevation",
            "El",
            number(pointing.map(|at| at.elevation_deg), Unit::Degrees, 1),
        ));
        rows.push((
            "power",
            "Power",
            number(Some(self.power_dbfs), Unit::Dbfs, 2),
        ));
        Presentation {
            fields: fields(&rows),
            ..Presentation::of(self.summary())
        }
    }

    fn merge(&mut self, newer: &Self) {
        *self = *newer;
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct SpectrometerStatus {
    pub node: String,
    pub running: bool,
    /// The running integration, or the last one when stopped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spectrum: Option<SkySpectrum>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reading: Option<SkyReading>,
    /// An off source reference is held.
    #[serde(default)]
    pub reference: bool,
    /// A hot load is held.
    #[serde(default)]
    pub hot: bool,
    /// Readings finished since it started.
    #[serde(default)]
    pub readings: u64,
    /// Spectrum frames that arrived faster than they were read.
    #[serde(default)]
    pub lost_frames: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// What the node waits for, never a fault: a wire, a setting or data still to come.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub readouts: Vec<Field>,
}

impl SpectrometerStatus {
    #[must_use]
    pub fn with_readouts(mut self) -> Self {
        let reading = self.reading.unwrap_or_default();
        let mut rows = reading.measured().to_vec();
        rows.extend(pointing_fields(reading.pointing.as_ref()));
        rows.push((
            "lost",
            "Lost",
            number(
                Some(self.lost_frames as f64).filter(|lost| *lost > 0.0),
                Unit::None,
                0,
            ),
        ));
        self.readouts = face_fields(&rows);
        self
    }
}

#[cfg(test)]
mod tests;
