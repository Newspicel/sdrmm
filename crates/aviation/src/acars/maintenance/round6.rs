//! Round 6 layouts: engine reports, named ACMS, 737 ACMS, A220, Embraer MM, Air France fuel and Emirates doors.
//! Port of acars-decoder-typescript `lib/utils/maintenance_reports.ts`; both
//! read `tests/fixtures/maintenance-round6-fixtures.json`. Only the headers
//! are read; body values are not named yet.

use super::text::{alnum_dash, find_software_part, not_newline};
use super::{MaintenanceReport, hhmmss, is_hhmmss, num, title_case, utc_epoch};
use crate::acars::scan::{Cursor, alnum, digit, search, search_from, upper};
use serde::Serialize;

/// Flight phase names of the ACMS phase codes that are known.
pub(super) fn report_phase_name(code: &str) -> Option<&'static str> {
    match code {
        "TR" | "TO" => Some("Takeoff"),
        "CL" => Some("Climb"),
        "ER" => Some("Cruise"),
        _ => None,
    }
}

pub(super) fn named_acms(report: &str, phase: Option<&str>) -> String {
    match phase.and_then(report_phase_name) {
        Some(p) => format!("ACMS {report} {p}"),
        None => format!("ACMS {report}"),
    }
}

/// DDMMYY + HHMMSS; two-digit years outside 2020-2039 are not dates (an
/// Emirates SS0340 sends `240746` in the date's place on some legs).
pub(super) fn ddmmyy(date: &str, time: &str) -> Option<i64> {
    let year: i64 = num(date.get(4..6)?)?;
    if !(20..=39).contains(&year) {
        return None;
    }
    utc_epoch(
        2000 + year,
        num(date.get(2..4)?)?,
        num(date.get(0..2)?)?,
        num(time.get(0..2)?)?,
        num(time.get(2..4)?)?,
        num(time.get(4..6)?)?,
    )
}

/// `<202>JEG 8` / ` A7-BDCQTR60C TI 440081226042419HKJKHKJK`, or with the route first.
struct EngineReport<'a> {
    number: &'a str,
    tail: &'a str,
    flight: &'a str,
    phase: &'a str,
    date: &'a str,
    time: &'a str,
    departure: &'a str,
    arrival: &'a str,
}

fn engine_report(text: &str) -> Option<EngineReport<'_>> {
    let mut c = Cursor::new(text);
    c.lit("<")?;
    let number = c.exactly(3, digit)?;
    c.lit(">")?;
    c.exactly(3, upper)?;
    c.run(0, 1, digit)?;
    let mut counted = c;
    let with_count = counted
        .spaces()
        .and_then(|()| counted.greedy(1, 2, digit, |_, t| engine_report_ident(number, t)));
    with_count.or_else(|| engine_report_ident(number, c))
}

/// The tail and flight, then the phase, `DDMMYYhhmmss` and route in either order.
fn engine_report_ident<'a>(number: &'a str, mut c: Cursor<'a>) -> Option<EngineReport<'a>> {
    c.spaces()?;
    let start = c;
    c.exactly(1, alnum)?;
    c.lazy(0, usize::MAX, alnum_dash, |_, mut t| {
        let tail = t.since(start.pos());
        let flight_start = t;
        t.exactly(3, upper)?;
        t.exactly(1, digit)?;
        t.run(0, 4, alnum)?;
        let flight = t.since(flight_start.pos());
        t.spaces()?;
        let [phase, date, time, departure, arrival] = phase_first(t).or_else(|| route_first(t))?;
        Some(EngineReport {
            number,
            tail,
            flight,
            phase,
            date,
            time,
            departure,
            arrival,
        })
    })
}

/// `TI 4400 081226042419 HKJKHKJK`: phase, date, time and route.
fn phase_first(mut c: Cursor<'_>) -> Option<[&str; 5]> {
    let phase = c.exactly(2, upper)?;
    c.skip_spaces();
    c.lazy(0, 4, digit, |_, mut t| {
        let date = t.exactly(6, digit)?;
        let time = t.exactly(6, digit)?;
        t.skip_spaces();
        let departure = t.exactly(4, upper)?;
        let arrival = t.exactly(4, upper)?;
        Some([phase, date, time, departure, arrival])
    })
}

/// `HKJKHKJK081226042419 4400TI`: phase, date, time and route.
fn route_first(mut c: Cursor<'_>) -> Option<[&str; 5]> {
    let departure = c.exactly(4, upper)?;
    let arrival = c.exactly(4, upper)?;
    let date = c.exactly(6, digit)?;
    let time = c.exactly(6, digit)?;
    c.skip_spaces();
    c.run(1, 4, digit)?;
    let phase = c.exactly(2, upper)?;
    Some([phase, date, time, departure, arrival])
}

pub(super) fn parse_engine_report(text: &str) -> Option<MaintenanceReport> {
    let m = engine_report(text)?;
    if m.number == "701" {
        return None;
    }
    let mut r = MaintenanceReport::new("engine_report", m.number);
    r.name = Some(format!("Engine Report <{}>", m.number));
    r.phase = Some(m.phase.to_string());
    r.tail = Some(m.tail.to_string());
    r.flight = Some(m.flight.to_string());
    r.departure = Some(m.departure.to_string());
    r.arrival = Some(m.arrival.to_string());
    r.timestamp = ddmmyy(m.date, m.time);
    Some(r)
}

/// A Boeing named ACMS report header.
struct NamedAcms<'a> {
    report: &'a str,
    phase: Option<&'a str>,
    tail: &'a str,
    flight: &'a str,
    departure: Option<&'a str>,
    arrival: Option<&'a str>,
    /// `DD MM YY hh mm ss`.
    stamp: Option<[&'a str; 6]>,
}

/// `DDMMYY` and `hhmmss` as six pairs of digits.
fn digit_pairs<'a>(date: &'a str, time: &'a str) -> [&'a str; 6] {
    [
        &date[0..2],
        &date[2..4],
        &date[4..6],
        &time[0..2],
        &time[2..4],
        &time[4..6],
    ]
}

/// A report id, its one or two letters and `_`: `SS0340F_`.
fn report_id<'a>(c: &mut Cursor<'a>, prefix: &str, digits: usize) -> Option<&'a str> {
    let start = *c;
    c.lit(prefix)?;
    c.exactly(digits, digit)?;
    let report = c.since(start.pos());
    c.run(1, 2, upper)?;
    c.lit("_")?;
    Some(report)
}

/// `[A-Z0-9-]{2,7}` after the first character of a tail.
fn tail_from<'a>(c: &mut Cursor<'a>, start: &Cursor<'a>) -> Option<&'a str> {
    c.run(2, 7, alnum_dash)?;
    Some(c.since(start.pos()))
}

/// `SS0340F_716 A6-EGJ UAE707OMDBFSIA081226055902ER`.
fn ss_report(text: &str) -> Option<NamedAcms<'_>> {
    let mut c = Cursor::new(text);
    let report = report_id(&mut c, "SS", 4)?;
    c.run(0, usize::MAX, digit)?;
    c.spaces()?;
    let start = c;
    c.exactly(1, alnum)?;
    let tail = tail_from(&mut c, &start)?;
    c.spaces()?;
    let start = c;
    c.exactly(3, upper)?;
    c.exactly(1, digit)?;
    c.lazy(0, 4, alnum, |_, mut t| {
        let flight = t.since(start.pos());
        let departure = t.exactly(4, upper)?;
        let arrival = t.exactly(4, upper)?;
        let date = t.exactly(6, digit)?;
        let time = t.exactly(6, digit)?;
        let phase = t.exactly(2, upper)?;
        Some(NamedAcms {
            report,
            phase: Some(phase),
            tail,
            flight,
            departure: Some(departure),
            arrival: Some(arrival),
            stamp: Some(digit_pairs(date, time)),
        })
    })
}

/// `AHM321AA_218PH-BVA KLM1TR 1234EHAMKJFK`.
fn ahm_report(text: &str) -> Option<NamedAcms<'_>> {
    let mut c = Cursor::new(text);
    let report = report_id(&mut c, "AHM", 3)?;
    c.run(1, usize::MAX, digit)?;
    let start = c;
    c.exactly(1, upper)?;
    let tail = tail_from(&mut c, &start)?;
    c.spaces()?;
    let start = c;
    c.exactly(3, upper)?;
    c.exactly(1, digit)?;
    c.run(0, 4, alnum)?;
    let flight = c.since(start.pos());
    c.spaces()?;
    c.run(1, usize::MAX, digit)?;
    let departure = c.exactly(4, upper)?;
    let arrival = c.exactly(4, upper)?;
    Some(NamedAcms {
        report,
        phase: None,
        tail,
        flight,
        departure: Some(departure),
        arrival: Some(arrival),
        stamp: None,
    })
}

/// `EB0083AA_9 2 N123AAAAL1234 CL 12/08/26 05:59:06`.
fn eb_report(text: &str) -> Option<NamedAcms<'_>> {
    let mut c = Cursor::new(text);
    let report = report_id(&mut c, "EB", 4)?;
    c.run(0, usize::MAX, digit)?;
    c.spaces()?;
    c.run(1, usize::MAX, digit)?;
    c.spaces()?;
    let start = c;
    c.exactly(1, alnum)?;
    c.lazy(0, usize::MAX, alnum_dash, |_, mut t| {
        let tail = t.since(start.pos());
        let flight_start = t;
        t.exactly(3, upper)?;
        t.exactly(1, digit)?;
        t.run(0, 4, alnum)?;
        let flight = t.since(flight_start.pos());
        t.spaces()?;
        let phase = t.exactly(2, upper)?;
        t.skip_spaces();
        t.lazy(0, 4, digit, |_, mut u| {
            let mut pairs = [""; 6];
            for (i, pair) in pairs.iter_mut().enumerate() {
                match i {
                    1 | 2 => u.lit("/")?,
                    4 | 5 => u.lit(":")?,
                    _ => {}
                }
                *pair = u.exactly(2, digit)?;
            }
            Some(NamedAcms {
                report,
                phase: Some(phase),
                tail,
                flight,
                departure: None,
                arrival: None,
                stamp: Some(pairs),
            })
        })
    })
}

pub(super) fn parse_named_acms(text: &str) -> Option<MaintenanceReport> {
    let m = ss_report(text)
        .or_else(|| ahm_report(text))
        .or_else(|| eb_report(text))?;
    let mut r = MaintenanceReport::new("boeing_acms", m.report);
    r.name = Some(named_acms(m.report, m.phase));
    r.phase = m.phase.map(str::to_string);
    r.tail = Some(m.tail.to_string());
    r.flight = Some(m.flight.to_string());
    r.departure = m.departure.map(str::to_string);
    r.arrival = m.arrival.map(str::to_string);
    r.timestamp = m
        .stamp
        .and_then(|s| ddmmyy(&s[..3].concat(), &s[3..].concat()));
    Some(r)
}

/// `B07B` / `4N954AK 2517 KFLLKSEADC081226055654`.
struct B07b<'a> {
    tail: &'a str,
    flight: &'a str,
    departure: &'a str,
    arrival: &'a str,
    phase: &'a str,
    date: &'a str,
    time: &'a str,
    end: usize,
}

fn b07b(text: &str) -> Option<B07b<'_>> {
    let mut c = Cursor::new(text);
    c.lit("B07B")?;
    c.skip_spaces();
    c.run(0, 1, digit)?;
    let start = c;
    c.exactly(1, upper)?;
    let tail = tail_from(&mut c, &start)?;
    c.spaces()?;
    let flight = c.run(1, 4, digit)?;
    c.skip_spaces();
    let departure = c.exactly(4, upper)?;
    let arrival = c.exactly(4, upper)?;
    let phase = c.exactly(2, upper)?;
    let date = c.exactly(6, digit)?;
    let time = c.exactly(6, digit)?;
    Some(B07b {
        tail,
        flight,
        departure,
        arrival,
        phase,
        date,
        time,
        end: c.pos(),
    })
}

/// `FAUTOAUTOCLOSED110001ON ON`, the second block of a B43C.
fn is_b43c_continued(text: &str) -> bool {
    let mut c = Cursor::new(text);
    c.one_of(&["FAUTOAUTOCLOSED", "SED"]).is_some()
        && c.exactly(6, digit).is_some()
        && c.lit("ON ON").is_some()
}

pub(super) fn parse_737_acms(text: &str) -> Option<MaintenanceReport> {
    if let Some(m) = b07b(text) {
        let mut r = MaintenanceReport::new("boeing_ahm", "B07B");
        r.name = Some(named_acms("B07B", Some(m.phase)));
        r.phase = Some(m.phase.to_string());
        r.tail = Some(m.tail.to_string());
        r.flight = Some(m.flight.to_string());
        r.departure = Some(m.departure.to_string());
        r.arrival = Some(m.arrival.to_string());
        r.timestamp = ddmmyy(m.date, m.time);
        r.software = find_software_part(&text[m.end..]).map(str::to_string);
        return Some(r);
    }
    is_b43c_continued(text).then(|| {
        let mut r = MaintenanceReport::new("boeing_ahm", "B43C");
        r.name = Some("ACMS B43C Cruise (continued)".to_string());
        r.part = Some(2);
        r
    })
}

/// An A220 CSV report header.
struct A220<'a> {
    number: &'a str,
    tail: &'a str,
    departure: &'a str,
    arrival: &'a str,
    clock: [&'a str; 3],
    date: [&'a str; 3],
    flight: &'a str,
    end: usize,
}

fn not_comma(c: char) -> bool {
    c != ','
}

/// Two-digit groups joined by `sep`, the first `first` digits long, then a comma.
fn joined<'a>(c: &mut Cursor<'a>, first: usize, sep: &str) -> Option<[&'a str; 3]> {
    let a = c.exactly(first, digit)?;
    c.lit(sep)?;
    let b = c.exactly(2, digit)?;
    c.lit(sep)?;
    let d = c.exactly(2, digit)?;
    c.lit(",")?;
    Some([a, b, d])
}

fn a220(text: &str) -> Option<A220<'_>> {
    let mut c = Cursor::new(text);
    c.lit("R")?;
    let number = c.exactly(3, digit)?;
    c.lit("V")?;
    c.exactly(4, digit)?;
    c.lit(",")?;
    c.run(0, usize::MAX, digit)?;
    c.lit(",")?;
    c.run(0, usize::MAX, not_comma)?;
    c.lit(",")?;
    c.skip_spaces();
    let tail = c.run(3, 8, alnum_dash)?;
    c.lit(",")?;
    for _ in 0..4 {
        c.run(0, usize::MAX, not_comma)?;
        c.lit(",")?;
    }
    let departure = c.exactly(4, upper)?;
    c.lit(",")?;
    let arrival = c.exactly(4, upper)?;
    c.lit(",")?;
    let clock = joined(&mut c, 2, ":")?;
    let date = joined(&mut c, 4, ":")?;
    let flight = c.run(0, usize::MAX, not_comma)?;
    c.lit(",")?;
    Some(A220 {
        number,
        tail,
        departure,
        arrival,
        clock,
        date,
        flight,
        end: c.pos(),
    })
}

/// `-?[0-9]{1,whole}\.[0-9]{3,6}`, a decimal coordinate.
fn coordinate<'a>(c: &mut Cursor<'a>, whole: usize) -> Option<&'a str> {
    c.maybe(|c| {
        let start = *c;
        c.eat("-");
        c.run(1, whole, digit)?;
        c.lit(".")?;
        c.run(3, 6, digit)?;
        Some(c.since(start.pos()))
    })
}

/// `,lat,lon` at the end of an R715 report, with an optional `,` and `:` after it.
fn a220_position(rest: &str) -> Option<(&str, &str)> {
    search(rest, |mut c| {
        c.lit(",")?;
        let lat = coordinate(&mut c, 2)?;
        c.lit(",")?;
        let lon = coordinate(&mut c, 3)?;
        c.eat(",");
        c.eat(":");
        c.only_spaces_left().then_some((lat, lon))
    })
}

pub(super) fn parse_a220(text: &str) -> Option<MaintenanceReport> {
    let m = a220(text)?;
    let report = format!("R{}", m.number);
    let mut r = MaintenanceReport::new("a220_acms", report.clone());
    r.name = Some(format!("A220 ACMS Report {report}"));
    r.tail = Some(m.tail.to_string());
    r.departure = Some(m.departure.to_string());
    r.arrival = Some(m.arrival.to_string());
    let flight = m.flight.trim();
    if !flight.is_empty()
        && flight.len() <= 8
        && flight
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        && !flight.bytes().all(|b| b == b'0')
    {
        r.flight = Some(flight.to_string());
    }
    let [year, month, day] = m.date;
    let [hours, minutes, seconds] = m.clock.map(num::<u32>);
    r.timestamp = (|| {
        utc_epoch(
            num(year)?,
            num(month)?,
            num(day)?,
            hours?,
            minutes?,
            seconds?,
        )
    })();
    let rest = &text[m.end..];
    let pos = if report == "R715" {
        a220_position(rest)
    } else {
        None
    };
    if let Some((lat, lon)) = pos {
        let (lat, lon): (f64, f64) = (num(lat)?, num(lon)?);
        if lat.abs() <= 90.0 && lon.abs() <= 180.0 && (lat != 0.0 || lon != 0.0) {
            r.latitude = Some(lat);
            r.longitude = Some(lon);
        }
    }
    Some(r)
}

/// `MM0559121208`: five pairs of digits (`hhmmssMMDD`) and where they end.
fn embraer_mm(text: &str) -> Option<([&str; 5], usize)> {
    let mut c = Cursor::new(text);
    c.lit("MM")?;
    let mut pairs = [""; 5];
    for pair in &mut pairs {
        *pair = c.exactly(2, digit)?;
    }
    Some((pairs, c.pos()))
}

/// What follows an Embraer MM header: three letters and a space, or a position.
fn is_embraer_mm_next(rest: &str) -> bool {
    let word = || {
        let mut c = Cursor::new(rest);
        c.exactly(3, upper)?;
        c.exactly(1, char::is_whitespace)
    };
    let position = || {
        let mut c = Cursor::new(rest);
        c.exactly(3, digit)?;
        c.eat("-");
        c.run(1, 2, digit)?;
        c.lit(".")
    };
    word().is_some() || position().is_some()
}

/// `123-12.345/-123.456` after an Embraer MM header: latitude and longitude.
fn embraer_mm_position(rest: &str) -> Option<(&str, &str)> {
    let mut c = Cursor::new(rest);
    c.exactly(3, digit)?;
    let lat = coordinate(&mut c, 2)?;
    c.lit("/")?;
    let lon = coordinate(&mut c, 3)?;
    Some((lat, lon))
}

pub(super) fn parse_embraer_mm(text: &str) -> Option<MaintenanceReport> {
    let (m, end) = embraer_mm(text)?;
    let v: Vec<u32> = m.iter().map(|p| num(p)).collect::<Option<_>>()?;
    if v[0] > 23 || v[1] > 59 || v[2] > 59 || utc_epoch(2000, v[3], v[4], 0, 0, 0).is_none() {
        return None;
    }
    let rest = &text[end..];
    if !is_embraer_mm_next(rest) {
        return None;
    }
    let mut r = MaintenanceReport::new("embraer_mm", "MM");
    r.name = Some("Embraer MM Report".to_string());
    r.month = Some(v[3]);
    r.day = Some(v[4]);
    r.time = hhmmss(&m[..3].concat());
    if let Some((lat, lon)) = embraer_mm_position(rest) {
        let (lat, lon): (f64, f64) = (num(lat)?, num(lon)?);
        if lat.abs() <= 90.0 && lon.abs() <= 180.0 && (lat != 0.0 || lon != 0.0) {
            r.latitude = Some(lat);
            r.longitude = Some(lon);
        }
    }
    Some(r)
}

/// `OP DATAFUEL` or `OP FUELPROBES` and a whitespace character or the end: the kind and
/// where the body starts.
fn fuel_report(text: &str) -> Option<(&str, usize)> {
    let mut c = Cursor::new(text);
    c.lit("OP ")?;
    let kind = c.one_of(&["DATAFUEL", "FUELPROBES"])?;
    if c.exactly(1, char::is_whitespace).is_none() && !c.at_end() {
        return None;
    }
    Some((kind, c.pos()))
}

pub(super) fn parse_fuel_report(text: &str) -> Option<MaintenanceReport> {
    let (kind, end) = fuel_report(text)?;
    let datafuel = kind == "DATAFUEL";
    let mut r = MaintenanceReport::new("fuel_report", kind);
    r.name = Some(
        if datafuel {
            "Fuel Data Report"
        } else {
            "Fuel Probes Report"
        }
        .to_string(),
    );
    if datafuel {
        let mut words = text[end..].split_whitespace();
        if let (Some(hhmm), Some(alt)) = (words.next(), words.next()) {
            let clock = format!("{hhmm}00");
            if hhmm.len() == 4 && is_hhmmss(&clock) {
                r.time = hhmmss(&clock);
                r.altitude_ft = num::<i64>(alt).filter(|a| (-2000..=60000).contains(a));
            }
        }
    }
    Some(r)
}

/// One door open or close time from a doors page.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct DoorEvent {
    pub door: String,
    /// `open` or `closed`.
    pub state: &'static str,
    /// Day of the month as sent.
    pub day: u32,
    /// HHMMSS
    pub time: String,
}

/// `<REP512B PRECESION PILOT REPORT - DOORS PAGE>`: report and title.
fn doors_title(text: &str) -> Option<(&str, &str)> {
    let mut c = Cursor::new(text);
    c.lit("<REP")?;
    let start = c;
    c.exactly(3, digit)?;
    c.run(0, 1, upper)?;
    let report = c.since(start.pos());
    c.lit(" ")?;
    c.lazy(1, usize::MAX, not_newline, |title, mut t| {
        t.lit(">")?;
        Some((report, title))
    })
}

/// A `FWD DOOR OPEN :` or `L1 DOOR CLOSED:` mark starting on a word boundary.
struct DoorMark<'a> {
    start: usize,
    end: usize,
    door: &'a str,
    open: bool,
}

/// `L1` or a name of two to five letters (`FWD`).
fn door_name<'a>(c: &mut Cursor<'a>) -> Option<&'a str> {
    let start = *c;
    let side = c.maybe(|c| {
        c.one_of(&["L", "R"])?;
        c.exactly(1, digit)
    });
    if side.is_none() {
        c.run(2, 5, upper)?;
    }
    Some(c.since(start.pos()))
}

fn door_mark(mut c: Cursor<'_>) -> Option<DoorMark<'_>> {
    if !c.at_boundary() {
        return None;
    }
    let start = c.pos();
    let name = door_name(&mut c)?;
    c.lit(" DOOR ")?;
    let state = c.one_of(&["OPEN", "CLOSED"])?;
    c.skip_spaces();
    c.lit(":")?;
    Some(DoorMark {
        start,
        end: c.pos(),
        door: name,
        open: state == "OPEN",
    })
}

/// Every door mark of the text, leftmost first and not overlapping.
fn door_marks(text: &str) -> Vec<DoorMark<'_>> {
    let mut marks = Vec::new();
    let mut from = 0;
    while let Some(mark) = search_from(text, from, door_mark) {
        from = mark.end;
        marks.push(mark);
    }
    marks
}

/// Every `DD,hh:mm:ss` of `s`, leftmost first and not overlapping: day and clock.
fn door_times(s: &str) -> Vec<(&str, [&str; 3])> {
    let mut times = Vec::new();
    let mut from = 0;
    while let Some((time, end)) = search_from(s, from, |mut c| {
        let day = c.exactly(2, digit)?;
        c.lit(",")?;
        let hours = c.exactly(2, digit)?;
        c.lit(":")?;
        let minutes = c.exactly(2, digit)?;
        c.lit(":")?;
        let seconds = c.exactly(2, digit)?;
        Some(((day, [hours, minutes, seconds]), c.pos()))
    }) {
        from = end;
        times.push(time);
    }
    times
}

/// `DATE:DD-MM-YY` anywhere.
fn doors_date(text: &str) -> Option<[&str; 3]> {
    search(text, |mut c| {
        c.lit("DATE:")?;
        let day = c.exactly(2, digit)?;
        c.lit("-")?;
        let month = c.exactly(2, digit)?;
        c.lit("-")?;
        let year = c.exactly(2, digit)?;
        Some([day, month, year])
    })
}

pub(super) fn parse_doors_page(text: &str) -> Option<MaintenanceReport> {
    let (report, title) = doors_title(text)?;
    if !title.contains("DOOR") {
        return None;
    }
    let mut r = MaintenanceReport::new("door_report", format!("REP{report}"));
    r.name = Some(title_case(title));
    let marks = door_marks(text);
    for (i, mark) in marks.iter().enumerate() {
        let end = marks.get(i + 1).map_or(text.len(), |n| n.start);
        for (day, clock) in door_times(&text[mark.end..end]) {
            let clock = clock.concat();
            let day: u32 = num(day)?;
            if !is_hhmmss(&clock) || !(1..=31).contains(&day) {
                continue;
            }
            r.doors.push(DoorEvent {
                door: mark.door.to_string(),
                state: if mark.open { "open" } else { "closed" },
                day,
                time: clock,
            });
        }
    }
    if r.doors.is_empty() {
        return None;
    }
    if let Some([day, month, year]) = doors_date(text) {
        let (day, month, year): (u32, u32, i32) = (num(day)?, num(month)?, num(year)?);
        if utc_epoch(2000 + i64::from(year), month, day, 0, 0, 0).is_some() {
            r.year = Some(2000 + year);
            r.day = Some(day);
            r.month = Some(month);
        }
    }
    Some(r)
}
