use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::present::{FieldValue, Unit, number, text_of};

pub const HYDROGEN_LINE_HZ: f64 = 1_420_405_751.768;

const DEGREES_PER_HOUR: f64 = 15.0;
const MINUTES_PER_HOUR: f64 = 60.0;
const PERCENT: f64 = 100.0;

/// What a calibrated level is counted in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SkyUnit {
    /// Antenna temperature, once the system temperature is known.
    Kelvin,
    /// Excess over the system's own noise, as a fraction of it.
    #[default]
    Ratio,
}

impl SkyUnit {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Kelvin => "K",
            Self::Ratio => "%",
        }
    }

    /// `level` as its label counts it: a ratio shows as percent.
    #[must_use]
    pub fn shown(self, level: f64) -> f64 {
        match self {
            Self::Kelvin => level,
            Self::Ratio => level * PERCENT,
        }
    }

    #[must_use]
    pub fn field(self, level: Option<f64>) -> Option<FieldValue> {
        match self {
            Self::Kelvin => number(level, Unit::Kelvin, 1),
            Self::Ratio => number(level.map(|level| self.shown(level)), Unit::Percent, 2),
        }
    }
}

/// Where an antenna points: over its horizon, on the J2000 sky and in the galaxy.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct SkyPointing {
    pub azimuth_deg: f64,
    pub elevation_deg: f64,
    pub ra_deg: f64,
    pub dec_deg: f64,
    pub longitude_deg: f64,
    pub latitude_deg: f64,
}

impl SkyPointing {
    #[must_use]
    pub fn right_ascension(&self) -> String {
        right_ascension(self.ra_deg)
    }

    #[must_use]
    pub fn galactic(&self) -> String {
        format!("{:.1}° {:+.1}°", self.longitude_deg, self.latitude_deg)
    }
}

/// Right ascension in hours and minutes, as catalogues print it.
#[must_use]
pub fn right_ascension(ra_deg: f64) -> String {
    let minutes =
        (ra_deg.rem_euclid(360.0) / DEGREES_PER_HOUR * MINUTES_PER_HOUR * 10.0).round() / 10.0;
    let hours = (minutes / MINUTES_PER_HOUR).floor();
    format!(
        "{:02.0}h {:04.1}m",
        hours.rem_euclid(24.0),
        minutes - hours * MINUTES_PER_HOUR
    )
}

/// The rows every sky face shows for a pointing, empty until there is one.
#[must_use]
pub fn pointing_fields(
    pointing: Option<&SkyPointing>,
) -> [(&'static str, &'static str, Option<FieldValue>); 3] {
    [
        (
            "ra",
            "RA",
            pointing.and_then(|pointing| text_of(pointing.right_ascension())),
        ),
        (
            "dec",
            "Dec",
            number(pointing.map(|pointing| pointing.dec_deg), Unit::Degrees, 1),
        ),
        (
            "galactic",
            "l / b",
            pointing.and_then(|pointing| text_of(pointing.galactic())),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn right_ascension_reads_in_hours_and_minutes() {
        assert_eq!(right_ascension(350.85), "23h 23.4m");
        assert_eq!(right_ascension(0.0), "00h 00.0m");
        assert_eq!(right_ascension(359.999), "00h 00.0m");
        assert_eq!(right_ascension(-15.0), "23h 00.0m");
    }

    #[test]
    fn a_ratio_shows_as_percent_and_a_temperature_as_kelvin() {
        assert_eq!(SkyUnit::Ratio.shown(0.05), 5.0);
        assert_eq!(SkyUnit::Kelvin.shown(35.0), 35.0);
        assert_eq!(
            SkyUnit::Kelvin.field(Some(35.0)),
            number(Some(35.0), Unit::Kelvin, 1)
        );
        assert_eq!(
            SkyUnit::Ratio.field(Some(0.05)),
            number(Some(5.0), Unit::Percent, 2)
        );
    }

    #[test]
    fn a_missing_pointing_keeps_its_rows() {
        let rows = pointing_fields(None);
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|(_, _, value)| value.is_none()));
    }
}
