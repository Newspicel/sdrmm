//! The short-label layouts, read by hand: each function matches what one of xng's patterns
//! matches, leftmost first.

use crate::acars::scan::{Cursor, alnum, digit, search, upper};

/// `[0-9]{n}`.
fn digits<'a>(c: &mut Cursor<'a>, n: usize) -> Option<&'a str> {
    c.exactly(n, digit)
}

/// `(?:[01][0-9]|2[0-3])[0-5][0-9]`.
fn clock4<'a>(c: &mut Cursor<'a>) -> Option<&'a str> {
    c.hhmm()
}

/// `[0-9]{2}`, a day of the month.
fn day<'a>(c: &mut Cursor<'a>) -> Option<&'a str> {
    c.day(digit)
}

/// `0[1-9]|1[0-2]`.
fn month<'a>(c: &mut Cursor<'a>) -> Option<&'a str> {
    let mut k = *c;
    let start = k.pos();
    match k.exactly(1, digit)? {
        "0" => k.exactly(1, |x| matches!(x, '1'..='9'))?,
        "1" => k.exactly(1, |x| matches!(x, '0'..='2'))?,
        _ => return None,
    };
    *c = k;
    Some(c.since(start))
}

/// The whole text is `(?:[01][0-9]|2[0-3])[0-5][0-9]`.
pub(super) fn is_clock4(s: &str) -> bool {
    let mut c = Cursor::new(s);
    clock4(&mut c).is_some() && c.at_end()
}

/// The whole text is `hhmmss`.
pub(super) fn is_clock6(s: &str) -> bool {
    let mut c = Cursor::new(s);
    c.hhmmss().is_some() && c.at_end()
}

pub(super) struct DeltaHeader<'a> {
    pub day: &'a str,
    pub hour: &'a str,
    pub label: &'a str,
    pub origin: Option<&'a str>,
    pub destination: Option<&'a str>,
    pub n: &'a str,
    pub flight: Option<&'a str>,
    pub rest: &'a str,
}

/// `(?s)^(DD| {1,2})(HH)(label) (?:(org) (dst))?(n)(?: /FN (flight))?((?: .*)?)$`.
pub(super) fn delta_header(s: &str) -> Option<DeltaHeader<'_>> {
    let mut c = Cursor::new(s);
    let day = match day(&mut c) {
        Some(d) => d,
        None => c.run(1, 2, |x| x == ' ')?,
    };
    let hour = c.hour(digit)?;
    let label = c.exactly(2, alnum)?;
    c.lit(" ")?;
    let mut k = c;
    if let Some(origin) = k.run(3, 4, upper)
        && k.lit(" ").is_some()
        && let Some(destination) = k.run(3, 4, upper)
        && let Some((n, flight, rest)) = delta_tail(k)
    {
        return Some(DeltaHeader {
            day,
            hour,
            label,
            origin: Some(origin),
            destination: Some(destination),
            n,
            flight,
            rest,
        });
    }
    let (n, flight, rest) = delta_tail(c)?;
    Some(DeltaHeader {
        day,
        hour,
        label,
        origin: None,
        destination: None,
        n,
        flight,
        rest,
    })
}

/// `(n)(?: /FN (flight))?((?: .*)?)$`.
fn delta_tail(mut c: Cursor<'_>) -> Option<(&str, Option<&str>, &str)> {
    let n = c.exactly(1, digit)?;
    let mut k = c;
    if k.lit(" /FN ").is_some()
        && let Some(flight) = k.run(1, 4, digit)
        && let Some(rest) = spaced_rest(k)
    {
        return Some((n, Some(flight), rest));
    }
    Some((n, None, spaced_rest(c)?))
}

/// `(?s)((?: .*)?)$`.
fn spaced_rest(c: Cursor<'_>) -> Option<&str> {
    (c.at_end() || c.peek() == Some(' ')).then(|| c.rest())
}

/// `^/(door) DOOR (OPEN|CLSD) (hhmmss)$`: the door, its state and the time.
pub(super) fn republic_door(s: &str) -> Option<[&str; 3]> {
    let mut c = Cursor::new(s);
    c.lit("/")?;
    let door = c.run(1, usize::MAX, alnum)?;
    c.lit(" DOOR ")?;
    let state = c.one_of(&["OPEN", "CLSD"])?;
    c.lit(" ")?;
    let time = c.hhmmss()?;
    c.at_end().then_some([door, state, time])
}

pub(super) struct DeltaDoor<'a> {
    pub flight: Option<&'a str>,
    pub kind: &'a str,
    pub state: &'a str,
    pub time: &'a str,
    pub door: &'a str,
    pub tail: Option<&'a str>,
}

/// `^(flight)?([PCG])([OC])(hhmmss) (door(?: [A-Z]+)?)(?: +(\S.*))?$`.
pub(super) fn delta_door(s: &str) -> Option<DeltaDoor<'_>> {
    let mut k = Cursor::new(s);
    if let Some(flight) = digits(&mut k, 4)
        && let Some(d) = delta_door_body(k, Some(flight))
    {
        return Some(d);
    }
    delta_door_body(Cursor::new(s), None)
}

fn delta_door_body<'a>(mut c: Cursor<'a>, flight: Option<&'a str>) -> Option<DeltaDoor<'a>> {
    let kind = c.exactly(1, |x| matches!(x, 'P' | 'C' | 'G'))?;
    let state = c.exactly(1, |x| matches!(x, 'O' | 'C'))?;
    let time = c.hhmmss()?;
    c.lit(" ")?;
    let start = c.pos();
    c.run(1, usize::MAX, alnum)?;
    let door = |door: &'a str, tail| DeltaDoor {
        flight,
        kind,
        state,
        time,
        door,
        tail,
    };
    let mut k = c;
    if k.lit(" ").is_some()
        && k.run(1, usize::MAX, upper).is_some()
        && let Some(tail) = door_tail(k)
    {
        return Some(door(k.since(start), Some(tail).filter(|t| !t.is_empty())));
    }
    let tail = door_tail(c)?;
    Some(door(c.since(start), Some(tail).filter(|t| !t.is_empty())))
}

/// `(?: +(\S.*))?$`: the tail, empty when there is none.
fn door_tail(c: Cursor<'_>) -> Option<&str> {
    let mut k = c;
    if k.run(1, usize::MAX, |x| x == ' ').is_some()
        && k.peek().is_some_and(|x| !x.is_whitespace())
        && let Some(tail) = k.rest_of_text()
    {
        return Some(tail);
    }
    c.at_end().then_some("")
}

/// The first ` ?IN TIME :(hhmmss)`: all it matched and the time.
pub(super) fn in_time<'a>(s: &'a str) -> Option<[&'a str; 2]> {
    search(s, |c| {
        let start = c.pos();
        let at = |mut c: Cursor<'a>| {
            c.lit("IN TIME :")?;
            let time = c.hhmmss()?;
            Some((c.pos(), time))
        };
        let mut k = c;
        let spaced = if k.eat(" ") { at(k) } else { None };
        let (end, time) = spaced.or_else(|| at(c))?;
        Some([s.get(start..end)?, time])
    })
}

pub(super) struct Oooi<'a> {
    pub event: &'a str,
    pub flight: &'a str,
    pub day: &'a str,
    pub rtime: &'a str,
    pub origin: &'a str,
    pub destination: &'a str,
    pub time: &'a str,
    pub rest: &'a str,
}

/// `(?s)^(OUT|OFF|ONN|INN)0[12](flight)/DD(DD)(\d{4})(org)(dst) ?(\d{6})(.*)$`.
pub(super) fn one_line_oooi(s: &str) -> Option<Oooi<'_>> {
    let mut c = Cursor::new(s);
    let event = c.one_of(&["OUT", "OFF", "ONN", "INN"])?;
    c.lit("0")?;
    c.exactly(1, |x| matches!(x, '1' | '2'))?;
    let flight = c.run(1, 10, alnum)?;
    c.lit("/")?;
    day(&mut c)?;
    let day = day(&mut c)?;
    let rtime = digits(&mut c, 4)?;
    let origin = c.exactly(4, alnum)?;
    let destination = c.exactly(4, alnum)?;
    c.eat(" ");
    let time = digits(&mut c, 6)?;
    Some(Oooi {
        event,
        flight,
        day,
        rtime,
        origin,
        destination,
        time,
        rest: c.rest(),
    })
}

pub(super) struct StationOooi<'a> {
    pub event: &'a str,
    pub day: &'a str,
    pub flight: &'a str,
    pub station: &'a str,
    pub time: &'a str,
    pub rest: &'a str,
}

/// `(?s)^(OUT|OFF|ONN|INN)01A(DD)(hhmmss)(\d{4})([A-Z]{4})(hhmm)(.*)$`.
pub(super) fn station_oooi(s: &str) -> Option<StationOooi<'_>> {
    let mut c = Cursor::new(s);
    let event = c.one_of(&["OUT", "OFF", "ONN", "INN"])?;
    c.lit("01A")?;
    let day = day(&mut c)?;
    c.hhmmss()?;
    let flight = digits(&mut c, 4)?;
    let station = c.exactly(4, upper)?;
    let time = clock4(&mut c)?;
    Some(StationOooi {
        event,
        day,
        flight,
        station,
        time,
        rest: c.rest(),
    })
}

pub(super) struct KlmHeader<'a> {
    pub code: &'a str,
    pub n: &'a str,
    pub day: &'a str,
    pub flight: &'a str,
    pub origin: &'a str,
    pub destination: &'a str,
    pub rest: &'a str,
}

/// `(?s)^(ETA|RST)(\d{2})A(DD)(hhmmss)([A-Z]{3}[0-9]{1,4}[A-Z]{0,2}) (org)(dst)(.*)$`.
pub(super) fn klm_header(s: &str) -> Option<KlmHeader<'_>> {
    let mut c = Cursor::new(s);
    let code = c.one_of(&["ETA", "RST"])?;
    let n = digits(&mut c, 2)?;
    c.lit("A")?;
    let day = day(&mut c)?;
    c.hhmmss()?;
    let start = c.pos();
    c.exactly(3, upper)?;
    c.run(1, 4, digit)?;
    c.run(0, 2, upper);
    let flight = c.since(start);
    c.lit(" ")?;
    let origin = c.exactly(4, upper)?;
    let destination = c.exactly(4, upper)?;
    Some(KlmHeader {
        code,
        n,
        day,
        flight,
        origin,
        destination,
        rest: c.rest(),
    })
}

/// `(?s)^DD(hhmm)(.*)$`: the ETA and the rest.
pub(super) fn klm_eta_tail(s: &str) -> Option<[&str; 2]> {
    let mut c = Cursor::new(s);
    day(&mut c)?;
    let eta = clock4(&mut c)?;
    Some([eta, c.rest()])
}

pub(super) struct Finnair<'a> {
    pub flight: &'a str,
    pub event: &'a str,
    pub day: &'a str,
    pub month: &'a str,
    pub year: &'a str,
    pub origin: &'a str,
    pub destination: &'a str,
    pub station: Option<&'a str>,
    pub code: &'a str,
    pub time: &'a str,
    pub rest: &'a str,
}

/// `(?s)^/(flt)/(event)0\d/(DD)(MM)(YY)/(org)/(dst) ?/(stn)?/(code) (hhmm)/(.*)$`.
pub(super) fn finnair(s: &str) -> Option<Finnair<'_>> {
    let mut c = Cursor::new(s);
    c.lit("/")?;
    let flight = c.run(3, 7, alnum)?;
    c.lit("/")?;
    let event = c.one_of(&["OUT", "OFF", "ONN", "INN", "ETA"])?;
    c.lit("0")?;
    digits(&mut c, 1)?;
    c.lit("/")?;
    let day = day(&mut c)?;
    let month = month(&mut c)?;
    let year = digits(&mut c, 2)?;
    c.lit("/")?;
    let origin = c.exactly(4, upper)?;
    c.lit("/")?;
    let destination = c.exactly(4, upper)?;
    c.eat(" ");
    c.lit("/")?;
    let mut k = c;
    let station = match k.exactly(4, upper) {
        Some(st) if k.lit("/").is_some() => {
            c = k;
            Some(st)
        }
        _ => {
            c.lit("/")?;
            None
        }
    };
    let code = c.exactly(4, alnum)?;
    c.lit(" ")?;
    let time = clock4(&mut c)?;
    c.lit("/")?;
    Some(Finnair {
        flight,
        event,
        day,
        month,
        year,
        origin,
        destination,
        station,
        code,
        time,
        rest: c.rest(),
    })
}

/// `^(YY)(MM)(DD)([1-7])(hhmmss)\s*$`.
pub(super) fn clock52(s: &str) -> Option<[&str; 5]> {
    let mut c = Cursor::new(s);
    let year = digits(&mut c, 2)?;
    let month = month(&mut c)?;
    let day = day(&mut c)?;
    let weekday = c.exactly(1, |x| matches!(x, '1'..='7'))?;
    let time = c.hhmmss()?;
    c.skip_spaces();
    c.at_end().then_some([year, month, day, weekday, time])
}

/// `(?s)^PSO\d{2},(DD)(hhmm),MESSAGE,\s*(.*?)\s*$`.
pub(super) fn pso(s: &str) -> Option<[&str; 3]> {
    let mut c = Cursor::new(s);
    c.lit("PSO")?;
    digits(&mut c, 2)?;
    c.lit(",")?;
    let day = day(&mut c)?;
    let time = clock4(&mut c)?;
    c.lit(",MESSAGE,")?;
    Some([day, time, c.rest().trim()])
}

/// `C3\S{4}`.
fn air_canada_header<'a>(c: &mut Cursor<'a>) -> Option<&'a str> {
    let start = c.pos();
    c.lit("C3")?;
    c.exactly(4, |x| !x.is_whitespace())?;
    Some(c.since(start))
}

/// `(hhmm)Z ?(.*)$`.
fn air_canada_time(mut c: Cursor<'_>) -> Option<[&str; 2]> {
    let time = clock4(&mut c)?;
    c.lit("Z")?;
    c.eat(" ");
    Some([time, c.rest()])
}

pub(super) struct AirCanadaStatus<'a> {
    pub header: &'a str,
    pub code: &'a str,
    pub flight: &'a str,
    pub day: &'a str,
    pub origin: &'a str,
    pub destination: &'a str,
    pub number: &'a str,
    pub time: &'a str,
    pub rest: &'a str,
}

/// `(?s)^(C3\S{4}) 1(OS[A-Z]FL) ([A-Z]{2}\d{4})/DD/(DD) (org) (dst) (\d{3}) (hhmm)Z ?(.*)$`.
pub(super) fn air_canada_status(s: &str) -> Option<AirCanadaStatus<'_>> {
    let mut c = Cursor::new(s);
    let header = air_canada_header(&mut c)?;
    c.lit(" 1")?;
    let start = c.pos();
    c.lit("OS")?;
    c.exactly(1, upper)?;
    c.lit("FL")?;
    let code = c.since(start);
    c.lit(" ")?;
    let start = c.pos();
    c.exactly(2, upper)?;
    digits(&mut c, 4)?;
    let flight = c.since(start);
    c.lit("/")?;
    day(&mut c)?;
    c.lit("/")?;
    let day = day(&mut c)?;
    c.lit(" ")?;
    let origin = c.exactly(3, upper)?;
    c.lit(" ")?;
    let destination = c.exactly(3, upper)?;
    c.lit(" ")?;
    let number = digits(&mut c, 3)?;
    c.lit(" ")?;
    let [time, rest] = air_canada_time(c)?;
    Some(AirCanadaStatus {
        header,
        code,
        flight,
        day,
        origin,
        destination,
        number,
        time,
        rest,
    })
}

/// `(?s)^(C3\S{4}) 1APUOF (\d{3}) (hhmm)Z ?(.*)$`: header, number, time and the rest.
pub(super) fn air_canada_apu_off(s: &str) -> Option<[&str; 4]> {
    let mut c = Cursor::new(s);
    let header = air_canada_header(&mut c)?;
    c.lit(" 1APUOF ")?;
    let number = digits(&mut c, 3)?;
    c.lit(" ")?;
    let [time, rest] = air_canada_time(c)?;
    Some([header, number, time, rest])
}
