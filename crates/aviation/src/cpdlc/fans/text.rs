//! The short text of a decoded argument, used to fill a template's brackets.

use serde_json::Value;

use super::schema::{Member, Ty, alt_type, format_of, label_of, resolve};

/// The alternative a decoded CHOICE holds and its value.
pub(super) fn choice_parts(v: &Value) -> Option<(&str, &Value)> {
    v.as_object()?.iter().next().map(|(k, x)| (k.as_str(), x))
}

pub(super) fn int(v: &Value, key: &str) -> i64 {
    v[key].as_i64().unwrap_or(0)
}

/// Text of an argument of type `name`.
pub(super) fn text_of(name: &str, v: &Value) -> Option<String> {
    let (_, ty) = resolve(name)?;
    if name == "FANSAltitudeFlightLevel" {
        return Some(format!("FL{v}"));
    }
    let f = format_of(name)?;
    if let (Some(unit), Some(n)) = (&f.unit, v.as_i64()) {
        let x = format!("{:.*}", f.decimals, n as f64 * f.scale);
        return Some(if unit.is_empty() {
            format!("M{x}")
        } else {
            format!("{x}{unit}")
        });
    }
    if let Some(text) = f.formatter.and_then(|as_| formatted(as_, v)) {
        return Some(text);
    }
    Some(match ty {
        Ty::Int { .. } => v.to_string(),
        Ty::Bool => if v.as_bool() == Some(true) {
            "YES"
        } else {
            "NO"
        }
        .into(),
        Ty::Null => String::new(),
        Ty::Enum { .. } => enum_text(v.as_str().unwrap_or("")),
        Ty::Str { .. } => v.as_str().unwrap_or("").trim().to_owned(),
        Ty::Choice { .. } => {
            let (alt, x) = choice_parts(v)?;
            text_of(alt_type(ty, alt)?, x)?
        }
        Ty::SeqOf { of, .. } => {
            let parts = v
                .as_array()?
                .iter()
                .map(|x| text_of(of, x))
                .collect::<Option<Vec<_>>>()?;
            parts.join(if is_compound(of) { ", " } else { " " })
        }
        Ty::Seq(members) => sequence_text(members, v)?,
        Ty::Alias(_) => return None,
    })
}

fn formatted(as_: &str, v: &Value) -> Option<String> {
    Some(match as_ {
        "FANSTime" => format!("{:02}:{:02}", int(v, "hours"), int(v, "minutes")),
        "FANSTimestamp" => format!(
            "{:02}:{:02}:{:02}",
            int(v, "hours"),
            int(v, "minutes"),
            int(v, "seconds")
        ),
        "FANSLatitude" => lat_lon_text(v, "latitudeDegrees", "latitudeDirection"),
        "FANSLongitude" => lat_lon_text(v, "longitudeDegrees", "longitudeDirection"),
        "FANSBeaconCode" => v
            .as_array()
            .map_or_default(|a| a.iter().map(ToString::to_string).collect()),
        _ => return None,
    })
}

fn sequence_text(members: &[Member], v: &Value) -> Option<String> {
    let simple = is_simple_seq(members);
    let mut parts = Vec::new();
    for m in members {
        let Some(x) = v.get(m.name) else { continue };
        let text = text_of(m.ty, x)?;
        if text.is_empty() {
            continue;
        }
        match label_of(m.ty) {
            Some(l) if !simple => parts.push(format!("{l} {text}")),
            _ => parts.push(text),
        }
    }
    Some(parts.join(if simple { " " } else { ", " }))
}

/// Enumerated values as words: `atOrAbove` is `AT OR ABOVE`. asn1c put the ICAO letter in
/// front of each equipment name, which is dropped.
fn enum_text(v: &str) -> String {
    let fixed = match v {
        "at" => "AT",
        "atorafter" => "AT OR AFTER",
        "atorbefore" => "AT OR BEFORE",
        "atorabove" => "AT OR ABOVE",
        "atorbelow" => "AT OR BELOW",
        "aloranA" => "LORAN A",
        "cloranC" => "LORAN C",
        "ddme" => "DME",
        "edecca" => "DECCA",
        "fadf" => "ADF",
        "ggnss" => "GNSS",
        "hhfRTF" => "HF RTF",
        "iinertialNavigation" => "INERTIAL NAVIGATION",
        "lils" => "ILS",
        "momega" => "OMEGA",
        "ovor" => "VOR",
        "pdoppler" => "DOPPLER",
        "rrnavRouteEquipment" => "RNAV ROUTE EQUIPMENT",
        "ttacan" => "TACAN",
        "uuhfRTF" => "UHF RTF",
        "vvhfRTF" => "VHF RTF",
        "eitherSide" => "EITHER SIDE",
        "northEast" => "NORTHEAST",
        "northWest" => "NORTHWEST",
        "southEast" => "SOUTHEAST",
        "southWest" => "SOUTHWEST",
        _ => return split_words(v, ' ', char::to_ascii_uppercase),
    };
    fixed.to_owned()
}

/// `camelCase` split at each lower-to-upper step with `sep`, `-` read as `sep`.
pub(super) fn split_words(v: &str, sep: char, case: fn(&char) -> char) -> String {
    let mut s = String::new();
    let mut prev_lower = false;
    for c in v.chars() {
        if c.is_ascii_uppercase() && prev_lower {
            s.push(sep);
        }
        prev_lower = c.is_ascii_lowercase() || c.is_ascii_digit();
        s.push(if c == '-' { sep } else { case(&c) });
    }
    s
}

fn lat_lon_text(v: &Value, deg: &str, dir: &str) -> String {
    let d = int(v, deg);
    let c = v[dir]
        .as_str()
        .and_then(|s| s.chars().next())
        .unwrap_or('?')
        .to_ascii_uppercase();
    match v.get("minutesLatLon").and_then(Value::as_i64) {
        Some(m) => format!("{d}\u{b0}{:.1}'{c}", m as f64 / 10.0),
        None => format!("{d}\u{b0}{c}"),
    }
}

/// A SEQUENCE short enough to read as one phrase, without member labels.
fn is_simple_seq(members: &[Member]) -> bool {
    members.iter().filter(|m| m.optional).count() <= 1 && members.len() <= 4
}

fn is_compound(name: &str) -> bool {
    matches!(resolve(name), Some((_, Ty::Seq(m))) if !is_simple_seq(m))
}
