//! Engine and airline layouts: GE, United HYD/PNM, Delta 239, Southwest snapshots, 701 engine reports and ground address answers.
//!
//! ## GE engine reports
//!
//! ## Southwest 737 engine snapshots
//!
//! ```text
//! 8X201,0240,B737-700,261130,WN2443,KSAN,KLAS,2833,SW2501
//! 15.25.41,TO,1690,-0008,092.2,.150,025.0,026.3,N3243.8,W11710.8,120640
//!  N1L   N2L   EGT    FF   TLA    VSV    VBV    PS3    T25    T3
//! 086.6,095.9,...
//! ```
//! Report id, ship number, type, YYMMDD, flight, route; then time, phase (TO
//! takeoff, CR cruise), altitude, CAS, mach, SAT, TAT, position and gross
//! weight (LB); then column titles and one row per engine (cruise rows start
//! with ENG1; takeoff rows are numbered in order). A row shorter than the
//! titles without a trailing comma was cut, so its last value is dropped.
//!
//! ## 701 engine reports

use super::text::{alnum_dash, is_decimal_number, not_newline, not_space};
use super::{Fault, MaintenanceReport, hhmmss, lines, month_number, num, title_case, utc_epoch};
use crate::acars::scan::{Cursor, alnum, digit, upper};

/// The GE envelope, `/ILNGE7X.TOF005`: report kind, its number and where the body starts.
fn ge_envelope(text: &str) -> Option<(&str, &str, usize)> {
    let mut c = Cursor::new(text);
    c.lit("/")?;
    c.exactly(7, alnum)?;
    c.lit(".")?;
    let kind = c.exactly(3, alnum)?;
    let number = c.exactly(3, digit)?;
    Some((kind, number, c.pos()))
}

/// The GE identification: tail and airline (in either order), engine, flight, `YYMMDDhhmmss`
/// and route.
struct GeIdent<'a> {
    tail: &'a str,
    engine: &'a str,
    flight: &'a str,
    stamp: &'a str,
    departure: &'a str,
    arrival: &'a str,
}

fn ge_ident(body: &str, tail_first: bool) -> Option<GeIdent<'_>> {
    let mut c = Cursor::new(body);
    let tail = if tail_first {
        let tail = c.exactly(7, not_newline)?;
        c.exactly(2, alnum)?;
        tail
    } else {
        c.exactly(2, alnum)?;
        c.exactly(7, not_newline)?
    };
    let engine = c.exactly(1, digit)?;
    c.greedy(1, usize::MAX, not_space, |flight, mut t| {
        t.skip_spaces();
        let stamp = t.exactly(12, digit)?;
        let departure = t.exactly(4, alnum)?;
        let arrival = t.exactly(4, alnum)?;
        Some(GeIdent {
            tail,
            engine,
            flight,
            stamp,
            departure,
            arrival,
        })
    })
}

pub(super) fn parse_ge(text: &str) -> Option<MaintenanceReport> {
    let (report, number, end) = ge_envelope(text)?;
    let body = &text[end..];
    let m = ge_ident(body, number.starts_with('1'))?;
    let ts = m.stamp;
    let mut r = MaintenanceReport::new("ge_engine", report.to_string());
    let kind = match report {
        "TOF" => "Takeoff",
        "CLB" => "Climb",
        "SCR" => "Stable Cruise",
        other => other,
    };
    r.name = Some(format!("GE Engine {kind}"));
    r.tail = Some(m.tail.trim_start_matches(['.', ' ']).trim().to_string());
    r.engine = num(m.engine);
    r.flight = Some(m.flight.to_string());
    r.timestamp = Some(utc_epoch(
        num(&ts[0..2])?,
        num(&ts[2..4])?,
        num(&ts[4..6])?,
        num(&ts[6..8])?,
        num(&ts[8..10])?,
        num(&ts[10..12])?,
    )?);
    let is_airport = |s: &str| s.len() == 4 && s.bytes().all(|b| b.is_ascii_uppercase());
    r.departure = Some(m.departure.to_string()).filter(|s| is_airport(s));
    r.arrival = Some(m.arrival.to_string()).filter(|s| is_airport(s));
    Some(r)
}

/// A United tail, `N` and five characters.
fn ual_tail<'a>(c: &mut Cursor<'a>) -> Option<&'a str> {
    let start = *c;
    c.lit("N")?;
    c.exactly(5, alnum)?;
    Some(c.since(start.pos()))
}

/// `HYDN27246011226KDENCYVR`: tail, day, month and route.
fn ual_hydraulic(text: &str) -> Option<[&str; 5]> {
    let mut c = Cursor::new(text);
    c.lit("HYD")?;
    let tail = ual_tail(&mut c)?;
    let day = c.exactly(2, digit)?;
    let month = c.exactly(2, digit)?;
    c.exactly(2, digit)?;
    let departure = c.exactly(4, upper)?;
    let arrival = c.exactly(4, upper)?;
    Some([tail, day, month, departure, arrival])
}

/// `PNM4G941N13750...KMCIKIAHSCR1`: aircraft type when sent, tail, route and phase.
struct UalPneumatic<'a> {
    aircraft_type: Option<&'a str>,
    tail: &'a str,
    departure: &'a str,
    arrival: &'a str,
    phase: &'a str,
}

fn ual_pneumatic(text: &str) -> Option<UalPneumatic<'_>> {
    let mut c = Cursor::new(text);
    c.lit("PNM")?;
    let aircraft_type = c.maybe(|c| {
        let start = *c;
        c.exactly(1, digit)?;
        c.exactly(4, alnum)?;
        Some(c.since(start.pos()))
    });
    let tail = ual_tail(&mut c)?;
    c.lazy(
        1,
        usize::MAX,
        |c| c.is_ascii_digit() || c == ' ',
        |_, mut t| {
            let departure = t.exactly(4, upper)?;
            let arrival = t.exactly(4, upper)?;
            let start = t;
            t.exactly(1, upper)?;
            t.exactly(3, |c| {
                c.is_ascii_uppercase() || c.is_ascii_digit() || c == ' '
            })?;
            Some(UalPneumatic {
                aircraft_type,
                tail,
                departure,
                arrival,
                phase: t.since(start.pos()),
            })
        },
    )
}

pub(super) fn parse_ual_hydraulic(text: &str) -> Option<MaintenanceReport> {
    let [tail, day, month, departure, arrival] = ual_hydraulic(text)?;
    let mut r = MaintenanceReport::new("ual_hydraulic", "HYD");
    r.name = Some("Hydraulic Report".into());
    r.tail = Some(tail.to_string());
    r.day = num(day);
    r.month = num(month);
    r.departure = Some(departure.to_string());
    r.arrival = Some(arrival.to_string());
    Some(r)
}

pub(super) fn parse_ual_pneumatic(text: &str) -> Option<MaintenanceReport> {
    let c = ual_pneumatic(text)?;
    let mut r = MaintenanceReport::new("ual_pneumatic", "PNM");
    r.name = Some("Pneumatic Report".into());
    r.aircraft_type = c.aircraft_type.map(str::to_string);
    r.tail = Some(c.tail.to_string());
    r.departure = Some(c.departure.to_string());
    r.arrival = Some(c.arrival.to_string());
    r.phase = Some(c.phase.trim_end().to_string());
    Some(r)
}

/// `[0-9 ]`.
fn digit_or_space(c: char) -> bool {
    c.is_ascii_digit() || c == ' '
}

/// `[- 0-9]`.
fn signed_digit(c: char) -> bool {
    c.is_ascii_digit() || c == ' ' || c == '-'
}

/// A fixed-width field: its width, whether it is read, and its characters.
type Column = (usize, bool, fn(char) -> bool);

/// The fixed-width fields after a Delta 239 tail: flight, time, latitude, longitude, flight
/// level, TAT, SAT, wind direction and speed, and where they end.
fn delta_239_fields(fields: &str) -> Option<([&str; 9], usize)> {
    const LAYOUT: [Column; 10] = [
        (6, false, digit_or_space),
        (6, true, digit_or_space),
        (3, false, digit_or_space),
        (5, true, signed_digit),
        (6, true, signed_digit),
        (3, true, digit_or_space),
        (3, true, signed_digit),
        (3, true, signed_digit),
        (3, true, digit_or_space),
        (3, true, digit_or_space),
    ];
    let mut c = Cursor::new(fields);
    let start = c;
    c.exactly(1, digit)?;
    c.exactly(3, digit_or_space)?;
    let mut out = [c.since(start.pos()); 9];
    let mut kept = 1;
    for (width, keep, class) in LAYOUT {
        let field = c.exactly(width, class)?;
        if keep {
            out[kept] = field;
            kept += 1;
        }
    }
    Some((out, c.pos()))
}

/// `DEPARR` and only whitespace after it, at the end of the text.
fn route_at_end(s: &str) -> Option<(&str, &str)> {
    let t = s.trim_end();
    let route = t.get(t.len().checked_sub(8)?..)?;
    route
        .bytes()
        .all(|b| b.is_ascii_uppercase())
        .then(|| route.split_at(4))
}

pub(super) fn parse_delta_239(text: &str) -> Option<MaintenanceReport> {
    if !text.starts_with("239") {
        return None;
    }
    match (delta_239_layout(text, 5), delta_239_layout(text, 6)) {
        (Some(five), Some(six)) => {
            match (delta_239_real_date(text, 5), delta_239_real_date(text, 6)) {
                (true, false) => Some(five),
                (false, true) => Some(six),
                _ => None,
            }
        }
        (five, six) => five.or(six),
    }
}

pub(super) fn delta_239_real_date(text: &str, width: usize) -> bool {
    let Some(d) = text.get(3 + width + 4..3 + width + 10) else {
        return false;
    };
    if !d.is_ascii() {
        return false;
    }
    let d = d.replace(' ', "0");
    let (Some(a), Some(b), Some(y)) = (
        num::<u32>(&d[0..2]),
        num::<u32>(&d[2..4]),
        num::<i64>(&d[4..6]),
    ) else {
        return false;
    };
    utc_epoch(y, a, b, 0, 0, 0).is_some() || utc_epoch(y, b, a, 0, 0, 0).is_some()
}

pub(super) fn delta_239_layout(text: &str, width: usize) -> Option<MaintenanceReport> {
    let tail = text.get(3..3 + width)?;
    if !tail
        .bytes()
        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b' ')
    {
        return None;
    }
    let fields = &text[3 + width..];
    let (c, end) = delta_239_fields(fields)?;
    let int = |s: &str| -> Option<i64> {
        let t = s.trim();
        let unsigned = t.strip_prefix('-').map(str::trim_start);
        let joined;
        let t = match unsigned {
            Some(u) => {
                joined = format!("-{u}");
                joined.as_str()
            }
            None => t,
        };
        if t.is_empty()
            || !t
                .trim_start_matches('-')
                .bytes()
                .all(|b| b.is_ascii_digit())
        {
            return None;
        }
        t.parse().ok()
    };
    let time = c[1].replace(' ', "0");
    let lat = int(c[2])? as f64 / 100.0;
    let lon = int(c[3])? as f64 / 100.0;
    if lat.abs() > 90.0 || lon.abs() > 180.0 {
        return None;
    }
    let (h, m, sec): (u32, u32, u32) = (num(&time[0..2])?, num(&time[2..4])?, num(&time[4..6])?);
    if h > 23 || m > 59 || sec > 59 {
        return None;
    }
    let mut r = MaintenanceReport::new("delta_239", "239");
    r.name = Some("Delta 239 Report".into());
    r.tail = Some(tail.trim().to_string());
    r.flight = Some(c[0].trim().to_string());
    r.time = hhmmss(&time);
    r.latitude = Some(lat);
    r.longitude = Some(lon);
    r.altitude_ft = int(c[4]).map(|fl| fl * 100);
    r.param("TAT", int(c[5]).map(|v| v as f64), Some("C"));
    r.param("SAT", int(c[6]).map(|v| v as f64), Some("C"));
    if let Some(dir) = int(c[7]).filter(|d| (0..=360).contains(d)) {
        r.param("WIND DIRECTION", Some(dir as f64), Some("DEG"));
        r.param("WIND SPEED", int(c[8]).map(|v| v as f64), Some("KT"));
    }
    if let Some((departure, arrival)) = route_at_end(&fields[end..]) {
        r.departure = Some(departure.to_string());
        r.arrival = Some(arrival.to_string());
    }
    Some(r)
}

/// The first line of a Southwest snapshot: report id, type, `YYMMDD`, flight and route.
struct SwaHeader<'a> {
    report: &'a str,
    aircraft_type: &'a str,
    date: [&'a str; 3],
    flight: &'a str,
    departure: &'a str,
    arrival: &'a str,
    end: usize,
}

fn swa_header(text: &str) -> Option<SwaHeader<'_>> {
    let mut c = Cursor::new(text);
    let start = c;
    c.exactly(1, digit)?;
    c.exactly(1, upper)?;
    c.exactly(3, digit)?;
    let report = c.since(start.pos());
    c.lit(",")?;
    c.exactly(4, digit)?;
    c.lit(",")?;
    let start = c;
    c.lit("B7")?;
    c.exactly(1, digit)?;
    c.lit("7-")?;
    c.exactly(1, digit)?;
    c.lit("00")?;
    let aircraft_type = c.since(start.pos());
    c.lit(",")?;
    let date = [
        c.exactly(2, digit)?,
        c.exactly(2, digit)?,
        c.exactly(2, digit)?,
    ];
    c.lit(",")?;
    let start = c;
    c.run(2, 3, upper)?;
    c.run(1, 4, digit)?;
    c.run(0, 1, upper)?;
    let flight = c.since(start.pos());
    c.lit(",")?;
    let departure = c.exactly(4, upper)?;
    c.lit(",")?;
    let arrival = c.exactly(4, upper)?;
    c.lit(",")?;
    c.run(1, usize::MAX, digit)?;
    c.lit(",")?;
    c.run(1, usize::MAX, alnum)?;
    c.eat("\r");
    c.lit("\n")?;
    Some(SwaHeader {
        report,
        aircraft_type,
        date,
        flight,
        departure,
        arrival,
        end: c.pos(),
    })
}

/// The data line of a Southwest snapshot.
struct SwaData<'a> {
    clock: [&'a str; 3],
    phase: &'a str,
    altitude: &'a str,
    cas: &'a str,
    mach: &'a str,
    sat: &'a str,
    tat: &'a str,
    latitude: [&'a str; 3],
    longitude: [&'a str; 3],
    gross_weight: &'a str,
    end: usize,
}

/// `-?[0-9]+\.[0-9]`, then a comma.
fn tenths<'a>(c: &mut Cursor<'a>) -> Option<&'a str> {
    let start = *c;
    c.eat("-");
    c.run(1, usize::MAX, digit)?;
    c.lit(".")?;
    c.exactly(1, digit)?;
    let value = c.since(start.pos());
    c.lit(",")?;
    Some(value)
}

/// `[NS]DDMM.M` or `[EW]DDDMM.M`: hemisphere, degrees and minutes.
fn swa_coordinate<'a>(
    c: &mut Cursor<'a>,
    hemispheres: [&'a str; 2],
    degrees: usize,
) -> Option<[&'a str; 3]> {
    let hemisphere = c.one_of(&hemispheres)?;
    let whole = c.exactly(degrees, digit)?;
    let start = *c;
    c.exactly(2, digit)?;
    c.lit(".")?;
    c.exactly(1, digit)?;
    let minutes = c.since(start.pos());
    c.lit(",")?;
    Some([hemisphere, whole, minutes])
}

fn swa_data(body: &str) -> Option<SwaData<'_>> {
    let mut c = Cursor::new(body);
    let hours = c.exactly(2, digit)?;
    c.lit(".")?;
    let minutes = c.exactly(2, digit)?;
    c.lit(".")?;
    let seconds = c.exactly(2, digit)?;
    c.lit(",")?;
    let phase = c.exactly(2, upper)?;
    c.lit(",")?;
    c.run(1, usize::MAX, digit)?;
    c.lit(",")?;
    let start = c;
    c.eat("-");
    c.run(1, usize::MAX, digit)?;
    let altitude = c.since(start.pos());
    c.lit(",")?;
    let start = c;
    c.run(1, usize::MAX, digit)?;
    c.lit(".")?;
    c.exactly(1, digit)?;
    let cas = c.since(start.pos());
    c.lit(",")?;
    let start = c;
    c.lit(".")?;
    c.run(1, usize::MAX, digit)?;
    let mach = c.since(start.pos());
    c.lit(",")?;
    let sat = tenths(&mut c)?;
    let tat = tenths(&mut c)?;
    let latitude = swa_coordinate(&mut c, ["N", "S"], 2)?;
    let longitude = swa_coordinate(&mut c, ["E", "W"], 3)?;
    let gross_weight = c.run(1, usize::MAX, digit)?;
    c.run(0, usize::MAX, |c| c == ' ' || c == '\t');
    if !(c.eat("\r\n") || c.eat("\n") || c.at_end()) {
        return None;
    }
    Some(SwaData {
        clock: [hours, minutes, seconds],
        phase,
        altitude,
        cas,
        mach,
        sat,
        tat,
        latitude,
        longitude,
        gross_weight,
        end: c.pos(),
    })
}

/// An engine row, `ENG1,086.6,...` or `086.6,...`: the engine when named and the values.
fn swa_row(line: &str) -> Option<(Option<&str>, &str)> {
    let mut c = Cursor::new(line);
    let engine = c.maybe(|c| {
        c.lit("ENG")?;
        let engine = c.exactly(1, digit)?;
        c.lit(",")?;
        Some(engine)
    });
    let values = c.rest();
    values
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, ' ' | '.' | '-' | ','))
        .then_some((engine, values))
}

/// A column title, `[A-Z][A-Z0-9]*`.
fn is_swa_title(t: &str) -> bool {
    t.starts_with(|c: char| c.is_ascii_uppercase()) && t.chars().all(alnum)
}

pub(super) fn parse_swa(text: &str) -> Option<MaintenanceReport> {
    let h = swa_header(text)?;
    let body = &text[h.end..];
    let d = swa_data(body)?;
    let [year, month, day] = h.date;
    let [hours, minutes, seconds] = d.clock.map(num::<u32>);
    let timestamp = utc_epoch(
        num(year)?,
        num(month)?,
        num(day)?,
        hours?,
        minutes?,
        seconds?,
    )?;
    let degrees = |sign: &str, deg: &str, min: &str| -> Option<f64> {
        let (deg, min) = (num::<f64>(deg)?, num::<f64>(min)?);
        let limit = if sign == "N" || sign == "S" {
            90.0
        } else {
            180.0
        };
        let v = deg + min / 60.0;
        if !(0.0..60.0).contains(&min) || v > limit {
            return None;
        }
        let v = (v * 1000.0).round() / 1000.0;
        Some(if sign == "S" || sign == "W" { -v } else { v })
    };
    let phase = d.phase.to_string();
    let mut r = MaintenanceReport::new("swa_engine", h.report);
    r.name = Some(match phase.as_str() {
        "TO" => "Engine Takeoff Report".to_string(),
        "CR" => "Engine Cruise Report".to_string(),
        p => format!("Engine Report {p}"),
    });
    r.aircraft_type = Some(h.aircraft_type.to_string());
    r.phase = Some(phase);
    r.flight = Some(h.flight.to_string());
    r.departure = Some(h.departure.to_string());
    r.arrival = Some(h.arrival.to_string());
    r.timestamp = Some(timestamp);
    let [sign, deg, min] = d.latitude;
    r.latitude = degrees(sign, deg, min);
    let [sign, deg, min] = d.longitude;
    r.longitude = degrees(sign, deg, min);
    r.altitude_ft = num(d.altitude);
    r.param("CAS", num(d.cas), Some("KT"));
    r.param("MACH", num(d.mach), None);
    r.param("SAT", num(d.sat), Some("C"));
    r.param("TAT", num(d.tat), Some("C"));
    r.param("GROSS WEIGHT", num(d.gross_weight), Some("LB"));

    let rest = &body[d.end..];
    let cut = !rest.trim_end_matches([' ', '\t']).ends_with(['\r', '\n']);
    let rows: Vec<&str> = rest
        .split('\n')
        .map(|l| l.trim_end_matches('\r'))
        .filter(|l| !l.trim().is_empty())
        .collect();
    let last_row = rows.len().saturating_sub(1);
    let mut ls = rows
        .into_iter()
        .enumerate()
        .map(|(i, l)| (i == last_row, l));
    let Some((_, first)) = ls.next() else {
        return Some(r);
    };
    let titles: Vec<&str> = first.split_whitespace().collect();
    if titles.is_empty() || !titles.iter().all(|t| is_swa_title(t)) {
        return Some(r);
    }
    let mut row_number = 0;
    for (is_last, line) in ls {
        let Some((engine, values)) = swa_row(line) else {
            continue;
        };
        row_number += 1;
        let mut cells: Vec<&str> = values.split(',').collect();
        if cut && is_last && !values.ends_with(',') {
            cells.pop();
        }
        let engine = engine.and_then(num::<u32>).unwrap_or(row_number);
        for (i, c) in cells.iter().enumerate() {
            let v = c.trim();
            if i < titles.len() && is_decimal_number(v) {
                r.param(&format!("ENG {engine} {}", titles[i]), num(v), None);
            }
        }
    }
    Some(r)
}

/// `<701>IEG`, the first line of a 701 engine report.
fn is_engine_701_head(line: &str) -> bool {
    let mut c = Cursor::new(line);
    c.lit("<701>").is_some() && c.exactly(3, upper).is_some() && c.only_spaces_left()
}

/// The identification line of a 701 engine report: tail, flight, `DDMMYYhhmmss` and route.
struct Engine701<'a> {
    tail: &'a str,
    flight: &'a str,
    stamp: &'a str,
    departure: &'a str,
    arrival: &'a str,
}

fn engine_701_ident(line: &str) -> Option<Engine701<'_>> {
    let mut c = Cursor::new(line);
    c.eat(" ");
    c.lazy(1, usize::MAX, alnum_dash, |tail, mut t| {
        let start = t;
        t.exactly(3, upper)?;
        t.exactly(1, digit)?;
        t.run(0, 4, alnum)?;
        let flight = t.since(start.pos());
        t.run(1, usize::MAX, |c| c == ' ')?;
        t.lit("ER")?;
        t.exactly(4, |c| c.is_ascii_digit() || c == ' ')?;
        let stamp = t.exactly(12, digit)?;
        let departure = t.exactly(4, upper)?;
        let arrival = t.exactly(4, upper)?;
        t.run(1, usize::MAX, digit)?;
        t.eat(" ");
        t.lit("C")?;
        t.run(1, usize::MAX, |c| c == ' ')?;
        t.run(1, usize::MAX, digit)?;
        t.only_spaces_left().then_some(Engine701 {
            tail,
            flight,
            stamp,
            departure,
            arrival,
        })
    })
}

/// `^ *-?[0-9]+$`.
fn is_signed_int(v: &str) -> bool {
    let v = v.trim_start_matches(' ');
    let v = v.strip_prefix('-').unwrap_or(v);
    !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())
}

/// Header, then the first data line: altitude (5), a field not read (4),
/// Mach in thousandths (3), TAT in tenths (4), latitude (7) and longitude
/// (8) in ten-thousandths of a degree.
pub(super) fn parse_engine_701(text: &str) -> Option<MaintenanceReport> {
    let ls = lines(text);
    if !is_engine_701_head(ls.first()?) {
        return None;
    }
    let m = engine_701_ident(ls.get(1)?)?;
    let mut r = MaintenanceReport::new("engine_report", "701");
    r.name = Some("Engine Report <701>".to_string());
    r.tail = Some(m.tail.to_string());
    r.flight = Some(m.flight.to_string());
    r.departure = Some(m.departure.to_string());
    r.arrival = Some(m.arrival.to_string());
    let n = |i: usize| num::<u32>(&m.stamp[i..i + 2]);
    r.timestamp = (|| utc_epoch(num(&m.stamp[4..6])?, n(2)?, n(0)?, n(6)?, n(8)?, n(10)?))();
    let data = ls.get(2).map_or("", |l| l.strip_prefix(' ').unwrap_or(l));
    let field = |from: usize, to: usize| -> Option<f64> {
        let v = data.get(from..to)?;
        is_signed_int(v).then(|| v.trim().parse().ok())?
    };
    if let (Some(alt), Some(mach), Some(tat), Some(lat), Some(lon)) = (
        field(0, 5),
        field(9, 12),
        field(12, 16),
        field(16, 23),
        field(23, 31),
    ) {
        let (lat, lon) = (lat / 10000.0, lon / 10000.0);
        if lat.abs() <= 90.0 && lon.abs() <= 180.0 {
            r.altitude_ft = Some(alt as i64);
            r.latitude = Some(lat);
            r.longitude = Some(lon);
            r.param("MACH", Some(mach / 1000.0), None);
            r.param("TAT", Some(tat / 10.0), Some("C"));
        }
    }
    Some(r)
}

/// `/BLVBOCR.` and its line break: where the page starts.
fn downlink_head(text: &str) -> Option<usize> {
    let mut c = Cursor::new(text);
    c.lit("/")?;
    c.exactly(7, alnum)?;
    c.lit(".")?;
    c.run(0, usize::MAX, |c| c == ' ' || c == '\t');
    c.eat("\r");
    c.lit("\n")?;
    Some(c.pos())
}

/// ` A RPT15 PG1  L-ELECTRICAL REAL`: report, page and name.
fn cmc_page_a(line: &str) -> Option<(&str, &str, &str)> {
    let mut c = Cursor::new(line);
    c.skip_spaces();
    c.lit("A RPT")?;
    let report = c.run(1, usize::MAX, digit)?;
    c.spaces()?;
    c.lit("PG")?;
    let page = c.run(1, usize::MAX, digit)?;
    c.spaces()?;
    c.lit("L-")?;
    let name = c.lazy(1, usize::MAX, not_newline, |name, mut t| {
        t.lit(" REAL")?;
        t.only_spaces_left().then_some(name)
    })?;
    Some((report, page, name))
}

/// ` B OE-LRI 30NOV26 2359 ...`: tail, date, time, flight, route and phase.
struct CmcPageB<'a> {
    tail: &'a str,
    day: &'a str,
    month: &'a str,
    year: &'a str,
    hours: &'a str,
    minutes: &'a str,
    flight: &'a str,
    departure: &'a str,
    arrival: &'a str,
    phase: &'a str,
}

fn cmc_page_b(line: &str) -> Option<CmcPageB<'_>> {
    let mut c = Cursor::new(line);
    c.skip_spaces();
    c.lit("B ")?;
    c.eat(".");
    let tail = c.run(2, 8, alnum_dash)?;
    c.lit(" ")?;
    let day = c.exactly(2, digit)?;
    let month = c.exactly(3, upper)?;
    let year = c.exactly(2, digit)?;
    c.lit(" ")?;
    let hours = c.exactly(2, digit)?;
    let minutes = c.exactly(2, digit)?;
    c.lit(" ")?;
    let flight = c.run(1, usize::MAX, alnum)?;
    c.spaces()?;
    let departure = c.exactly(4, upper)?;
    c.lit("/")?;
    let arrival = c.exactly(4, upper)?;
    c.lit(" ")?;
    c.run(1, usize::MAX, not_space)?;
    c.lit(" ")?;
    c.run(1, usize::MAX, not_space)?;
    c.spaces()?;
    let phase = c.exactly(2, upper)?;
    c.only_spaces_left().then_some(CmcPageB {
        tail,
        day,
        month,
        year,
        hours,
        minutes,
        flight,
        departure,
        arrival,
        phase,
    })
}

/// `ACARS FAULT LIST (CURRENT LIST) PG 1`: list and page.
fn fault_list_title(line: &str) -> Option<(&str, &str)> {
    let mut c = Cursor::new(line);
    c.lit("ACARS FAULT LIST (")?;
    c.lazy(1, usize::MAX, not_newline, |list, mut t| {
        t.lit(") PG ")?;
        let page = t.run(1, usize::MAX, digit)?;
        t.only_spaces_left().then_some((list, page))
    })
}

/// `717  01DEC 1151 3`: type, day, month, hours and minutes.
fn fault_list_sent(line: &str) -> Option<[&str; 5]> {
    let mut c = Cursor::new(line);
    let model = c.exactly(3, digit)?;
    c.spaces()?;
    let day = c.exactly(2, digit)?;
    let month = c.exactly(3, upper)?;
    c.lit(" ")?;
    let hours = c.exactly(2, digit)?;
    let minutes = c.exactly(2, digit)?;
    c.lit(" ")?;
    c.run(1, usize::MAX, digit)?;
    c.only_spaces_left()
        .then_some([model, day, month, hours, minutes])
}

/// `SYSTEM//01DEC//1151//1//2//FAULT//FAULT`: system, date, time and the faults.
fn fault_list_entry(line: &str) -> Option<[&str; 4]> {
    let mut c = Cursor::new(line);
    let system = c.run(1, usize::MAX, alnum_dash)?;
    c.lit("//")?;
    let start = c;
    c.exactly(2, digit)?;
    c.exactly(3, upper)?;
    let date = c.since(start.pos());
    c.lit("//")?;
    let time = c.exactly(4, digit)?;
    for _ in 0..2 {
        c.lit("//")?;
        c.run(1, usize::MAX, digit)?;
    }
    c.lit("//")?;
    Some([system, date, time, c.rest_of_text()?])
}

/// A 747-8 CMC real-time parameter page (the rows are not read) or a 717
/// fault list (reporting system, date, time, two numbers not read, then its
/// faults separated by `//` until a blank line; no year).
pub(super) fn parse_downlink(text: &str) -> Option<MaintenanceReport> {
    let head = downlink_head(text)?;
    let ls = lines(&text[head..]);
    let first = ls.iter().position(|l| !l.trim().is_empty())?;
    if let Some((report, page, name)) = cmc_page_a(ls[first]) {
        let b = cmc_page_b(ls.get(first + 1)?)?;
        let mut r = MaintenanceReport::new("cmc_parameters", format!("RPT{report}"));
        r.name = Some(format!("Real-Time Parameters: {name}"));
        r.part = num(page);
        r.phase = Some(b.phase.to_string());
        r.tail = Some(b.tail.to_string());
        r.flight = Some(b.flight.to_string());
        r.departure = Some(b.departure.to_string());
        r.arrival = Some(b.arrival.to_string());
        r.timestamp = (|| {
            utc_epoch(
                num(b.year)?,
                month_number(b.month)?,
                num(b.day)?,
                num(b.hours)?,
                num(b.minutes)?,
                0,
            )
        })();
        return Some(r);
    }
    let (list, page) = fault_list_title(ls[first])?;
    let [model, day, month, hours, minutes] = fault_list_sent(ls.get(first + 1)?)?;
    let month = month_number(month)?;
    let mut r = MaintenanceReport::new("fault_list", list.to_string());
    r.name = Some(format!("Fault List ({})", title_case(list)));
    r.aircraft_type = Some(format!("B{model}"));
    r.part = num(page);
    r.day = num(day);
    r.month = Some(month);
    if num::<u32>(hours).is_some_and(|h| h < 24) && num::<u32>(minutes).is_some_and(|m| m < 60) {
        r.time = Some(format!("{hours}:{minutes}:00"));
    }
    let mut entry: Option<(String, String, String)> = None;
    for line in &ls[first + 2..] {
        let l = line.trim();
        if l.is_empty() {
            entry = None;
            continue;
        }
        if l == "END OF RPT" {
            break;
        }
        let rest = if let Some([system, date, time, faults]) = fault_list_entry(l) {
            entry = Some((system.to_string(), date.to_string(), time.to_string()));
            faults
        } else if entry.is_some() {
            l
        } else {
            continue;
        };
        let Some((system, date, time)) = &entry else {
            continue;
        };
        for t in rest.split("//").map(str::trim).filter(|t| !t.is_empty()) {
            r.faults.push(Fault {
                kind: "fault",
                description: Some(t.to_string()),
                reported_by: vec![system.clone()],
                date: Some(date.clone()),
                time: Some(time.clone()),
                ..Default::default()
            });
        }
    }
    Some(r)
}
