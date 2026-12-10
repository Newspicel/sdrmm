//! Character-oriented ATS applications in the ARINC 622 envelope (ARINC 623 and the FANS-1/A
//! AFN): D-ATIS (`TI2`), departure clearance (`DC1`), oceanic clearance (`OC1`), flight
//! system messages (`FS1`) and the ATS Facilities Notification (`AFN`, logon to an ATC
//! centre).
//!
//! Ported from xng (MIT OR Apache-2.0, Kevin Elliott and the xng contributors), itself a port of
//! acars-decoder-typescript; all are tested against `fixtures/fans-text-fixtures.json`.
//!
//! Layout: `[/]<gs_addr 7 or 4>.<IMI>/<text><CRC as 4 hex digits>`. The CRC is
//! CRC-16/GENIBUS over the IMI and everything after it. JAERO rewrites line breaks as `\n\t`;
//! the CRC was computed over `\r\n`. A message cut short (the first blocks of a multi-block
//! D-ATIS) has no CRC; its last characters stay in the text.

use sdrmm_dsp::crc16_genibus;
use serde::Serialize;

use super::scan::{collapse_spaces, split_lines};

mod layout;

/// A decoded character application.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FansText {
    /// Ground station address (7 characters, 4 on some uplinks).
    pub gs_addr: String,
    /// `TI2`, `AFN`, `DC1`, `OC1`, `FS1`; absent for a bare `.CLA`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub imi: Option<String>,
    /// CRC as sent; absent when the text has none (cut short).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crc: Option<u16>,
    pub crc_ok: bool,
    #[serde(flatten)]
    pub message: FansMessage,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[allow(clippy::large_enum_variant, reason = "boxed in AcarsApp")]
pub enum FansMessage {
    Atis(AtisMessage),
    Afn(AfnMessage),
    Clearance(Clearance),
    /// Text this module does not understand, as sent.
    Text(String),
}

/// The envelope of a character application, as the TypeScript decoder
/// returns it (the shared fixtures compare it).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TextEnvelope {
    pub prefix: String,
    pub ground_address: String,
    pub imi: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crc: Option<u16>,
    pub crc_ok: bool,
    /// Text after `<IMI>/`, without the CRC when it checks (JAERO's `\n`
    /// line ends turned back into `\r\n` when that is what matched). When the
    /// CRC fails, the last four characters stay in the text and `crc` holds them.
    pub text: String,
}

fn crc_matches(body: &str, crc: u16) -> bool {
    crc16_genibus(body.as_bytes()) == crc
}

/// The text, CRC and whether it checks, of the signed part (`IMI/text CRC`). JAERO's
/// `\n\t` line ends are given back as the `\r\n` the CRC covered. A mismatch keeps the
/// digits in the text and reports them as the candidate.
fn signed_text(signed: &str) -> (String, Option<u16>, bool) {
    let Some((start, crc)) = layout::text_crc(signed) else {
        return (signed.trim_end().to_owned(), None, false);
    };
    let body = &signed[..start];
    if crc_matches(body, crc) {
        return (body.to_owned(), Some(crc), true);
    }
    let normalized = layout::jaero_to_crlf(body);
    if body.contains("\n\t") && crc_matches(&normalized, crc) {
        (normalized, Some(crc), true)
    } else {
        (signed.trim_end().to_owned(), Some(crc), false)
    }
}

/// Parse the ARINC 622 envelope of a character application.
pub fn parse_envelope(text: &str) -> Option<TextEnvelope> {
    let m = layout::envelope(text)?;
    let (body, crc, crc_ok) = signed_text(&text[m.imi_start..]);
    Some(TextEnvelope {
        prefix: m.prefix.to_owned(),
        ground_address: m.address.to_owned(),
        imi: m.imi.to_owned(),
        crc,
        crc_ok,
        text: body.get(4..).unwrap_or_default().to_owned(),
    })
}

/// Lines, trimmed, without empty ones.
pub fn fans_lines(text: &str) -> Vec<&str> {
    split_lines(text, true)
        .into_iter()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect()
}

/// One line, single spaces: for fields that senders wrap anywhere.
pub fn fans_joined(text: &str) -> String {
    collapse_spaces(&fans_lines(text).join(" "))
}

/// `hhmm` + `yymmdd` to ISO 8601 UTC, when it is a real time (not
/// 31 February).
pub fn fans_timestamp(hhmm: &str, yymmdd: &str) -> Option<String> {
    if !super::scan::is_hhmm(hhmm)
        || yymmdd.len() != 6
        || !yymmdd.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let s = format!("{yymmdd}{hhmm}");
    let n = |i: usize| s[i..i + 2].parse::<u32>().ok();
    let (yy, mo, dd) = (n(0)?, n(2)?, n(4)?);
    let year = 2000 + yy;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match mo {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    if !(1..=days).contains(&dd) {
        return None;
    }
    Some(format!(
        "20{}-{}-{}T{}:{}:00Z",
        &s[0..2],
        &s[2..4],
        &s[4..6],
        &s[6..8],
        &s[8..10]
    ))
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AtisMessage {
    Report {
        #[serde(skip_serializing_if = "Option::is_none")]
        airport: Option<String>,
        /// `arrival`, `departure`, `enroute`, `combined`.
        #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
        atis_type: Option<String>,
        /// Information letter; absent when the service has none.
        #[serde(skip_serializing_if = "Option::is_none")]
        letter: Option<String>,
        /// `hhmm` UTC.
        #[serde(skip_serializing_if = "Option::is_none")]
        time: Option<String>,
        /// False when the opening lines say "information not available" or
        /// "contract terminated".
        available: bool,
        text: String,
    },
    Request {
        code: String,
        airport: String,
        #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
        atis_type: Option<String>,
        type_code: String,
    },
    /// A METAR (or other report) instead of an ATIS.
    Other { text: String },
}

fn atis_type(s: &str) -> Option<String> {
    Some(
        match s {
            "ARR" | "A" => "arrival",
            "DEP" | "D" => "departure",
            "ENR" | "E" => "enroute",
            "COM" | "C" => "combined",
            _ => return None,
        }
        .to_owned(),
    )
}

pub fn parse_atis(text: &str) -> AtisMessage {
    let trimmed = text.trim();
    if let Some((code, airport, type_code)) = layout::atis_request(trimmed) {
        return AtisMessage::Request {
            code: code.to_owned(),
            airport: airport.trim().to_owned(),
            atis_type: atis_type(type_code),
            type_code: type_code.to_owned(),
        };
    }
    let lines = split_lines(text, true);
    let first = lines.first().map_or("", |l| l.trim());
    let Some(header) = atis_header(first) else {
        return AtisMessage::Other {
            text: text.to_owned(),
        };
    };
    let rest = lines.get(1..).unwrap_or_default().join("\r\n");
    let rest_of_first = first[header.end..].trim();
    let body = if rest_of_first.is_empty() {
        rest
    } else {
        format!("{rest_of_first}\r\n{rest}")
    };
    let joined = fans_joined(&body);
    let time = header
        .time
        .map(str::to_owned)
        .or_else(|| layout::atis_zulu(&joined).map(str::to_owned));
    let opening: String = joined.chars().take(80).collect();
    AtisMessage::Report {
        airport: Some(header.airport.to_owned()),
        atis_type: header.kind.and_then(atis_type),
        letter: header.letter.map(str::to_owned),
        time,
        available: !layout::atis_unavailable(&opening),
        text: body.trim().to_owned(),
    }
}

struct Header<'a> {
    airport: &'a str,
    kind: Option<&'a str>,
    letter: Option<&'a str>,
    time: Option<&'a str>,
    /// Where the header ends in the first line.
    end: usize,
}

/// The header of a D-ATIS first line: `KJFK ARR ATIS A 0530Z` or `ATIS YSSY N 080527`. No
/// ARR/DEP/ENR/COM means the header does not say, which is not COM.
fn atis_header(first: &str) -> Option<Header<'_>> {
    if let Some(h) = layout::atis_header(first) {
        let (time, end) = match layout::atis_time_after(&first[h.after..]) {
            Some((t, end)) => (Some(t), h.after + end),
            None => (None, h.after),
        };
        return Some(Header {
            airport: h.airport,
            kind: h.kind,
            letter: h.letter,
            time,
            end,
        });
    }
    let (airport, letter, after) = layout::atis_airport_after(first)?;
    let (time, end) = match layout::atis_ddhhmm_after(&first[after..]) {
        Some((t, end)) => (Some(t), after + end),
        None => (None, after),
    };
    Some(Header {
        airport,
        kind: None,
        letter,
        time,
        end,
    })
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AfnApplication {
    /// `ATC` (CPDLC), `ADS` (ADS-C).
    pub name: String,
    /// Version (logon) or result code (acknowledgement).
    pub value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AfnPosition {
    pub latitude: f64,
    pub longitude: f64,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct AfnMessage {
    /// `contact` (`FN_CON` logon), `acknowledgement` (`FN_AK`), `contact_advisory`
    /// (`FN_CAD`), `response` (`FN_RESP`), `complete` (`FN_COMP`), `unknown`.
    #[serde(rename = "type")]
    pub message_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flight: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registration: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icao_address: Option<String>,
    /// `hhmmss`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<AfnPosition>,
    pub applications: Vec<AfnApplication>,
    /// `FN_AK` reason code (0 = accepted).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ack_code: Option<String>,
    /// `FN_AK`: ICAO code of the answering centre.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub facility: Option<String>,
    /// `FN_CAD` / `FN_COMP`: ARINC 622 address of the next centre.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub unknown: Vec<String>,
}

/// Degrees, minutes and tenths within the ARINC 623 Table 1-3A ranges;
/// anything outside them is not a position.
fn afn_position(s: &str) -> Option<AfnPosition> {
    let g = layout::afn_position(s)?;
    let n = |i: usize| g[i].parse::<f64>().ok();
    let (lat_deg, lat_whole, lon_deg, lon_whole) = (n(1)?, n(2)?, n(5)?, n(6)?);
    let lat_min = lat_whole + n(3)? / 10.0;
    let lon_min = lon_whole + n(7)? / 10.0;
    if lat_whole > 59.0 || lon_whole > 59.0 {
        return None;
    }
    if lat_deg > 90.0
        || (lat_deg == 90.0 && lat_min > 0.0)
        || lon_deg > 180.0
        || (lon_deg == 180.0 && lon_min > 0.0)
    {
        return None;
    }
    let lat = lat_deg + lat_min / 60.0;
    let lon = lon_deg + lon_min / 60.0;
    Some(AfnPosition {
        latitude: if g[0] == "S" { -lat } else { lat },
        longitude: if g[4] == "W" { -lon } else { lon },
    })
}

pub fn parse_afn(text: &str) -> Option<AfnMessage> {
    let groups: Vec<&str> = text.trim().split('/').collect();
    if !groups.first()?.starts_with("FMH") {
        return None;
    }
    let mut msg = AfnMessage {
        message_type: "unknown".into(),
        ..Default::default()
    };
    let some = |s: Option<&&str>| {
        s.filter(|s| !s.is_empty())
            .map(std::string::ToString::to_string)
    };
    for g in groups {
        let id = g.get(..3).unwrap_or(g);
        let f: Vec<&str> = g.get(3..).unwrap_or("").split(',').collect();
        match id {
            "FMH" => {
                msg.flight = some(f.first()).map(|s| s.trim().to_owned());
                msg.registration =
                    some(f.get(1)).map(|s| s.trim_start_matches('.').trim().to_owned());
                if let Some(v) = some(f.get(2)) {
                    if layout::icao_hex(&v) {
                        msg.icao_address = Some(v);
                    } else {
                        msg.unknown.push(v);
                    }
                }
                if let Some(v) = some(f.get(3)) {
                    if layout::hhmmss(&v) {
                        msg.time = Some(v);
                    } else {
                        msg.unknown.push(v);
                    }
                }
            }
            "FPO" => {
                msg.message_type = "contact".into();
                match afn_position(f[0]) {
                    Some(p) => {
                        msg.position = Some(p);
                        msg.unknown
                            .extend(f[1..].iter().map(std::string::ToString::to_string));
                    }
                    None => msg.unknown.push(g.to_owned()),
                }
            }
            "FCO" => {
                msg.message_type = "contact".into();
                msg.applications.push(AfnApplication {
                    name: f[0].to_owned(),
                    value: f.get(1).unwrap_or(&"").to_string(),
                    address: None,
                });
            }
            "FAK" => {
                msg.message_type = "acknowledgement".into();
                msg.ack_code = Some(f[0].to_owned());
                msg.facility = some(f.get(1));
            }
            "FAR" => msg.applications.push(AfnApplication {
                name: f[0].to_owned(),
                value: f.get(1).unwrap_or(&"").to_string(),
                address: some(f.get(2)),
            }),
            "FCA" | "FCP" => {
                msg.message_type = if id == "FCA" {
                    "contact_advisory"
                } else {
                    "complete"
                }
                .into();
                msg.next_address = Some(f[0].to_owned());
                msg.code = f.get(1).map(std::string::ToString::to_string);
            }
            "FRP" => {
                msg.message_type = "response".into();
                msg.code = Some(f[0].to_owned());
            }
            _ => msg.unknown.push(g.to_owned()),
        }
    }
    Some(msg)
}

#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct Clearance {
    /// RCD, CLD, CDA (departure request, clearance, acknowledgement), RCL,
    /// CLX, CLA (oceanic), FSM (status of a request).
    pub message_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
    /// Departure airport or oceanic centre (ICAO).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub facility: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sequence: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flight: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destination: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runway: Option<String>,
    /// SID, or the oceanic entry point.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub altitude: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub squawk: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frequency: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub atis: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ctot: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tsat: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mach: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    /// RCL / FSM free text, or the `ATC/` instructions of an oceanic
    /// clearance.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remarks: Option<String>,
    /// Oceanic reclearance number (`RECLEARANCE 1`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reclearance: Option<String>,
    /// CLX / CLA: the `END OF MESSAGE` trailer is there. Without it the
    /// uplink lost data and the clearance must be ignored.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_of_message: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    pub text: String,
}

/// Oceanic Mach is sent in hundredths: `080` is 0.80, `100` is 1.00.
fn mach(digits: &str) -> String {
    format!(
        "{:.2}",
        f64::from(digits.parse::<u32>().unwrap_or(0)) / 100.0
    )
}

pub fn parse_clearance(text: &str) -> Option<Clearance> {
    let joined = fans_joined(text);
    if let Some(r) = layout::rcl(&joined) {
        return Some(Clearance {
            message_type: "RCL".into(),
            sequence: Some(r.sequence.to_owned()),
            flight: Some(r.flight.to_owned()),
            via: Some(r.via.to_owned()),
            entry_time: Some(r.entry_time.to_owned()),
            mach: Some(mach(r.mach)),
            altitude: Some(format!("F{}", r.level)),
            remarks: r
                .remarks
                .filter(|m| !m.is_empty())
                .map(|m| m.trim().to_owned()),
            text: text.trim().to_owned(),
            ..Default::default()
        });
    }

    let h = layout::clearance_header(&joined)?;
    let mut c = Clearance {
        message_type: h.message_type.to_owned(),
        timestamp: fans_timestamp(h.hhmm, h.yymmdd),
        facility: Some(h.facility.to_owned()),
        sequence: h.sequence.map(str::to_owned),
        text: text.trim().to_owned(),
        ..Default::default()
    };
    let mut body = joined[h.end..].trim();
    if c.sequence.is_none()
        && let Some((n, end)) = layout::sequence(body)
    {
        c.sequence = Some(n.to_owned());
        body = body[end..].trim();
    }
    if c.message_type == "FSM" {
        flight_system_status(&mut c, body);
    } else {
        departure_fields(&mut c, body);
        if c.message_type == "CLX" || c.message_type == "CLA" {
            oceanic_fields(&mut c, body);
        }
    }
    Some(c)
}

fn flight_system_status(c: &mut Clearance, body: &str) {
    if let Some((flight, subject, status, remarks)) = layout::fsm_status(body) {
        c.flight = Some(flight.to_owned());
        c.subject = Some(subject.to_owned());
        c.status = Some(status.to_owned());
        c.remarks = Some(remarks.trim().to_owned()).filter(|s| !s.is_empty());
    } else if !body.is_empty() {
        c.remarks = Some(body.to_owned());
    }
}

fn departure_fields(c: &mut Clearance, body: &str) {
    if let Some((flight, destination)) = layout::cleared_to(body) {
        c.flight = Some(flight.to_owned());
        c.destination = Some(destination.to_owned());
    }
    c.runway = layout::runway(body).map(str::to_owned);
    c.via = layout::via(body).map(str::to_owned);
    c.squawk = layout::squawk(body).map(str::to_owned);
    c.frequency = layout::frequency(body).map(str::to_owned);
    c.atis = layout::atis_letter(body).map(str::to_owned);
    c.ctot = layout::ctot(body).map(str::to_owned);
    c.tsat = layout::tsat(body).map(str::to_owned);
    c.altitude = layout::altitude(body).map(str::to_owned);
}

/// Entry, track, route, ATC instructions and the trailer of an oceanic clearance. Without
/// `END OF MESSAGE` the uplink lost data and the clearance must be ignored.
fn oceanic_fields(c: &mut Clearance, body: &str) {
    if let Some((time, level, mach_digits)) = layout::entry(body) {
        c.entry_time = Some(time.to_owned());
        c.altitude = Some(format!("F{level}"));
        c.mach = Some(mach(mach_digits));
    }
    c.track = layout::nat(body).map(str::to_owned);
    c.route = layout::route(body).map(|r| r.trim().to_owned());
    if let Some(remarks) = layout::atc_remarks(body) {
        c.remarks = Some(remarks.trim().to_owned());
    }
    c.reclearance = layout::reclearance(body).map(str::to_owned);
    c.end_of_message = Some(layout::end_of_message(body));
}

/// Decode a character application from (sublabel-stripped) ACARS text.
pub fn parse(text: &str) -> Option<FansText> {
    let Some(env) = parse_envelope(text) else {
        let (address, clearance) = layout::bare_clearance(text)?;
        let c = parse_clearance(clearance)?;
        return Some(FansText {
            gs_addr: address.to_owned(),
            imi: None,
            crc: None,
            crc_ok: false,
            message: FansMessage::Clearance(c),
        });
    };
    let message = match env.imi.as_str() {
        "TI2" => Some(FansMessage::Atis(parse_atis(&env.text))),
        "AFN" => parse_afn(&env.text).map(FansMessage::Afn),
        _ => parse_clearance(&env.text).map(FansMessage::Clearance),
    }
    .unwrap_or_else(|| FansMessage::Text(env.text.clone()));
    Some(FansText {
        gs_addr: env.ground_address,
        imi: Some(env.imi),
        crc: env.crc,
        crc_ok: env.crc_ok,
        message,
    })
}

impl FansText {
    /// One-line console summary.
    pub fn summary(&self) -> String {
        let crc = if self.crc_ok { "" } else { " (no CRC)" };
        match &self.message {
            FansMessage::Atis(AtisMessage::Report {
                airport,
                atis_type,
                letter,
                time,
                ..
            }) => {
                let mut parts = vec![airport.as_deref().unwrap_or("?").to_string()];
                parts.extend(atis_type.clone());
                parts.push(letter.as_deref().unwrap_or("n/a").to_string());
                parts.extend(time.as_deref().map(|t| format!("{t}Z")));
                format!("D-ATIS {}{crc}", parts.join(" "))
            }
            FansMessage::Atis(AtisMessage::Request {
                airport, atis_type, ..
            }) => match atis_type {
                Some(t) => format!("D-ATIS request {airport} {t}"),
                None => format!("D-ATIS request {airport}"),
            },
            FansMessage::Atis(AtisMessage::Other { .. }) => format!("D-ATIS report{crc}"),
            FansMessage::Afn(a) => {
                let who = a.flight.as_deref().unwrap_or("?");
                match a.message_type.as_str() {
                    "contact" => format!("AFN logon {who} via {}", self.gs_addr),
                    "acknowledgement" => format!(
                        "AFN logon {who} {} by {}",
                        if a.ack_code.as_deref() == Some("0") {
                            "accepted"
                        } else {
                            "answered"
                        },
                        a.facility.as_deref().unwrap_or(&self.gs_addr)
                    ),
                    "contact_advisory" => format!(
                        "AFN {who} contact {}",
                        a.next_address.as_deref().unwrap_or("?")
                    ),
                    "complete" => format!(
                        "AFN {who} contacted {}",
                        a.next_address.as_deref().unwrap_or("?")
                    ),
                    t => format!("AFN {t} {who}"),
                }
            }
            FansMessage::Clearance(c) => format!(
                "{} {} {}{}",
                c.message_type,
                c.flight.as_deref().unwrap_or("?"),
                c.facility.as_deref().unwrap_or(""),
                c.destination
                    .as_deref()
                    .map_or_default(|d| format!("->{d}"))
            ),
            FansMessage::Text(_) => {
                format!(
                    "{} {}{crc}",
                    self.imi.as_deref().unwrap_or("?"),
                    self.gs_addr
                )
            }
        }
    }
}

#[cfg(test)]
mod tests;
