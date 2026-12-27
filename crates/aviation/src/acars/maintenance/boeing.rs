//! Boeing reports: PLF faults, flight deck effects, APM, ACMF, ACMS, cruise, SB01, 787 uplinks, LRU configuration and APU starts.
//!
//! ## Boeing PLF
//!
//! ## Boeing 787 LRU configuration
//!
//! ```text
//! CFG422002 1 30NOV26 1535 CZ B-1167 CSN320 YPPH/ZGGG BCG4F-45LD-0077 C L
//! LRU Left 5 General Processor Module
//! HW / HWPN 182513-001 / HWML 14 / HWSN 150903903 / SW / LOC ...
//! ```
//! or `TXT Hardware Part Number:` / `TXT 822-2023-101` / `TXT Serial Number:`.
//! The unit's ATA reference, page, date and time, airline (IATA), tail,
//! flight and route.

use super::text::{
    BREAKS, find_software_part, is_decimal_number, not_newline, not_space, software_part,
    up_to_spaces,
};
use super::{
    Apu, Fault, Lru, MaintenanceReport, ata_system, days_in_month, hhmmss, is_hhmmss, lines,
    month_number, num, title_case, utc_epoch,
};
use crate::acars::scan::{Cursor, alnum, digit, search, upper};

/// The first line of a PLF report.
struct PlfHeader<'a> {
    part: &'a str,
    day: &'a str,
    month: &'a str,
    year: &'a str,
    hours: &'a str,
    minutes: &'a str,
    tail: &'a str,
    flight: &'a str,
    departure: &'a str,
    arrival: &'a str,
}

fn plf_header(line: &str) -> Option<PlfHeader<'_>> {
    let mut c = Cursor::new(line);
    c.lit("PLF ")?;
    let part = c.run(1, usize::MAX, digit)?;
    c.lit(" ")?;
    let day = c.exactly(2, digit)?;
    let month = c.exactly(3, upper)?;
    let year = c.exactly(2, digit)?;
    c.lit(" ")?;
    let hours = c.exactly(2, digit)?;
    let minutes = c.exactly(2, digit)?;
    c.lit(" ")?;
    let mut airline = c;
    let with_airline = airline
        .exactly(2, alnum)
        .and_then(|_| airline.lit(" "))
        .and_then(|()| plf_fields(airline));
    let [tail, flight, departure, arrival] = with_airline.or_else(|| plf_fields(c))?;
    Some(PlfHeader {
        part,
        day,
        month,
        year,
        hours,
        minutes,
        tail,
        flight,
        departure,
        arrival,
    })
}

/// Tail, flight and route of a PLF header, `A7-BIA QTR51F OTHH/EGPH`.
fn plf_fields(mut c: Cursor<'_>) -> Option<[&str; 4]> {
    let tail = c.run(1, usize::MAX, not_space)?;
    c.lit(" ")?;
    let flight = c.run(1, usize::MAX, not_space)?;
    c.lit(" ")?;
    let departure = c.exactly(4, alnum)?;
    c.lit("/")?;
    let arrival = c.exactly(4, alnum)?;
    c.at_boundary()
        .then_some([tail, flight, departure, arrival])
}

/// A PLF `FDE` or `MSG` line.
struct PlfEntry<'a> {
    kind: &'static str,
    code: &'a str,
    status: &'a str,
    time: &'a str,
    date: &'a str,
}

fn plf_entry(line: &str) -> Option<PlfEntry<'_>> {
    let mut c = Cursor::new(line);
    let (kind, code) = if c.eat("FDE ") {
        ("fde", c.run(6, 10, digit)?)
    } else {
        c.lit("MSG ")?;
        ("message", c.run(5, 8, digit)?)
    };
    c.lit(" ")?;
    let status = c.exactly(1, upper)?;
    c.lit(" ")?;
    let time = c.exactly(4, digit)?;
    c.lit(" ")?;
    let start = c;
    c.exactly(2, digit)?;
    c.exactly(3, upper)?;
    c.exactly(2, digit)?;
    Some(PlfEntry {
        kind,
        code,
        status,
        time,
        date: c.since(start.pos()),
    })
}

pub(super) fn parse_plf(text: &str) -> Option<MaintenanceReport> {
    let ls = lines(text);
    let h = plf_header(ls[0])?;
    let mut r = MaintenanceReport::new("plf", "PLF");
    r.name = Some("Present Leg Faults".into());
    r.part = num(h.part);
    r.tail = Some(h.tail.to_string());
    r.flight = Some(h.flight.to_string());
    r.departure = Some(h.departure.to_string());
    r.arrival = Some(h.arrival.to_string());
    r.timestamp = month_number(h.month).and_then(|m| {
        utc_epoch(
            num(h.year)?,
            m,
            num(h.day)?,
            num(h.hours)?,
            num(h.minutes)?,
            0,
        )
    });
    let mut db_target: Option<usize> = None;
    for line in &ls[1..] {
        let t = line.trim();
        if let Some(e) = plf_entry(t) {
            let chapter = e.code[..2].to_string();
            r.faults.push(Fault {
                kind: e.kind,
                code: Some(e.code.to_string()),
                system: ata_system(&chapter).map(str::to_string),
                ata_chapter: Some(chapter),
                status: Some(e.status.to_string()),
                time: Some(e.time.to_string()),
                date: Some(e.date.to_string()),
                ..Default::default()
            });
            db_target = Some(r.faults.len() - 1);
        } else if let Some(db) = t.strip_prefix("DB ") {
            if let Some(f) = db_target.and_then(|i| r.faults.get_mut(i))
                && !db.trim().is_empty()
            {
                f.lru = Some(db.trim().to_string());
            }
        } else if t.starts_with("FDE") || t.starts_with("MSG") {
            db_target = None;
        }
    }
    Some(r)
}

/// `FDE1722401130ABZ`: `hhmmss`, month and day.
fn fde_header(line: &str) -> Option<[&str; 3]> {
    let mut c = Cursor::new(line);
    c.lit("FDE")?;
    let clock = c.exactly(6, digit)?;
    let month = c.exactly(2, digit)?;
    let day = c.exactly(2, digit)?;
    c.run(0, usize::MAX, not_space);
    c.only_spaces_left().then_some([clock, month, day])
}

/// `17203907301   0   0`: time and code.
fn fde_entry(line: &str) -> Option<(&str, &str)> {
    let mut c = Cursor::new(line);
    let time = c.exactly(6, digit)?;
    let code = c.run(4, 5, digit)?;
    for _ in 0..2 {
        c.spaces()?;
        c.run(1, usize::MAX, digit)?;
    }
    c.only_spaces_left().then_some((time, code))
}

pub(super) fn parse_fde(text: &str) -> Option<MaintenanceReport> {
    let ls = lines(text);
    let [clock, month, day] = fde_header(ls[0])?;
    let (hh, mm, ss): (u32, u32, u32) =
        (num(&clock[0..2])?, num(&clock[2..4])?, num(&clock[4..6])?);
    let (month, day): (u32, u32) = (num(month)?, num(day)?);
    if hh > 23 || mm > 59 || ss > 59 || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let mut r = MaintenanceReport::new("fde", "FDE");
    r.name = Some("Flight Deck Effects".into());
    r.time = hhmmss(clock);
    r.month = Some(month);
    r.day = Some(day);
    for line in &ls[1..] {
        if let Some((time, code)) = fde_entry(line) {
            r.faults.push(Fault {
                kind: "fde",
                code: Some(code.to_string()),
                time: Some(time.to_string()),
                ..Default::default()
            });
        }
    }
    Some(r)
}

/// An APM header line, after an optional `B03A` line.
struct ApmHeader<'a> {
    part: &'a str,
    tail: &'a str,
    flight: &'a str,
    departure: &'a str,
    arrival: &'a str,
    stamp: &'a str,
    end: usize,
}

fn apm_header(text: &str) -> Option<ApmHeader<'_>> {
    let mut c = Cursor::new(text);
    let after_b03a = c.lit("B03A").and_then(|()| {
        c.greedy(0, usize::MAX, char::is_whitespace, |_, t| {
            ["\r\n", "\n"].iter().find_map(|nl| {
                let mut t = t;
                t.lit(nl)?;
                apm_line(t)
            })
        })
    });
    after_b03a.or_else(|| apm_line(Cursor::new(text)))
}

/// `APM     N47569          UAL1385 KIADKLAX011226070620,`.
fn apm_line(mut c: Cursor<'_>) -> Option<ApmHeader<'_>> {
    c.lit("APM")?;
    let gap = c.run(1, usize::MAX, char::is_whitespace)?;
    let mut numbered = c;
    numbered
        .run(1, usize::MAX, digit)
        .and_then(|part| {
            numbered.spaces()?;
            apm_fields(part, numbered)
        })
        .or_else(|| {
            gap.chars().nth(1)?;
            apm_fields("", c)
        })
}

fn apm_fields<'a>(part: &'a str, mut c: Cursor<'a>) -> Option<ApmHeader<'a>> {
    let tail = c.run(1, usize::MAX, not_space)?;
    c.spaces()?;
    let flight = c.run(1, usize::MAX, not_space)?;
    c.spaces()?;
    let departure = c.exactly(4, upper)?;
    let arrival = c.exactly(4, upper)?;
    let stamp = c.exactly(12, digit)?;
    c.lit(",")?;
    Some(ApmHeader {
        part,
        tail,
        flight,
        departure,
        arrival,
        stamp,
        end: c.pos(),
    })
}

pub(super) fn parse_apm(text: &str) -> Option<MaintenanceReport> {
    let h = apm_header(text)?;
    let mut r = MaintenanceReport::new("apm", "APM");
    r.name = Some("Airplane Performance Monitoring".into());
    r.part = num(h.part);
    r.tail = Some(h.tail.to_string());
    r.flight = Some(h.flight.to_string());
    r.departure = Some(h.departure.to_string());
    r.arrival = Some(h.arrival.to_string());
    let s = |i: usize| num::<u32>(&h.stamp[i..i + 2]);
    r.timestamp = utc_epoch(num(&h.stamp[4..6])?, s(2)?, s(0)?, s(6)?, s(8)?, s(10)?);
    let body: String = text[h.end..]
        .chars()
        .filter(|c| *c != '\r' && *c != '\n')
        .collect();
    let f: Vec<&str> = body.split(',').collect();
    let n = |i: usize| {
        f.get(i)
            .map(|v| v.trim())
            .filter(|v| is_decimal_number(v))
            .and_then(num::<f64>)
            .filter(|v| v.is_finite())
    };
    if let Some(model) = f.first().map(|m| m.trim()).filter(|m| !m.is_empty()) {
        r.aircraft_type = Some(model.to_string());
    }
    r.param("MACH", n(2), None);
    r.param("TAS", n(4), Some("KT"));
    r.param("CAS", n(5), Some("KT"));
    r.param("TAT", n(8), Some("C"));
    r.altitude_ft = n(11).map(|a| a as i64);
    r.param("GROSS WEIGHT", n(14), Some("LB"));
    r.param("ENG 1 FUEL FLOW", n(17), Some("LB/HR"));
    r.param("ENG 2 FUEL FLOW", n(18), Some("LB/HR"));
    r.param("ENG 1 N1", n(21), Some("%"));
    r.param("ENG 2 N1", n(22), Some("%"));
    if let (Some(lat), Some(lon)) = (n(43), n(46))
        && lat.abs() <= 90.0
        && lon.abs() <= 180.0
    {
        r.latitude = Some(lat);
        r.longitude = Some(lon);
    }
    Some(r)
}

/// `ACMF230_CRUISE_20261201102500S.CSV`: the name and `YYYYMMDDhhmmss`.
fn acmf_file(line: &str) -> Option<(&str, &str)> {
    Cursor::new(line).lazy(
        1,
        usize::MAX,
        |c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_',
        |name, mut t| {
            t.lit("_")?;
            let stamp = t.exactly(14, digit)?;
            t.lit("S.CSV")?;
            t.only_spaces_left().then_some((name, stamp))
        },
    )
}

/// `ACMF230_CRUISE`: report and phase.
fn acmf_named(name: &str) -> Option<(&str, &str)> {
    let mut c = Cursor::new(name);
    let start = c;
    c.lit("ACMF")?;
    c.run(1, usize::MAX, digit)?;
    let report = c.since(start.pos());
    c.lit("_")?;
    let phase = c.rest();
    (!phase.is_empty() && phase.chars().all(|c| c.is_ascii_uppercase() || c == '_'))
        .then_some((report, phase))
}

pub(super) fn parse_acmf(text: &str) -> Option<MaintenanceReport> {
    let ls = lines(text);
    let (name, stamp) = acmf_file(ls[0])?;
    if ls
        .get(1)
        .and_then(|l| l.strip_prefix("ACMF SNAPSHOT REPORT"))
        .is_none_or(|rest| rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
    {
        return None;
    }
    let mut report = name.to_string();
    let mut phase = None;
    if let Some((named, named_phase)) = acmf_named(name) {
        report = named.to_string();
        phase = Some(named_phase.to_string());
    }
    let mut r = MaintenanceReport::new("acmf_snapshot", report.clone());
    r.name = Some(match &phase {
        Some(p) => format!("{report} {}", title_case(&p.replace('_', " "))),
        None => report.replace('_', " "),
    });
    r.phase = phase;
    let s = |i: usize| num::<u32>(&stamp[i..i + 2]);
    r.timestamp = utc_epoch(num(&stamp[0..4])?, s(4)?, s(6)?, s(8)?, s(10)?, s(12)?);
    r.tail = ls[2..]
        .iter()
        .find_map(|l| l.strip_prefix("A/C ").map(|t| t.trim().to_string()));
    Some(r)
}

/// `ACM01ACM230FSG-STBE  BAW8DS  KLAXEGLL011226  46ER051803`.
struct BoeingAcms<'a> {
    report: &'a str,
    tail: &'a str,
    flight: &'a str,
    departure: &'a str,
    arrival: &'a str,
    date: &'a str,
    phase: &'a str,
    clock: &'a str,
}

fn boeing_acms(text: &str) -> Option<BoeingAcms<'_>> {
    let mut c = Cursor::new(text);
    c.lit("ACM")?;
    c.exactly(2, digit)?;
    c.lit("ACM")?;
    let report = c.exactly(3, digit)?;
    c.exactly(1, upper)?;
    c.lit("S")?;
    c.lazy(1, usize::MAX, not_newline, |tail, mut t| {
        t.skip_spaces();
        let start = t;
        t.exactly(3, upper)?;
        t.run(1, 4, digit)?;
        t.run(0, 2, upper)?;
        let flight = t.since(start.pos());
        t.spaces()?;
        let departure = t.exactly(4, upper)?;
        let arrival = t.exactly(4, upper)?;
        let date = t.exactly(6, digit)?;
        t.skip_spaces();
        t.run(1, usize::MAX, digit)?;
        let phase = t.exactly(2, upper)?;
        let clock = t.exactly(6, digit)?;
        Some(BoeingAcms {
            report,
            tail,
            flight,
            departure,
            arrival,
            date,
            phase,
            clock,
        })
    })
}

pub(super) fn parse_boeing_acms(text: &str) -> Option<MaintenanceReport> {
    let h = boeing_acms(text)?;
    let mut r = MaintenanceReport::new("boeing_acms", format!("ACM{}", h.report));
    let phase = match h.phase {
        "TR" => Some("Takeoff"),
        "CL" => Some("Climb"),
        "ER" => Some("Cruise"),
        _ => None,
    };
    r.name = Some(match phase {
        Some(p) => format!("ACMS {} {p}", h.report),
        None => format!("ACMS {}", h.report),
    });
    r.phase = Some(h.phase.to_string());
    r.tail = Some(h.tail.trim().to_string());
    r.flight = Some(h.flight.to_string());
    r.departure = Some(h.departure.to_string());
    r.arrival = Some(h.arrival.to_string());
    let d = |i: usize| num::<u32>(&h.date[i..i + 2]);
    let t = |i: usize| num::<u32>(&h.clock[i..i + 2]);
    r.timestamp = utc_epoch(num(&h.date[4..6])?, d(2)?, d(0)?, t(0)?, t(2)?, t(4)?);
    Some(r)
}

/// A B31B or B43C climb or cruise report.
struct AhmClimbCruise<'a> {
    report: &'a str,
    tail: &'a str,
    flight: &'a str,
    departure: &'a str,
    arrival: &'a str,
    phase: &'a str,
    date: &'a str,
    clock: &'a str,
    end: usize,
}

fn ahm_climb_cruise(text: &str) -> Option<AhmClimbCruise<'_>> {
    let mut c = Cursor::new(text);
    let report = c.one_of(&["B31B", "B43C"])?;
    BREAKS.iter().map(Some).chain([None]).find_map(|nl| {
        let mut c = c;
        if let Some(nl) = nl {
            c.lit(nl)?;
        }
        let tail = c.exactly(11, not_newline)?;
        let flight = c.exactly(4, not_newline)?;
        let departure = c.exactly(4, alnum)?;
        let arrival = c.exactly(4, alnum)?;
        let phase = c.exactly(2, upper)?;
        let date = c.exactly(6, digit)?;
        let clock = c.exactly(6, digit)?;
        Some(AhmClimbCruise {
            report,
            tail,
            flight,
            departure,
            arrival,
            phase,
            date,
            clock,
            end: c.pos(),
        })
    })
}

/// The fields of an A53A or A86B report, in A53A order.
struct AhmReport<'a> {
    tail: &'a str,
    day: &'a str,
    month: &'a str,
    clock: &'a str,
    flight: &'a str,
    departure: &'a str,
    arrival: &'a str,
    phase: &'a str,
    software: &'a str,
}

/// The first of the `\r\n|\n|\r` breaks after which `rest` matches.
fn after_break<'a, T>(c: Cursor<'a>, mut rest: impl FnMut(Cursor<'a>) -> Option<T>) -> Option<T> {
    BREAKS.iter().find_map(|nl| {
        let mut c = c;
        c.lit(nl)?;
        rest(c)
    })
}

/// `.{7}DDMMhhmm.{8}` and a line break: tail, day, month and time.
fn ahm_first_line<'a, T>(
    c: Cursor<'a>,
    mut rest: impl FnMut([&'a str; 4], Cursor<'a>) -> Option<T>,
) -> Option<T> {
    after_break(c, |mut c| {
        let tail = c.exactly(7, not_newline)?;
        let day = c.exactly(2, digit)?;
        let month = c.exactly(2, digit)?;
        let clock = c.exactly(4, digit)?;
        c.exactly(8, not_newline)?;
        after_break(c, |c| rest([tail, day, month, clock], c))
    })
}

fn ahm_a53a(text: &str) -> Option<AhmReport<'_>> {
    let mut c = Cursor::new(text);
    c.lit("A53A")?;
    ahm_first_line(c, |[tail, day, month, clock], mut c| {
        let flight = c.exactly(4, not_newline)?;
        c.exactly(1, digit)?;
        let departure = c.exactly(4, alnum)?;
        let arrival = c.exactly(4, alnum)?;
        let phase = c.exactly(2, upper)?;
        let software = software_part(&mut c)?;
        Some(AhmReport {
            tail,
            day,
            month,
            clock,
            flight,
            departure,
            arrival,
            phase,
            software,
        })
    })
}

fn ahm_a86b(text: &str) -> Option<AhmReport<'_>> {
    let mut c = Cursor::new(text);
    c.lit("A86B")?;
    let software = software_part(&mut c)?;
    ahm_first_line(c, |[tail, day, month, clock], mut c| {
        let flight = c.exactly(4, not_newline)?;
        c.exactly(1, digit)?;
        let phase = c.exactly(2, upper)?;
        let departure = c.exactly(4, alnum)?;
        let arrival = c.exactly(4, alnum)?;
        Some(AhmReport {
            tail,
            day,
            month,
            clock,
            flight,
            departure,
            arrival,
            phase,
            software,
        })
    })
}

/// `[A-Z0-9]{1,2}-?[A-Z0-9]{2,5}`, the whole of `t`.
fn is_ahm_tail(t: &str) -> bool {
    let all_alnum = |s: &str| s.chars().all(alnum);
    match t.split_once('-') {
        Some((head, rest)) => {
            (1..=2).contains(&head.len())
                && (2..=5).contains(&rest.len())
                && all_alnum(head)
                && all_alnum(rest)
        }
        None => (3..=7).contains(&t.len()) && all_alnum(t),
    }
}

pub(super) fn ahm_tail(field: &str) -> Option<String> {
    let t = field.trim();
    (t.len() >= 4 && is_ahm_tail(t)).then(|| t.to_string())
}

/// A flight field without leading zeros; None when blank or zero.
pub(super) fn ahm_flight(field: &str) -> Option<String> {
    let f = field.trim().trim_start_matches('0');
    ((1..=4).contains(&f.len()) && f.chars().all(alnum)).then(|| f.to_string())
}

/// Day and month when they are a real calendar day; the year is not sent,
/// so 29 February is allowed.
pub(super) fn day_month(day: &str, month: &str) -> Option<(u32, u32)> {
    let (d, m): (u32, u32) = (num(day)?, num(month)?);
    let max = *[31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31].get(m.checked_sub(1)? as usize)?;
    (d >= 1 && d <= max).then_some((d, m))
}

pub(super) fn acms_phase_name(code: &str) -> Option<&'static str> {
    match code {
        "TR" => Some("Takeoff"),
        "CL" => Some("Climb"),
        "ER" => Some("Cruise"),
        _ => None,
    }
}

pub(super) fn acms_name(report: &str, phase: &str) -> String {
    match acms_phase_name(phase) {
        Some(p) => format!("ACMS {report} {p}"),
        None => format!("ACMS {report}"),
    }
}

pub(super) fn parse_boeing_ahm(text: &str) -> Option<MaintenanceReport> {
    if let Some(c) = ahm_climb_cruise(text) {
        let mut r = MaintenanceReport::new("boeing_ahm", c.report.to_string());
        let mut words: Vec<&str> = c.tail.split_whitespace().collect();
        if words.len() > 1 {
            words.pop();
        }
        r.tail = ahm_tail(&words.join(" "));
        r.flight = ahm_flight(c.flight);
        r.departure = Some(c.departure.to_string());
        r.arrival = Some(c.arrival.to_string());
        r.phase = Some(c.phase.to_string());
        r.name = Some(acms_name(c.report, c.phase));
        let (d, t) = (c.date, c.clock);
        r.timestamp = utc_epoch(
            num(&d[4..6])?,
            num(&d[2..4])?,
            num(&d[0..2])?,
            num(&t[0..2])?,
            num(&t[2..4])?,
            num(&t[4..6])?,
        );
        r.software = find_software_part(&text[c.end..]).map(str::to_string);
        return Some(r);
    }
    let (report, g) = match ahm_a53a(text) {
        Some(a) => ("A53A", a),
        None => ("A86B", ahm_a86b(text)?),
    };
    let mut r = MaintenanceReport::new("boeing_ahm", report);
    r.tail = ahm_tail(g.tail);
    if let Some((d, m)) = day_month(g.day, g.month) {
        r.day = Some(d);
        r.month = Some(m);
    }
    let clock = format!("{}00", g.clock);
    r.time = is_hhmmss(&clock).then(|| hhmmss(&clock)).flatten();
    r.flight = ahm_flight(g.flight);
    r.departure = Some(g.departure.to_string());
    r.arrival = Some(g.arrival.to_string());
    r.name = Some(acms_name(report, g.phase));
    r.phase = Some(g.phase.to_string());
    r.software = Some(g.software.to_string());
    Some(r)
}

/// A CRZN tail without its `N`: a digit 1-9 and four digits, three and a letter or two and
/// two letters (no I or O).
fn crzn_tail<'a>(c: &mut Cursor<'a>) -> Option<&'a str> {
    c.maybe(|c| {
        let start = *c;
        c.exactly(1, |c| ('1'..='9').contains(&c))?;
        *c = [4, 3, 2].into_iter().find_map(|digits| {
            let mut t = *c;
            t.exactly(digits, digit)?;
            t.exactly(4 - digits, |c| {
                c.is_ascii_uppercase() && c != 'I' && c != 'O'
            })?;
            Some(t)
        })?;
        Some(c.since(start.pos()))
    })
}

/// A cruise report line: tail, route, day, month and `hhmm`, and where they end.
struct Cruise<'a> {
    tail: &'a str,
    departure: &'a str,
    arrival: &'a str,
    day: &'a str,
    month: &'a str,
    clock: &'a str,
    end: usize,
}

/// `CRZN27246KDENCYVR0112...` (United) or `CRZN970AN....DFW ORD 0112...` (American).
fn cruise(line: &str, united: bool) -> Option<Cruise<'_>> {
    let mut c = Cursor::new(line);
    c.lit("CRZN")?;
    let tail = crzn_tail(&mut c)?;
    let (departure, arrival) = if united {
        (c.exactly(4, upper)?, c.exactly(4, upper)?)
    } else {
        c.exactly(4, not_newline)?;
        let departure = c.exactly(3, upper)?;
        c.lit(" ")?;
        let arrival = c.exactly(3, upper)?;
        c.lit(" ")?;
        (departure, arrival)
    };
    let day = c.exactly(2, digit)?;
    let month = c.exactly(2, digit)?;
    let clock = c.exactly(4, digit)?;
    Some(Cruise {
        tail,
        departure,
        arrival,
        day,
        month,
        clock,
        end: c.pos(),
    })
}

/// The flight of a United cruise report, `1234` before `5SCR...` at the end of the line.
fn crzn_united_flight(rest: &str) -> Option<&str> {
    search(rest, |mut c| {
        let flight = c.exactly(4, digit)?;
        c.exactly(1, digit)?;
        c.lit("SCR")?;
        c.run(0, usize::MAX, alnum);
        c.only_spaces_left().then_some(flight)
    })
}

/// The last four digits of the line, an American cruise report's flight.
fn crzn_american_flight(rest: &str) -> Option<&str> {
    let t = rest.trim_end();
    let flight = t.get(t.len().checked_sub(4)?..)?;
    flight.bytes().all(|b| b.is_ascii_digit()).then_some(flight)
}

pub(super) fn parse_cruise(text: &str) -> Option<MaintenanceReport> {
    let line = lines(text).into_iter().next()?;
    let (c, ua) = match cruise(line, true) {
        Some(c) => (c, true),
        None => (cruise(line, false)?, false),
    };
    let mut r = MaintenanceReport::new("cruise_report", "CRZN");
    r.name = Some("Cruise Report".into());
    r.tail = Some(format!("N{}", c.tail));
    r.departure = Some(c.departure.to_string());
    r.arrival = Some(c.arrival.to_string());
    if let Some((d, m)) = day_month(c.day, c.month) {
        r.day = Some(d);
        r.month = Some(m);
    }
    let clock = format!("{}00", c.clock);
    r.time = is_hhmmss(&clock).then(|| hhmmss(&clock)).flatten();
    let rest = &line[c.end..];
    let flight = if ua {
        crzn_united_flight(rest)
    } else {
        crzn_american_flight(rest)
    };
    r.flight = flight.and_then(ahm_flight);
    Some(r)
}

/// `SB01`, a digit, two letters and `_`.
fn is_sb01_head(text: &str) -> bool {
    let mut c = Cursor::new(text);
    c.lit("SB01").is_some()
        && c.exactly(1, digit).is_some()
        && c.exactly(2, upper).is_some()
        && c.lit("_").is_some()
}

/// The phase and `hhmmss` that start the third line of an SB01 report.
fn sb01_phase(line: &str) -> Option<(&str, &str)> {
    let mut c = Cursor::new(line);
    Some((c.exactly(2, upper)?, c.exactly(6, digit)?))
}

pub(super) fn parse_sb01(text: &str) -> Option<MaintenanceReport> {
    if !is_sb01_head(text) {
        return None;
    }
    let (phase, clock) = sb01_phase(lines(text).get(2)?)?;
    if !is_hhmmss(clock) {
        return None;
    }
    let mut r = MaintenanceReport::new("acms_snapshot", "SB01");
    r.name = Some(acms_name("SB01", phase));
    r.phase = Some(phase.to_string());
    r.time = hhmmss(clock);
    Some(r)
}

/// `EM07R0`: the command and its number.
fn ei_command(body: &str) -> Option<(&str, &str)> {
    let mut c = Cursor::new(body);
    let command = c.exactly(2, upper)?;
    let number = c.exactly(2, digit)?;
    c.exactly(1, upper)?;
    c.run(0, 1, alnum)?;
    c.only_spaces_left().then_some((command, number))
}

/// The body of a 787 `- #EI` uplink (`EM07R0`, `EM26A1`, `EM10S`): the
/// command and its number. Only called for the `EI` sublabel.
pub fn parse_ei_command(body: &str) -> Option<MaintenanceReport> {
    let (command, number) = ei_command(body)?;
    let mut r = MaintenanceReport::new("ei_command", format!("{command}{number}"));
    r.name = Some(format!("Command {command} {number}"));
    Some(r)
}

/// The first line of a 787 CFG report.
struct CfgHeader<'a> {
    ata: [&'a str; 3],
    part: &'a str,
    day: &'a str,
    month: &'a str,
    year: &'a str,
    clock: &'a str,
    tail: &'a str,
    flight: &'a str,
    departure: &'a str,
    arrival: &'a str,
}

fn cfg_header(line: &str) -> Option<CfgHeader<'_>> {
    let mut c = Cursor::new(line);
    c.lit("CFG")?;
    let ata = [
        c.exactly(2, digit)?,
        c.exactly(2, digit)?,
        c.exactly(2, digit)?,
    ];
    c.lit(" ")?;
    let part = c.run(1, usize::MAX, digit)?;
    c.lit(" ")?;
    let day = c.exactly(2, digit)?;
    let month = c.exactly(3, upper)?;
    let year = c.exactly(2, digit)?;
    c.lit(" ")?;
    let clock = c.exactly(4, digit)?;
    c.lit(" ")?;
    c.exactly(2, alnum)?;
    c.lit(" ")?;
    let tail = c.run(1, usize::MAX, not_space)?;
    c.lit(" ")?;
    let flight = c.run(1, usize::MAX, not_space)?;
    c.lit(" ")?;
    let departure = c.exactly(4, upper)?;
    c.lit("/")?;
    let arrival = c.exactly(4, upper)?;
    Some(CfgHeader {
        ata,
        part,
        day,
        month,
        year,
        clock,
        tail,
        flight,
        departure,
        arrival,
    })
}

/// `LRU Left 5 General Processor Module`: the unit's name.
fn cfg_lru(line: &str) -> Option<&str> {
    let mut c = Cursor::new(line);
    c.lit("LRU ")?;
    up_to_spaces(c, 1)
}

/// `HWPN 182513-001`: key and value.
fn cfg_key_value(line: &str) -> Option<(&str, &str)> {
    let mut c = Cursor::new(line);
    let key = c.one_of(&["HWPN", "HWML", "HWSN"])?;
    c.spaces()?;
    let value = c.run(1, usize::MAX, not_space)?;
    c.at_end().then_some((key, value))
}

/// `TXT Hardware Part Number:` or `TXT Serial Number:`: the title.
fn cfg_text_title(line: &str) -> Option<&str> {
    let mut c = Cursor::new(line);
    c.lit("TXT ")?;
    let title = c.one_of(&["Hardware Part Number", "Serial Number"])?;
    c.lit(":")?;
    c.only_spaces_left().then_some(title)
}

/// `TXT 822-2023-101`: the value.
fn cfg_text_value(line: &str) -> Option<&str> {
    let mut c = Cursor::new(line);
    c.lit("TXT ")?;
    let value = c.run(1, usize::MAX, not_space)?;
    c.at_end().then_some(value)
}

pub(super) fn parse_cfg(text: &str) -> Option<MaintenanceReport> {
    let ls = lines(text);
    let h = cfg_header(ls[0])?;
    let name = cfg_lru(ls.get(1)?)?.to_string();
    let mut lru = Lru {
        name,
        ata: Some(h.ata.join("-")),
        ..Default::default()
    };
    let rest: Vec<&str> = ls[2..].iter().map(|l| l.trim()).collect();
    let cut = !text.ends_with('\n') && !text.trim_end_matches([' ', '\t']).ends_with(['\r', '\n']);
    let end = if cut {
        rest.len().saturating_sub(1)
    } else {
        rest.len()
    };
    let mut i = 0;
    while i < end {
        let line = rest[i];
        if let Some((key, value)) = cfg_key_value(line) {
            let v = Some(value.to_string());
            match key {
                "HWPN" => lru.hardware_part_number = v,
                "HWML" => lru.hardware_mod_level = v,
                _ => lru.hardware_serial_number = v,
            }
        } else if let (Some(title), Some(value)) = (
            cfg_text_title(line),
            rest.get(i + 1)
                .filter(|_| i + 1 < end)
                .and_then(|l| cfg_text_value(l)),
        ) {
            let value = Some(value.to_string());
            if title == "Serial Number" {
                lru.hardware_serial_number = value;
            } else {
                lru.hardware_part_number = value;
            }
            i += 1;
        }
        i += 1;
    }
    let mut r = MaintenanceReport::new("lru_config", "CFG");
    r.name = Some("LRU Configuration Report".into());
    r.part = num(h.part);
    r.tail = Some(h.tail.to_string());
    r.flight = Some(h.flight.to_string());
    r.departure = Some(h.departure.to_string());
    r.arrival = Some(h.arrival.to_string());
    r.timestamp = (|| {
        utc_epoch(
            num(h.year)?,
            month_number(h.month)?,
            num(h.day)?,
            num(&h.clock[0..2])?,
            num(&h.clock[2..4])?,
            0,
        )
    })();
    r.lru = Some(lru);
    Some(r)
}

/// `472#APU#30-1123:59:52# 0.0#1234#.123#`: day, month, clock, altitude and Mach.
struct ApuStartRow<'a> {
    day: &'a str,
    month: &'a str,
    clock: [&'a str; 3],
    altitude: &'a str,
    mach: &'a str,
}

fn apu_start_row(line: &str) -> Option<ApuStartRow<'_>> {
    let mut c = Cursor::new(line);
    c.run(1, usize::MAX, alnum)?;
    c.lit("#APU#")?;
    let day = c.exactly(2, digit)?;
    c.lit("-")?;
    let month = c.exactly(2, digit)?;
    let hours = c.exactly(2, digit)?;
    c.lit(":")?;
    let minutes = c.exactly(2, digit)?;
    c.lit(":")?;
    let seconds = c.exactly(2, digit)?;
    c.lit("#")?;
    c.skip_spaces();
    c.eat("-");
    c.run(1, usize::MAX, digit)?;
    c.lit(".")?;
    c.exactly(1, digit)?;
    c.lit("#")?;
    let altitude = c.run(1, usize::MAX, digit)?;
    c.lit("#")?;
    let start = c;
    c.run(0, 1, digit)?;
    c.lit(".")?;
    c.run(1, usize::MAX, digit)?;
    let mach = c.since(start.pos());
    c.lit("#")?;
    c.only_spaces_left().then_some(ApuStartRow {
        day,
        month,
        clock: [hours, minutes, seconds],
        altitude,
        mach,
    })
}

/// `DEPT:KSFO DEST:KLAX  SID:... FNO: 123 A/C:...`: the route.
fn apu_start_page(line: &str) -> Option<(&str, &str)> {
    let mut c = Cursor::new(line);
    c.lit("DEPT:")?;
    let departure = c.exactly(4, upper)?;
    c.lit(" DEST:")?;
    let arrival = c.exactly(4, upper)?;
    c.spaces()?;
    c.lit("SID:")?;
    c.run(1, usize::MAX, not_space)?;
    c.lit(" FNO:")?;
    c.skip_spaces();
    c.run(1, usize::MAX, not_space)?;
    c.lit(" A/C:")?;
    c.run(1, usize::MAX, not_space)?;
    Some((departure, arrival))
}

pub(super) fn parse_apu_start(text: &str) -> Option<MaintenanceReport> {
    let ls = lines(text);
    let second = ls.get(1)?;
    let mut r = MaintenanceReport::new("apu_start", "APU START");
    r.name = Some("APU Start Report".into());
    if let Some(c) = apu_start_row(second) {
        let (day, month) = (num::<u32>(c.day)?, num::<u32>(c.month)?);
        if (1..=12).contains(&month) && day >= 1 && day <= days_in_month(2000, month) {
            r.day = Some(day);
            r.month = Some(month);
        }
        let clock = c.clock.concat();
        if is_hhmmss(&clock) {
            r.time = hhmmss(&clock);
            r.apu = Some(Apu {
                start: Some(clock),
                ..Default::default()
            });
        }
        r.altitude_ft = num(c.altitude);
        r.param("MACH", num(c.mach), None);
    } else {
        let (departure, arrival) = apu_start_page(second)?;
        r.departure = Some(departure.to_string());
        r.arrival = Some(arrival.to_string());
    }
    Some(r)
}
