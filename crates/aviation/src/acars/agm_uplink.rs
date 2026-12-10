//! Ground uplinks in the SITA Type B "AGM" form (label C1) that carry a D-ATIS or a
//! pre-departure clearance as free text, and uplinks the network sends back undelivered on
//! label HX.
//!
//! ```text
//! .SYDAXQF 080557
//! AGM
//! AN VH-ABC/FI QF1234/MA 018I
//! -  / PDC 080515
//! QF1234 A320 YPPH 0600
//! CLEARED TO YANG VIA
//! ...
//! ```
//!
//! Ported from xng (MIT OR Apache-2.0, Kevin Elliott and the xng contributors), itself a port of
//! acars-decoder-typescript; all are tested against `fixtures/agm-uplink-fixtures.json`.

use serde::Serialize;

use super::fans_text::{self, AtisMessage, FansText};
use super::scan::{collapse_spaces, split_lines};

mod layout;

/// The Type B AGM header.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AgmEnvelope {
    /// Originator (Type B address), `SYDAXQF`.
    pub ground_address: String,
    /// Header time `ddhhmm` (UTC).
    pub sent: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registration: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flight: Option<String>,
    /// Message sequence number (`MA 018I`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub msn: Option<String>,
    /// Text after the `-` line, as sent.
    #[serde(skip)]
    pub body: String,
}

pub fn parse_envelope(text: &str) -> Option<AgmEnvelope> {
    let m = layout::envelope(text)?;
    let mut env = AgmEnvelope {
        ground_address: m.address.to_owned(),
        sent: m.sent.to_owned(),
        registration: None,
        flight: None,
        msn: None,
        body: text[m.end..].to_owned(),
    };
    for (i, field) in m.an.trim().split('/').enumerate() {
        let f = field.trim();
        if let Some(v) = f.strip_prefix("FI ") {
            env.flight = Some(v.trim().to_owned());
        } else if let Some(v) = f.strip_prefix("MA ") {
            env.msn = Some(v.trim().to_owned());
        } else if i == 0 && layout::registration(f) {
            env.registration = Some(f.to_owned());
        }
    }
    Some(env)
}

fn body_lines(body: &str) -> Vec<&str> {
    split_lines(body, false)
        .into_iter()
        .map(str::trim_end)
        .collect()
}

/// Body lines without the blank lines and dashed trailer at the end, and
/// without blank lines at the start.
fn trimmed_lines(body: &str) -> Vec<&str> {
    let mut lines = body_lines(body);
    while lines
        .last()
        .is_some_and(|l| l.trim().is_empty() || layout::dashed_end_of_message(l.trim()))
    {
        lines.pop();
    }
    let start = lines
        .iter()
        .position(|l| !l.trim().is_empty())
        .unwrap_or(lines.len());
    lines.split_off(start)
}

/// The D-ATIS an AGM body carries (Jetstar `.ATISAXS`, Qantas `-  ATIS`):
/// always an [`AtisMessage::Report`] with an airport.
pub fn parse_atis(body: &str) -> Option<AtisMessage> {
    let mut lines = trimmed_lines(body);
    let start = lines
        .iter()
        .position(|l| !layout::atis_marker(l.trim()))
        .unwrap_or(lines.len());
    lines.drain(..start);
    if lines.is_empty() {
        return None;
    }
    let mut atis = fans_text::parse_atis(&lines.join("\r\n"));
    let AtisMessage::Report { airport, text, .. } = &mut atis else {
        return None;
    };
    airport.as_ref()?;
    let t = body_lines(text);
    let mut i = 0;
    for repeated in [layout::repeated_zulu, layout::repeated_atis] {
        if i < t.len() && repeated(t[i].trim()) {
            i += 1;
        }
    }
    if i > 0 {
        let rest = t[i..].join("\r\n");
        rest.trim().clone_into(text);
    }
    Some(atis)
}

/// A pre-departure clearance sent as free text.
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct Pdc {
    /// `australia` (Airservices: `CLEARED TO <dest> VIA ... DEP: ...`) or
    /// `faa` (FAA / NAV CANADA layout: callsign, squawk and airport on one
    /// line).
    pub format: String,
    /// `ddhhmm` the clearance was issued (Australian layout).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issued: Option<String>,
    pub flight: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aircraft_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub departure: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destination: Option<String>,
    /// Off-blocks (Australia) or proposed (FAA `P0610`) time `hhmm`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub departure_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runway: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sid: Option<String>,
    /// SID as spoken (`AVNEX FIVE`) when the designator is sent too.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sid_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    /// `CLIMB VIA SID TO: 5000`, as sent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub climb_altitude: Option<String>,
    /// FAA filed altitude in hundreds of feet (`370`), as sent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filed_altitude: Option<String>,
    /// Departure frequency (MHz).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frequency: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub squawk: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edct: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clearance_frequency: Option<String>,
    /// FAA: identifier to read back to clearance delivery.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    pub end_of_message: bool,
    /// The body, blank lines and dashed trailer removed.
    pub text: String,
}

fn joined(lines: &[&str]) -> String {
    collapse_spaces(&lines.join(" "))
}

/// The pre-departure clearance an AGM body carries.
pub fn parse_pdc(body: &str) -> Option<Pdc> {
    let lines = trimmed_lines(body);
    let trimmed: Vec<&str> = lines
        .iter()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    let start = Pdc {
        end_of_message: layout::end_of_message(body),
        text: lines.join("\r\n").trim().to_owned(),
        ..Default::default()
    };
    if let Some(at) = trimmed
        .iter()
        .position(|l| layout::au_pdc_line(l).is_some())
    {
        return australian_pdc(&trimmed, at, start);
    }
    let at = trimmed.iter().position(|l| *l == "PDC")?;
    faa_pdc(&trimmed, at, start)
}

/// Airservices layout: `PDC <ddhhmm>`, then flight, type, departure and time, then
/// `CLEARED TO <dest> VIA ... DEP: ...`, the route and the climb, frequency and squawk.
fn australian_pdc(trimmed: &[&str], at: usize, start: Pdc) -> Option<Pdc> {
    let [flight, kind, departure, time] = layout::au_flight_line(trimmed.get(at + 1)?)?;
    let rest = &trimmed[at + 2..];
    let all = joined(rest);
    let mut p = Pdc {
        format: "australia".into(),
        issued: layout::au_pdc_line(trimmed[at]).map(str::to_owned),
        flight: flight.to_owned(),
        aircraft_type: Some(kind.to_owned()),
        departure: Some(departure.to_owned()),
        departure_time: Some(time.to_owned()),
        ..start
    };
    if let Some(c) = layout::au_cleared(&all) {
        p.destination = Some(c.destination.to_owned());
        p.runway = c.runway.map(str::to_owned);
        let name = c.name.trim();
        if layout::sid(c.designator) {
            p.sid = Some(c.designator.to_owned());
            if name != c.designator {
                p.sid_name = Some(name.to_owned());
            }
        } else if layout::sid(name) {
            p.sid = Some(name.to_owned());
        } else {
            p.sid_name = Some(name.to_owned());
        }
    }
    if let Some(r) = rest.iter().position(|l| l.starts_with("ROUTE:")) {
        let mut parts = vec![rest[r]["ROUTE:".len()..].trim()];
        parts.extend(
            rest[r + 1..]
                .iter()
                .take_while(|l| !layout::au_route_stop(l)),
        );
        let route = parts.join(" ").trim().to_owned();
        if !route.is_empty() {
            p.route = Some(route);
        }
    }
    p.climb_altitude = layout::au_climb(&all).map(str::to_owned);
    p.frequency = layout::au_dep_freq(&all).map(str::to_owned);
    p.squawk = layout::au_squawk(&all).map(str::to_owned);
    Some(p)
}

/// FAA and NAV CANADA layout: `PDC`, then callsign, squawk and airport, equipment, filed
/// altitude, the route and the EDCT, SID, runway, destination and frequency lines.
fn faa_pdc(trimmed: &[&str], at: usize, start: Pdc) -> Option<Pdc> {
    let [flight, squawk, departure] = layout::faa_flight_line(trimmed.get(at + 1)?)?;
    let mut p = Pdc {
        format: "faa".into(),
        flight: flight.to_owned(),
        squawk: Some(squawk.to_owned()),
        departure: Some(departure.to_owned()),
        ..start
    };
    let mut i = at + 2;
    if let Some((kind, time)) = trimmed.get(i).and_then(|l| layout::faa_equipment(l)) {
        p.aircraft_type = Some(kind.to_owned());
        p.departure_time = Some(time.to_owned());
        i += 1;
    }
    if trimmed.get(i).is_some_and(|l| layout::faa_altitude(l)) {
        p.filed_altitude = Some(trimmed[i].to_owned());
        i += 1;
    }
    let route: Vec<&str> = trimmed[i..]
        .iter()
        .take_while(|l| !layout::faa_route_stop(l))
        .copied()
        .collect();
    i += route.len();
    if !route.is_empty() {
        p.route = Some(route.join(" "));
    }
    let all = joined(&trimmed[i..]);
    p.edct = layout::faa_edct(&all).map(str::to_owned);
    p.sid = layout::faa_sid(&all).map(str::to_owned);
    p.runway = layout::faa_runway(&all).map(str::to_owned);
    p.destination = layout::faa_destination(&all).map(str::to_owned);
    p.clearance_frequency = layout::faa_clearance_freq(&all).map(str::to_owned);
    p.identifier = layout::faa_identifier(&all).map(str::to_owned);
    Some(p)
}

/// A D-ATIS or pre-departure clearance behind an AGM header.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AgmUplink {
    pub agm: AgmEnvelope,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub atis: Option<AtisMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pdc: Option<Pdc>,
}

/// An AGM uplink carrying a D-ATIS or PDC; other AGM uplinks are left to
/// the gate and loadsheet parsers.
pub fn parse(text: &str) -> Option<AgmUplink> {
    let agm = parse_envelope(text)?;
    let pdc = parse_pdc(&agm.body);
    let atis = if pdc.is_none() {
        parse_atis(&agm.body)
    } else {
        None
    };
    if pdc.is_none() && atis.is_none() {
        return None;
    }
    Some(AgmUplink { agm, atis, pdc })
}

/// `/BJSATYA.A9 IV2 /BJSATYA.TI2/...`: an uplink sent back undelivered.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UndeliveredUplink {
    /// Ground address the uplink came from.
    pub ground_address: String,
    /// Label the uplink was sent on (`A9`).
    pub label: String,
    /// Code after the label (`IV2`), as sent.
    pub code: String,
    /// The uplink text (`/BJSATYA.TI2/...`).
    #[serde(skip)]
    pub text: String,
}

pub fn parse_undelivered_header(text: &str) -> Option<UndeliveredUplink> {
    let [ground_address, label, code, uplink] = layout::undelivered(text)?;
    Some(UndeliveredUplink {
        ground_address: ground_address.to_owned(),
        label: label.to_owned(),
        code: code.to_owned(),
        text: uplink.to_owned(),
    })
}

/// An undelivered uplink with its ARINC 622 text application decoded.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Undelivered {
    pub undelivered: UndeliveredUplink,
    pub uplink: FansText,
}

/// An undelivered ARINC 622 text application (D-ATIS, clearance, AFN).
pub fn parse_undelivered(text: &str) -> Option<Undelivered> {
    let undelivered = parse_undelivered_header(text)?;
    let uplink = fans_text::parse(&undelivered.text)?;
    Some(Undelivered {
        undelivered,
        uplink,
    })
}

impl AgmUplink {
    /// One-line console summary.
    pub fn summary(&self) -> String {
        if let Some(p) = &self.pdc {
            let mut s = format!(
                "PDC {} {}->{}",
                p.flight,
                p.departure.as_deref().unwrap_or("?"),
                p.destination.as_deref().unwrap_or("?")
            );
            if let Some(sid) = &p.sid {
                s.push_str(&format!(" {sid}"));
            }
            if let Some(sq) = &p.squawk {
                s.push_str(&format!(" sq {sq}"));
            }
            return s;
        }
        match &self.atis {
            Some(AtisMessage::Report {
                airport,
                letter,
                time,
                ..
            }) => format!(
                "D-ATIS {} {}{} ({})",
                airport.as_deref().unwrap_or("?"),
                letter.as_deref().unwrap_or("n/a"),
                time.as_deref().map_or_default(|t| format!(" {t}Z")),
                self.agm.ground_address
            ),
            _ => format!("AGM uplink ({})", self.agm.ground_address),
        }
    }
}

impl Undelivered {
    /// One-line console summary.
    pub fn summary(&self) -> String {
        format!(
            "Undelivered {} uplink: {}",
            self.undelivered.label,
            self.uplink.summary()
        )
    }
}

#[cfg(test)]
mod tests;
