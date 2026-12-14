use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    channel::{Control, SettingField},
    labelled,
    present::{Field, Unit, face_fields, number, text_of},
    sky::{SkyPointing, SkyUnit},
    spectrometer::SkyReading,
};

pub const MAX_SKY_MAP_READINGS: usize = 20_000;
pub const SKY_MAP_CELLS_DEG: [f64; 5] = [2.0, 3.0, 5.0, 10.0, 15.0];
const TURN: f64 = 360.0;
const HALF_TURN: f64 = 180.0;
const POLE: f64 = 90.0;

/// The sphere a sky map is laid on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SkyFrame {
    #[default]
    Galactic,
    Equatorial,
}

/// What of a reading a sky map shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SkyQuantity {
    #[default]
    Integral,
    Peak,
    Continuum,
    Power,
}

labelled! {
    SkyFrame {
        Galactic => "Galactic": "Galactic longitude and latitude, the centre in the middle",
        Equatorial => "Equatorial": "J2000 right ascension and declination",
    }
    SkyQuantity {
        Integral => "Line area": "Area under the line",
        Peak => "Line peak",
        Continuum => "Continuum": "Band level over the reference",
        Power => "Power": "Band power, uncalibrated",
    }
}

impl SkyFrame {
    /// Longitude and latitude of a pointing on this sphere.
    #[must_use]
    pub const fn of(self, pointing: &SkyPointing) -> (f64, f64) {
        match self {
            Self::Galactic => (pointing.longitude_deg, pointing.latitude_deg),
            Self::Equatorial => (pointing.ra_deg, pointing.dec_deg),
        }
    }
}

impl SkyQuantity {
    #[must_use]
    pub fn of(self, reading: &SkyReading) -> Option<f64> {
        match self {
            Self::Integral => reading.integral,
            Self::Peak => reading.peak,
            Self::Continuum => reading.continuum,
            Self::Power => Some(f64::from(reading.power_dbfs)),
        }
        .filter(|value| value.is_finite())
    }

    /// What a cell of this quantity is counted in, for readings calibrated as `unit`.
    #[must_use]
    pub fn unit_label(self, unit: SkyUnit) -> String {
        match self {
            Self::Integral => format!("{} km/s", unit.label()),
            Self::Peak | Self::Continuum => unit.label().to_owned(),
            Self::Power => "dBFS".to_owned(),
        }
    }

    fn shown(self, unit: SkyUnit, value: f64) -> f64 {
        match self {
            Self::Power => value,
            _ => unit.shown(value),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default)]
pub struct SkyMapParams {
    pub frame: SkyFrame,
    pub quantity: SkyQuantity,
    pub cell_deg: f64,
}

impl Default for SkyMapParams {
    fn default() -> Self {
        Self {
            frame: SkyFrame::default(),
            quantity: SkyQuantity::default(),
            cell_deg: 5.0,
        }
    }
}

impl SkyMapParams {
    #[must_use]
    pub fn valid(&self) -> bool {
        SKY_MAP_CELLS_DEG.contains(&self.cell_deg)
    }

    #[must_use]
    pub fn columns(&self) -> u32 {
        (TURN / self.cell_deg).round() as u32
    }

    #[must_use]
    pub fn rows(&self) -> u32 {
        (HALF_TURN / self.cell_deg).round() as u32
    }

    /// Column from longitude zero eastward and row from the south pole up.
    #[must_use]
    pub fn slot(&self, longitude_deg: f64, latitude_deg: f64) -> (u32, u32) {
        let column = (longitude_deg.rem_euclid(TURN) / self.cell_deg).floor() as u32;
        let row = ((latitude_deg.clamp(-POLE, POLE) + POLE) / self.cell_deg).floor() as u32;
        (
            column.min(self.columns().saturating_sub(1)),
            row.min(self.rows().saturating_sub(1)),
        )
    }

    #[must_use]
    pub fn centre(&self, column: u32, row: u32) -> (f64, f64) {
        (
            (f64::from(column) + 0.5) * self.cell_deg,
            (f64::from(row) + 0.5) * self.cell_deg - POLE,
        )
    }

    #[must_use]
    pub fn form() -> Vec<SettingField> {
        vec![
            SettingField::new("frame", "Frame", Control::choice::<SkyFrame>()),
            SettingField::new("quantity", "Show", Control::choice::<SkyQuantity>()),
            SettingField::new(
                "cell_deg",
                "Cell",
                Control::values(&SKY_MAP_CELLS_DEG, |cell| format!("{cell:.0}°")),
            )
            .title("Size of one map cell. Keep it under the beam width"),
        ]
    }

    /// The readings as map cells, each the mean of what fell in it weighted by how long each
    /// reading integrated. Readings calibrated differently from the newest are left out, since
    /// kelvin and ratios do not average.
    #[must_use]
    pub fn chart(&self, readings: &[SkyReading]) -> SkyChart {
        let unit = readings
            .last()
            .map_or_else(SkyUnit::default, |reading| reading.unit);
        let mut sums: BTreeMap<(u32, u32), (f64, f64, u32)> = BTreeMap::new();
        let mut left_out = 0;
        for reading in readings {
            let (Some(pointing), Some(value)) = (reading.pointing, self.quantity.of(reading))
            else {
                left_out += 1;
                continue;
            };
            let weight = reading.integration_s;
            if (self.quantity != SkyQuantity::Power && reading.unit != unit)
                || !weight.is_finite()
                || weight <= 0.0
            {
                left_out += 1;
                continue;
            }
            let (longitude_deg, latitude_deg) = self.frame.of(&pointing);
            let cell = sums
                .entry(self.slot(longitude_deg, latitude_deg))
                .or_default();
            cell.0 += value * weight;
            cell.1 += weight;
            cell.2 += 1;
        }
        SkyChart {
            unit,
            left_out,
            cells: sums
                .into_iter()
                .map(|((column, row), (sum, seconds, readings))| {
                    let (longitude_deg, latitude_deg) = self.centre(column, row);
                    SkyMapCell {
                        longitude_deg,
                        latitude_deg,
                        value: self.quantity.shown(unit, sum / seconds),
                        seconds,
                        readings,
                    }
                })
                .collect(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct SkyMapNode {
    #[serde(default)]
    pub settings: SkyMapParams,
}

/// One cell of a sky map, at its centre on the map's sphere.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct SkyMapCell {
    pub longitude_deg: f64,
    pub latitude_deg: f64,
    pub value: f64,
    /// Integration time behind the value.
    pub seconds: f64,
    pub readings: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SkyChart {
    pub unit: SkyUnit,
    pub cells: Vec<SkyMapCell>,
    /// Readings that carry no pointing, lack the shown quantity or are calibrated differently.
    pub left_out: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SkyMapAction {
    Clear,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct SkyMapStatus {
    pub node: String,
    pub frame: SkyFrame,
    pub quantity: SkyQuantity,
    pub cell_deg: f64,
    /// What a cell value is counted in.
    pub unit: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cells: Vec<SkyMapCell>,
    /// Readings held, the oldest dropped past the limit.
    #[serde(default)]
    pub readings: u32,
    #[serde(default)]
    pub left_out: u32,
    #[serde(default)]
    pub dropped: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// What the node waits for, never a fault: a wire, a setting or data still to come.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub readouts: Vec<Field>,
}

impl SkyMapStatus {
    /// The map of `readings` as `settings` lay it out.
    #[must_use]
    pub fn of(node: &str, settings: &SkyMapParams, readings: &[SkyReading]) -> Self {
        let chart = settings.chart(readings);
        Self {
            node: node.to_owned(),
            frame: settings.frame,
            quantity: settings.quantity,
            cell_deg: settings.cell_deg,
            unit: settings.quantity.unit_label(chart.unit),
            cells: chart.cells,
            readings: u32::try_from(readings.len()).unwrap_or(u32::MAX),
            left_out: chart.left_out,
            ..Self::default()
        }
    }

    #[must_use]
    pub fn peak(&self) -> Option<SkyMapCell> {
        self.cells
            .iter()
            .copied()
            .max_by(|a, b| a.value.total_cmp(&b.value))
    }

    #[must_use]
    pub fn with_readouts(mut self) -> Self {
        let peak = self.peak();
        let total = (TURN / self.cell_deg.max(1.0)) * (HALF_TURN / self.cell_deg.max(1.0));
        let covered = self.cells.len() as f64 / total * 100.0;
        self.readouts = face_fields(&[
            (
                "readings",
                "Readings",
                number(Some(self.readings), Unit::None, 0),
            ),
            (
                "covered",
                "Sky",
                number(
                    (!self.cells.is_empty()).then_some(covered),
                    Unit::Percent,
                    1,
                ),
            ),
            (
                "peak",
                "Peak",
                peak.and_then(|cell| text_of(format!("{:.1} {}", cell.value, self.unit))),
            ),
            (
                "peak_at",
                "At",
                peak.and_then(|cell| {
                    text_of(format!(
                        "{:.0}° {:+.0}°",
                        cell.longitude_deg, cell.latitude_deg
                    ))
                }),
            ),
        ]);
        self
    }
}

#[cfg(test)]
mod tests;
