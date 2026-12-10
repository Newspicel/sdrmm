//! The gate layouts, read by hand: each function matches what one of xng's patterns matches,
//! leftmost first, and returns its groups.

use crate::acars::scan::{Cursor, alnum, boundary, decimal, search, upper};

const ANY: usize = usize::MAX;

/// A flight, its day when written, and its route.
pub(super) struct Route<'a> {
    pub flight: &'a str,
    pub day: Option<&'a str>,
    pub departure: &'a str,
    pub arrival: &'a str,
}

/// A United gate line: the gate, its status and when it frees up.
pub(super) struct UnitedGate<'a> {
    pub gate: &'a str,
    pub status: Option<&'a str>,
    pub time: Option<&'a str>,
}

/// A Republic `ARRIVAL GATE` line.
pub(super) struct Republic<'a> {
    pub flight: &'a str,
    pub departure: &'a str,
    pub arrival: &'a str,
    pub eta: &'a str,
    pub gate: &'a str,
}

/// A clearance's departure gate: callsign, origin, gate and destination.
pub(super) struct Clearance<'a> {
    pub callsign: &'a str,
    pub departure: &'a str,
    pub gate: &'a str,
    pub arrival: &'a str,
}

/// The text from `from` up to `to`.
fn between<'a>(from: Cursor<'a>, to: Cursor<'a>) -> &'a str {
    &from.rest()[..to.pos() - from.pos()]
}

fn blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

fn ascii_letter(c: char) -> bool {
    c.is_ascii_alphabetic()
}

/// `\s*$`.
fn ends(mut c: Cursor<'_>) -> bool {
    c.skip_spaces();
    c.at_end()
}

/// `(?:\s|$)`.
fn space_or_end(c: Cursor<'_>) -> bool {
    c.peek().is_none_or(char::is_whitespace)
}

/// `(?:a|b|...)?` and then `then`: after each of `options` that is there, in order, and
/// last after none of them, as a regex tries an optional alternation.
fn optional<'a, T>(
    start: Cursor<'a>,
    options: &[fn(&mut Cursor<'_>) -> Option<()>],
    then: impl Fn(Cursor<'a>) -> Option<T>,
) -> Option<T> {
    options
        .iter()
        .find_map(|option| {
            let mut c = start;
            option(&mut c)?;
            then(c)
        })
        .or_else(|| then(start))
}

/// `[A-Z]{0,3}\d{1,max_digits}[A-Z]?` and then `then`, with the last letter first and without it
/// when `then` fails after it.
fn gate_token<'a, T>(
    start: Cursor<'a>,
    max_digits: usize,
    then: impl Fn(Cursor<'a>, &'a str) -> Option<T>,
) -> Option<T> {
    let mut c = start;
    c.run(0, 3, upper);
    c.run(1, max_digits, decimal)?;
    let mut lettered = c;
    if lettered.exactly(1, upper).is_some()
        && let Some(t) = then(lettered, between(start, lettered))
    {
        return Some(t);
    }
    then(c, between(start, c))
}

/// A gate as airlines write it (4, D21, D43A, SEC9): `[A-Z]{0,3}\d{1,4}[A-Z]?`.
fn gate<'a, T>(start: Cursor<'a>, then: impl Fn(Cursor<'a>, &'a str) -> Option<T>) -> Option<T> {
    gate_token(start, 4, then)
}

/// A gate that ends the line, `<gate>\s*$`.
fn last_gate(c: Cursor<'_>) -> Option<&str> {
    gate(c, |c, g| ends(c).then_some(g))
}

/// `^<head>\s+<gate>\s*$`.
fn spaced_gate_line<'a>(l: &'a str, head: &str) -> Option<&'a str> {
    let mut c = Cursor::new(l);
    c.lit(head)?;
    c.spaces()?;
    last_gate(c)
}

/// `^<head>\s*<gate>\s*$`.
fn gate_line<'a>(l: &'a str, head: &str) -> Option<&'a str> {
    let mut c = Cursor::new(l);
    c.lit(head)?;
    c.skip_spaces();
    last_gate(c)
}

/// `^<head>\s+<gate>(?:\s|$)`.
fn gate_word<'a>(l: &'a str, head: &str) -> Option<&'a str> {
    let mut c = Cursor::new(l);
    c.lit(head)?;
    c.spaces()?;
    gate(c, |c, g| space_or_end(c).then_some(g))
}

/// `<code>\d{1,4}`, as written.
fn coded_flight<'a>(c: &mut Cursor<'a>, code: &str) -> Option<&'a str> {
    let start = *c;
    let mut k = *c;
    k.lit(code)?;
    k.run(1, 4, decimal)?;
    *c = k;
    Some(between(start, k))
}

/// `[A-Z0-9]{2}\d{1,4}`.
fn airline_flight<'a>(c: &mut Cursor<'a>) -> Option<&'a str> {
    let start = *c;
    let mut k = *c;
    k.exactly(2, alnum)?;
    k.run(1, 4, decimal)?;
    *c = k;
    Some(between(start, k))
}

/// `\d{2}` fields joined by colons.
fn clock<'a>(c: &mut Cursor<'a>, fields: usize) -> Option<&'a str> {
    let start = *c;
    let mut k = *c;
    k.exactly(2, decimal)?;
    for _ in 1..fields {
        k.lit(":")?;
        k.exactly(2, decimal)?;
    }
    *c = k;
    Some(between(start, k))
}

/// `^[A-Z0-9~.]+?\s*GATE (ASSIGN|CHANGE)\b`: `ASSIGN` or `CHANGE`.
pub(super) fn united_header(l: &str) -> Option<&str> {
    let header = l
        .bytes()
        .take_while(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || matches!(b, b'~' | b'.'))
        .count();
    search(l, |mut c| {
        if c.pos() == 0 || c.pos() > header {
            return None;
        }
        c.skip_spaces();
        c.lit("GATE ")?;
        let kind = c.one_of(&["ASSIGN", "CHANGE"])?;
        c.at_boundary().then_some(kind)
    })
}

/// `^([A-Z]{2}\d{1,4})/(\d{2})\s+([A-Z0-9]{4})\s+([A-Z0-9]{4})\b`.
pub(super) fn united_flight(l: &str) -> Option<Route<'_>> {
    let mut c = Cursor::new(l);
    let start = c;
    c.exactly(2, upper)?;
    c.run(1, 4, decimal)?;
    let flight = between(start, c);
    c.lit("/")?;
    let day = c.exactly(2, decimal)?;
    c.spaces()?;
    let departure = c.exactly(4, alnum)?;
    c.spaces()?;
    let arrival = c.exactly(4, alnum)?;
    c.at_boundary().then_some(Route {
        flight,
        day: Some(day),
        departure,
        arrival,
    })
}

/// `^SENT:\s*(\d{2}:\d{2}:\d{2})Z`.
pub(super) fn united_sent(l: &str) -> Option<&str> {
    let mut c = Cursor::new(l);
    c.lit("SENT:")?;
    c.skip_spaces();
    let time = clock(&mut c, 3)?;
    c.lit("Z")?;
    Some(time)
}

/// `^GATE\s+([A-Z]{0,3}\d+[A-Z]?)(?:\s+([A-Z]+)(?:\s+(\d{2}:\d{2}))?)?$`.
pub(super) fn united_gate(l: &str) -> Option<UnitedGate<'_>> {
    let mut c = Cursor::new(l);
    c.lit("GATE")?;
    c.spaces()?;
    gate_token(c, ANY, |c, gate| {
        let mut status = c;
        if status.spaces().is_some()
            && let Some(word) = status.run(1, ANY, upper)
        {
            let mut timed = status;
            if timed.spaces().is_some()
                && let Some(time) = clock(&mut timed, 2)
                && timed.at_end()
            {
                return Some(UnitedGate {
                    gate,
                    status: Some(word),
                    time: Some(time),
                });
            }
            if status.at_end() {
                return Some(UnitedGate {
                    gate,
                    status: Some(word),
                    time: None,
                });
            }
        }
        c.at_end().then_some(UnitedGate {
            gate,
            status: None,
            time: None,
        })
    })
}

/// `^EON\s+(\d{4})Z`.
pub(super) fn united_eon(l: &str) -> Option<&str> {
    let mut c = Cursor::new(l);
    c.lit("EON")?;
    c.spaces()?;
    let time = c.exactly(4, decimal)?;
    c.lit("Z")?;
    Some(time)
}

/// `^<head>\s+(\d{3}\.\d{1,3})`, for `RAMP FREQ` and `OPS FREQ`.
pub(super) fn united_frequency<'a>(l: &'a str, head: &str) -> Option<&'a str> {
    let mut c = Cursor::new(l);
    c.lit(head)?;
    c.spaces()?;
    let start = c;
    c.exactly(3, decimal)?;
    c.lit(".")?;
    c.run(1, 3, decimal)?;
    Some(between(start, c))
}

/// `^GROUND PWR AVAIL -(YES|NO)-`: whether it is `YES`.
pub(super) fn united_power(l: &str) -> Option<bool> {
    let mut c = Cursor::new(l);
    c.lit("GROUND PWR AVAIL -")?;
    let answer = c.one_of(&["YES", "NO"])?;
    c.lit("-")?;
    Some(answer == "YES")
}

/// `^IS (\d{2}:\d{2})$`.
pub(super) fn united_ground_time(l: &str) -> Option<&str> {
    let mut c = Cursor::new(l);
    c.lit("IS ")?;
    let time = clock(&mut c, 2)?;
    c.at_end().then_some(time)
}

/// `\b([A-Z0-9]{2}\d{1,4})\s+([A-Z]{3})\s+([A-Z]{3})\s+ETA\s*=\s*(\d{4})\s+GATE\s*=\s*([A-Z]{0,3}\d+[A-Z]?)\b`
/// anywhere in the text.
pub(super) fn republic_line(text: &str) -> Option<Republic<'_>> {
    search(text, |mut c| {
        if !c.at_boundary() {
            return None;
        }
        let flight = airline_flight(&mut c)?;
        c.spaces()?;
        let departure = c.exactly(3, upper)?;
        c.spaces()?;
        let arrival = c.exactly(3, upper)?;
        c.spaces()?;
        c.lit("ETA")?;
        c.skip_spaces();
        c.lit("=")?;
        c.skip_spaces();
        let eta = c.exactly(4, decimal)?;
        c.spaces()?;
        c.lit("GATE")?;
        c.skip_spaces();
        c.lit("=")?;
        c.skip_spaces();
        let gate = gate_token(c, ANY, |c, g| c.at_boundary().then_some(g))?;
        Some(Republic {
            flight,
            departure,
            arrival,
            eta,
            gate,
        })
    })
}

/// `(?m)(?:^|ARR GATE INFO)[ \t]*([A-Z]{3}) ARRIVAL GATE[ \t]+([A-Z]{0,3}\d+[A-Z]?)[ \t\r]*$`
/// anywhere in the text: the airport and the gate.
pub(super) fn skywest_line(text: &str) -> Option<(&str, &str)> {
    search(text, |c| {
        let line_start = text[..c.pos()]
            .chars()
            .next_back()
            .is_none_or(|p| p == '\n');
        if line_start && let Some(m) = skywest_rest(c) {
            return Some(m);
        }
        let mut c = c;
        c.lit("ARR GATE INFO")?;
        skywest_rest(c)
    })
}

fn skywest_rest(mut c: Cursor<'_>) -> Option<(&str, &str)> {
    c.run(0, ANY, blank);
    let airport = c.exactly(3, upper)?;
    c.lit(" ARRIVAL GATE")?;
    c.run(1, ANY, blank)?;
    gate_token(c, ANY, |mut c, g| {
        c.run(0, ANY, |ch| matches!(ch, ' ' | '\t' | '\r'));
        c.peek().is_none_or(|n| n == '\n').then_some((airport, g))
    })
}

fn two_letters(c: &mut Cursor<'_>) -> Option<()> {
    c.exactly(2, upper).map(drop)
}

fn letter_digit(c: &mut Cursor<'_>) -> Option<()> {
    c.exactly(1, upper)?;
    c.exactly(1, decimal).map(drop)
}

fn digit_letter(c: &mut Cursor<'_>) -> Option<()> {
    c.exactly(1, decimal)?;
    c.exactly(1, upper).map(drop)
}

fn dash_prefix(c: &mut Cursor<'_>) -> Option<()> {
    c.lit("-")?;
    c.skip_spaces();
    Some(())
}

/// `[A-Z0-9]{9}[~.]\d`, a header such as `QUDFWXAAA.1`.
fn header_prefix(c: &mut Cursor<'_>) -> Option<()> {
    c.exactly(9, alnum)?;
    c.one_of(&["~", "."])?;
    c.exactly(1, decimal).map(drop)
}

/// `^(?:-\s*|[A-Z0-9]{9}[~.]\d)?FLT\s+(?:[A-Z]{2}|[A-Z]\d|\d[A-Z])?(\d{1,4})(?:/(\d{2}))?\s+([A-Z]{3})-([A-Z]{3})`:
/// the route and where it ends.
pub(super) fn route_line(l: &str) -> Option<(Route<'_>, usize)> {
    optional(Cursor::new(l), &[dash_prefix, header_prefix], |mut c| {
        c.lit("FLT")?;
        c.spaces()?;
        optional(c, &[two_letters, letter_digit, digit_letter], route_number)
    })
}

fn route_number(mut c: Cursor<'_>) -> Option<(Route<'_>, usize)> {
    let flight = c.run(1, 4, decimal)?;
    let mut dated = c;
    let day = dated.lit("/").and_then(|()| dated.exactly(2, decimal));
    if day.is_some() {
        c = dated;
    }
    c.spaces()?;
    let departure = c.exactly(3, upper)?;
    c.lit("-")?;
    let arrival = c.exactly(3, upper)?;
    let route = Route {
        flight,
        day,
        departure,
        arrival,
    };
    Some((route, c.pos()))
}

/// `GATE\s+<gate>(?:\s|$)` anywhere in the text.
pub(super) fn inline_gate(text: &str) -> Option<&str> {
    search(text, |mut c| {
        c.lit("GATE")?;
        c.spaces()?;
        gate(c, |c, g| space_or_end(c).then_some(g))
    })
}

/// `^GATE\s+<gate>(?:\s|PCA|$)`.
pub(super) fn leading_gate(l: &str) -> Option<&str> {
    let mut c = Cursor::new(l);
    c.lit("GATE")?;
    c.spaces()?;
    gate(c, |c, g| {
        (space_or_end(c) || c.rest().starts_with("PCA")).then_some(g)
    })
}

/// `^NEW ARRIVAL GATE NBR IS\s+<gate>\s*$`.
pub(super) fn new_arrival(l: &str) -> Option<&str> {
    spaced_gate_line(l, "NEW ARRIVAL GATE NBR IS")
}

/// `^FLT\s+\d{1,4}\s+ARRIVING\s+([A-Z]{3})\b`.
pub(super) fn envoy_arriving(l: &str) -> Option<&str> {
    let mut c = Cursor::new(l);
    c.lit("FLT")?;
    c.spaces()?;
    c.run(1, 4, decimal)?;
    c.spaces()?;
    c.lit("ARRIVING")?;
    c.spaces()?;
    let airport = c.exactly(3, upper)?;
    c.at_boundary().then_some(airport)
}

/// `^ARRIVAL GATE\s+<gate>(?:\s|$)`.
pub(super) fn envoy_gate(l: &str) -> Option<&str> {
    gate_word(l, "ARRIVAL GATE")
}

/// `^FLT\s+(\d{1,4})\s+([A-Z]{3})\s+GATE\s+<gate>\s*$`: flight, airport, gate.
pub(super) fn flight_airport_gate(l: &str) -> Option<(&str, &str, &str)> {
    let mut c = Cursor::new(l);
    c.lit("FLT")?;
    c.spaces()?;
    let flight = c.run(1, 4, decimal)?;
    c.spaces()?;
    let airport = c.exactly(3, upper)?;
    c.spaces()?;
    c.lit("GATE")?;
    c.spaces()?;
    Some((flight, airport, last_gate(c)?))
}

/// `^(\d{1,4})\s+ARR GATE\s+<gate>\s*$`: flight and gate.
pub(super) fn hawaiian_arr(l: &str) -> Option<(&str, &str)> {
    let mut c = Cursor::new(l);
    let flight = c.run(1, 4, decimal)?;
    c.spaces()?;
    c.lit("ARR GATE")?;
    c.spaces()?;
    Some((flight, last_gate(c)?))
}

/// `^(HA\d{1,4})\s+AT GATE\s+<gate>\s*$`: flight and gate.
pub(super) fn hawaiian_at_gate(l: &str) -> Option<(&str, &str)> {
    let mut c = Cursor::new(l);
    let flight = coded_flight(&mut c, "HA")?;
    c.spaces()?;
    c.lit("AT GATE")?;
    c.spaces()?;
    Some((flight, last_gate(c)?))
}

/// `^INR,\d{6}\b`.
pub(super) fn is_jetblue_inr(l: &str) -> bool {
    let mut c = Cursor::new(l);
    c.lit("INR,").is_some() && c.exactly(6, decimal).is_some() && c.at_boundary()
}

/// `GATE:\s*<gate>\s*$` anywhere in the line.
pub(super) fn jetblue_gate(l: &str) -> Option<&str> {
    search(l, |mut c| {
        c.lit("GATE:")?;
        c.skip_spaces();
        last_gate(c)
    })
}

/// `^ARRIVAL GATE THIS FLT:\s*<gate>\s*$`.
pub(super) fn jetstar(l: &str) -> Option<&str> {
    gate_line(l, "ARRIVAL GATE THIS FLT:")
}

/// `^GATE CHANGE IN ([A-Z]{3})$`.
pub(super) fn alaska_change(l: &str) -> Option<&str> {
    let mut c = Cursor::new(l);
    c.lit("GATE CHANGE IN ")?;
    let airport = c.exactly(3, upper)?;
    c.at_end().then_some(airport)
}

/// `^(AS\d{1,4})$`.
pub(super) fn alaska_flight(l: &str) -> Option<&str> {
    let mut c = Cursor::new(l);
    let flight = coded_flight(&mut c, "AS")?;
    c.at_end().then_some(flight)
}

/// `^NEW GATE:\s*<gate>\s*$`.
pub(super) fn new_gate(l: &str) -> Option<&str> {
    gate_line(l, "NEW GATE:")
}

/// `^FROM ([A-Z]{3}) OPS$`.
pub(super) fn frontier_from(l: &str) -> Option<&str> {
    let mut c = Cursor::new(l);
    c.lit("FROM ")?;
    let airport = c.exactly(3, upper)?;
    c.lit(" OPS")?;
    c.at_end().then_some(airport)
}

/// `^GATE\s+<gate>$`.
pub(super) fn frontier_gate(l: &str) -> Option<&str> {
    let mut c = Cursor::new(l);
    c.lit("GATE")?;
    c.spaces()?;
    gate(c, |c, g| c.at_end().then_some(g))
}

/// `^([A-Z0-9]{2,8})\s*-([A-Z]{4})-GATE\s+<gate>-([A-Z]{4})\b`.
pub(super) fn pdc(l: &str) -> Option<Clearance<'_>> {
    let mut c = Cursor::new(l);
    let callsign = c.run(2, 8, alnum)?;
    c.skip_spaces();
    c.lit("-")?;
    let departure = c.exactly(4, upper)?;
    c.lit("-GATE")?;
    c.spaces()?;
    gate(c, |mut c, gate| {
        c.lit("-")?;
        let arrival = c.exactly(4, upper)?;
        c.at_boundary().then_some(Clearance {
            callsign,
            departure,
            gate,
            arrival,
        })
    })
}

/// `^/ACKFLT GATE\s+<gate>\s*$`.
pub(super) fn psa_ack(l: &str) -> Option<&str> {
    spaced_gate_line(l, "/ACKFLT GATE")
}

/// `^FLIGHT:\s*(\d{1,4})/\d{2}[A-Za-z]{3}\d{2}/([A-Z]{3})/([A-Z]{3})`: flight and route.
pub(super) fn jazz_flight(l: &str) -> Option<(&str, &str, &str)> {
    let mut c = Cursor::new(l);
    c.lit("FLIGHT:")?;
    c.skip_spaces();
    let flight = c.run(1, 4, decimal)?;
    c.lit("/")?;
    c.exactly(2, decimal)?;
    c.exactly(3, ascii_letter)?;
    c.exactly(2, decimal)?;
    c.lit("/")?;
    let departure = c.exactly(3, upper)?;
    c.lit("/")?;
    let arrival = c.exactly(3, upper)?;
    Some((flight, departure, arrival))
}

/// `^PLANNED ARRIVAL GATE IS\s+<gate>\s*$`.
pub(super) fn jazz_planned(l: &str) -> Option<&str> {
    spaced_gate_line(l, "PLANNED ARRIVAL GATE IS")
}

/// `^([A-Z0-9]{2}\d{1,4})/(\d{2}) [A-Za-z]{3} ([A-Z]{3})-([A-Z]{3})\b`.
pub(super) fn jetstar_route(l: &str) -> Option<Route<'_>> {
    let mut c = Cursor::new(l);
    let flight = airline_flight(&mut c)?;
    c.lit("/")?;
    let day = c.exactly(2, decimal)?;
    c.lit(" ")?;
    c.exactly(3, ascii_letter)?;
    c.lit(" ")?;
    let departure = c.exactly(3, upper)?;
    c.lit("-")?;
    let arrival = c.exactly(3, upper)?;
    c.at_boundary().then_some(Route {
        flight,
        day: Some(day),
        departure,
        arrival,
    })
}

fn encore_prefix(c: &mut Cursor<'_>) -> Option<()> {
    c.lit("FTX")?;
    c.exactly(2, decimal)?;
    c.lit(",")
}

/// `^(?:FTX\d{2},)?WS\s+(\d{1,4})\s+([A-Z]{3})-([A-Z]{3})\b`.
pub(super) fn westjet_route(l: &str) -> Option<Route<'_>> {
    optional(Cursor::new(l), &[encore_prefix], |mut c| {
        c.lit("WS")?;
        c.spaces()?;
        let flight = c.run(1, 4, decimal)?;
        c.spaces()?;
        let departure = c.exactly(3, upper)?;
        c.lit("-")?;
        let arrival = c.exactly(3, upper)?;
        c.at_boundary().then_some(Route {
            flight,
            day: None,
            departure,
            arrival,
        })
    })
}

/// `^([A-Z]{3}) GATE\s+<gate>/OPS`: airport and gate.
pub(super) fn westjet_gate(l: &str) -> Option<(&str, &str)> {
    let mut c = Cursor::new(l);
    let airport = c.exactly(3, upper)?;
    c.lit(" GATE")?;
    c.spaces()?;
    gate(c, |mut c, g| c.lit("/OPS").map(|()| (airport, g)))
}

/// `^ARR GATE IS NOW\s+<gate>/OPS`.
pub(super) fn westjet_arr_gate(l: &str) -> Option<&str> {
    let mut c = Cursor::new(l);
    c.lit("ARR GATE IS NOW")?;
    c.spaces()?;
    gate(c, |mut c, g| c.lit("/OPS").map(|()| g))
}

/// `^([A-Z0-9]{2}\d{1,4}) ARR:([A-Z]{4})$`: flight and airport.
pub(super) fn arr_icao_line(l: &str) -> Option<(&str, &str)> {
    let mut c = Cursor::new(l);
    let flight = airline_flight(&mut c)?;
    c.lit(" ARR:")?;
    let airport = c.exactly(4, upper)?;
    c.at_end().then_some((flight, airport))
}

/// `^GATE:\s*<gate>\s*$`.
pub(super) fn colon_gate(l: &str) -> Option<&str> {
    gate_line(l, "GATE:")
}

/// `^PPOS:\s*<gate>\s*$`.
pub(super) fn latam_ppos(l: &str) -> Option<&str> {
    gate_line(l, "PPOS:")
}

/// `^ARR ([A-Z]{3}) GTE\s+<gate>\s*$`: airport and gate.
pub(super) fn delta_arr(l: &str) -> Option<(&str, &str)> {
    let mut c = Cursor::new(l);
    c.lit("ARR ")?;
    let airport = c.exactly(3, upper)?;
    c.lit(" GTE")?;
    c.spaces()?;
    Some((airport, last_gate(c)?))
}

/// `^(VA\d{1,4}), (?:ARR )?BAY:\s*<gate>\s*$`: flight and bay.
pub(super) fn virgin_bay(l: &str) -> Option<(&str, &str)> {
    let mut c = Cursor::new(l);
    let flight = coded_flight(&mut c, "VA")?;
    c.lit(", ")?;
    c.eat("ARR ");
    c.lit("BAY:")?;
    c.skip_spaces();
    Some((flight, last_gate(c)?))
}

/// `^- EXPECTED PARKING POSITION:\s*<gate>\s*$`.
pub(super) fn turkish_park(l: &str) -> Option<&str> {
    gate_line(l, "- EXPECTED PARKING POSITION:")
}

/// `^ARRIVING STAND\s+<gate>(?:\s|$)`.
pub(super) fn finnair_stand(l: &str) -> Option<&str> {
    gate_word(l, "ARRIVING STAND")
}

/// `^(AY\d{1,4})\s+\d{2}[A-Z]{3}\d{2}$`.
pub(super) fn finnair_flight(l: &str) -> Option<&str> {
    let mut c = Cursor::new(l);
    let flight = coded_flight(&mut c, "AY")?;
    c.spaces()?;
    c.exactly(2, decimal)?;
    c.exactly(3, upper)?;
    c.exactly(2, decimal)?;
    c.at_end().then_some(flight)
}

/// `^PARKING (?:PRE)?ASSIGNED:\s*<gate>\s*$`.
pub(super) fn parking_assigned(l: &str) -> Option<&str> {
    let mut c = Cursor::new(l);
    c.lit("PARKING ")?;
    c.eat("PRE");
    c.lit("ASSIGNED:")?;
    c.skip_spaces();
    last_gate(c)
}

/// `^ARRIVAL-\s+[A-Z0-9]{5}\s+(BA\d{1,4})[A-Z]?\b`.
pub(super) fn ba_arrival(l: &str) -> Option<&str> {
    let mut c = Cursor::new(l);
    c.lit("ARRIVAL-")?;
    c.spaces()?;
    c.exactly(5, alnum)?;
    c.spaces()?;
    let flight = coded_flight(&mut c, "BA")?;
    let mut lettered = c;
    let suffixed = lettered.exactly(1, upper).is_some() && lettered.at_boundary();
    (suffixed || c.at_boundary()).then_some(flight)
}

/// `^STAND\s+<gate>(?:\s|$)`.
pub(super) fn ba_stand(l: &str) -> Option<&str> {
    gate_word(l, "STAND")
}

/// `^<head>([A-Z]{3})/[0-9:]+Z/GTE\s+<gate>\s*$`, for Jazz `DEP ` and `ARR `: airport and
/// gate.
pub(super) fn jazz_leg<'a>(l: &'a str, head: &str) -> Option<(&'a str, &'a str)> {
    let mut c = Cursor::new(l);
    c.lit(head)?;
    let airport = c.exactly(3, upper)?;
    c.lit("/")?;
    c.run(1, ANY, |ch| ch.is_ascii_digit() || ch == ':')?;
    c.lit("Z/GTE")?;
    c.spaces()?;
    Some((airport, last_gate(c)?))
}

/// `^(AY\d{1,4})\s+\d{2}[A-Z]{3}\s+([A-Z]{3})\s+STD\d{4}\s+(?:ETD\d{4}\s+)?BOARD\s+\d{4}\s+GATE\s+<gate>(?:\s|$)`:
/// flight, airport and gate.
pub(super) fn finnair_board(l: &str) -> Option<(&str, &str, &str)> {
    let mut c = Cursor::new(l);
    let flight = coded_flight(&mut c, "AY")?;
    c.spaces()?;
    c.exactly(2, decimal)?;
    c.exactly(3, upper)?;
    c.spaces()?;
    let airport = c.exactly(3, upper)?;
    c.spaces()?;
    c.lit("STD")?;
    c.exactly(4, decimal)?;
    c.spaces()?;
    let mut etd = c;
    if etd.lit("ETD").is_some() && etd.exactly(4, decimal).is_some() && etd.spaces().is_some() {
        c = etd;
    }
    c.lit("BOARD")?;
    c.spaces()?;
    c.exactly(4, decimal)?;
    c.spaces()?;
    c.lit("GATE")?;
    c.spaces()?;
    gate(c, |c, g| space_or_end(c).then_some((flight, airport, g)))
}

/// `^FROM:\s*([A-Z]{3}) OPS$`.
pub(super) fn alaska_from(l: &str) -> Option<&str> {
    let mut c = Cursor::new(l);
    c.lit("FROM:")?;
    c.skip_spaces();
    let airport = c.exactly(3, upper)?;
    c.lit(" OPS")?;
    c.at_end().then_some(airport)
}

/// `^ARRIVAL GATE:\s*<gate>\s*$`.
pub(super) fn alaska_arr_gate(l: &str) -> Option<&str> {
    gate_line(l, "ARRIVAL GATE:")
}

/// `^ATT (SK\d{1,4})\s+ETA:\s*\d{4}\s+GATE:\s*<gate>(?:\s|$)`: flight and gate.
pub(super) fn sas(l: &str) -> Option<(&str, &str)> {
    let mut c = Cursor::new(l);
    c.lit("ATT ")?;
    let flight = coded_flight(&mut c, "SK")?;
    c.spaces()?;
    c.lit("ETA:")?;
    c.skip_spaces();
    c.exactly(4, decimal)?;
    c.spaces()?;
    c.lit("GATE:")?;
    c.skip_spaces();
    gate(c, |c, g| space_or_end(c).then_some((flight, g)))
}

/// `^ARR GATE\s+<gate>\s*$`.
pub(super) fn arr_gate_line(l: &str) -> Option<&str> {
    spaced_gate_line(l, "ARR GATE")
}

/// `^ARR POS\s+<gate>\s*$`.
pub(super) fn arr_pos_line(l: &str) -> Option<&str> {
    spaced_gate_line(l, "ARR POS")
}

/// `^([A-Z0-9]{2}\d{1,4}) ([A-Z]{3}) - ([A-Z]{3}) ARR STAND - <gate>\s*$`.
pub(super) fn qatar_stand(l: &str) -> Option<(Route<'_>, &str)> {
    let mut c = Cursor::new(l);
    let flight = airline_flight(&mut c)?;
    c.lit(" ")?;
    let departure = c.exactly(3, upper)?;
    c.lit(" - ")?;
    let arrival = c.exactly(3, upper)?;
    c.lit(" ARR STAND - ")?;
    let route = Route {
        flight,
        day: None,
        departure,
        arrival,
    };
    Some((route, last_gate(c)?))
}

const LOOSE_HEADS: [&str; 7] = [
    "-PKG",
    "ESTIMATED PARK IS",
    "PARK BAY:",
    "ARR GATE IS",
    "YOUR GATE IS",
    "PLANNING GATE",
    "ARR GATE",
];

/// `^(?:-PKG|ESTIMATED PARK IS|PARK BAY:|ARR GATE IS|YOUR GATE IS|PLANNING GATE|ARR GATE)\s*<gate>(?:\s+ASSIGNED)?\s*$`.
pub(super) fn loose_arrival(l: &str) -> Option<&str> {
    LOOSE_HEADS.iter().find_map(|head| {
        let mut c = Cursor::new(l);
        c.lit(head)?;
        c.skip_spaces();
        gate(c, |c, g| {
            let mut assigned = c;
            let with = assigned.spaces().is_some() && assigned.lit("ASSIGNED").is_some();
            (with && ends(assigned) || ends(c)).then_some(g)
        })
    })
}

/// `^P\d{2}AMSKWKL\d{6}`.
pub(super) fn is_klm_header(l: &str) -> bool {
    let mut c = Cursor::new(l);
    c.lit("P").is_some()
        && c.exactly(2, decimal).is_some()
        && c.lit("AMSKWKL").is_some()
        && c.exactly(6, decimal).is_some()
}

/// `^KL\s+(\d{1,4})$`.
pub(super) fn klm_flight(l: &str) -> Option<&str> {
    let mut c = Cursor::new(l);
    c.lit("KL")?;
    c.spaces()?;
    let number = c.run(1, 4, decimal)?;
    c.at_end().then_some(number)
}

/// `^GATE\s+<gate>\s+POS\s+<gate>\s*$`: the gate.
pub(super) fn klm_gate(l: &str) -> Option<&str> {
    let mut c = Cursor::new(l);
    c.lit("GATE")?;
    c.spaces()?;
    gate(c, |mut c, g| {
        c.spaces()?;
        c.lit("POS")?;
        c.spaces()?;
        last_gate(c).map(|_| g)
    })
}

/// `^SPOT NO\s*:\s*<gate>\s*$`.
pub(super) fn korean_spot(l: &str) -> Option<&str> {
    let mut c = Cursor::new(l);
    c.lit("SPOT NO")?;
    c.skip_spaces();
    c.lit(":")?;
    c.skip_spaces();
    last_gate(c)
}

/// `^STAND INFO\s*=\s*<gate>\s*$`.
pub(super) fn aer_lingus_stand(l: &str) -> Option<&str> {
    let mut c = Cursor::new(l);
    c.lit("STAND INFO")?;
    c.skip_spaces();
    c.lit("=")?;
    c.skip_spaces();
    last_gate(c)
}

/// `(?:[\s.]|$)`.
fn space_dot_or_end(c: Cursor<'_>) -> bool {
    c.peek().is_none_or(|n| n.is_whitespace() || n == '.')
}

/// `^GATE\s+<gate>(?:\s+EN\s+([A-Z]{3}))?(?:[\s.]|$)`: the gate and its airport.
pub(super) fn avianca_gate(l: &str) -> Option<(&str, Option<&str>)> {
    let mut c = Cursor::new(l);
    c.lit("GATE")?;
    c.spaces()?;
    gate(c, |c, g| {
        let mut en = c;
        if en.spaces().is_some()
            && en.lit("EN").is_some()
            && en.spaces().is_some()
            && let Some(airport) = en.exactly(3, upper)
            && space_dot_or_end(en)
        {
            return Some((g, Some(airport)));
        }
        space_dot_or_end(c).then_some((g, None))
    })
}

/// `^<gate>\s+PARK EN ([A-Z]{3})\b`: the gate and its airport.
pub(super) fn avianca_park(l: &str) -> Option<(&str, &str)> {
    gate(Cursor::new(l), |mut c, g| {
        c.spaces()?;
        c.lit("PARK EN ")?;
        let airport = c.exactly(3, upper)?;
        c.at_boundary().then_some((g, airport))
    })
}

/// `^GDAY (QF\d{1,4}) BAY\s+<gate>\s*$`: flight and bay.
pub(super) fn qantas_bay(l: &str) -> Option<(&str, &str)> {
    let mut c = Cursor::new(l);
    c.lit("GDAY ")?;
    let flight = coded_flight(&mut c, "QF")?;
    c.lit(" BAY")?;
    c.spaces()?;
    Some((flight, last_gate(c)?))
}

/// `^([A-Z]{3}) ARRIVAL GATE\s+<gate>\s*$`: airport and gate.
pub(super) fn airport_arrival_gate(l: &str) -> Option<(&str, &str)> {
    let mut c = Cursor::new(l);
    let airport = c.exactly(3, upper)?;
    c.lit(" ARRIVAL GATE")?;
    c.spaces()?;
    Some((airport, last_gate(c)?))
}

/// `^GATE ([A-Z])-(\d{1,3}[A-Z]?) ([A-Z]{3})$`: the gate's letter, its number and the airport.
pub(super) fn dashed_airport<'a>(l: &'a str) -> Option<(&'a str, &'a str, &'a str)> {
    let mut c = Cursor::new(l);
    c.lit("GATE ")?;
    let letter = c.exactly(1, upper)?;
    c.lit("-")?;
    let start = c;
    c.run(1, 3, decimal)?;
    let tail = |mut c: Cursor<'a>| {
        let number = between(start, c);
        c.lit(" ")?;
        let airport = c.exactly(3, upper)?;
        c.at_end().then_some((letter, number, airport))
    };
    let mut lettered = c;
    lettered
        .exactly(1, upper)
        .and_then(|_| tail(lettered))
        .or_else(|| tail(c))
}

/// `^GATE\s+<gate>\s*$`.
pub(super) fn plain_gate_line(l: &str) -> Option<&str> {
    spaced_gate_line(l, "GATE")
}

/// `^--GATE ASSIGNMENT\s+([A-Z]{3}) GATE\s+<gate>\s+ASSIGNED`: airport and gate.
pub(super) fn allegiant(l: &str) -> Option<(&str, &str)> {
    let mut c = Cursor::new(l);
    c.lit("--GATE ASSIGNMENT")?;
    c.spaces()?;
    let airport = c.exactly(3, upper)?;
    c.lit(" GATE")?;
    c.spaces()?;
    gate(c, |mut c, g| {
        c.spaces()?;
        c.lit("ASSIGNED").map(|()| (airport, g))
    })
}

/// `^PKN:\S*\s+GATE:\s*<gate>(?:\s|$)`.
pub(super) fn air_nostrum(l: &str) -> Option<&str> {
    let mut c = Cursor::new(l);
    c.lit("PKN:")?;
    c.run(0, ANY, |ch| !ch.is_whitespace());
    c.spaces()?;
    c.lit("GATE:")?;
    c.skip_spaces();
    gate(c, |c, g| space_or_end(c).then_some(g))
}

/// `LLEGADA GATE\s+<gate>\b` anywhere in the line.
pub(super) fn volaris(l: &str) -> Option<&str> {
    search(l, |mut c| {
        c.lit("LLEGADA GATE")?;
        c.spaces()?;
        gate(c, |c, g| c.at_boundary().then_some(g))
    })
}

/// `^([A-Z]{3})/([A-Z]{3}) ETA (\d{4})$`: origin, airport and ETA.
pub(super) fn ita_route(l: &str) -> Option<(&str, &str, &str)> {
    let mut c = Cursor::new(l);
    let origin = c.exactly(3, upper)?;
    c.lit("/")?;
    let airport = c.exactly(3, upper)?;
    c.lit(" ETA ")?;
    let eta = c.exactly(4, decimal)?;
    c.at_end().then_some((origin, airport, eta))
}

/// `^(?:[01]\d|2[0-3])[0-5]\d$`.
pub(super) fn is_hhmm(s: &str) -> bool {
    let mut chars = s.chars();
    let (Some(h1), Some(h2), Some(m1), Some(m2), None) = (
        chars.next(),
        chars.next(),
        chars.next(),
        chars.next(),
        chars.next(),
    ) else {
        return false;
    };
    let hour = matches!(h1, '0' | '1') && decimal(h2) || h1 == '2' && matches!(h2, '0'..='3');
    hour && matches!(m1, '0'..='5') && decimal(m2)
}

/// `^GATE\s+<gate>\s+BAG CLAIM`.
pub(super) fn ita_gate(l: &str) -> Option<&str> {
    let mut c = Cursor::new(l);
    c.lit("GATE")?;
    c.spaces()?;
    gate(c, |mut c, g| {
        c.spaces()?;
        c.lit("BAG CLAIM").map(|()| g)
    })
}

/// `^STAND NO:\s*<gate>\s*$`.
pub(super) fn stand_no(l: &str) -> Option<&str> {
    gate_line(l, "STAND NO:")
}

/// `^HI SIR, MU(\d{1,4}) [A-Z]{3}/([A-Z]{3}), PARK BAY\s+<gate>\b`: flight number, airport and
/// bay.
pub(super) fn china_eastern(l: &str) -> Option<(&str, &str, &str)> {
    let mut c = Cursor::new(l);
    c.lit("HI SIR, MU")?;
    let number = c.run(1, 4, decimal)?;
    c.lit(" ")?;
    c.exactly(3, upper)?;
    c.lit("/")?;
    let airport = c.exactly(3, upper)?;
    c.lit(", PARK BAY")?;
    c.spaces()?;
    gate(c, |c, g| c.at_boundary().then_some((number, airport, g)))
}

/// `^EXPECT GATE:\s*<gate>\(([A-Z]{3})\)`: gate and airport.
pub(super) fn fedex_expect(l: &str) -> Option<(&str, &str)> {
    let mut c = Cursor::new(l);
    c.lit("EXPECT GATE:")?;
    c.skip_spaces();
    gate(c, |mut c, g| {
        c.lit("(")?;
        let airport = c.exactly(3, upper)?;
        c.lit(")").map(|()| (g, airport))
    })
}

/// `^(?:AIRSIDE\s+)?ARRIVAL GATE(?: IS)?:\s*<gate>\s*$`.
pub(super) fn arrival_gate_is(l: &str) -> Option<&str> {
    let mut c = Cursor::new(l);
    let mut airside = c;
    if airside.lit("AIRSIDE").is_some() && airside.spaces().is_some() {
        c = airside;
    }
    c.lit("ARRIVAL GATE")?;
    c.eat(" IS");
    c.lit(":")?;
    c.skip_spaces();
    last_gate(c)
}

/// `^IN-RANGE FROM AA\b`.
pub(super) fn is_in_range_marker(l: &str) -> bool {
    l.starts_with("IN-RANGE FROM AA") && boundary(l, "IN-RANGE FROM AA".len())
}

/// `^[A-Z0-9]{9}[.~]\dARRIVAL GATE\s+<gate>\s*$`.
pub(super) fn header_arr_gate(l: &str) -> Option<&str> {
    let mut c = Cursor::new(l);
    header_prefix(&mut c)?;
    c.lit("ARRIVAL GATE")?;
    c.spaces()?;
    last_gate(c)
}

/// `^ARRIVAL PKG:\s*<gate>\b`.
pub(super) fn air_france_pkg(l: &str) -> Option<&str> {
    let mut c = Cursor::new(l);
    c.lit("ARRIVAL PKG:")?;
    c.skip_spaces();
    gate(c, |c, g| c.at_boundary().then_some(g))
}

const STOP_HEADS: [&str; 13] = [
    "CREW CONNECTING",
    "CONNECTING GATE",
    "NEXT FLT",
    "NEXT FLIGHT",
    "NEXT LEG",
    "NEXT SECTOR",
    "- NEXT FLIGHT",
    "ON STAND-",
    "CREW DEPT",
    "TURN FLT",
    "CREW CONNECTIONS",
    "PAX CONNECTIONS",
    "AC TURN",
];

/// Where a message moves on to other flights: a line starting with one of the
/// [`STOP_HEADS`], `NXM` as a word, or `END` alone.
pub(super) fn is_stop_line(l: &str) -> bool {
    STOP_HEADS.iter().any(|h| l.starts_with(h))
        || (l.starts_with("NXM") && boundary(l, 3))
        || l == "END"
}

/// `^(?:QUNDCULUA|QUHELASAY)`: the United and Finnair headers [`super::parse`] reads or skips.
pub(super) fn is_ra_handled_header(l: &str) -> bool {
    l.starts_with("QUNDCULUA") || l.starts_with("QUHELASAY")
}
