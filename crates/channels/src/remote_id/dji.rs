mod products;

use std::f64::consts::PI;

use crate::remote_id::{
    DjiDetails, HeightReference, OperatorLocationType, RemoteIdLocation, RemoteIdMessage,
    RemoteIdSystem, UaStatus, UaType, UasIdType,
};

const SERIAL: usize = 16;
const IDENTITY: usize = 20;
const V1_LEN: usize = 74;
const V2_LEN: usize = 86;
const PRIVATE_OPERATOR_ID: u8 = 201;
const STATE_AT: usize = 2;
const SERIAL_AT: usize = 4;
/// Times before 2014 come from a clock that was never set.
const FIRST_TIME_MS: i64 = 1_400_000_000_000;

mod flag {
    pub(super) const IN_AIR: u32 = 5;
    pub(super) const POSITION: u32 = 6;
    pub(super) const ALTITUDE: u32 = 7;
    pub(super) const HEIGHT: u32 = 8;
    pub(super) const HORIZONTAL_SPEED: u32 = 9;
    pub(super) const VERTICAL_SPEED: u32 = 10;
    pub(super) const YAW: u32 = 11;
    pub(super) const PILOT: u32 = 12;
}

/// Whether a record's validity flags hold. Wi-Fi drones send positions they flag as missing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Flags {
    Trusted,
    Ignored,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Report {
    pub messages: Vec<RemoteIdMessage>,
    pub details: DjiDetails,
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn i16(&self, at: usize) -> i16 {
        i16::from_le_bytes([self.0[at], self.0[at + 1]])
    }

    fn i32(&self, at: usize) -> i32 {
        i32::from_le_bytes([self.0[at], self.0[at + 1], self.0[at + 2], self.0[at + 3]])
    }

    fn time(&self, at: usize) -> Option<i64> {
        let mut bytes = [0; 8];
        bytes.copy_from_slice(&self.0[at..at + 8]);
        let time_ms = i64::from_le_bytes(bytes);
        (time_ms >= FIRST_TIME_MS).then_some(time_ms / 1_000)
    }

    fn degrees(&self, at: usize, limit: f64) -> Option<f64> {
        let raw = self.i32(at);
        let degrees = f64::from(raw) / 1e7 * 180.0 / PI;
        (raw != 0 && degrees.abs() <= limit).then_some(degrees)
    }

    /// Latitude and longitude.
    fn place(&self, lat_at: usize, lon_at: usize) -> Option<(f64, f64)> {
        self.degrees(lat_at, 90.0).zip(self.degrees(lon_at, 180.0))
    }

    fn text(&self, at: usize, len: usize) -> String {
        self.0[at..at + len]
            .iter()
            .filter(|b| b.is_ascii_graphic())
            .map(|&b| char::from(b))
            .collect()
    }
}

/// Where the fields that moved between record versions sit.
struct Layout {
    yaw: usize,
    time: Option<usize>,
    pilot: Option<usize>,
    home: usize,
}

const V1: Layout = Layout {
    yaw: 42,
    time: None,
    pilot: None,
    home: 44,
};
const V2: Layout = Layout {
    yaw: 38,
    time: Some(40),
    pilot: Some(48),
    home: 56,
};

fn basic_id(serial: String) -> RemoteIdMessage {
    RemoteIdMessage::BasicId {
        id_type: UasIdType::SerialNumber,
        ua_type: UaType::Rotorcraft,
        uas_id: serial,
    }
}

/// A flight record, from its sequence number on.
pub(crate) fn flight(version: u8, body: &[u8], flags: Flags) -> Option<Report> {
    let (layout, len) = match version {
        1 => (V1, V1_LEN),
        2 | 3 => (V2, V2_LEN),
        _ => return None,
    };
    let fields = Reader(body.get(..len)?);
    let serial = fields.text(SERIAL_AT, SERIAL);
    if serial.is_empty() {
        return None;
    }
    let state = fields.i16(STATE_AT);
    let holds = |bit: u32| flags == Flags::Ignored || state >> bit & 1 == 1;
    let home = fields.place(layout.home + 4, layout.home);
    let pilot = layout
        .pilot
        .filter(|_| holds(flag::PILOT))
        .and_then(|at| fields.place(at, at + 4));
    let mut messages = vec![
        basic_id(serial),
        RemoteIdMessage::Location(RemoteIdLocation {
            status: match version {
                1 => UaStatus::Undeclared,
                _ if state >> flag::IN_AIR & 1 == 1 => UaStatus::Airborne,
                _ => UaStatus::Ground,
            },
            ..location(&fields, layout.yaw, holds)
        }),
        RemoteIdMessage::System(RemoteIdSystem {
            operator_location_type: match (layout.pilot, pilot, home) {
                (None, _, _) | (_, None, Some(_)) => OperatorLocationType::Takeoff,
                _ => OperatorLocationType::LiveGnss,
            },
            operator_lat: pilot.or(home).map(|(lat, _)| lat),
            operator_lon: pilot.or(home).map(|(_, lon)| lon),
            operator_altitude_m: None,
            area_count: 0,
            area_radius_m: 0,
            area_ceiling_m: None,
            area_floor_m: None,
            classification: None,
            timestamp: layout.time.and_then(|at| fields.time(at)),
        }),
    ];
    let product_at = layout.home + 8;
    let identity = fields.text(product_at + 2, IDENTITY);
    if !identity.is_empty() {
        messages.push(RemoteIdMessage::OperatorId {
            id_type: PRIVATE_OPERATOR_ID,
            operator_id: identity,
        });
    }
    Some(Report {
        messages,
        details: DjiDetails {
            model: Some(products::name(fields.0[product_at])),
            home_lat: home.map(|(lat, _)| lat),
            home_lon: home.map(|(_, lon)| lon),
            ..DjiDetails::default()
        },
    })
}

fn location(fields: &Reader<'_>, yaw_at: usize, holds: impl Fn(u32) -> bool) -> RemoteIdLocation {
    let north = f32::from(fields.i16(32)) / 100.0;
    let east = f32::from(fields.i16(34)) / 100.0;
    let yaw = f32::from(fields.i16(yaw_at)) / 100.0;
    let moving = holds(flag::HORIZONTAL_SPEED) && (north != 0.0 || east != 0.0);
    let track_deg = if moving {
        Some(east.atan2(north).to_degrees())
    } else {
        holds(flag::YAW).then_some(yaw)
    };
    let place = fields.place(24, 20).filter(|_| holds(flag::POSITION));
    RemoteIdLocation {
        status: UaStatus::Undeclared,
        lat: place.map(|(lat, _)| lat),
        lon: place.map(|(_, lon)| lon),
        track_deg: track_deg.map(|track| track.rem_euclid(360.0)),
        speed_mps: holds(flag::HORIZONTAL_SPEED).then(|| north.hypot(east)),
        vertical_speed_mps: holds(flag::VERTICAL_SPEED).then(|| f32::from(fields.i16(36)) / 100.0),
        pressure_altitude_m: None,
        geodetic_altitude_m: holds(flag::ALTITUDE).then(|| f32::from(fields.i16(28))),
        height_m: holds(flag::HEIGHT).then(|| f32::from(fields.i16(30)) / 10.0),
        height_reference: HeightReference::Takeoff,
        horizontal_accuracy_m: None,
        vertical_accuracy_m: None,
        pressure_accuracy_m: None,
        speed_accuracy_mps: None,
        seconds_after_hour: None,
        timestamp_accuracy_s: None,
    }
}

/// What the pilot says the flight is for: serial, three marker bytes, a length and the text.
pub(crate) fn purpose(body: &[u8]) -> Option<Report> {
    let (serial, rest) = body.split_at_checked(SERIAL)?;
    let [0xCC, 0xAA, _, length, text @ ..] = rest else {
        return None;
    };
    let serial = Reader(serial).text(0, SERIAL);
    let text = text.get(..usize::from(*length))?;
    if serial.is_empty() {
        return None;
    }
    let mut messages = vec![basic_id(serial)];
    if !text.is_empty() {
        messages.push(RemoteIdMessage::SelfId {
            description_type: 0,
            text: String::from_utf8_lossy(text).into_owned(),
        });
    }
    Some(Report {
        messages,
        details: DjiDetails::default(),
    })
}

/// The serial and position a session key travels with.
pub(crate) fn introduction(body: &[u8; 32]) -> Option<Report> {
    let fields = Reader(body);
    let serial = fields.text(0, SERIAL);
    if serial.is_empty() {
        return None;
    }
    let place = fields.place(20, 16).filter(|_| body[24] & 1 == 1);
    let mut messages = vec![basic_id(serial)];
    if let Some((lat, lon)) = place {
        messages.push(RemoteIdMessage::Location(RemoteIdLocation {
            lat: Some(lat),
            lon: Some(lon),
            ..location(&Reader(&[0; V2_LEN]), V2.yaw, |_| false)
        }));
    }
    Some(Report {
        messages,
        details: DjiDetails::default(),
    })
}
