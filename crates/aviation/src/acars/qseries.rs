//! ACARS `Q`-series link-test / squitter / OOOI-event label family
//! (ARINC 620 standard downlink labels `Q0`–`Q7`, `QA`–`QX`).
//!
//! The `Q` labels are the carrier's own link-management and gate/flight
//! event ("OOOI": OUT/OFF/ON/IN) reports rather than airline application
//! text. This module gives every `Q` label a human classification; the
//! actual OOOI airport/time fields are extracted by [`crate::acars::oooi`].
//!
//! Oracle for the descriptions (every entry is backed by a documented
//! reference, never invented):
//!   - airframes acars-message-documentation: `Q0` = "ACARS Link Test",
//!     `Q2` = "ETA Report", `QF` = "OFF Destination Report",
//!     `QQ` = "OFF Report".
//!   - airframes acars-decoder-typescript plugins (airframes' own decoder):
//!     `QP` = "OUT Report", `QQ` = "OFF Report", `QR` = "ON Report",
//!     `QS` = "IN Report".
//!   - f00b4r0/acarsdec `label.c` OOOI table fixes the gate/wheels event
//!     each remaining `Q` label carries (`QA` gate-out → OUT, `QB`
//!     wheels-off → OFF, `QC` wheels-on → ON, `QD` gate-in → IN, ...),
//!     from which the classification below is named.
//!
//! Ported from xng (MIT, Kevin Elliott and the xng contributors), `xng-acars/src/qseries.rs`.

use serde::Serialize;

use crate::acars::scan::{Cursor, alnum, digit, upper};

/// The link-management / flight-phase role of a `Q`-series label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QKind {
    /// Link establishment / keep-alive test (label `Q0`, normally empty).
    LinkTest,
    /// Departure-gate-out ("OUT") event report.
    OutReport,
    /// Wheels-off ("OFF") / takeoff event report.
    OffReport,
    /// Wheels-on ("ON") / landing event report.
    OnReport,
    /// Arrival-gate-in ("IN") event report.
    InReport,
    /// Combined OOOI / progress event report (more than one of OUT/OFF/ON/IN).
    OooiReport,
    /// Estimated time of arrival report (label `Q2`).
    EtaReport,
    /// Recognized `Q`-family label with no further documented role.
    Other,
}

/// One classified `Q`-series label.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct QSeries {
    pub label: String,
    pub kind: QKind,
    /// Human description (matches airframes' own decoder wording where one
    /// exists).
    pub description: &'static str,
    /// What follows the time in a QP/QQ/QR/QS report (see [`parse_tail`]).
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub report: Option<QReport>,
}

/// The fields after `<dep4><arr4><hhmm>` in an OUT/OFF/ON/IN report on
/// labels QP, QQ, QR and QS: a four-character fuel field (hundreds, pounds at
/// American), then on American an operations station and slash fields.
///
/// ```text
/// KSEAKMSP0010 0195 --OS KMSP /OPN0147/DO 0012/PB 0010/CO ----/PO 0012/MS 0011/APH 0170558
/// KPHXKDFW0442 0186      OS KDFW /DC 0439/PB 0442/CC 0439/PC 0438/APH 0146218
/// KDFWKDSM0417 OS KDSM /FUL 146/MO 0400
/// ```
///
/// DC/DO door closed/opened, PB parking brake (released on OUT, set on IN),
/// CC/CO cargo door closed/opened, MO/MS engine start/shutdown, FUL fuel,
/// APH cumulative APU time (HHHHHMM, or six digits in tenths of an hour;
/// 0000000 when not reported), FN flight number. `----` is a field not
/// reported. OPN, PC and PO are not understood and stay in `remaining`.
/// Same rules as acars-decoder-typescript `lib/utils/q_series.ts` and
/// microservice-event-digger `pkg/handlers/qseries_tail.go`; all three test
/// `tests/fixtures/qseries-fixtures.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct QReport {
    /// Fuel, already multiplied by 100.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fuel: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ops_station: Option<String>,
    /// Times are hhmm or hhmmss UTC.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub door_closed: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub door_open: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parking_brake: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cargo_door_closed: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cargo_door_open: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine_start: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine_stop: Option<String>,
    /// Cumulative APU running time in minutes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apu_minutes: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flight: Option<String>,
    /// Text not understood; empty when everything was read.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub remaining: String,
}

/// `^OS ([A-Z0-9]{3,4})(?:[ /]|$)`.
fn ops_station(s: &str) -> Option<&str> {
    let mut c = Cursor::new(s);
    c.lit("OS ")?;
    let station = c.run(3, 4, alnum)?;
    (c.at_end() || matches!(c.peek(), Some(' ' | '/'))).then_some(station)
}

/// `(?s)^([A-Z]{2,3}|[A-Z][0-9])(.*)$`: the tag and its value.
fn item_parts(item: &str) -> Option<(&str, &str)> {
    let mut c = Cursor::new(item);
    if c.run(2, 3, upper).is_none() {
        c.exactly(1, upper)?;
        c.exactly(1, digit)?;
    }
    let tag = c.since(0);
    Some((tag, c.rest()))
}

/// `^[0-9][0-9]:?[0-9][0-9](?::?[0-9][0-9])?$`.
fn is_clock(value: &str) -> bool {
    let mut c = Cursor::new(value);
    let hhmm = c.exactly(2, digit).is_some() && {
        c.eat(":");
        c.exactly(2, digit).is_some()
    };
    if !hhmm {
        return false;
    }
    let mut k = c;
    k.eat(":");
    (k.exactly(2, digit).is_some() && k.at_end()) || c.at_end()
}

/// `0439`, `043912` or `04:39:12` as hhmm[ss].
fn clock(value: &str) -> Option<String> {
    if !is_clock(value) {
        return None;
    }
    let v: String = value.chars().filter(|c| *c != ':').collect();
    let n = |a: usize| v[a..a + 2].parse::<u32>().unwrap_or(99);
    let s = if v.len() == 6 { n(4) } else { 0 };
    (n(0) <= 23 && n(2) <= 59 && s <= 59).then_some(v)
}

fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// `HHHHHMM`, or six digits in tenths of an hour, as minutes.
fn apu_minutes(v: &str) -> Option<u32> {
    if !all_digits(v) {
        return None;
    }
    match v.len() {
        7 => {
            let minutes: u32 = v.get(5..)?.parse().ok()?;
            (minutes < 60).then_some(v.get(..5)?.parse::<u32>().ok()? * 60 + minutes)
        }
        6 => Some(v.parse::<u32>().ok()? * 6),
        _ => None,
    }
}

/// The fuel field: four characters, digits right aligned, or `----`.
/// Returns (fuel, characters consumed).
fn fuel_field(tail: &str) -> (Option<u32>, usize) {
    let Some(f) = tail.get(..4) else {
        return (None, 0);
    };
    let digits = f.trim_start_matches(' ');
    if !(all_digits(digits) || f == "----") {
        return (None, 0);
    }
    let next = &tail[4..];
    let ok = match next.chars().next() {
        None => true,
        Some(c) => c.is_whitespace() || c == '/' || c == '-' || next.starts_with("OS "),
    };
    if !ok {
        return (None, 0);
    }
    (digits.parse::<u32>().ok().map(|v| v * 100), 4)
}

fn trim_separators(s: &str) -> &str {
    s.trim_start_matches(|c: char| c.is_whitespace() || c == '-')
}

/// Parse the text after the time of a QP/QQ/QR/QS report.
pub fn parse_tail(tail: &str) -> QReport {
    let mut out = QReport::default();
    let mut unknown: Vec<String> = Vec::new();

    let (fuel, used) = fuel_field(tail);
    out.fuel = fuel;
    let mut rest = trim_separators(&tail[used..]);

    if let Some(station) = ops_station(rest) {
        out.ops_station = Some(station.to_string());
        let mut skip = 3 + station.len();
        if rest[skip..].starts_with(' ') {
            skip += 1;
        }
        rest = trim_separators(&rest[skip..]);
    }

    let (prefix, items) = match rest.find('/') {
        Some(i) => (&rest[..i], Some(&rest[i + 1..])),
        None => (rest, None),
    };
    let prefix = prefix.trim();
    if !prefix.is_empty() {
        unknown.push(prefix.to_string());
    }

    for item in items.map_or_default(|s| s.split('/').collect::<Vec<_>>()) {
        let (tag, value) = match item_parts(item) {
            Some((tag, v)) => (
                tag.to_string(),
                v.trim().trim_end_matches(',').trim().to_string(),
            ),
            None => (String::new(), String::new()),
        };
        let v = value.as_str();
        let time_slot = match tag.as_str() {
            "DC" => Some(&mut out.door_closed),
            "DO" => Some(&mut out.door_open),
            "PB" => Some(&mut out.parking_brake),
            "CC" => Some(&mut out.cargo_door_closed),
            "CO" => Some(&mut out.cargo_door_open),
            "MO" => Some(&mut out.engine_start),
            "MS" => Some(&mut out.engine_stop),
            _ => None,
        };
        let understood = if let Some(slot) = time_slot {
            if v == "----" {
                true
            } else if let Some(c) = clock(v) {
                *slot = Some(c);
                true
            } else {
                false
            }
        } else {
            match tag.as_str() {
                "FUL" if v == "----" => true,
                "FUL" if all_digits(v) => {
                    match v.parse::<u32>().ok().and_then(|f| f.checked_mul(100)) {
                        Some(f) => {
                            if out.fuel.is_none() {
                                out.fuel = Some(f);
                            }
                            true
                        }
                        None => false,
                    }
                }
                "APH" if v.len() >= 6 && v.bytes().all(|b| b == b'0') => true,
                "APH" => match apu_minutes(v) {
                    Some(minutes) => {
                        out.apu_minutes = Some(minutes);
                        true
                    }
                    None => false,
                },
                "FN" if (3..=8).contains(&v.len())
                    && v.bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()) =>
                {
                    out.flight = Some(v.to_string());
                    true
                }
                _ => false,
            }
        };
        if !understood {
            unknown.push(format!("/{}", item.trim_end()));
        }
    }

    out.remaining = unknown.concat();
    out
}

/// The text after the time of a QP/QQ/QR/QS report, when the report has
/// the `<dep4><arr4><hhmm>` layout (a blank or `----` time counts).
fn report_tail<'a>(label: &str, text: &'a str) -> Option<&'a str> {
    if !matches!(label, "QP" | "QQ" | "QR" | "QS") {
        return None;
    }
    let time = text.get(8..12)?;
    let tail = text.get(12..)?;
    if label == "QQ" && tail.starts_with("\r\n001FE") {
        return None;
    }
    (all_digits(time) || time == "    " || time == "----").then_some(tail)
}

/// [`classify`] plus, on QP/QQ/QR/QS, the fields after the report time.
pub fn decode(label: &str, text: &str) -> Option<QSeries> {
    let mut q = classify(label)?;
    q.report = report_tail(label, text).map(parse_tail);
    Some(q)
}

/// Classify a `Q`-series label. Returns `None` for any label that is not in
/// the `Q0`–`Q7` / `QA`–`QX` link-test/squitter family.
pub fn classify(label: &str) -> Option<QSeries> {
    let b = label.as_bytes();
    if b.len() != 2 || b[0] != b'Q' {
        return None;
    }
    let c = b[1];
    let in_family = c.is_ascii_digit() && (b'0'..=b'7').contains(&c) || (b'A'..=b'X').contains(&c);
    if !in_family {
        return None;
    }

    let (kind, description) = match c {
        b'0' => (QKind::LinkTest, "ACARS Link Test"),
        b'1' => (QKind::OooiReport, "OOOI Report"),
        b'2' => (QKind::EtaReport, "ETA Report"),
        b'A' => (QKind::OutReport, "OUT Report"),
        b'B' => (QKind::OffReport, "OFF Report"),
        b'C' => (QKind::OnReport, "ON Report"),
        b'D' => (QKind::InReport, "IN Report"),
        b'E' => (QKind::OooiReport, "OUT Report (with destination)"),
        b'F' => (QKind::OffReport, "OFF Destination Report"),
        b'G' => (QKind::OooiReport, "OUT/IN Report"),
        b'H' => (QKind::OutReport, "OUT Report"),
        b'K' => (QKind::OnReport, "ON Destination Report"),
        b'L' => (QKind::InReport, "IN Report"),
        b'M' => (QKind::Other, "Destination Report"),
        b'N' => (QKind::EtaReport, "ETA Report"),
        b'P' => (QKind::OutReport, "OUT Report"),
        b'Q' => (QKind::OffReport, "OFF Report"),
        b'R' => (QKind::OnReport, "ON Report"),
        b'S' => (QKind::InReport, "IN Report"),
        b'T' => (QKind::OooiReport, "OUT/IN Report"),
        _ => (QKind::Other, "Link control / squitter"),
    };

    Some(QSeries {
        label: label.to_owned(),
        kind,
        description,
        report: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documented_labels_match_airframes_wording() {
        assert_eq!(classify("Q0").unwrap().description, "ACARS Link Test");
        assert_eq!(classify("Q2").unwrap().description, "ETA Report");
        assert_eq!(
            classify("QF").unwrap().description,
            "OFF Destination Report"
        );
        assert_eq!(classify("QP").unwrap().description, "OUT Report");
        assert_eq!(classify("QQ").unwrap().description, "OFF Report");
        assert_eq!(classify("QR").unwrap().description, "ON Report");
        assert_eq!(classify("QS").unwrap().description, "IN Report");
    }

    #[test]
    fn malformed_values_stay_remaining() {
        let r = parse_tail("/DO \u{1D7D8}\u{1D7D9}\u{1D7DA}\u{1D7DB}/FUL42949673");
        assert_eq!(r.door_open, None);
        assert_eq!(r.fuel, None);
        assert_eq!(
            r.remaining,
            "/DO \u{1D7D8}\u{1D7D9}\u{1D7DA}\u{1D7DB}/FUL42949673"
        );
        assert_eq!(parse_tail("/FUL 146").fuel, Some(14600));
    }

    #[test]
    fn link_test_is_classified() {
        let q = classify("Q0").unwrap();
        assert_eq!(q.kind, QKind::LinkTest);
        assert_eq!(q.label, "Q0");
    }

    #[test]
    fn oooi_event_labels_classified_from_acarsdec_table() {
        assert_eq!(classify("QA").unwrap().kind, QKind::OutReport);
        assert_eq!(classify("QB").unwrap().kind, QKind::OffReport);
        assert_eq!(classify("QC").unwrap().kind, QKind::OnReport);
        assert_eq!(classify("QD").unwrap().kind, QKind::InReport);
    }

    #[test]
    fn family_bounds() {
        assert!(classify("Q7").is_some());
        assert!(classify("QX").is_some());
        assert!(classify("Q8").is_none());
        assert!(classify("Q9").is_none());
        assert!(classify("QY").is_none());
        assert!(classify("QZ").is_none());
        assert!(classify("H1").is_none());
        assert!(classify("Q").is_none());
        assert!(classify("Q0X").is_none());
    }
}
