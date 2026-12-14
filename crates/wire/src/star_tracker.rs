use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    channel::{Control, NumberSpec, SettingField},
    labelled,
    present::{Field, FieldValue, Unit, face_fields, number, text},
    sky::{SkyPointing, pointing_fields},
};

const TURN: f64 = 360.0;
const POLE: f64 = 90.0;
const DEGREES_PER_HOUR: f64 = 15.0;

/// What a star tracker follows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SkyTarget {
    #[default]
    Sun,
    Moon,
    CasA,
    CygA,
    TauA,
    VirA,
    SgrA,
    Equatorial,
    Galactic,
}

labelled! {
    SkyTarget {
        Sun => "Sun",
        Moon => "Moon",
        CasA => "Cassiopeia A": "Supernova remnant, the brightest source after the Sun",
        CygA => "Cygnus A": "Radio galaxy",
        TauA => "Taurus A": "Crab nebula",
        VirA => "Virgo A": "Radio galaxy M87",
        SgrA => "Sagittarius A": "Centre of the galaxy",
        Equatorial => "RA / Dec": "A J2000 position",
        Galactic => "Galactic": "A galactic longitude and latitude",
    }
}

impl SkyTarget {
    /// J2000 right ascension and declination in degrees of a source that stands still.
    #[must_use]
    pub const fn j2000(self) -> Option<(f64, f64)> {
        match self {
            Self::CasA => Some((350.85, 58.815)),
            Self::CygA => Some((299.868_2, 40.733_9)),
            Self::TauA => Some((83.633_1, 22.014_5)),
            Self::VirA => Some((187.705_9, 12.391_1)),
            Self::SgrA => Some((266.416_8, -29.007_8)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default)]
pub struct StarTrackerParams {
    pub target: SkyTarget,
    pub ra_deg: f64,
    pub dec_deg: f64,
    /// Galactic longitude.
    pub longitude_deg: f64,
    /// Galactic latitude.
    pub latitude_deg: f64,
}

impl StarTrackerParams {
    #[must_use]
    pub fn valid(&self) -> bool {
        (0.0..TURN).contains(&self.ra_deg)
            && (-POLE..=POLE).contains(&self.dec_deg)
            && (0.0..TURN).contains(&self.longitude_deg)
            && (-POLE..=POLE).contains(&self.latitude_deg)
    }

    #[must_use]
    pub fn form() -> Vec<SettingField> {
        let latitude = || NumberSpec::new(-POLE, POLE, 0.1).unit("°");
        vec![
            SettingField::new("target", "Target", Control::choice::<SkyTarget>()),
            SettingField::new(
                "ra_deg",
                "RA",
                NumberSpec::new(0.0, TURN - 0.15, 0.15).scaled(DEGREES_PER_HOUR, "h"),
            )
            .title("J2000 right ascension")
            .when("target", [SkyTarget::Equatorial]),
            SettingField::new("dec_deg", "Dec", latitude())
                .title("J2000 declination")
                .when("target", [SkyTarget::Equatorial]),
            SettingField::new(
                "longitude_deg",
                "l",
                NumberSpec::new(0.0, TURN - 0.1, 0.1).unit("°"),
            )
            .title("Galactic longitude")
            .when("target", [SkyTarget::Galactic]),
            SettingField::new("latitude_deg", "b", latitude())
                .title("Galactic latitude")
                .when("target", [SkyTarget::Galactic]),
        ]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct StarTrackerNode {
    #[serde(default)]
    pub settings: StarTrackerParams,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct StarTrackerStatus {
    pub node: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointing: Option<SkyPointing>,
    /// The target stands over the horizon.
    #[serde(default)]
    pub visible: bool,
    /// When it next sets, or rises while it is down. Unset for a target that never crosses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crossing: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub driving: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// What the node waits for, never a fault: a wire, a setting or data still to come.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub readouts: Vec<Field>,
}

impl StarTrackerStatus {
    #[must_use]
    pub fn with_readouts(mut self) -> Self {
        let pointing = self.pointing;
        let mut rows = vec![("target", "Target", text(self.name.as_deref()))];
        rows.extend(pointing_fields(pointing.as_ref()));
        rows.extend([
            (
                "azimuth",
                "Az",
                number(pointing.map(|at| at.azimuth_deg), Unit::Degrees, 1),
            ),
            (
                "elevation",
                "El",
                number(pointing.map(|at| at.elevation_deg), Unit::Degrees, 1),
            ),
            (
                "crossing",
                if self.visible { "Sets" } else { "Rises" },
                self.crossing.clone().map(FieldValue::Time),
            ),
        ]);
        self.readouts = face_fields(&rows);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SettingChoice;

    #[test]
    fn the_defaults_follow_the_sun() {
        let params = StarTrackerParams::default();
        assert!(params.valid());
        assert_eq!(params.target, SkyTarget::Sun);
    }

    #[test]
    fn positions_off_the_sphere_are_refused() {
        let base = StarTrackerParams::default();
        for bad in [
            StarTrackerParams {
                ra_deg: 360.0,
                ..base
            },
            StarTrackerParams {
                dec_deg: 90.5,
                ..base
            },
            StarTrackerParams {
                longitude_deg: -1.0,
                ..base
            },
            StarTrackerParams {
                latitude_deg: f64::NAN,
                ..base
            },
        ] {
            assert!(!bad.valid(), "{bad:?}");
        }
    }

    #[test]
    fn only_fixed_sources_carry_a_position() {
        for target in SkyTarget::all() {
            let moves_or_typed = matches!(
                target,
                SkyTarget::Sun | SkyTarget::Moon | SkyTarget::Equatorial | SkyTarget::Galactic
            );
            assert_eq!(target.j2000().is_none(), moves_or_typed, "{target:?}");
        }
    }

    #[test]
    fn every_form_field_is_a_setting() {
        let stored = serde_json::to_value(StarTrackerParams::default()).unwrap();
        for field in StarTrackerParams::form() {
            assert!(stored.get(&field.key).is_some(), "{}", field.key);
        }
    }

    #[test]
    fn an_idle_tracker_keeps_every_readout_row() {
        let idle = StarTrackerStatus::default().with_readouts();
        assert_eq!(idle.readouts.len(), 7);
        assert_eq!(idle.readouts[6].label, "Rises");
        let up = StarTrackerStatus {
            visible: true,
            crossing: Some("2026-12-14T16:00:00Z".to_owned()),
            ..StarTrackerStatus::default()
        }
        .with_readouts();
        assert_eq!(up.readouts[6].label, "Sets");
    }
}
