//! One message element: its template filled with the text of each argument and the
//! arguments' values keyed by the template's bracket names.

use serde_json::{Map, Value};

use super::CpdlcElement;
use super::schema::{Ty, alt_type, label, resolve};
use super::text::{choice_parts, text_of};
use super::values::value_of;

/// The `values` key of a template bracket.
fn bracket_key(b: &str) -> &str {
    match b {
        "icaounitname" => "unit_name",
        "routeclearance" => "route_clearance",
        "distanceoffset" => "distance_offset",
        "verticalrate" => "vertical_rate",
        "procedurename" => "procedure_name",
        "freetext" => "free_text",
        "icaofacilitydesignation" => "facility_designation",
        "tofrom" => "to_from",
        "errorinformation" => "error_information",
        "beaconcode" => "beacon_code",
        "atiscode" => "atis_code",
        "versionnumber" => "version_number",
        "remainingsouls" => "remaining_souls",
        "remainingfuel" => "remaining_fuel",
        "predepartureclearance" => "predeparture_clearance",
        "positionreport" => "position_report",
        "legtype" => "leg_type",
        "tp4table" => "tp4_table",
        "" => "value",
        b => b,
    }
}

type Arg<'a> = (&'a str, Option<&'a Value>);

/// Splits an element's value into the arguments its template names. A member that is a
/// SEQUENCE OF fills one bracket per item: `CROSS [position] BETWEEN [time] AND [time]` is a
/// position and a SEQUENCE OF two times.
fn element_args<'a>(ty_name: &'a str, v: &'a Value, count: usize) -> Vec<Arg<'a>> {
    if count == 0 {
        return Vec::new();
    }
    let whole = vec![(ty_name, Some(v))];
    match resolve(ty_name).map(|r| r.1) {
        Some(Ty::Seq(members)) if count > 1 && members.len() == count => {
            members.iter().map(|m| (m.ty, v.get(m.name))).collect()
        }
        Some(Ty::Seq(members)) if count > 1 => {
            let mut out = Vec::new();
            for m in *members {
                match (resolve(m.ty).map(|r| r.1), v.get(m.name)) {
                    (Some(Ty::SeqOf { of, .. }), Some(Value::Array(items))) => {
                        out.extend(items.iter().map(|x| (*of, Some(x))));
                    }
                    (_, x) => out.push((m.ty, x)),
                }
            }
            if out.len() == count { out } else { whole }
        }
        Some(Ty::SeqOf { of, .. }) if count > 1 => match v.as_array() {
            Some(items) if items.len() == count => items.iter().map(|x| (*of, Some(x))).collect(),
            _ => whole,
        },
        _ => whole,
    }
}

/// The bracket names of a template, in order.
fn brackets(label: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = label;
    while let Some(s) = rest.find('[') {
        let Some(e) = rest[s..].find(']') else { break };
        out.push(&rest[s + 1..s + e]);
        rest = &rest[s + e + 1..];
    }
    out
}

/// Template spacing collapsed to single spaces; argument text, free text among it, is kept
/// as sent.
fn collapse(s: &str) -> String {
    let mut out = String::new();
    let mut space = false;
    for c in s.chars() {
        if c.is_whitespace() {
            space = true;
        } else {
            if space {
                out.push(' ');
            }
            space = false;
            out.push(c);
        }
    }
    if space {
        out.push(' ');
    }
    out
}

/// A key not yet in `values`: `altitude`, then `altitude_2`.
fn free_key(values: &Map<String, Value>, base: &str) -> String {
    let mut key = base.to_owned();
    let mut k = 2;
    while values.contains_key(&key) {
        key = format!("{base}_{k}");
        k += 1;
    }
    key
}

/// The element a decoded element CHOICE of type `choice_type` holds.
pub(super) fn element(choice_type: &str, v: &Value) -> Option<CpdlcElement> {
    let (_, ty) = resolve(choice_type)?;
    let (tag, value) = choice_parts(v)?;
    let arg_type = alt_type(ty, tag)?;
    let label = label(tag).unwrap_or(tag).replace("][", "] [");
    let names = brackets(&label);
    let args = element_args(arg_type, value, names.len());
    let mut values = Map::new();
    let mut text = String::new();
    let mut literal = String::new();
    let mut rest = label.as_str();
    for (n, bracket) in names.iter().enumerate() {
        let s = rest.find('[')?;
        let e = s + rest[s..].find(']')?;
        literal.push_str(&rest[..s]);
        rest = &rest[e + 1..];
        let Some((t, Some(x))) = args.get(n) else {
            continue;
        };
        values.insert(free_key(&values, bracket_key(bracket)), value_of(t, x)?);
        let arg = text_of(t, x)?;
        if arg.is_empty() {
            continue;
        }
        text.push_str(&collapse(&literal));
        text.push_str(&arg);
        literal.clear();
    }
    literal.push_str(rest);
    text.push_str(&collapse(&literal));
    let digits: String = tag
        .get(2..)?
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    Some(CpdlcElement {
        id: format!("{}M{digits}", tag.get(..1)?.to_ascii_uppercase()),
        tag: tag.to_owned(),
        label,
        text: text.trim().to_owned(),
        values,
    })
}
