use sdrmm_wire::{Capability, EventContract, Hue, KindSpec, KindView, Symbol};
use serde::{Deserialize, Serialize};

use sdrmm_modem::ble::{BAND_RATE_HZ, CHANNEL_SPACING_HZ, RATE_HZ};
use sdrmm_modem::ocusync;
use sdrmm_wire::EventKind;

use sdrmm_wire::labelled;
use sdrmm_wire::present::EventPayload;
use sdrmm_wire::present::Place;
use sdrmm_wire::present::Presentation;
use sdrmm_wire::present::bearing;
use sdrmm_wire::present::lat_lon;

labelled! {
    RemoteIdLink {
        Bluetooth => "Bluetooth": "One Bluetooth channel at 4 MS/s",
        BluetoothBand => "BT band": "Every Bluetooth channel in a 20 MS/s window, for long range",
        Wifi => "Wi-Fi": "One 20 MHz Wi-Fi channel",
        OcuSync => "OcuSync": "DJI DroneID on one OcuSync frequency",
    }
}

mod fields;

pub const WIDE_RATE_HZ: f64 = BAND_RATE_HZ;

pub const WIFI_CHANNEL_WIDTH_HZ: f64 = 20_000_000.0;

/// The burst and room for a transmitter off its frequency.
const OCUSYNC_WIDTH_HZ: f64 = 9_400_000.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteIdLink {
    #[default]
    Bluetooth,
    BluetoothBand,
    Wifi,
    OcuSync,
}

impl RemoteIdLink {
    #[must_use]
    pub fn input_rate_hz(self) -> f64 {
        match self {
            Self::Bluetooth => RATE_HZ,
            Self::BluetoothBand | Self::Wifi => WIDE_RATE_HZ,
            Self::OcuSync => ocusync::RATE_HZ,
        }
    }

    #[must_use]
    pub fn bandwidth_hz(self) -> f64 {
        match self {
            Self::Bluetooth => CHANNEL_SPACING_HZ,
            Self::BluetoothBand => WIDE_RATE_HZ - CHANNEL_SPACING_HZ,
            Self::Wifi => WIFI_CHANNEL_WIDTH_HZ,
            Self::OcuSync => OCUSYNC_WIDTH_HZ,
        }
    }
}

/// A key for encrypted `DroneID` in hex: a 16-byte session key or a 32-byte SM2 private key.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DroneIdKey {
    #[serde(default)]
    pub key: String,
}

impl std::fmt::Debug for DroneIdKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DroneIdKey")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteIdParams {
    #[serde(default)]
    pub link: RemoteIdLink,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<DroneIdKey>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteIdTransport {
    BluetoothLegacy,
    BluetoothExtended,
    WifiBeacon,
    WifiBeaconFrench,
    WifiBeaconDji,
    WifiNan,
    OcuSync,
}

impl RemoteIdTransport {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::BluetoothLegacy => "BT4",
            Self::BluetoothExtended => "BT5",
            Self::WifiBeacon => "Wi-Fi beacon",
            Self::WifiBeaconFrench => "Wi-Fi FR",
            Self::WifiBeaconDji => "DJI",
            Self::WifiNan => "Wi-Fi NAN",
            Self::OcuSync => "OcuSync",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteIdPhy {
    Le1m,
    LeCodedS8,
    LeCodedS2,
    Dsss1m,
    Dsss2m,
    Cck5m5,
    Cck11m,
    Ofdm,
}

impl RemoteIdPhy {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Le1m => "LE 1M",
            Self::LeCodedS8 => "LE Coded S8",
            Self::LeCodedS2 => "LE Coded S2",
            Self::Dsss1m => "DSSS 1 Mb/s",
            Self::Dsss2m => "DSSS 2 Mb/s",
            Self::Cck5m5 => "CCK 5.5 Mb/s",
            Self::Cck11m => "CCK 11 Mb/s",
            Self::Ofdm => "OFDM",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UasIdType {
    None,
    SerialNumber,
    CaaRegistration,
    UtmAssigned,
    SpecificSession,
    FrenchIdentifier,
    Reserved,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UaType {
    None,
    Aeroplane,
    Rotorcraft,
    Gyroplane,
    HybridLift,
    Ornithopter,
    Glider,
    Kite,
    FreeBalloon,
    CaptiveBalloon,
    Airship,
    Parachute,
    Rocket,
    TetheredAircraft,
    GroundObstacle,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UaStatus {
    Undeclared,
    Ground,
    Airborne,
    Emergency,
    SystemFailure,
    Reserved,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeightReference {
    Takeoff,
    Ground,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthType {
    None,
    UasIdSignature,
    OperatorIdSignature,
    MessageSetSignature,
    NetworkRemoteId,
    SpecificMethod,
    Reserved,
    Private,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperatorLocationType {
    Takeoff,
    LiveGnss,
    Fixed,
    Reserved,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EuCategory {
    Undeclared,
    Open,
    Specific,
    Certified,
    Reserved,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EuClassification {
    pub category: EuCategory,
    pub class: Option<u8>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RemoteIdLocation {
    pub status: UaStatus,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub track_deg: Option<f32>,
    pub speed_mps: Option<f32>,
    pub vertical_speed_mps: Option<f32>,
    pub pressure_altitude_m: Option<f32>,
    pub geodetic_altitude_m: Option<f32>,
    pub height_m: Option<f32>,
    pub height_reference: HeightReference,
    pub horizontal_accuracy_m: Option<f32>,
    pub vertical_accuracy_m: Option<f32>,
    pub pressure_accuracy_m: Option<f32>,
    pub speed_accuracy_mps: Option<f32>,
    pub seconds_after_hour: Option<f32>,
    pub timestamp_accuracy_s: Option<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RemoteIdSystem {
    pub operator_location_type: OperatorLocationType,
    pub operator_lat: Option<f64>,
    pub operator_lon: Option<f64>,
    pub operator_altitude_m: Option<f32>,
    pub area_count: u16,
    pub area_radius_m: u16,
    pub area_ceiling_m: Option<f32>,
    pub area_floor_m: Option<f32>,
    pub classification: Option<EuClassification>,
    pub timestamp: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RemoteIdMessage {
    BasicId {
        id_type: UasIdType,
        ua_type: UaType,
        uas_id: String,
    },
    Location(RemoteIdLocation),
    Authentication {
        auth_type: AuthType,
        page: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_page: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        length: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timestamp: Option<i64>,
        data: String,
    },
    SelfId {
        description_type: u8,
        text: String,
    },
    System(RemoteIdSystem),
    OperatorId {
        id_type: u8,
        operator_id: String,
    },
    Unknown {
        message_type: u8,
        data: String,
    },
}

/// Whether a held key opened an encrypted packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DroneIdSeal {
    Locked,
    Opened,
}

impl DroneIdSeal {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Locked => "encrypted",
            Self::Opened => "decrypted",
        }
    }
}

/// What only DJI's own broadcast says.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DjiDetails {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_lat: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_lon: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seal: Option<DroneIdSeal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frequency_hz: Option<f64>,
}

impl DjiDetails {
    /// Fills what this packet left out from an `older` one.
    fn completed(self, older: Self) -> Self {
        Self {
            model: self.model.or(older.model),
            home_lat: self.home_lat.or(older.home_lat),
            home_lon: self.home_lon.or(older.home_lon),
            seal: self.seal,
            frequency_hz: self.frequency_hz,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RemoteIdFrame {
    pub transport: RemoteIdTransport,
    pub phy: RemoteIdPhy,
    pub address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counter: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uas_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssid: Option<String>,
    pub level_dbfs: f32,
    pub messages: Vec<RemoteIdMessage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dji: Option<DjiDetails>,
}

impl RemoteIdFrame {
    pub fn location(&self) -> Option<&RemoteIdLocation> {
        self.messages.iter().find_map(|message| match message {
            RemoteIdMessage::Location(location) => Some(location),
            _ => None,
        })
    }

    pub fn system(&self) -> Option<&RemoteIdSystem> {
        self.messages.iter().find_map(|message| match message {
            RemoteIdMessage::System(system) => Some(system),
            _ => None,
        })
    }

    #[must_use]
    pub fn position(&self) -> Option<(f64, f64)> {
        let location = self.location()?;
        location.lat.zip(location.lon)
    }

    #[must_use]
    pub fn station(&self) -> String {
        self.uas_id.clone().unwrap_or_else(|| self.address.clone())
    }

    #[must_use]
    pub fn summary(&self) -> String {
        let mut parts = vec![self.station(), self.transport.label().to_owned()];
        if let Some(dji) = &self.dji {
            parts.extend(dji.model.clone());
            parts.extend(dji.seal.map(|seal| seal.label().to_owned()));
        }
        if let Some((lat, lon)) = self.position() {
            parts.push(format!("{lat:.5}, {lon:.5}"));
        }
        if let Some(height) = self.location().and_then(|location| location.height_m) {
            parts.push(format!("{height:.0} m"));
        }
        if let Some(system) = self.system()
            && let Some((lat, lon)) = system.operator_lat.zip(system.operator_lon)
        {
            parts.push(format!("pilot {lat:.5}, {lon:.5}"));
        }
        parts.extend(self.messages.iter().find_map(|message| match message {
            RemoteIdMessage::SelfId { text, .. } if !text.is_empty() => Some(text.clone()),
            RemoteIdMessage::OperatorId { operator_id, .. } => Some(operator_id.clone()),
            _ => None,
        }));
        parts.join(" · ")
    }
}

impl EventPayload for RemoteIdFrame {
    fn present(&self, _kind: &EventKind) -> Presentation {
        let location = self.location();
        Presentation {
            entity: Some(self.station()),
            place: location.and_then(|location| {
                lat_lon(location.lat, location.lon).map(|at| {
                    Place::at(at)
                        .heading(bearing(location.track_deg.map(f64::from)))
                        .altitude(location.geodetic_altitude_m)
                })
            }),
            fields: self.fields(),
            ..Presentation::of(self.summary())
        }
    }

    fn merge(&mut self, newer: &Self) {
        let fresh: Vec<_> = newer.messages.iter().map(slot).collect();
        let mut messages = newer.messages.clone();
        messages.extend(
            self.messages
                .drain(..)
                .filter(|message| !fresh.contains(&slot(message))),
        );
        *self = Self {
            uas_id: newer.uas_id.clone().or_else(|| self.uas_id.take()),
            ssid: newer.ssid.clone().or_else(|| self.ssid.take()),
            messages,
            dji: match (newer.dji.clone(), self.dji.take()) {
                (Some(newer), Some(older)) => Some(newer.completed(older)),
                (newer, older) => newer.or(older),
            },
            ..newer.clone()
        };
    }
}

fn slot(message: &RemoteIdMessage) -> (std::mem::Discriminant<RemoteIdMessage>, u16) {
    let detail = match message {
        RemoteIdMessage::BasicId { id_type, .. } => *id_type as u16,
        RemoteIdMessage::Authentication { page, .. } => u16::from(*page),
        RemoteIdMessage::Unknown { message_type, .. } => u16::from(*message_type),
        _ => 0,
    };
    (std::mem::discriminant(message), detail)
}

pub(crate) fn remote_id_kind() -> KindSpec {
    KindSpec::of::<RemoteIdFrame>("Remote ID", "Drones", Hue::Cyan)
        .caps(&[Capability::Log, Capability::Station, Capability::Geo])
        .symbol(Symbol::DRONE)
        .sighting()
        .view(KindView::table(&[
            "uas_id",
            "model",
            "type",
            "height",
            "speed",
            "pilot_distance",
            "operator",
            "link",
            "encryption",
            "level",
        ]))
        .build()
}

impl EventContract for RemoteIdFrame {
    const KIND: EventKind = EventKind::named("remote_id");
}

impl sdrmm_wire::DecoderSettings for RemoteIdParams {
    const TYPE_ID: &'static str = "remote_id";
}

#[cfg(test)]
mod model_tests {
    use super::*;

    fn located_drone() -> RemoteIdFrame {
        serde_json::from_str(r#"{"transport":"bluetooth_legacy","phy":"le1m","address":"D4:5A:21:0C:7E:19","uas_id":"1581F5FJD239C00DW22E","level_dbfs":-42.0,"messages":[{"type":"location","status":"airborne","lat":52.5163,"lon":13.3777,"height_m":84.0,"height_reference":"takeoff","track_deg":74.0}]}"#)
            .expect("drone fixture")
    }

    fn drone(messages: Vec<RemoteIdMessage>, uas_id: Option<&str>) -> RemoteIdFrame {
        let frame = located_drone();
        RemoteIdFrame {
            messages,
            uas_id: uas_id.map(str::to_owned),
            ..frame
        }
    }

    #[test]
    fn a_drone_keeps_earlier_messages_until_a_newer_one_of_the_same_kind() {
        let located = located_drone();
        let basic = RemoteIdMessage::BasicId {
            id_type: crate::remote_id::UasIdType::SerialNumber,
            ua_type: crate::remote_id::UaType::Rotorcraft,
            uas_id: "1581F5FJD239C00DW22E".to_owned(),
        };
        let operator = RemoteIdMessage::OperatorId {
            id_type: 0,
            operator_id: "FIN87astrdge12k8".to_owned(),
        };
        let mut first = drone(vec![basic, operator], Some("1581F5FJD239C00DW22E"));
        first.merge(&drone(located.messages, None));
        let kinds: Vec<_> = first
            .messages
            .iter()
            .map(|message| match message {
                RemoteIdMessage::Location(_) => "location",
                RemoteIdMessage::BasicId { .. } => "basic_id",
                RemoteIdMessage::OperatorId { .. } => "operator_id",
                _ => "other",
            })
            .collect();
        assert_eq!(kinds, ["location", "basic_id", "operator_id"]);
        assert_eq!(first.uas_id.as_deref(), Some("1581F5FJD239C00DW22E"));
        assert!(
            first
                .present(&EventKind::named("remote_id"))
                .place
                .is_some_and(|place| place.heading_deg == Some(74.0))
        );
    }

    fn location(lat: f64, lon: f64) -> RemoteIdLocation {
        RemoteIdLocation {
            status: UaStatus::Airborne,
            lat: Some(lat),
            lon: Some(lon),
            track_deg: Some(90.0),
            speed_mps: Some(4.5),
            vertical_speed_mps: Some(0.5),
            pressure_altitude_m: None,
            geodetic_altitude_m: Some(510.0),
            height_m: Some(42.0),
            height_reference: HeightReference::Takeoff,
            horizontal_accuracy_m: Some(3.0),
            vertical_accuracy_m: Some(10.0),
            pressure_accuracy_m: None,
            speed_accuracy_mps: Some(1.0),
            seconds_after_hour: Some(1_234.5),
            timestamp_accuracy_s: Some(0.1),
        }
    }

    #[test]
    fn a_frame_round_trips_and_names_the_drone() {
        let frame = RemoteIdFrame {
            transport: RemoteIdTransport::BluetoothLegacy,
            phy: RemoteIdPhy::Le1m,
            address: "D2:11:22:33:44:55".to_owned(),
            channel: Some(37),
            counter: Some(7),
            uas_id: Some("1596F1234567890".to_owned()),
            ssid: None,
            level_dbfs: -41.0,
            messages: vec![
                RemoteIdMessage::Location(location(47.397_6, 8.545_6)),
                RemoteIdMessage::SelfId {
                    description_type: 0,
                    text: "Survey".to_owned(),
                },
            ],
            dji: None,
        };
        let json = serde_json::to_value(&frame).unwrap();
        assert_eq!(json["messages"][0]["type"], "location");
        assert_eq!(json["transport"], "bluetooth_legacy");
        let back: RemoteIdFrame = serde_json::from_value(json).unwrap();
        assert_eq!(back, frame);
        assert_eq!(frame.position(), Some((47.397_6, 8.545_6)));
        assert_eq!(
            frame.summary(),
            "1596F1234567890 · BT4 · 47.39760, 8.54560 · 42 m · Survey"
        );
    }

    #[test]
    fn without_an_id_the_address_names_the_drone() {
        let frame = RemoteIdFrame {
            transport: RemoteIdTransport::WifiBeacon,
            phy: RemoteIdPhy::Dsss1m,
            address: "60:60:1F:00:00:01".to_owned(),
            channel: Some(6),
            counter: None,
            uas_id: None,
            ssid: Some("RID-1".to_owned()),
            level_dbfs: -60.0,
            messages: vec![],
            dji: None,
        };
        assert_eq!(frame.station(), "60:60:1F:00:00:01");
        assert_eq!(frame.position(), None);
        assert_eq!(frame.summary(), "60:60:1F:00:00:01 · Wi-Fi beacon");
    }

    #[test]
    fn links_pick_their_rates() {
        assert_eq!(RemoteIdLink::Bluetooth.input_rate_hz(), 4e6);
        assert_eq!(RemoteIdLink::BluetoothBand.input_rate_hz(), 20e6);
        assert_eq!(RemoteIdLink::Wifi.bandwidth_hz(), 20e6);
    }

    #[test]
    fn the_drone_table_names_fields_a_frame_shows() {
        let messages = vec![
            RemoteIdMessage::BasicId {
                id_type: crate::remote_id::UasIdType::SerialNumber,
                ua_type: crate::remote_id::UaType::Rotorcraft,
                uas_id: "1581F5FJD239C00DW22E".to_owned(),
            },
            RemoteIdMessage::Location(location(52.5163, 13.3777)),
            RemoteIdMessage::System(RemoteIdSystem {
                operator_location_type: OperatorLocationType::Takeoff,
                operator_lat: Some(52.516),
                operator_lon: Some(13.377),
                operator_altitude_m: None,
                area_count: 0,
                area_radius_m: 0,
                area_ceiling_m: None,
                area_floor_m: None,
                classification: None,
                timestamp: None,
            }),
            RemoteIdMessage::OperatorId {
                id_type: 0,
                operator_id: "FIN87astrdge12k8".to_owned(),
            },
        ];
        let frame = RemoteIdFrame {
            dji: Some(DjiDetails {
                model: Some("Mini 2".to_owned()),
                seal: Some(DroneIdSeal::Opened),
                ..DjiDetails::default()
            }),
            ..drone(messages, Some("1581F5FJD239C00DW22E"))
        };
        sdrmm_decoder_test_support::assert_views_hold(
            &remote_id_kind(),
            &[sdrmm_wire::DecoderEvent::of(&frame)],
        );
    }
}
