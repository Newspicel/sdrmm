use super::{
    EuCategory, EuClassification, RemoteIdFrame, RemoteIdLocation, RemoteIdMessage, RemoteIdSystem,
    UaStatus, UaType,
};
use sdrmm_wire::geo::distance_m;
use sdrmm_wire::present::Field;
use sdrmm_wire::present::Unit;
use sdrmm_wire::present::count;
use sdrmm_wire::present::fields;
use sdrmm_wire::present::lat_lon;
use sdrmm_wire::present::number;
use sdrmm_wire::present::position;
use sdrmm_wire::present::text;
use sdrmm_wire::present::text_of;

impl RemoteIdFrame {
    pub(super) fn fields(&self) -> Vec<Field> {
        let dji = self.dji.as_ref();
        let mut shown = fields(&[
            ("uas_id", "UAS ID", text(self.uas_id.as_deref())),
            (
                "model",
                "Model",
                text(dji.and_then(|dji| dji.model.as_deref())),
            ),
            (
                "type",
                "Type",
                self.ua_type().and_then(UaType::label).and_then(text_of),
            ),
        ]);
        shown.extend(self.location().map_or_default(location_fields));
        shown.extend(
            self.system()
                .map_or_default(|system| self.pilot_fields(system)),
        );
        shown.extend(fields(&[
            ("operator", "Operator", text(self.operator_id())),
            ("description", "Description", text(self.self_id())),
            ("auth_pages", "Auth pages", count(self.auth_pages())),
            (
                "home",
                "Home",
                dji.and_then(|dji| position(dji.home_lat, dji.home_lon)),
            ),
            ("link", "Link", text_of(self.transport.label())),
            (
                "encryption",
                "Encryption",
                dji.and_then(|dji| dji.seal)
                    .and_then(|seal| text_of(seal.label())),
            ),
            (
                "frequency",
                "Frequency",
                number(dji.and_then(|dji| dji.frequency_hz), Unit::Hz, 0),
            ),
            ("phy", "PHY", text_of(self.phy.label())),
            ("address", "Address", text(filled(&self.address))),
            ("channel", "Channel", count(self.channel)),
            ("ssid", "SSID", text(self.ssid.as_deref())),
            ("counter", "Counter", count(self.counter)),
            (
                "level",
                "Level",
                number(Some(self.level_dbfs), Unit::Dbfs, 1),
            ),
        ]));
        shown
    }

    fn pilot_fields(&self, system: &RemoteIdSystem) -> Vec<Field> {
        let drone = self.location().and_then(|at| lat_lon(at.lat, at.lon));
        let pilot = lat_lon(system.operator_lat, system.operator_lon);
        let distance = drone
            .zip(pilot)
            .map(|(drone, pilot)| distance_m(drone, pilot));
        fields(&[
            (
                "pilot",
                "Pilot",
                position(system.operator_lat, system.operator_lon),
            ),
            (
                "pilot_distance",
                "Pilot distance",
                number(distance, Unit::Metres, 0),
            ),
            (
                "pilot_altitude",
                "Pilot altitude",
                number(system.operator_altitude_m, Unit::Metres, 0),
            ),
            (
                "eu_class",
                "EU class",
                system.classification.and_then(eu_class),
            ),
        ])
    }

    fn ua_type(&self) -> Option<UaType> {
        self.messages.iter().find_map(|message| match message {
            RemoteIdMessage::BasicId { ua_type, .. } => Some(*ua_type),
            _ => None,
        })
    }

    fn operator_id(&self) -> Option<&str> {
        self.messages.iter().find_map(|message| match message {
            RemoteIdMessage::OperatorId { operator_id, .. } => filled(operator_id),
            _ => None,
        })
    }

    fn self_id(&self) -> Option<&str> {
        self.messages.iter().find_map(|message| match message {
            RemoteIdMessage::SelfId { text, .. } => filled(text),
            _ => None,
        })
    }

    fn auth_pages(&self) -> Option<u32> {
        let pages = self
            .messages
            .iter()
            .filter(|message| matches!(message, RemoteIdMessage::Authentication { .. }))
            .count();
        u32::try_from(pages).ok().filter(|pages| *pages > 0)
    }
}

fn filled(text: &str) -> Option<&str> {
    Some(text).filter(|text| !text.trim().is_empty())
}

fn location_fields(at: &RemoteIdLocation) -> Vec<Field> {
    fields(&[
        ("status", "Status", at.status.label().and_then(text_of)),
        ("position", "Position", position(at.lat, at.lon)),
        ("height", "Height", number(at.height_m, Unit::Metres, 1)),
        (
            "altitude",
            "Altitude",
            number(at.geodetic_altitude_m, Unit::Metres, 1),
        ),
        (
            "pressure_altitude",
            "Pressure altitude",
            number(at.pressure_altitude_m, Unit::Metres, 1),
        ),
        (
            "speed",
            "Speed",
            number(at.speed_mps, Unit::MetresPerSecond, 2),
        ),
        ("track", "Track", number(at.track_deg, Unit::Degrees, 0)),
        (
            "climb",
            "Climb",
            number(at.vertical_speed_mps, Unit::MetresPerSecond, 1),
        ),
        (
            "accuracy",
            "Accuracy",
            number(at.horizontal_accuracy_m, Unit::Metres, 0),
        ),
        (
            "past_hour",
            "Past hour",
            number(at.seconds_after_hour, Unit::Seconds, 1),
        ),
    ])
}

fn eu_class(classification: EuClassification) -> Option<sdrmm_wire::present::FieldValue> {
    let category = classification.category.label();
    match classification.class {
        Some(class) => text_of(format!("{category} C{class}")),
        None => text_of(category),
    }
}

impl UaType {
    const fn label(self) -> Option<&'static str> {
        Some(match self {
            Self::None => return None,
            Self::Aeroplane => "Aeroplane",
            Self::Rotorcraft => "Multirotor",
            Self::Gyroplane => "Gyroplane",
            Self::HybridLift => "VTOL",
            Self::Ornithopter => "Ornithopter",
            Self::Glider => "Glider",
            Self::Kite => "Kite",
            Self::FreeBalloon => "Balloon",
            Self::CaptiveBalloon => "Captive balloon",
            Self::Airship => "Airship",
            Self::Parachute => "Parachute",
            Self::Rocket => "Rocket",
            Self::TetheredAircraft => "Tethered",
            Self::GroundObstacle => "Obstacle",
            Self::Other => "Other",
        })
    }
}

impl UaStatus {
    const fn label(self) -> Option<&'static str> {
        Some(match self {
            Self::Undeclared => return None,
            Self::Ground => "Ground",
            Self::Airborne => "Airborne",
            Self::Emergency => "Emergency",
            Self::SystemFailure => "RID failure",
            Self::Reserved => "Reserved",
        })
    }
}

impl EuCategory {
    const fn label(self) -> &'static str {
        match self {
            Self::Undeclared => "undeclared",
            Self::Open => "open",
            Self::Specific => "specific",
            Self::Certified => "certified",
            Self::Reserved => "reserved",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote_id::{HeightReference, OperatorLocationType, RemoteIdPhy, RemoteIdTransport};
    use sdrmm_wire::EventKind;
    use sdrmm_wire::present::EventPayload;

    fn location() -> RemoteIdLocation {
        RemoteIdLocation {
            status: UaStatus::Ground,
            lat: Some(47.198_710_3),
            lon: Some(8.730_237_1),
            track_deg: Some(84.0),
            speed_mps: None,
            vertical_speed_mps: None,
            pressure_altitude_m: None,
            geodetic_altitude_m: None,
            height_m: Some(0.0),
            height_reference: HeightReference::Takeoff,
            horizontal_accuracy_m: None,
            vertical_accuracy_m: None,
            pressure_accuracy_m: None,
            speed_accuracy_mps: None,
            seconds_after_hour: None,
            timestamp_accuracy_s: None,
        }
    }

    fn system() -> RemoteIdSystem {
        RemoteIdSystem {
            operator_location_type: OperatorLocationType::Takeoff,
            operator_lat: Some(47.198_710_3),
            operator_lon: Some(8.731_237_1),
            operator_altitude_m: None,
            area_count: 1,
            area_radius_m: 0,
            area_ceiling_m: None,
            area_floor_m: None,
            classification: Some(EuClassification {
                category: EuCategory::Open,
                class: Some(1),
            }),
            timestamp: None,
        }
    }

    fn frame(messages: Vec<RemoteIdMessage>) -> RemoteIdFrame {
        RemoteIdFrame {
            transport: RemoteIdTransport::WifiBeacon,
            phy: RemoteIdPhy::Ofdm,
            address: "90:3A:E6:5B:C8:A8".to_owned(),
            channel: None,
            counter: None,
            uas_id: Some("1588E040445AC004418".to_owned()),
            ssid: None,
            level_dbfs: -50.0,
            messages,
            dji: None,
        }
    }

    #[test]
    fn a_drone_lists_its_place_link_and_pilot() {
        let view = frame(vec![
            RemoteIdMessage::BasicId {
                id_type: crate::remote_id::UasIdType::SerialNumber,
                ua_type: UaType::Rotorcraft,
                uas_id: "1588E040445AC004418".to_owned(),
            },
            RemoteIdMessage::Location(location()),
            RemoteIdMessage::System(system()),
            RemoteIdMessage::OperatorId {
                id_type: 0,
                operator_id: "FIN87astrdge12k8".to_owned(),
            },
        ])
        .present(&EventKind::named("remote_id"));
        assert_eq!(
            view.labels(),
            [
                "UAS ID",
                "Type",
                "Status",
                "Position",
                "Height",
                "Track",
                "Pilot",
                "Pilot distance",
                "EU class",
                "Operator",
                "Link",
                "PHY",
                "Address",
                "Level"
            ]
        );
        assert_eq!(view.field("Type"), text(Some("Multirotor")).as_ref());
        assert_eq!(view.field("Status"), text(Some("Ground")).as_ref());
        assert_eq!(view.field("Link"), text(Some("Wi-Fi beacon")).as_ref());
        assert_eq!(view.field("EU class"), text(Some("open C1")).as_ref());
        let Some(sdrmm_wire::present::FieldValue::Number { value, .. }) =
            view.field("Pilot distance")
        else {
            panic!("pilot distance");
        };
        assert!((value - 75.6).abs() < 1.0, "{value}");
    }

    #[test]
    fn undeclared_type_and_status_stay_hidden() {
        let view = frame(vec![
            RemoteIdMessage::BasicId {
                id_type: crate::remote_id::UasIdType::None,
                ua_type: UaType::None,
                uas_id: String::new(),
            },
            RemoteIdMessage::Location(RemoteIdLocation {
                status: UaStatus::Undeclared,
                ..location()
            }),
        ])
        .present(&EventKind::named("remote_id"));
        assert_eq!(view.field("Type"), None);
        assert_eq!(view.field("Status"), None);
        assert_eq!(view.field("Pilot"), None);
    }

    #[test]
    fn an_empty_operator_id_gives_way_to_a_later_one() {
        let view = frame(vec![
            RemoteIdMessage::OperatorId {
                id_type: 0,
                operator_id: String::new(),
            },
            RemoteIdMessage::OperatorId {
                id_type: 0,
                operator_id: "FIN87astrdge12k8".to_owned(),
            },
        ])
        .present(&EventKind::named("remote_id"));
        assert_eq!(
            view.field("Operator"),
            text(Some("FIN87astrdge12k8")).as_ref()
        );
    }
}
