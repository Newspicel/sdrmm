//! Airbus post-flight reports (CFDS PFR, H1 MPF).
//! ```text
//! MPF/               /AN.N562UW/FIAAL792D   /DM261207204900/DAKSEA/DSKPHL
//! /WN26120722200027000006F/CTL\r,26120722210030310006ANTI ICE STBY PITOT\r
//! /FR26120720490028460002FUEL LEVEL SENSINGFLSCU2 9QJ\r/IDFUEL\r
//! ```
//!
//! Sent after landing: every warning (WN; the following ones of the list
//! after a comma) and failure (FR, each with the reporting systems after
//! /ID) of the flight, in the record layout of the live WRN/FLR messages:
//! YYMMDD HHMM SS(or two spaces) ATA(6) phase(2) text. /AN is the
//! registration, /FI the flight, /DM the report start (YYMMDDHHMMSS), /DA and
//! /DS the departure and destination. Texts contain slashes and commas
//! (L/G SHOCK ABSORBER FAULT, MASTER LEVER, HMU ENG1B), so records are found
//! by their 20-digit heads, not by splitting. A record cut at the end of a
//! block (one block of a longer report) is left out. Same rules as
//! microservice-event-digger `pkg/maintenance/post_flight.go` and
//! acars-decoder-typescript parseAirbusPostFlight.

use super::text::alnum_dash;
use super::{Fault, MaintenanceReport, ata_system, utc_epoch};
use crate::acars::scan::{Cursor, alnum, decimal, search};

/// The `MPF/` header: tail, flight, `YYMMDDhhmmss` in pairs, route and where it ends.
struct PfrHeader<'a> {
    tail: &'a str,
    flight: &'a str,
    stamp: [&'a str; 6],
    departure: &'a str,
    arrival: &'a str,
    end: usize,
}

fn pfr_header(text: &str) -> Option<PfrHeader<'_>> {
    let mut c = Cursor::new(text);
    c.lit("MPF/")?;
    c.skip_spaces();
    c.lit("/AN")?;
    c.eat(".");
    let tail = c.run(0, usize::MAX, alnum_dash)?;
    c.skip_spaces();
    c.lit("/FI")?;
    let flight = c.run(0, usize::MAX, alnum)?;
    c.skip_spaces();
    c.lit("/DM")?;
    let mut stamp = [""; 6];
    for part in &mut stamp {
        *part = c.exactly(2, decimal)?;
    }
    c.lit("/DA")?;
    let departure = c.run(0, 4, alnum)?;
    c.skip_spaces();
    c.lit("/DS")?;
    let arrival = c.run(0, 4, alnum)?;
    c.skip_spaces();
    c.lit("/")?;
    Some(PfrHeader {
        tail,
        flight,
        stamp,
        departure,
        arrival,
        end: c.pos(),
    })
}

/// A record head, `/WN`, `/FR` or `,` and its 20 digits (seconds may be two spaces): where
/// it starts, its lead and where it ends.
fn pfr_record_at(mut c: Cursor<'_>) -> Option<(usize, &str, usize)> {
    let start = c.pos();
    let lead = c.one_of(&["/WN", "/FR", ","])?;
    c.exactly(10, decimal)?;
    if c.exactly(2, decimal).is_none() {
        c.lit("  ")?;
    }
    c.exactly(8, decimal)?;
    Some((start, lead, c.pos()))
}

/// Every record head of `body`, leftmost first and not overlapping.
fn pfr_records(body: &str) -> Vec<(usize, &str, usize)> {
    let mut heads = Vec::new();
    let mut from = 0;
    while let Some(head) = body
        .get(from..)
        .and_then(|rest| search(rest, pfr_record_at))
    {
        let (start, lead, end) = head;
        heads.push((from + start, lead, from + end));
        from += end;
    }
    heads
}

/// Where a record head cut at the end of the text starts: a line break, spaces, a lead and
/// only digits or spaces after it.
fn pfr_cut_head(seg: &str) -> Option<usize> {
    search(seg, |mut c| {
        c.exactly(1, |c| c == '\r' || c == '\n')?;
        c.run(0, usize::MAX, |c| c == ' ');
        let start = c.pos();
        ["/W", "/WN", "/F", "/FR", ",", "/"]
            .iter()
            .find_map(|lead| {
                let mut t = c;
                t.lit(lead)?;
                t.run(0, usize::MAX, |c| c == ' ' || decimal(c));
                t.at_end().then_some(start)
            })
    })
}

/// A line break and only spaces at the end of `seg`.
fn ends_at_line_break(seg: &str) -> bool {
    seg.trim_end_matches(' ').ends_with(['\r', '\n'])
}

/// The longest text one ACARS block carries.
pub(super) const PFR_SINGLE_BLOCK: usize = 220;

pub(super) fn parse_post_flight(text: &str) -> Option<MaintenanceReport> {
    let h = pfr_header(text)?;
    let [year, month, day, hours, minutes, seconds] =
        h.stamp.map(|v| v.parse::<u32>().unwrap_or(99));
    let body = &text[h.end - 1..];
    let has_break = body.contains(['\r', '\n']);
    let heads = pfr_records(body);
    let mut faults = Vec::new();
    let mut kind = "";
    for (i, &(at, lead, _)) in heads.iter().enumerate() {
        match lead {
            "/WN" => kind = "WN",
            "/FR" => kind = "FR",
            _ => {}
        }
        if kind.is_empty() {
            continue;
        }
        let mut end = heads.get(i + 1).map_or(body.len(), |next| next.0);
        if i + 1 == heads.len() {
            let mut seg = &body[at..];
            if let Some(cut) = pfr_cut_head(seg) {
                end = at + cut;
                seg = &seg[..cut];
            }
            let complete = if has_break {
                ends_at_line_break(seg)
            } else {
                text.len() > PFR_SINGLE_BLOCK
            };
            if !complete {
                break;
            }
        }
        let record = format!("{}{}", kind, &body[at + lead.len()..end]);
        if let Some(f) = parse_airbus_record(&record) {
            faults.push(f);
        }
    }
    if faults.is_empty() {
        return None;
    }
    let opt = |s: &str| (!s.is_empty()).then(|| s.to_owned());
    Some(MaintenanceReport {
        family: "airbus_pfr",
        report: "MPF".into(),
        name: Some("Post Flight Report".into()),
        tail: opt(h.tail),
        flight: opt(h.flight),
        departure: opt(h.departure),
        arrival: opt(h.arrival),
        timestamp: utc_epoch(i64::from(year), month, day, hours, minutes, seconds),
        faults,
        ..Default::default()
    })
}

/// A CFDS record, `WN26120722200027000006F...`.
struct AirbusRecord<'a> {
    kind: &'a str,
    date: &'a str,
    time: &'a str,
    seconds: &'a str,
    reference: &'a str,
    phase: &'a str,
    body: &'a str,
}

fn airbus_record(record: &str) -> Option<AirbusRecord<'_>> {
    let mut c = Cursor::new(record);
    let kind = c.one_of(&["WN", "FR"])?;
    let date = c.exactly(6, decimal)?;
    let time = c.exactly(4, decimal)?;
    let seconds = c
        .exactly(2, decimal)
        .or_else(|| c.lit("  ").map(|()| "  "))?;
    let reference = c.exactly(6, decimal)?;
    c.greedy(2, 3, decimal, |phase, t| {
        t.peek().is_some_and(|c| !decimal(c)).then(|| AirbusRecord {
            kind,
            date,
            time,
            seconds,
            reference,
            phase,
            body: t.rest(),
        })
    })
}

/// One Airbus CFDS warning (`WN...`) or failure (`FR...`) record:
/// YYMMDD HHMM SS ATA(6) phase(2) text, failures with `/ID` reporters.
pub(super) fn parse_airbus_record(record: &str) -> Option<Fault> {
    let c = airbus_record(record)?;
    let ss = if c.seconds.trim().is_empty() {
        "00"
    } else {
        c.seconds
    };
    let clock = format!("{}{}", c.time, ss);
    let num = |s: Option<&str>| s?.parse::<u32>().ok();
    let (hh, mm, sec) = (
        num(clock.get(0..2))?,
        num(clock.get(2..4))?,
        num(clock.get(4..6))?,
    );
    if hh > 23 || mm > 59 || sec > 59 {
        return None;
    }
    let body = c.body;
    let (text, ids) = match body.find("/ID") {
        Some(at) => (&body[..at], Some(&body[at + 3..])),
        None => (body, None),
    };
    let description = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if description.is_empty() {
        return None;
    }
    let reference = c.reference;
    let chapter = reference.get(0..2)?;
    let date = c.date;
    let phase = c.phase;
    Some(Fault {
        kind: if c.kind == "WN" { "warning" } else { "failure" },
        code: None,
        ata_chapter: Some(chapter.to_owned()),
        ata: Some(format!(
            "{}-{}-{}",
            chapter,
            reference.get(2..4)?,
            reference.get(4..6)?
        )),
        system: ata_system(chapter).map(str::to_owned),
        description: Some(description),
        date: Some(date.to_owned()),
        time: Some(clock),
        reported_by: ids.map_or_default(|v| {
            v.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        }),
        flight_phase: num(Some(phase)).filter(|p| phase.len() == 2 && (1..=10).contains(p)),
        timestamp: utc_epoch(
            i64::from(num(date.get(0..2))?),
            num(date.get(2..4))?,
            num(date.get(4..6))?,
            hh,
            mm,
            sec,
        ),
        ..Default::default()
    })
}
