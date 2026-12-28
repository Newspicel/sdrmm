use serde::{Deserialize, Serialize, de::DeserializeOwned};
use utoipa::ToSchema;

use crate::{
    decode::{EventKind, Symbol},
    geo::LatLon,
    rest::EventAudio,
};

mod broadcast;
mod contact;
mod file;
mod ident;
mod squelch;
mod voice;

pub use file::PresentedFile;

const FEET_TO_METRES: f64 = 0.3048;
const KNOTS_TO_KILOMETRES_PER_HOUR: f64 = 1.852;

pub trait EventPayload: Clone + Serialize + DeserializeOwned {
    fn present(&self, kind: &EventKind) -> Presentation;

    fn merge(&mut self, newer: &Self) {
        overlay_some(self, newer);
    }

    fn strip_clip(&mut self) {}
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Presentation {
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headline: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<Place>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shapes: Vec<Shape>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<Field>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spot: Option<Spot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bearing: Option<BearingRay>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<VoiceFacts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// How much speech the clip carries, where one was kept and measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<PresentedFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clip: Option<EventAudio>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clip_name: Option<ClipName>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callsign: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gone: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track: Option<TrackFix>,
    /// Whether the payload passed its integrity check, when it carries one. `Some(false)` also
    /// marks a payload that says nothing about the signal being decoded, such as a tone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified: Option<bool>,
}

impl Presentation {
    #[must_use]
    pub fn of(summary: String) -> Self {
        Self {
            summary,
            ..Self::default()
        }
    }
}

impl Presentation {
    /// The value of the field keyed `name`, or failing that labelled `name`.
    #[must_use]
    pub fn field(&self, name: &str) -> Option<&FieldValue> {
        self.fields
            .iter()
            .find(|field| field.key == name)
            .or_else(|| self.fields.iter().find(|field| field.label == name))
            .map(|field| &field.value)
    }

    #[must_use]
    pub fn keys(&self) -> Vec<&str> {
        self.fields.iter().map(|field| field.key.as_str()).collect()
    }

    #[must_use]
    pub fn labels(&self) -> Vec<&str> {
        self.fields
            .iter()
            .map(|field| field.label.as_str())
            .collect()
    }
}

/// A moving target as a passive radar checks it: where it is and how it moves.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct TrackFix {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lat: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lon: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub altitude_m: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed_mps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub course_deg: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub climb_mps: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ClipName {
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub freq_hz: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Place {
    pub at: LatLon,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heading_deg: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub altitude_m: Option<f32>,
}

impl Place {
    #[must_use]
    pub fn at(at: LatLon) -> Self {
        Self {
            at,
            heading_deg: None,
            altitude_m: None,
        }
    }

    #[must_use]
    pub fn heading(self, heading_deg: Option<f32>) -> Self {
        Self {
            heading_deg,
            ..self
        }
    }

    #[must_use]
    pub fn altitude(self, altitude_m: Option<f32>) -> Self {
        Self {
            altitude_m: altitude_m.filter(|metres| metres.is_finite()),
            ..self
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "shape", rename_all = "snake_case")]
pub enum Shape {
    Ray {
        from: LatLon,
        bearing_deg: f32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sigma_deg: Option<f32>,
        length_m: f32,
        faint: bool,
    },
    Ellipse {
        center: LatLon,
        major_m: f32,
        minor_m: f32,
        bearing_deg: f32,
    },
    Circle {
        center: LatLon,
        radius_m: f32,
    },
    Line {
        points: Vec<LatLon>,
        style: LineStyle,
    },
    Pin {
        at: LatLon,
        symbol: Symbol,
        label: String,
    },
    Polygon {
        points: Vec<LatLon>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LineStyle {
    Track,
    Forecast,
    Route,
    Footprint,
}

/// One named value of a presentation. `key` stays fixed while `label` may change or be
/// translated, so tables, sorts and view hints refer to `key`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Field {
    pub key: String,
    pub label: String,
    pub value: FieldValue,
}

impl Field {
    #[must_use]
    pub fn new(key: impl Into<String>, label: impl Into<String>, value: FieldValue) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
            value,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum FieldValue {
    Text(String),
    Number { value: f64, unit: Unit, digits: u8 },
    Flag(bool),
    Time(String),
    Position(LatLon),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    None,
    Hz,
    Db,
    Dbfs,
    Degrees,
    Feet,
    Metres,
    Kilometres,
    Knots,
    MetresPerSecond,
    FeetPerMinute,
    Celsius,
    Percent,
    Hectopascal,
    Seconds,
    Baud,
    Millimetres,
    Volts,
    DbHz,
    KilometresPerHour,
    WattsPerSquareMetre,
    Chips,
    Wpm,
    Dbm,
    Psi,
    Lux,
    Kelvin,
    KilometresPerSecond,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Spot {
    pub grid: String,
    pub at: LatLon,
    pub callsign: String,
    pub snr_db: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct BearingRay {
    pub from: LatLon,
    pub true_deg: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sigma_deg: Option<f32>,
    pub confidence: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct VoiceFacts {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encrypted: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emergency: Option<bool>,
}

#[must_use]
pub fn trimmed(text: Option<&str>) -> Option<String> {
    text.map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

#[must_use]
pub fn bearing(deg: Option<f64>) -> Option<f32> {
    deg.filter(|deg| deg.is_finite())
        .map(|deg| deg.rem_euclid(360.0) as f32)
}

#[must_use]
pub fn lat_lon(lat: Option<f64>, lon: Option<f64>) -> Option<LatLon> {
    let (lat, lon) = lat.zip(lon)?;
    let on_globe = (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon);
    on_globe.then_some(LatLon { lat, lon })
}

#[must_use]
pub fn feet_to_metres(feet: f64) -> f32 {
    (feet * FEET_TO_METRES) as f32
}

#[must_use]
pub fn knots_to_kilometres_per_hour(knots: f64) -> f32 {
    (knots * KNOTS_TO_KILOMETRES_PER_HOUR) as f32
}

#[must_use]
pub fn number<T: Into<f64>>(value: Option<T>, unit: Unit, digits: u8) -> Option<FieldValue> {
    value
        .map(Into::into)
        .filter(|value| value.is_finite())
        .map(|value| FieldValue::Number {
            value,
            unit,
            digits,
        })
}

#[must_use]
pub fn fields(entries: &[(&str, &str, Option<FieldValue>)]) -> Vec<Field> {
    entries
        .iter()
        .filter_map(|(key, label, value)| {
            value.clone().map(|value| Field::new(*key, *label, value))
        })
        .collect()
}

/// `fields` for a face: a value not known yet keeps its row, empty, so the face keeps its shape.
#[must_use]
pub fn face_fields(entries: &[(&str, &str, Option<FieldValue>)]) -> Vec<Field> {
    entries
        .iter()
        .map(|(key, label, value)| {
            let shown = value
                .clone()
                .unwrap_or_else(|| FieldValue::Text(String::new()));
            Field::new(*key, *label, shown)
        })
        .collect()
}

/// `fields` with each repeated key numbered from its second use, so every key names one
/// field. A payload listing one thing twice, such as two records of one meter, keeps both.
#[must_use]
pub fn unique_keys(mut fields: Vec<Field>) -> Vec<Field> {
    let mut taken = std::collections::HashSet::with_capacity(fields.len());
    for field in &mut fields {
        if !taken.insert(field.key.clone()) {
            field.key = (2..=taken.len() + 2)
                .map(|n| format!("{}_{n}", field.key))
                .find(|key| !taken.contains(key))
                .unwrap_or_default();
            taken.insert(field.key.clone());
        }
    }
    fields
}

/// `text` as a field key: lowercase ASCII words joined by `_`.
#[must_use]
pub fn key_of(text: &str) -> String {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join("_")
}

#[must_use]
pub fn text(value: Option<&str>) -> Option<FieldValue> {
    trimmed(value).map(FieldValue::Text)
}

#[must_use]
pub fn text_of(value: impl std::fmt::Display) -> Option<FieldValue> {
    text(Some(&value.to_string()))
}

#[must_use]
pub fn flag(value: Option<bool>) -> Option<FieldValue> {
    value.map(FieldValue::Flag)
}

#[must_use]
pub fn only_if(value: bool) -> Option<FieldValue> {
    value.then_some(FieldValue::Flag(true))
}

#[must_use]
pub fn count<T: Into<f64>>(value: Option<T>) -> Option<FieldValue> {
    number(value, Unit::None, 0)
}

#[must_use]
pub fn repaired(corrected: u32) -> Option<FieldValue> {
    count(Some(corrected).filter(|corrected| *corrected > 0))
}

#[must_use]
pub fn percent(fraction: f32) -> Option<FieldValue> {
    number(Some(fraction * 100.0), Unit::Percent, 0)
}

/// A fraction as a percent, with a decimal below 10 %.
#[must_use]
pub fn share(fraction: f32) -> Option<FieldValue> {
    number(
        Some(fraction * 100.0),
        Unit::Percent,
        u8::from(fraction < 0.1),
    )
}

#[must_use]
pub fn position(lat: Option<f64>, lon: Option<f64>) -> Option<FieldValue> {
    lat_lon(lat, lon).map(FieldValue::Position)
}

#[must_use]
pub fn joined(parts: impl IntoIterator<Item = String>) -> String {
    parts.into_iter().collect::<Vec<_>>().join(" · ")
}

/// Every non-null field of `newer` laid over `older`; a non-object `newer` replaces `older`.
pub fn overlay_value(older: &mut serde_json::Value, newer: &serde_json::Value) {
    match (older, newer) {
        (serde_json::Value::Object(base), serde_json::Value::Object(top)) => {
            for (key, value) in top {
                if !value.is_null() {
                    base.insert(key.clone(), value.clone());
                }
            }
        }
        (older, newer) => *older = newer.clone(),
    }
}

pub fn overlay_some<T: Clone + Serialize + DeserializeOwned>(older: &mut T, newer: &T) {
    *older = overlaid(older, newer).unwrap_or_else(|| newer.clone());
}

fn overlaid<T: Serialize + DeserializeOwned>(older: &T, newer: &T) -> Option<T> {
    let serde_json::Value::Object(mut base) = serde_json::to_value(older).ok()? else {
        return None;
    };
    let serde_json::Value::Object(top) = serde_json::to_value(newer).ok()? else {
        return None;
    };
    for (key, value) in top {
        if !value.is_null() {
            base.insert(key, value);
        }
    }
    serde_json::from_value(serde_json::Value::Object(base)).ok()
}

pub fn picture_size(width: u16, height: u16) -> Option<FieldValue> {
    text_of(format!("{width} × {height}"))
}

pub fn took(duration_ms: u32) -> Option<FieldValue> {
    number(Some(f64::from(duration_ms) / 1_000.0), Unit::Seconds, 1)
}

pub fn picture_fields(
    lead: &[(&str, &str, Option<FieldValue>)],
    lines: u16,
    complete: bool,
    duration_ms: u32,
) -> Vec<Field> {
    let mut shown = fields(lead);
    shown.extend(fields(&[
        ("lines", "Lines", count(Some(lines))),
        ("complete", "Complete", flag(Some(complete))),
        ("took", "Took", took(duration_ms)),
    ]));
    shown
}

/// A field value as text, with its unit.
#[must_use]
pub fn value_text(value: &FieldValue) -> String {
    match value {
        FieldValue::Text(text) | FieldValue::Time(text) => text.trim().to_owned(),
        FieldValue::Number {
            value,
            unit: Unit::Hz,
            digits,
        } => {
            let scale = 10_f64.powi(i32::from(*digits));
            crate::units::hertz((value * scale).round() / scale)
        }
        FieldValue::Number {
            value,
            unit,
            digits,
        } => {
            let number = format!("{value:.*}", usize::from(*digits));
            match unit_symbol(*unit) {
                "" => number,
                "%" => format!("{number}%"),
                symbol => format!("{number} {symbol}"),
            }
        }
        FieldValue::Flag(on) => if *on { "yes" } else { "no" }.to_owned(),
        FieldValue::Position(at) => format!("{:.4}, {:.4}", at.lat, at.lon),
    }
}

const fn unit_symbol(unit: Unit) -> &'static str {
    match unit {
        Unit::None => "",
        Unit::Hz => "Hz",
        Unit::Db => "dB",
        Unit::Dbfs => "dBFS",
        Unit::Degrees => "°",
        Unit::Feet => "ft",
        Unit::Metres => "m",
        Unit::Kilometres => "km",
        Unit::Knots => "kn",
        Unit::MetresPerSecond => "m/s",
        Unit::FeetPerMinute => "ft/min",
        Unit::Celsius => "°C",
        Unit::Percent => "%",
        Unit::Hectopascal => "hPa",
        Unit::Seconds => "s",
        Unit::Baud => "Bd",
        Unit::Millimetres => "mm",
        Unit::Volts => "V",
        Unit::DbHz => "dB-Hz",
        Unit::KilometresPerHour => "km/h",
        Unit::WattsPerSquareMetre => "W/m²",
        Unit::Chips => "chips",
        Unit::Wpm => "wpm",
        Unit::Dbm => "dBm",
        Unit::Psi => "psi",
        Unit::Lux => "lx",
        Unit::Kelvin => "K",
        Unit::KilometresPerSecond => "km/s",
    }
}

pub fn text_pane(text: &str, fields: Vec<Field>) -> Presentation {
    Presentation {
        text: Some(text.to_owned()),
        fields,
        ..Presentation::of(text.to_owned())
    }
}
