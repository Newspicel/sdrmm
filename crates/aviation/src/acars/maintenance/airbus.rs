//! Airbus ACMS reports: A380, the comma header with its tables, and the slashed header.
//!
//! ## A380 ACMS
//!
//! Port of the A380 branch of acars-decoder-typescript `Label_H1_Airbus_ACMS`.
//! The serial follows the type without a comma and blocks end with `;`:
//! ```text
//! A380000064,1,1,TB000000;REP520,44;H0152044500300014.D-AIMK10301126152938080;
//! H02KSFO EDDMDLH459    S0586S0685A1ACC11C02;H03OIQ Consumption Exceedance Engine 3 ;
//! ```
//! H01: report, counter, 9 digits, `.`, tail, 2 digits, `DDMMYYhhmmss`, 3 digits.
//! H02: 19 columns of route and flight (19 dashes before they are entered),
//! then the ACMS software. H03: the trigger, used as the name. REP511 (takeoff path) starts
//! `02P010346OMDB GMMN...`. `PRM` and `MODA` messages have no REP block.
//!
//! ## Airbus ACMS
//!
//! ## Slashed Airbus ACMS header

use super::airline::parse_delta_239;
use super::text::{
    LINE_BREAKS, airport_pair, alnum_dash, is_plain_number, not_space, word_up_to_spaces,
};
use super::{
    Apu, MaintenanceReport, TableCell, hhmmss, is_hhmmss, lines, month_number, num, title_case,
    utc_epoch,
};
use crate::acars::scan::{Cursor, alnum, digit, search, search_lines, upper};

/// The start of an A380 report: `A380000064,1,1,TB000000;` and, when there is one,
/// `REP520,44;`.
struct A380Header<'a> {
    aircraft_type: &'a str,
    serial: &'a str,
    part: &'a str,
    parts: &'a str,
    rep: Option<&'a str>,
    end: usize,
}

fn a380_header(text: &str) -> Option<A380Header<'_>> {
    let mut c = Cursor::new(text);
    let start = c;
    c.lit("A38")?;
    c.exactly(1, digit)?;
    let aircraft_type = c.since(start.pos());
    let serial = c.exactly(6, digit)?;
    c.lit(",")?;
    let part = c.exactly(1, digit)?;
    c.lit(",")?;
    let parts = c.exactly(1, digit)?;
    c.lit(",")?;
    c.exactly(8, alnum)?;
    c.lit(";")?;
    let rep = c.maybe(|c| {
        c.lit("REP")?;
        let rep = c.exactly(3, digit)?;
        c.lit(",")?;
        c.exactly(2, digit)?;
        c.lit(";")?;
        Some(rep)
    });
    Some(A380Header {
        aircraft_type,
        serial,
        part,
        parts,
        rep,
        end: c.pos(),
    })
}

/// An A380 `H01` block: the tail and the 17 digits that end it, `..DDMMYYhhmmss...`.
fn a380_h01(block: &str) -> Option<(&str, &str)> {
    let mut c = Cursor::new(block);
    c.lit("H01")?;
    c.exactly(14, digit)?;
    c.lit(".")?;
    let rest = c.rest();
    let split = rest.len().checked_sub(17)?;
    let (tail, stamp) = (rest.get(..split)?, rest.get(split..)?);
    let stamp_digits = stamp.bytes().all(|b| b.is_ascii_digit());
    (stamp_digits && !tail.is_empty() && !tail.contains('\n')).then_some((tail, stamp))
}

/// A REP511 takeoff path block, `02P010346OMDB GMMN...`: its route.
fn a380_path(block: &str) -> Option<(&str, &str)> {
    let mut c = Cursor::new(block);
    c.exactly(2, digit)?;
    c.exactly(1, upper)?;
    c.exactly(6, digit)?;
    let departure = c.exactly(4, upper)?;
    c.lit(" ")?;
    let arrival = c.exactly(4, upper)?;
    Some((departure, arrival))
}

fn is_a380_tail(tail: &str) -> bool {
    (3..=8).contains(&tail.len()) && tail.chars().all(alnum_dash)
}

pub(super) fn parse_a380(text: &str) -> Option<MaintenanceReport> {
    let h = a380_header(text)?;
    let rep = h.rep.map(str::to_string);
    let mut r = MaintenanceReport::new(
        "airbus_acms",
        rep.as_ref().map_or_default(|n| format!("REP{n}")),
    );
    r.serial = Some(h.serial.to_string());
    r.aircraft_type = Some(h.aircraft_type.to_string());
    r.part = num(h.part);
    r.parts = num(h.parts);
    let body = &text[h.end..];
    let mut trigger = String::new();
    for block in body.split(';') {
        if let Some((tail, stamp)) = a380_h01(block) {
            let tail = tail.trim();
            if is_a380_tail(tail) {
                r.tail = Some(tail.to_string());
            }
            let n = |i: usize| num::<u32>(&stamp[i..i + 2]);
            r.timestamp = (|| utc_epoch(num(&stamp[6..8])?, n(4)?, n(2)?, n(8)?, n(10)?, n(12)?))();
        } else if block.starts_with("H02") && block.len() >= 22 && block.is_char_boundary(22) {
            let field = &block[3..22];
            let flight = field.get(9..).map_or("", str::trim);
            if let Some((departure, arrival)) = field.get(..9).and_then(airport_pair)
                && flight.chars().all(alnum)
            {
                r.departure = Some(departure.to_string());
                r.arrival = Some(arrival.to_string());
                r.flight = flight
                    .bytes()
                    .any(|b| b != b'0')
                    .then(|| flight.to_string());
            }
            let sw = block[22..].trim();
            if !sw.is_empty() {
                r.software = Some(sw.to_string());
            }
        } else if let Some(t) = block.strip_prefix("H03") {
            trigger = t.trim().to_string();
        } else if rep.as_deref() == Some("511")
            && let Some((departure, arrival)) = a380_path(block)
        {
            r.departure = Some(departure.to_string());
            r.arrival = Some(arrival.to_string());
        }
    }
    r.name = Some(if !trigger.is_empty() {
        trigger
    } else if let Some(n) = &rep {
        format!("Airbus ACMS Report {n}")
    } else if body.starts_with("PRM;") {
        "Airbus ACMS Parameters".into()
    } else if body.starts_with("MODA;") {
        "Airbus ACMS Modes".into()
    } else {
        format!("Airbus ACMS Report (part {} of {})", h.part, h.parts)
    });
    Some(r)
}

/// The start of an Airbus ACMS report: `A320,016940,1,1,TB000000/` and, when there is one,
/// `REP019,00,00,1/` or `REP019,00,00;`.
struct AirbusHeader<'a> {
    aircraft_type: &'a str,
    serial: &'a str,
    part: &'a str,
    parts: &'a str,
    rep: Option<&'a str>,
    end: usize,
}

fn airbus_header(text: &str) -> Option<AirbusHeader<'_>> {
    let mut c = Cursor::new(text);
    let start = c;
    c.lit("A3")?;
    c.exactly(2, alnum)?;
    let aircraft_type = c.since(start.pos());
    c.lit(",")?;
    let serial = c.exactly(6, digit)?;
    c.lit(",")?;
    let part = c.exactly(1, digit)?;
    c.lit(",")?;
    let parts = c.exactly(1, digit)?;
    c.lit(",")?;
    c.exactly(8, alnum)?;
    c.lit("/")?;
    let rep = c.maybe(|c| {
        c.lit("REP")?;
        let rep = c.exactly(3, digit)?;
        c.lit(",")?;
        c.exactly(2, digit)?;
        c.lit(",")?;
        c.exactly(2, digit)?;
        let part_end = c.maybe(|c| {
            c.lit(",")?;
            c.exactly(1, digit)?;
            c.lit("/")
        });
        if part_end.is_none() {
            c.lit(";")?;
        }
        Some(rep)
    });
    Some(AirbusHeader {
        aircraft_type,
        serial,
        part,
        parts,
        rep,
        end: c.pos(),
    })
}

/// The first `NAME OF REPORT <19>` anywhere: the name. A name is one run of capitals and
/// spaces, so the runs are tried in turn, each ending at its last capital.
fn airbus_title(body: &str) -> Option<&str> {
    let b = body.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let start = i;
        while i < b.len() && (b[i].is_ascii_uppercase() || b[i] == b' ') {
            i += 1;
        }
        if i == start {
            i += 1;
            continue;
        }
        let run = &body[start..i];
        let title = run.trim_matches(' ');
        let end = start + run.trim_end_matches(' ').len();
        if title.len() >= 2 && is_report_number(&body[end..]) {
            return Some(title);
        }
    }
    None
}

/// `\s*<[0-9]{2,3}>` at the start of `s`.
fn is_report_number(s: &str) -> bool {
    let mut c = Cursor::new(s);
    c.skip_spaces();
    c.lit("<").is_some() && c.run(2, 3, digit).is_some() && c.lit(">").is_some()
}

/// `NAME,REPORT,` at the start.
fn airbus_title_by_comma(body: &str) -> Option<&str> {
    let mut c = Cursor::new(body);
    let title = c.run(1, usize::MAX, upper)?;
    c.lit(",REPORT,")?;
    Some(title)
}

/// The `C1` line of a titled report: `C1 G-EUYN NOV30 20.49.04 EGLL EHAM 0048`.
struct AirbusTable<'a> {
    tail: &'a str,
    month: &'a str,
    day: &'a str,
    clock: [&'a str; 3],
    departure: Option<&'a str>,
    arrival: Option<&'a str>,
    flight: Option<&'a str>,
}

/// `[A-Z]{4}` or four dashes, an airport not entered yet.
fn table_airport<'a>(c: &mut Cursor<'a>) -> Option<&'a str> {
    c.exactly(4, upper).or_else(|| c.exactly(4, |c| c == '-'))
}

/// `[ \t]*\r?$` in multi-line mode: the end of the line.
fn table_line_end(mut c: Cursor<'_>) -> bool {
    c.run(0, usize::MAX, |c| c == ' ' || c == '\t');
    c.eat("\r");
    c.peek().is_none_or(|c| c == '\n')
}

/// `( +ROUTE)?( +FLIGHT)?` before the end of a C1 line, each part optional.
#[derive(Clone, Copy)]
struct TableEnd<'a> {
    route: Option<(&'a str, &'a str)>,
    flight: Option<&'a str>,
}

/// ` +([A-Z]{4}|-{4}) +([A-Z]{4}|-{4})`.
fn table_route<'a>(c: &mut Cursor<'a>) -> Option<(&'a str, &'a str)> {
    c.maybe(|c| {
        c.run(1, usize::MAX, |c| c == ' ')?;
        let departure = table_airport(c)?;
        c.run(1, usize::MAX, |c| c == ' ')?;
        Some((departure, table_airport(c)?))
    })
}

/// ` +([0-9]{1,4}|-{1,4})`.
fn table_flight<'a>(c: &mut Cursor<'a>) -> Option<&'a str> {
    c.maybe(|c| {
        c.run(1, usize::MAX, |c| c == ' ')?;
        c.run(1, 4, digit).or_else(|| c.run(1, 4, |c| c == '-'))
    })
}

/// The end of a C1 line, read in the order the pattern tries its optional parts.
fn table_end(c: Cursor<'_>) -> Option<TableEnd<'_>> {
    let mut routed = c;
    let route = table_route(&mut routed);
    let starts = route
        .map(|r| (Some(r), routed))
        .into_iter()
        .chain([(None, c)]);
    for (route, at) in starts {
        let mut f = at;
        if let Some(flight) = table_flight(&mut f)
            && table_line_end(f)
        {
            return Some(TableEnd {
                route,
                flight: Some(flight),
            });
        }
        if table_line_end(at) {
            return Some(TableEnd {
                route,
                flight: None,
            });
        }
    }
    None
}

fn airbus_table(body: &str) -> Option<AirbusTable<'_>> {
    search_lines(body, |mut c| {
        c.lit("C1 ")?;
        let tail = c.run(1, usize::MAX, not_space)?;
        c.lit(" ")?;
        let month = c.exactly(3, upper)?;
        let day = c.exactly(2, digit)?;
        c.lit(" ")?;
        let hours = c.exactly(2, digit)?;
        c.lit(".")?;
        let minutes = c.exactly(2, digit)?;
        c.lit(".")?;
        let seconds = c.exactly(2, digit)?;
        let end = table_end(c)?;
        Some(AirbusTable {
            tail,
            month,
            day,
            clock: [hours, minutes, seconds],
            departure: end.route.map(|r| r.0),
            arrival: end.route.map(|r| r.1),
            flight: end.flight,
        })
    })
}

/// A `C2`..`C9` table title line: its id and column titles.
fn table_line(line: &str) -> Option<(&str, &str)> {
    let mut c = Cursor::new(line);
    let start = c;
    c.lit("C")?;
    c.exactly(1, |c| ('2'..='9').contains(&c))?;
    let id = c.since(start.pos());
    c.run(1, usize::MAX, |c| c == ' ')?;
    Some((id, word_up_to_spaces(c)?))
}

/// `s` split at each run of two or more whitespace characters.
fn split_wide(s: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let (mut start, mut run_start, mut run) = (0, 0, 0);
    for (i, c) in s.char_indices() {
        if c.is_whitespace() {
            if run == 0 {
                run_start = i;
            }
            run += 1;
            continue;
        }
        if run >= 2 {
            pieces.push(&s[start..run_start]);
            start = i;
        }
        run = 0;
    }
    if run >= 2 {
        pieces.push(&s[start..run_start]);
        start = s.len();
    }
    pieces.push(&s[start..]);
    pieces
}

/// A unit printed after a table value, in any case (`(?i)kg|lbs?|min|hrs?|sec|deg|psi|%`).
fn is_table_unit(token: &str) -> bool {
    const UNITS: [&str; 10] = [
        "kg", "lb", "lbs", "min", "hr", "hrs", "sec", "deg", "psi", "%",
    ];
    UNITS.iter().any(|unit| {
        let mut chars = token.chars();
        unit.chars()
            .all(|u| chars.next().is_some_and(|c| folds_to(c, u)))
            && chars.next().is_none()
    })
}

/// Whether `c` matches the lower-case ASCII `u` when case is ignored, Kelvin and long s
/// included.
fn folds_to(c: char, u: char) -> bool {
    c.to_ascii_lowercase() == u || (u == 'k' && c == '\u{212A}') || (u == 's' && c == '\u{17F}')
}

/// An Airbus `H01,` block: the tail and `DD,MM,YY,hh,mm,ss`.
fn airbus_h01(body: &str) -> Option<(&str, [&str; 6])> {
    let mut c = Cursor::new(body);
    c.lit("H01,")?;
    c.exactly(3, digit)?;
    c.lit(",")?;
    c.exactly(2, digit)?;
    c.lit(",")?;
    c.exactly(2, digit)?;
    c.lit(",")?;
    for _ in 0..2 {
        c.run(1, usize::MAX, digit)?;
        c.lit(",")?;
    }
    c.run(0, usize::MAX, |c| c == '.');
    let tail = c.run(2, 8, alnum_dash)?;
    c.lit(",")?;
    for _ in 0..2 {
        c.run(1, usize::MAX, digit)?;
        c.lit(",")?;
    }
    let mut stamp = [""; 6];
    for part in &mut stamp {
        *part = c.exactly(2, digit)?;
        c.lit(",")?;
    }
    Some((tail, stamp))
}

/// The first `/H02,DEP ARR,FLIGHT ,`: route and flight.
fn airbus_h02(body: &str) -> Option<(&str, &str, &str)> {
    search(body, |mut c| {
        c.lit("/H02,")?;
        let departure = c.exactly(4, upper)?;
        c.lit(" ")?;
        let arrival = c.exactly(4, upper)?;
        c.lit(",")?;
        let flight = c.run(1, usize::MAX, alnum)?;
        c.skip_spaces();
        c.lit(",")?;
        Some((departure, arrival, flight))
    })
}

/// A REP081 `NX,DEP ARR` block.
fn airbus_nx(block: &str) -> Option<(&str, &str)> {
    airport_pair(block.strip_prefix("NX,")?)
}

/// A block that starts `CC` or `C1` and a tail: `CCG-EUYN,`.
fn airbus_cc(section: &str) -> Option<()> {
    let mut c = Cursor::new(section);
    c.lit("C")?;
    c.one_of(&["C", "1"])?;
    c.eat(".");
    c.run(2, 8, alnum_dash)?;
    c.lit(",")
}

/// A comma `C1` line: `C1,.G-EUYN ,30NOV26,20.49.04,EGLL,EHAM,0048 ,`.
struct AirbusCommaC1<'a> {
    tail: &'a str,
    year: &'a str,
    month: &'a str,
    day: &'a str,
    clock: [&'a str; 3],
    departure: &'a str,
    arrival: &'a str,
    flight: &'a str,
}

fn airbus_comma_c1(body: &str) -> Option<AirbusCommaC1<'_>> {
    search_lines(body, |mut c| {
        c.lit("C1,")?;
        c.eat(".");
        let tail = c.run(2, 8, alnum_dash)?;
        c.run(0, usize::MAX, |c| c == ' ');
        c.lit(",")?;
        let year = c.exactly(2, digit)?;
        let month = c.exactly(3, upper)?;
        let day = c.exactly(2, digit)?;
        c.lit(",")?;
        let mut clock = [""; 3];
        for (i, part) in clock.iter_mut().enumerate() {
            if i > 0 {
                c.lit(".")?;
            }
            *part = c.exactly(2, digit)?;
        }
        c.lit(",")?;
        let departure = c.run(4, 4, upper).unwrap_or_default();
        c.lit(",")?;
        let arrival = c.run(4, 4, upper).unwrap_or_default();
        c.lit(",")?;
        let flight = c.run(0, usize::MAX, alnum).unwrap_or_default();
        c.run(0, usize::MAX, |c| c == ' ');
        c.lit(",")?;
        Some(AirbusCommaC1 {
            tail,
            year,
            month,
            day,
            clock,
            departure,
            arrival,
            flight,
        })
    })
}

/// The wrapper of an A330 report: `R39/A33039,1,1` after an optional digit line.
struct Wrapped<'a> {
    number: &'a str,
    family: &'a str,
    report: &'a str,
    part: &'a str,
    parts: &'a str,
    end: usize,
}

fn airbus_wrapped(text: &str) -> Option<Wrapped<'_>> {
    let with_digits = Cursor::new(text).greedy(12, 30, digit, |_, c| {
        LINE_BREAKS.iter().find_map(|first| {
            let mut c = c;
            c.lit(first)?;
            LINE_BREAKS
                .iter()
                .map(Some)
                .chain([None])
                .find_map(|second| {
                    let mut c = c;
                    if let Some(second) = second {
                        c.lit(second)?;
                    }
                    wrapper(c)
                })
        })
    });
    with_digits.or_else(|| wrapper(Cursor::new(text)))
}

fn wrapper(mut c: Cursor<'_>) -> Option<Wrapped<'_>> {
    c.lit("R")?;
    let number = c.exactly(2, digit)?;
    c.lit("/")?;
    let start = c;
    c.lit("A3")?;
    c.exactly(1, digit)?;
    let family = c.since(start.pos());
    let report = c.exactly(3, digit)?;
    c.lit(",")?;
    let part = c.exactly(1, digit)?;
    c.lit(",")?;
    let parts = c.exactly(1, digit)?;
    c.run(0, usize::MAX, |c| c == ' ' || c == '\t');
    c.one_of(&LINE_BREAKS)?;
    Some(Wrapped {
        number,
        family,
        report,
        part,
        parts,
        end: c.pos(),
    })
}

pub(super) fn parse_airbus(text: &str) -> Option<MaintenanceReport> {
    let h = airbus_header(text)?;
    let mut rep = h.rep.map(str::to_string);
    let mut body = &text[h.end..];
    if body.len() > 7 && body.starts_with("REP") && body.as_bytes()[6] == b'/' {
        if rep.is_none() && body.as_bytes()[3..6].iter().all(u8::is_ascii_digit) {
            rep = Some(body[3..6].to_string());
        }
        body = &body[7..];
    }
    let mut r = MaintenanceReport::new(
        "airbus_acms",
        rep.as_ref().map_or_default(|n| format!("REP{n}")),
    );
    r.serial = Some(h.serial.to_string());
    r.aircraft_type = Some(h.aircraft_type.to_string());
    r.part = num(h.part);
    r.parts = num(h.parts);
    let title = airbus_title(body)
        .or_else(|| airbus_title_by_comma(body))
        .map(str::to_string);
    r.name = Some(match (title, &rep) {
        (Some(t), _) => title_case(&if t.contains("REPORT") {
            t
        } else {
            format!("{t} REPORT")
        }),
        (None, Some(n)) => format!("Airbus ACMS Report {n}"),
        (None, None) => format!("Airbus ACMS Report (part {} of {})", h.part, h.parts),
    });
    airbus_block(&mut r, body);
    Some(r)
}

/// A330 reports wrapped in a digit line and `R<nn>/A33<nnn>,<part>,<parts>`;
/// the R number is the report number's last two digits. A Delta 239 body is
/// read as such, with the Airbus report around it.
pub(super) fn parse_wrapped(text: &str) -> Option<MaintenanceReport> {
    let w = airbus_wrapped(text)?;
    let report: u32 = num(w.report)?;
    if num::<u32>(w.number)? != report % 100 {
        return None;
    }
    let body = text[w.end..]
        .replace("\r\n", "\n")
        .replace("\n\r", "\n")
        .replace('\r', "\n");
    let body = body.as_str();
    let mut r = parse_delta_239(body).unwrap_or_default();
    r.family = "airbus_acms";
    r.report = format!("REP{}", w.report);
    r.name = Some(format!("Airbus ACMS Report {}", w.report));
    r.aircraft_type = Some(format!("{}0", w.family));
    r.part = num(w.part);
    r.parts = num(w.parts);
    if r.tail.is_none() && !qantas_apu(&mut r, body) {
        airbus_block(&mut r, body);
    }
    Some(r)
}

/// The identification table of a Qantas APU usage report.
struct QantasIdent<'a> {
    tail: &'a str,
    flight: &'a str,
    clock: [&'a str; 3],
    year: &'a str,
    month: &'a str,
    day: &'a str,
    departure: &'a str,
    arrival: &'a str,
}

const QANTAS_IDENT_TITLES: [&str; 7] =
    ["FLT NO", "TIME", "DATE", "FROM", "TO", "FLT CNT", "SW VER"];

fn qantas_ident(body: &str) -> Option<QantasIdent<'_>> {
    search(body, |mut c| {
        c.lit("ACID")?;
        for title in QANTAS_IDENT_TITLES {
            c.spaces()?;
            c.lit(title)?;
        }
        c.spaces()?;
        c.eat(".");
        let tail = c.run(3, 8, alnum_dash)?;
        c.spaces()?;
        let flight = c.run(2, 8, alnum)?;
        c.spaces()?;
        let hours = c.exactly(2, digit)?;
        c.lit(":")?;
        let minutes = c.exactly(2, digit)?;
        c.lit(":")?;
        let seconds = c.exactly(2, digit)?;
        c.spaces()?;
        let year = c.exactly(2, digit)?;
        let month = c.exactly(3, upper)?;
        let day = c.exactly(2, digit)?;
        c.spaces()?;
        let departure = c.exactly(4, upper)?;
        c.spaces()?;
        let arrival = c.exactly(4, upper)?;
        c.spaces()?;
        c.run(1, usize::MAX, digit)?;
        c.spaces()?;
        c.run(1, usize::MAX, not_space)?;
        Some(QantasIdent {
            tail,
            flight,
            clock: [hours, minutes, seconds],
            year,
            month,
            day,
            departure,
            arrival,
        })
    })
}

/// The values table of a Qantas APU usage report: TAT, APU serial, cycles and hours.
fn qantas_values(body: &str) -> Option<(&str, &str, &str, Option<&str>)> {
    search(body, |mut c| {
        c.lit("TAT")?;
        for title in ["ASN", "ACYC", "APU USAGE"] {
            c.spaces()?;
            c.lit(title)?;
        }
        c.spaces()?;
        let start = c;
        c.eat("-");
        c.run(1, usize::MAX, digit)?;
        c.maybe(|c| {
            c.lit(".")?;
            c.run(1, usize::MAX, digit)
        });
        let tat = c.since(start.pos());
        c.spaces()?;
        let serial = c.run(1, usize::MAX, alnum)?;
        c.spaces()?;
        let cycles = c.run(1, usize::MAX, digit)?;
        let hours = c.maybe(|c| {
            c.spaces()?;
            let hours = c.run(1, usize::MAX, digit)?;
            c.lit(":")?;
            c.exactly(2, digit)?;
            c.lit(":")?;
            c.exactly(2, digit)?;
            Some(hours)
        });
        Some((tat, serial, cycles, hours))
    })
}

pub(super) fn qantas_apu(r: &mut MaintenanceReport, body: &str) -> bool {
    let Some(id) = qantas_ident(body) else {
        return false;
    };
    r.name = Some("APU Usage Report".to_string());
    r.tail = Some(id.tail.to_string());
    r.flight = Some(id.flight.to_string());
    let [hours, minutes, seconds] = id.clock.map(num::<u32>);
    r.timestamp = (|| {
        utc_epoch(
            2000 + num::<i64>(id.year)?,
            month_number(id.month)?,
            num(id.day)?,
            hours?,
            minutes?,
            seconds?,
        )
    })();
    r.departure = Some(id.departure.to_string());
    r.arrival = Some(id.arrival.to_string());
    if let Some((tat, serial, cycles, hours)) = qantas_values(body) {
        r.apu = Some(Apu {
            serial: Some(serial.to_string()),
            cycles: num(cycles),
            hours: hours.and_then(num),
            ..Default::default()
        });
        r.param("TAT", num(tat), Some("C"));
    }
    true
}

pub(super) fn airbus_block(r: &mut MaintenanceReport, body: &str) {
    if let Some((tail, stamp)) = airbus_h01(body) {
        if tail.bytes().any(|b| b.is_ascii_alphanumeric()) {
            r.tail = Some(tail.to_string());
        }
        let [day, month, _, hours, minutes, seconds] = stamp.map(num::<u32>);
        r.timestamp = (|| utc_epoch(num(stamp[2])?, month?, day?, hours?, minutes?, seconds?))();
        if r.timestamp.is_some() {
            r.day = day;
            r.month = month;
        }
        if let Some((departure, arrival, flight)) = airbus_h02(body) {
            r.departure = Some(departure.to_string());
            r.arrival = Some(arrival.to_string());
            r.flight = Some(flight.to_string());
        }
        for block in body.split('/') {
            if let Some(h2) = block.strip_prefix("H02,") {
                let sw: Vec<&str> = h2
                    .split(',')
                    .skip(2)
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .collect();
                if !sw.is_empty() {
                    r.software = Some(sw.join(","));
                }
            } else if let Some(t) = block.strip_prefix("H03,") {
                let t = t.trim();
                if t.bytes().any(|b| b.is_ascii_alphabetic()) {
                    r.name = Some(t.to_string());
                }
            }
        }
        return;
    }
    if let Some((departure, arrival)) = (r.report == "REP081")
        .then(|| body.split('/').find_map(airbus_nx))
        .flatten()
    {
        r.departure = Some(departure.to_string());
        r.arrival = Some(arrival.to_string());
        return;
    }
    if let Some(c) = airbus_table(body) {
        r.tail = Some(c.tail.to_string());
        r.month = month_number(c.month);
        r.day = num(c.day);
        let clock = c.clock.concat();
        r.time = is_hhmmss(&clock).then(|| hhmmss(&clock)).flatten();
        let entered = |v: Option<&str>| v.filter(|v| !v.starts_with('-')).map(str::to_string);
        r.departure = entered(c.departure);
        r.arrival = entered(c.arrival);
        if let Some(f) = entered(c.flight).filter(|f| !f.bytes().all(|b| b == b'0')) {
            r.flight = Some(f);
        }
        r.apu = apu_from_tables(&parse_airbus_tables(&lines(body)));
        return;
    }
    if let Some(c) = airbus_comma_c1(body)
        && let Some(month) = month_number(c.month)
    {
        r.tail = Some(c.tail.to_string());
        r.month = Some(month);
        r.day = num(c.day);
        let [hours, minutes, seconds] = c.clock.map(num::<u32>);
        r.timestamp =
            (|| utc_epoch(num(c.year)?, month, num(c.day)?, hours?, minutes?, seconds?))();
        let some = |v: &str| Some(v.to_string()).filter(|v| !v.is_empty());
        r.departure = some(c.departure);
        r.arrival = some(c.arrival);
        r.flight = some(c.flight).filter(|f| !f.bytes().all(|b| b == b'0'));
        return;
    }
    let Some(section) = body.split('/').find(|s| airbus_cc(s).is_some()) else {
        return;
    };
    let f: Vec<&str> = section.split(',').collect();
    let is_c1 = f[0].starts_with("C1");
    let mut i = 1;
    let mut date: Option<(u32, u32)> = None;
    let get = |i: usize| f.get(i).copied().unwrap_or("");
    let d1 = get(1);
    if d1.len() == 5
        && d1.is_char_boundary(3)
        && let (Some(m), Some(d)) = (month_number(&d1[..3]), num::<u32>(&d1[3..]))
    {
        date = Some((m, d));
        i = 2;
    }
    if date.is_none() {
        if let (Some(m), Some(d)) = (
            month_number(d1),
            num::<u32>(get(2)).filter(|_| get(2).len() == 2),
        ) {
            date = Some((m, d));
            i = 3;
        } else if is_c1 {
            return;
        }
    }
    r.tail = Some(f[0][2..].trim_start_matches('.').to_string());
    if let Some((m, d)) = date {
        r.month = Some(m);
        r.day = Some(d);
    }
    if get(i).len() == 6 && get(i).bytes().all(|b| b.is_ascii_digit()) {
        if is_hhmmss(get(i)) {
            r.time = hhmmss(get(i));
        }
        i += 1;
    }
    let rest: Vec<&str> = f.get(i..).unwrap_or(&[]).iter().map(|v| v.trim()).collect();
    let is_icao = |s: &str| s.len() == 4 && s.bytes().all(|b| b.is_ascii_uppercase());
    let slot = |s: &str| s.is_empty() || is_icao(s);
    if rest.len() >= 2 && slot(rest[0]) && slot(rest[1]) {
        r.departure = Some(rest[0].to_string()).filter(|v| !v.is_empty());
        r.arrival = Some(rest[1].to_string()).filter(|v| !v.is_empty());
    }
    if rest.len() >= 3 {
        let last = rest[rest.len() - 1];
        let digits = last.trim_end_matches(|c: char| c.is_ascii_uppercase());
        if !digits.is_empty()
            && digits.len() <= 4
            && last.len() - digits.len() <= 1
            && digits.bytes().all(|b| b.is_ascii_digit())
            && !last.bytes().all(|b| b == b'0')
        {
            r.flight = Some(last.to_string());
        }
    }
}

/// Column titles of a table line: split on two or more spaces, and where the
/// first word repeats (`APU START APU STOP`).
pub(super) fn table_columns(header: &str) -> Vec<String> {
    let mut cols = Vec::new();
    for group in split_wide(header.trim()) {
        let mut words: Vec<&str> = group.split_whitespace().collect();
        while words.len() > 1 {
            let Some(k) = words[1..].iter().position(|w| *w == words[0]) else {
                break;
            };
            cols.push(words[..=k].join(" "));
            words.drain(..=k);
        }
        cols.push(words.join(" "));
    }
    cols
}

pub(super) fn table_values(row: &str, count: usize) -> Option<Vec<String>> {
    let t = row.trim();
    let spaced: Vec<String> = split_wide(t).into_iter().map(str::to_string).collect();
    if spaced.len() == count {
        return Some(spaced);
    }
    let mut values: Vec<String> = Vec::new();
    for token in t.split_whitespace() {
        match values.last_mut() {
            Some(last) if is_table_unit(token) && is_plain_number(last) => {
                last.push(' ');
                last.push_str(token);
            }
            _ => values.push(token.to_string()),
        }
    }
    (values.len() == count).then_some(values)
}

/// Reads the C2, C3, ... tables of a titled Airbus report: a `Cn` line of
/// column titles, then indented value rows until a blank line. Tables whose
/// values do not line up with the titles are left out.
pub fn parse_airbus_tables(ls: &[&str]) -> Vec<TableCell> {
    let mut cells = Vec::new();
    let mut i = 0;
    while i < ls.len() {
        let Some((table, titles)) = table_line(ls[i]) else {
            i += 1;
            continue;
        };
        let cols = table_columns(titles);
        let mut found = Vec::new();
        let mut j = i + 1;
        while j < ls.len() && ls[j].starts_with([' ', '\t']) && !ls[j].trim().is_empty() {
            let Some(values) = table_values(ls[j], cols.len()) else {
                break;
            };
            for (k, value) in values.into_iter().enumerate() {
                found.push(TableCell {
                    table: table.to_string(),
                    row: j - i - 1,
                    name: cols[k].clone(),
                    value,
                });
            }
            j += 1;
        }
        if j < ls.len() && !ls[j].trim().is_empty() {
            i += 1;
            continue;
        }
        if found.is_empty() {
            i += 1;
        } else {
            cells.append(&mut found);
            i = j;
        }
    }
    cells
}

/// APU run data from the cells of an APU usage or start report.
pub(super) fn apu_from_tables(cells: &[TableCell]) -> Option<Apu> {
    let mut a = Apu::default();
    let digits = |v: &str| {
        (!v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
            .then(|| v.parse().ok())
            .flatten()
    };
    let with_unit = |v: &str, unit: &str| {
        let (n, u) = v.split_once(' ')?;
        u.eq_ignore_ascii_case(unit).then(|| digits(n)).flatten()
    };
    for c in cells.iter().filter(|c| c.row == 0) {
        let v = c.value.as_str();
        match c.name.as_str() {
            "ASN"
                if !v.is_empty()
                    && v.bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()) =>
            {
                a.serial = Some(v.to_string());
            }
            "AHRS" => a.hours = digits(v),
            "ACYC" => a.cycles = digits(v),
            "APU START" if is_hhmmss(v) => a.start = Some(v.to_string()),
            "APU STOP" if is_hhmmss(v) => a.stop = Some(v.to_string()),
            "APU BURN" => a.fuel_burn_kg = with_unit(v, "kg"),
            "APU USAGE" => a.run_minutes = with_unit(v, "min"),
            _ => {}
        }
    }
    (a != Apu::default()).then_some(a)
}

/// The slashed Airbus header, `A01/A32001,1,1/`.
pub(super) struct Slashed<'a> {
    number: &'a str,
    aircraft_type: &'a str,
    repeated: &'a str,
    part: &'a str,
    parts: &'a str,
    end: usize,
}

pub(super) fn airbus_slashed(text: &str) -> Option<Slashed<'_>> {
    let mut c = Cursor::new(text);
    c.lit("A")?;
    let number = c.exactly(2, digit)?;
    c.lit("/")?;
    let start = c;
    c.lit("A3")?;
    c.exactly(1, digit)?;
    c.exactly(1, alnum)?;
    let aircraft_type = c.since(start.pos());
    let repeated = c.exactly(2, digit)?;
    c.lit(",")?;
    let part = c.exactly(1, digit)?;
    c.lit(",")?;
    let parts = c.exactly(1, digit)?;
    c.lit("/")?;
    Some(Slashed {
        number,
        aircraft_type,
        repeated,
        part,
        parts,
        end: c.pos(),
    })
}

pub(super) fn parse_airbus_slashed(text: &str) -> Option<MaintenanceReport> {
    let s = airbus_slashed(text)?;
    let body = text[s.end..].trim_start_matches(['\r', '\n']);
    let b = body.as_bytes();
    if s.number != s.repeated || s.number == "02" || body.starts_with("C1TRP") || b.len() < 3 {
        return None;
    }
    if b[0] != b'C' || !(b[1] == b'C' || b[1] == b'1') {
        return None;
    }
    let mut r = MaintenanceReport::new("airbus_acms", format!("REP0{}", s.number));
    r.name = Some(format!("Airbus ACMS Report 0{}", s.number));
    r.aircraft_type = Some(s.aircraft_type.to_string());
    r.part = num(s.part);
    r.parts = num(s.parts);
    airbus_block(&mut r, body);
    Some(r)
}
