//! The loadsheet layouts, read by hand: each function matches what one of xng's patterns
//! matches, leftmost first.

use std::borrow::Cow;

use super::MONTHS;
use crate::acars::scan::{
    Cursor, after_word, alnum, alt, decimal, digit, greedy, has_word, registration, replace_all,
    search, search_from, start_or_space, upper,
};

const ANY: usize = usize::MAX;
const STATUSES: [&str; 2] = ["FINAL", "PRELIM"];
const KEYWORDS: [&str; 3] = ["LOADSHEET", "LDSHT", "LOAD SHEET"];
const NOT_HEADER_WORDS: [&str; 10] = [
    "LOADSHEET END",
    "AMENDMENTS",
    "WILL FOLLOW",
    "NO FINAL LOADSHEET",
    "AWAITING",
    "CANCELLED",
    "CHECKS PERFORMED",
    "ACCEPT",
    "RCVD",
    "REQUEST",
];
/// Loadsheet keys that look like airport codes on an index or weight line.
const FIELD_KEYS: [&str; 17] = [
    "MAC", "ZFW", "TOW", "LAW", "LDW", "LGW", "DOW", "DOI", "DLI", "TOF", "TIF", "PAX", "TTL",
    "TOB", "CREW", "ULOAD", "UNDLD",
];
const CUT_KEYS: [&str; 14] = [
    "ZFW",
    "TOW",
    "LAW",
    "LDW",
    "LGW",
    "LW",
    "TOF",
    "TIF",
    "TF",
    "BO",
    "DOW",
    "UNDLD",
    "ULOAD",
    "UNDERLOAD",
];
const UNIT_PREFIXES: [&str; 8] = [
    "WEIGHTS IN",
    "WGHTS",
    "WT IN",
    "WTS IN",
    "UOM:",
    "UOM/",
    "UOM ",
    "LOADSHEET -",
];

fn at_word_start(c: Cursor<'_>) -> Option<()> {
    c.at_boundary().then_some(())
}

/// Whether the text goes on with whitespace or ends, a regex `(?:\s|$)`.
fn field_end(c: Cursor<'_>) -> bool {
    c.peek().is_none_or(char::is_whitespace)
}

/// `\s+` and what `part` reads after it, as the place past both.
fn spaced<'a, T>(
    mut c: Cursor<'a>,
    part: impl FnOnce(&mut Cursor<'a>) -> Option<T>,
) -> Option<Cursor<'a>> {
    c.spaces()?;
    part(&mut c)?;
    Some(c)
}

/// `\bLS\s+(?:FINAL|PRELIM)`.
fn ls_status(mut c: Cursor<'_>) -> Option<()> {
    at_word_start(c)?;
    c.lit("LS")?;
    c.spaces()?;
    c.one_of(&STATUSES).map(drop)
}

pub(super) fn has_ls_header(s: &str) -> bool {
    search(s, ls_status).is_some()
}

/// Where the first loadsheet header word starts.
pub(super) fn header_word(s: &str) -> Option<usize> {
    search(s, |c| {
        let r = c.rest();
        let found = r.starts_with("LOADSHEET")
            || r.starts_with("LOAD SHEET")
            || r.starts_with("L O A D S H E E T")
            || ls_status(c).is_some();
        found.then_some(c.pos())
    })
}

/// A line that mentions a loadsheet without starting one.
pub(super) fn not_header(s: &str) -> bool {
    NOT_HEADER_WORDS.iter().any(|w| s.contains(w))
        || search(s, |mut c| {
            c.lit("END ")?;
            c.eat("OF ");
            c.eat("ACARS ");
            c.lit("LOADSHEET")
        })
        .is_some()
        || after_word(s, "ACK", |_| Some(())).is_some()
        || has_word(s, "REQ")
}

/// `\b(FINAL|PRELIM)`.
pub(super) fn status(s: &str) -> Option<&str> {
    search(s, |mut c| {
        at_word_start(c)?;
        c.one_of(&STATUSES)
    })
}

/// `0*(class{1,2})`, the digits handed to `then`.
fn zeros_digits<'a, T>(
    c: Cursor<'a>,
    class: fn(char) -> bool,
    mut then: impl FnMut(Cursor<'a>, &'a str) -> Option<T>,
) -> Option<T> {
    greedy(
        c,
        0,
        ANY,
        |ch| ch == '0',
        |c| {
            let start = c.pos();
            greedy(c, 1, 2, class, |e| then(e, e.since(start)))
        },
    )
}

fn word_digits(c: Cursor<'_>, class: fn(char) -> bool) -> Option<&str> {
    zeros_digits(c, class, |e, d| e.at_boundary().then_some(d))
}

/// `\bED(?:NO?|N0)?\s*0*(\d{1,2})\b`: where it ends, and the edition.
fn edition_at(mut c: Cursor<'_>) -> Option<(usize, &str)> {
    at_word_start(c)?;
    c.lit("ED")?;
    alt(c, &["NO", "N", "N0", ""], |mut c| {
        c.skip_spaces();
        zeros_digits(c, decimal, |e, d| e.at_boundary().then_some((e.pos(), d)))
    })
}

/// `\bEDNO\s+[A-Z0-9-]+/0*([0-9]{1,2})\b`: a reference, then the edition after the slash.
fn edition_ref(s: &str) -> Option<&str> {
    search(s, |mut c| {
        at_word_start(c)?;
        c.lit("EDNO")?;
        c.spaces()?;
        c.run(1, ANY, |ch| alnum(ch) || ch == '-')?;
        c.lit("/")?;
        word_digits(c, digit)
    })
}

/// The edition (`EDNO1`, `ED 02`, `EDNO H040098-KO/02`).
pub(super) fn edition(s: &str) -> Option<&str> {
    search(s, |c| edition_at(c).map(|(_, d)| d)).or_else(|| edition_ref(s))
}

/// The text with each `EDNO1` as a space.
pub(super) fn without_editions(s: &str) -> Cow<'_, str> {
    replace_all(
        s,
        |s, from| search_from(s, from, |c| edition_at(c).map(|(end, _)| (c.pos(), end))),
        " ",
    )
}

/// `\b(\d{2})(JAN|...|DEC)(\d{2})\b`: where it ends, and day, month and year.
fn date_at(mut c: Cursor<'_>) -> Option<(usize, [&str; 3])> {
    at_word_start(c)?;
    let day = c.exactly(2, decimal)?;
    let month = c.one_of(&MONTHS)?;
    let year = c.exactly(2, decimal)?;
    c.at_boundary().then_some((c.pos(), [day, month, year]))
}

pub(super) fn date(s: &str) -> Option<[&str; 3]> {
    search(s, |c| date_at(c).map(|(_, d)| d))
}

/// The text with each `21NOV26` as a space.
pub(super) fn without_dates(s: &str) -> Cow<'_, str> {
    replace_all(
        s,
        |s, from| search_from(s, from, |c| date_at(c).map(|(end, _)| (c.pos(), end))),
        " ",
    )
}

/// `[A-Z0-9]{2}[A-Z]?\d{1,4}[A-Z]?`, then `then`.
fn flight_code<'a, T>(
    mut c: Cursor<'a>,
    mut then: impl FnMut(Cursor<'a>) -> Option<T>,
) -> Option<T> {
    c.exactly(2, alnum)?;
    greedy(c, 0, 1, upper, |c| {
        greedy(c, 1, 4, decimal, |c| greedy(c, 0, 1, upper, &mut then))
    })
}

pub(super) struct FlightLine<'a> {
    pub number: &'a str,
    pub day: Option<&'a str>,
    /// The rest of the line, empty or from a space or `/` on.
    pub rest: &'a str,
}

/// `^(flight)(?:/(\d{1,2}))?((?:[\s/].*)?)$`.
pub(super) fn flight_line(line: &str) -> Option<FlightLine<'_>> {
    flight_code(Cursor::new(line), |c| {
        let number = c.since(0);
        let mut d = c;
        let with_day = d.lit("/").and_then(|()| {
            let start = d.pos();
            greedy(d, 1, 2, decimal, |e| {
                flight_rest(e).map(|rest| (Some(e.since(start)), rest))
            })
        });
        let (day, rest) = with_day.or_else(|| flight_rest(c).map(|rest| (None, rest)))?;
        Some(FlightLine { number, day, rest })
    })
}

fn flight_rest(c: Cursor<'_>) -> Option<&str> {
    let rest = c.rest();
    let mut chars = rest.chars();
    match chars.next() {
        None => Some(rest),
        Some(first)
            if (first.is_whitespace() || first == '/') && !chars.as_str().contains('\n') =>
        {
            Some(rest)
        }
        Some(_) => None,
    }
}

/// `^[A-Z0-9]{2}[A-Z]?\d`.
pub(super) fn has_flight_prefix(s: &str) -> bool {
    let mut c = Cursor::new(s);
    c.exactly(2, alnum).is_some() && greedy(c, 0, 1, upper, |mut c| c.exactly(1, decimal)).is_some()
}

pub(super) struct Route<'a> {
    pub departure: &'a str,
    pub arrival: &'a str,
    pub registration: Option<&'a str>,
    pub crew: Option<&'a str>,
}

/// `LGW AMD VT-ALP 3/15`, `LGW/AMD`, `LGW-AMD`.
pub(super) fn route(line: &str) -> Option<Route<'_>> {
    greedy(Cursor::new(line), 3, 4, upper, |c| {
        let departure = c.since(0);
        let mut k = c;
        if k.spaces().is_none() {
            k.one_of(&["/", "-"])?;
        }
        let start = k.pos();
        greedy(k, 3, 4, upper, |c| {
            let arrival = c.since(start);
            let (registration, crew) = route_tail(c)?;
            Some(Route {
                departure,
                arrival,
                registration,
                crew,
            })
        })
    })
}

/// `LGWAMD VT-ALP 3/15`.
pub(super) fn route_joined(line: &str) -> Option<Route<'_>> {
    let mut c = Cursor::new(line);
    let departure = c.exactly(3, upper)?;
    let arrival = c.exactly(3, upper)?;
    c.spaces()?;
    let start = c.pos();
    registration(c, 6, |c| {
        let registration = Some(c.since(start));
        crew_then_end(c, |crew| Route {
            departure,
            arrival,
            registration,
            crew,
        })
    })
}

/// `(?:\s+(registration))?(?:\s+(crew))?(?:\s|$)`.
fn route_tail(c: Cursor<'_>) -> Option<(Option<&str>, Option<&str>)> {
    let mut k = c;
    let with_registration = k.spaces().and_then(|()| {
        let start = k.pos();
        registration(k, 6, |e| {
            crew_then_end(e, |crew| (Some(e.since(start)), crew))
        })
    });
    with_registration.or_else(|| crew_then_end(c, |crew| (None, crew)))
}

/// `(?:\s+(crew))?(?:\s|$)`, the crew handed to `then`.
fn crew_then_end<'a, T>(c: Cursor<'a>, then: impl FnOnce(Option<&'a str>) -> T) -> Option<T> {
    let mut k = c;
    let with_crew = k.spaces().and_then(|()| {
        let start = k.pos();
        crew(k, |e| field_end(e).then(|| e.since(start)))
    });
    match with_crew {
        Some(crew) => Some(then(Some(crew))),
        None => field_end(c).then(|| then(None)),
    }
}

/// `\d{1,2}/\d{1,2}(?:/\d{1,2})?`, then `then`.
fn crew<'a, T>(c: Cursor<'a>, mut then: impl FnMut(Cursor<'a>) -> Option<T>) -> Option<T> {
    greedy(c, 1, 2, decimal, |mut c| {
        c.lit("/")?;
        greedy(c, 1, 2, decimal, |c| {
            let mut k = c;
            if k.lit("/").is_some()
                && let Some(t) = greedy(k, 1, 2, decimal, &mut then)
            {
                return Some(t);
            }
            then(c)
        })
    })
}

pub(super) struct AcceptCsv<'a> {
    pub departure: &'a str,
    pub arrival: &'a str,
    pub date: &'a str,
    pub time: &'a str,
    pub status: &'a str,
    pub edition: &'a str,
}

/// `,HKJK,OTHH,211126,1401,LOADSHEET FINAL,EDNO 01,ACCEPT`.
pub(super) fn accept_csv(text: &str) -> Option<AcceptCsv<'_>> {
    search(text, |mut c| {
        c.lit(",")?;
        let departure = c.run(3, 4, upper)?;
        c.lit(",")?;
        let arrival = c.run(3, 4, upper)?;
        c.lit(",")?;
        let date = c.exactly(6, digit)?;
        c.lit(",")?;
        let time = c.exactly(4, digit)?;
        c.lit(",LOADSHEET ")?;
        let status = c.one_of(&STATUSES)?;
        c.lit(",EDNO")?;
        c.skip_spaces();
        let edition = c.run(1, ANY, decimal)?;
        c.lit(",ACCEPT")?;
        Some(AcceptCsv {
            departure,
            arrival,
            date,
            time,
            status,
            edition,
        })
    })
}

/// `([A-Z]{2,3}\d{1,4}[A-Z]?),[A-Z]{3,4},`.
pub(super) fn accept_csv_flight(text: &str) -> Option<&str> {
    search(text, |c| {
        let start = c.pos();
        greedy(c, 2, 3, upper, |c| {
            greedy(c, 1, 4, decimal, |c| {
                greedy(c, 0, 1, upper, |mut c| {
                    let flight = c.since(start);
                    c.lit(",")?;
                    c.run(3, 4, upper)?;
                    c.lit(",")?;
                    Some(flight)
                })
            })
        })
    })
}

/// The line without leading spaces, dashes, dots, stars and slashes.
pub(super) fn strip_leading_junk(line: &str) -> &str {
    line.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '-' | '.' | '*' | '/'))
}

/// `^[0-9]{4}Z?$`.
pub(super) fn is_time_token(t: &str) -> bool {
    let b = t.as_bytes();
    (b.len() == 4 || (b.len() == 5 && b[4] == b'Z')) && b[..4].iter().all(u8::is_ascii_digit)
}

/// `^\d{3}$`.
pub(super) fn is_edition_token(t: &str) -> bool {
    t.chars().count() == 3 && t.chars().all(decimal)
}

/// `^(?:LOADSHEET|LOAD SHEET)\s+(flight)\s+REF\b`.
pub(super) fn named_header(rest: &str) -> Option<&str> {
    alt(Cursor::new(rest), &["LOADSHEET", "LOAD SHEET"], |mut c| {
        c.spaces()?;
        let start = c.pos();
        flight_code(c, |mut c| {
            let flight = c.since(start);
            c.spaces()?;
            c.lit("REF")?;
            c.at_boundary().then_some(flight)
        })
    })
}

/// `^(?:FINAL|PRELIM)0*(\d{1,2})\s`.
pub(super) fn final_number(line: &str) -> Option<&str> {
    let mut c = Cursor::new(line);
    c.one_of(&STATUSES)?;
    zeros_digits(c, decimal, |e, d| {
        e.peek().is_some_and(char::is_whitespace).then_some(d)
    })
}

/// The line after a leading `FINAL` or `PRELIM2` and its spaces.
pub(super) fn strip_status_prefix(line: &str) -> &str {
    let mut c = Cursor::new(line);
    if c.one_of(&STATUSES).is_some() {
        c.run(0, ANY, decimal);
        if c.spaces().is_some() {
            return c.rest();
        }
    }
    line
}

/// `AI160/LGW-AMD/21NOV26`: flight, departure, arrival, day, month, year.
pub(super) fn sector_line(line: &str) -> Option<[&str; 6]> {
    let mut c = Cursor::new(line);
    c.exactly(2, alnum)?;
    c.run(1, 4, decimal)?;
    let flight = c.since(0);
    c.lit("/")?;
    let departure = c.exactly(3, upper)?;
    c.lit("-")?;
    let arrival = c.exactly(3, upper)?;
    c.lit("/")?;
    let day = c.exactly(2, decimal)?;
    let month = c.exactly(3, upper)?;
    let year = c.exactly(2, decimal)?;
    c.at_end()
        .then_some([flight, departure, arrival, day, month, year])
}

/// `AI160/VTALP/`: flight and registration.
pub(super) fn registration_line(line: &str) -> Option<(&str, &str)> {
    let mut c = Cursor::new(line);
    c.exactly(2, alnum)?;
    c.run(1, 4, decimal)?;
    let flight = c.since(0);
    c.lit("/")?;
    let start = c.pos();
    c.exactly(2, upper)?;
    c.run(3, 4, alnum)?;
    let registration = c.since(start);
    c.lit("/")?;
    c.at_end().then_some((flight, registration))
}

/// The text after a leading `/21NOV26` and its spaces.
pub(super) fn strip_leading_date(s: &str) -> &str {
    let mut c = Cursor::new(s);
    c.eat("/");
    let dated = c.exactly(2, decimal).is_some()
        && c.exactly(3, upper).is_some()
        && c.exactly(2, decimal).is_some();
    if !dated {
        return s;
    }
    c.skip_spaces();
    c.rest()
}

/// `^FLT\s+([A-Z]{3,4})-0?([A-Z]{3,4})\b`.
pub(super) fn flt_route(line: &str) -> Option<(&str, &str)> {
    let mut c = Cursor::new(line);
    c.lit("FLT")?;
    c.spaces()?;
    let departure = c.run(3, 4, upper)?;
    c.lit("-")?;
    c.eat("0");
    let start = c.pos();
    greedy(c, 3, 4, upper, |e| {
        e.at_boundary().then(|| (departure, e.since(start)))
    })
}

/// `^DTE\s+(\d{4}-\d{2}-\d{2})$`.
pub(super) fn dte(line: &str) -> Option<&str> {
    let mut c = Cursor::new(line);
    c.lit("DTE")?;
    c.spaces()?;
    let start = c.pos();
    c.exactly(4, decimal)?;
    c.lit("-")?;
    c.exactly(2, decimal)?;
    c.lit("-")?;
    c.exactly(2, decimal)?;
    c.at_end().then(|| c.since(start))
}

/// `(\d+)(?:[^\d.]|$)`: the number and where it ends.
fn number(mut c: Cursor<'_>) -> Option<(&str, usize)> {
    let n = c.run(1, ANY, decimal)?;
    let end = c.pos();
    c.peek()
        .is_none_or(|ch| !decimal(ch) && ch != '.')
        .then_some((n, end))
}

/// `:?\s+(\d+)(?:[^\d.]|$)`.
fn amount(mut c: Cursor<'_>) -> Option<(&str, usize)> {
    c.eat(":");
    c.spaces()?;
    number(c)
}

/// `^KEY(?: ACTUAL)?:?\s+(\d+)(?:[^\d.]|$)`: the weight and where it ends.
pub(super) fn weight<'a>(line: &'a str, keys: &[&str]) -> Option<(&'a str, usize)> {
    alt(Cursor::new(line), keys, |c| {
        alt(c, &[" ACTUAL", ""], amount)
    })
}

/// `^KEY:?\s+(\d+)(?:[^\d.]|$)`.
pub(super) fn keyed_amount<'a>(line: &'a str, keys: &[&str]) -> Option<&'a str> {
    alt(Cursor::new(line), keys, amount).map(|(n, _)| n)
}

/// `(?:^|\s)(?:UNDLD|ULOAD|UNDERLOAD):?\s+(\d+)(?:[^\d.]|$)`.
pub(super) fn underload(line: &str) -> Option<&str> {
    search(line, |c| {
        start_or_space(c, |c| alt(c, &["UNDLD", "ULOAD", "UNDERLOAD"], amount))
    })
    .map(|(n, _)| n)
}

/// `(?:^|\s)KEY\s+(\d+)`, or `\s*` when `tight`, then `(?:[^\d.]|$)`.
pub(super) fn spaced_amount<'a>(line: &'a str, key: &str, tight: bool) -> Option<&'a str> {
    search(line, |c| {
        start_or_space(c, |mut c| {
            c.lit(key)?;
            if tight {
                c.skip_spaces();
            } else {
                c.spaces()?;
            }
            number(c)
        })
    })
    .map(|(n, _)| n)
}

/// `^TOB\s+(\d+)(?:[^\d.]|$)`.
pub(super) fn tob(line: &str) -> Option<&str> {
    let mut c = Cursor::new(line);
    c.lit("TOB")?;
    c.spaces()?;
    number(c).map(|(n, _)| n)
}

/// A bare weight that ends the line: key and digits.
pub(super) fn cut_weight(line: &str) -> Option<(&'static str, &str)> {
    CUT_KEYS.iter().find_map(|key| {
        let mut c = Cursor::new(line);
        c.lit(key)?;
        alt(c, &[" ACTUAL", ""], |mut c| {
            c.eat(":");
            c.spaces()?;
            let digits = c.run(1, ANY, digit)?;
            c.at_end().then_some((*key, digits))
        })
    })
}

/// `\bM(?:AX)?\s*(\d+)`.
pub(super) fn max_before(line: &str) -> Option<&str> {
    search(line, |mut c| {
        at_word_start(c)?;
        c.lit("M")?;
        alt(c, &["AX", ""], |mut c| {
            c.skip_spaces();
            c.run(1, ANY, decimal)
        })
    })
}

/// `(?i)(?:^|[^.,0-9])([0-9]+)\s+(?:Op\.\s+)?Max\b`.
pub(super) fn max_after(rest: &str) -> Option<&str> {
    search(rest, |c| {
        if c.pos() == 0
            && let Some(n) = max_after_number(c)
        {
            return Some(n);
        }
        let mut k = c;
        k.exactly(1, |ch| !matches!(ch, '.' | ',' | '0'..='9'))?;
        max_after_number(k)
    })
}

fn max_after_number(mut c: Cursor<'_>) -> Option<&str> {
    let n = c.run(1, ANY, digit)?;
    c.spaces()?;
    let mut k = c;
    if lit_ignore_case(&mut k, "OP.") && k.spaces().is_some() && max_word(k) {
        return Some(n);
    }
    max_word(c).then_some(n)
}

/// `(?i)Max\b`.
fn max_word(mut c: Cursor<'_>) -> bool {
    lit_ignore_case(&mut c, "MAX") && c.at_boundary()
}

/// An ASCII `word` in any case, consumed.
fn lit_ignore_case(c: &mut Cursor<'_>, word: &str) -> bool {
    let Some(head) = c.rest().get(..word.len()) else {
        return false;
    };
    head.eq_ignore_ascii_case(word) && c.lit(head).is_some()
}

pub(super) fn is_field_key(s: &str) -> bool {
    FIELD_KEYS.contains(&s)
}

/// `[\s\d]L$`: the limiting weight mark.
pub(super) fn limit_mark(line: &str) -> bool {
    let mut back = line.chars().rev();
    back.next() == Some('L') && back.next().is_some_and(|c| c.is_whitespace() || decimal(c))
}

/// `^(?:ZFW|TOW)(?: ACTUAL)?:?\s+\d`: the weights have begun.
pub(super) fn weight_start(line: &str) -> bool {
    alt(Cursor::new(line), &["ZFW", "TOW"], |c| {
        alt(c, &[" ACTUAL", ""], |mut c| {
            c.eat(":");
            c.spaces()?;
            c.exactly(1, decimal)
        })
    })
    .is_some()
}

/// `^CREW\s+(crew)\b`.
pub(super) fn crew_line(line: &str) -> Option<&str> {
    let mut c = Cursor::new(line);
    c.lit("CREW")?;
    c.spaces()?;
    let start = c.pos();
    crew(c, |e| e.at_boundary().then(|| e.since(start)))
}

/// `^TYPE\s+([A-Z0-9-]{3,10})$`.
pub(super) fn aircraft_type(line: &str) -> Option<&str> {
    let mut c = Cursor::new(line);
    c.lit("TYPE")?;
    c.spaces()?;
    let t = c.run(3, 10, |ch| alnum(ch) || ch == '-')?;
    c.at_end().then_some(t)
}

/// `/\s*\d+`, or `/\d+` unless `spaced`.
fn slash_number(mut c: Cursor<'_>, spaced: bool) -> Option<Cursor<'_>> {
    c.lit("/")?;
    if spaced {
        c.skip_spaces();
    }
    c.run(1, ANY, decimal)?;
    Some(c)
}

/// `(?:^|\s)PAX[\s/]+(\d+(?:/\s*\d+)*)\s+TTL\s+(\d+)`: breakdown and total.
pub(super) fn pax_ttl(line: &str) -> Option<(&str, &str)> {
    search(line, |c| {
        start_or_space(c, |mut c| {
            c.lit("PAX")?;
            c.run(1, ANY, |ch| ch.is_whitespace() || ch == '/')?;
            let start = c.pos();
            c.run(1, ANY, decimal)?;
            while let Some(next) = slash_number(c, true) {
                c = next;
            }
            let breakdown = c.since(start);
            c.spaces()?;
            c.lit("TTL")?;
            c.spaces()?;
            Some((breakdown, c.run(1, ANY, decimal)?))
        })
    })
}

/// `^PAX\s+(\d+)\s+(\d+(?:/\d+)+)$`: total and breakdown.
pub(super) fn pax_total_first(line: &str) -> Option<(&str, &str)> {
    let mut c = Cursor::new(line);
    c.lit("PAX")?;
    c.spaces()?;
    let total = c.run(1, ANY, decimal)?;
    c.spaces()?;
    let start = c.pos();
    c.run(1, ANY, decimal)?;
    c = slash_number(c, false)?;
    while let Some(next) = slash_number(c, false) {
        c = next;
    }
    c.at_end().then(|| (total, c.since(start)))
}

/// `^PAX\s+\d+\s+PLUS\s+(\d+)`.
pub(super) fn infants(line: &str) -> Option<&str> {
    let mut c = Cursor::new(line);
    c.lit("PAX")?;
    c.spaces()?;
    c.run(1, ANY, decimal)?;
    c.spaces()?;
    c.lit("PLUS")?;
    c.spaces()?;
    c.run(1, ANY, decimal)
}

/// `NOTOC:?\s*(YES|NO)\b`.
pub(super) fn notoc(line: &str) -> Option<&str> {
    search(line, |mut c| {
        c.lit("NOTOC")?;
        alt(c, &[":", ""], |mut c| {
            c.skip_spaces();
            ["YES", "NO"].into_iter().find_map(|w| {
                let mut k = c;
                k.lit(w)?;
                k.at_boundary().then_some(w)
            })
        })
    })
}

/// `(?:WEIGHTS IN|WGHTS|WT IN|WTS IN|UOM[:/ ]|LOADSHEET -)\s*(KG|LB|KILO)`.
pub(super) fn unit(line: &str) -> Option<&str> {
    search(line, |c| {
        alt(c, &UNIT_PREFIXES, |mut c| {
            c.skip_spaces();
            c.one_of(&["KG", "LB", "KILO"])
        })
    })
}

/// `(?:^|\s)KEY:?\s+(-?\d+(?:[.,]\d+)?)(?:[^\d,]|$)`, `keys` the spellings of KEY.
pub(super) fn index_value<'a>(line: &'a str, keys: &[&str]) -> Option<&'a str> {
    search(line, |c| {
        start_or_space(c, |c| {
            alt(c, keys, |mut c| {
                c.eat(":");
                c.spaces()?;
                let start = c.pos();
                c.eat("-");
                greedy(c, 1, ANY, decimal, |c| {
                    let mut k = c;
                    if k.one_of(&[".", ","]).is_some()
                        && let Some(v) =
                            greedy(k, 1, ANY, decimal, |e| index_end(e).then(|| e.since(start)))
                    {
                        return Some(v);
                    }
                    index_end(c).then(|| c.since(start))
                })
            })
        })
    })
}

fn index_end(c: Cursor<'_>) -> bool {
    c.peek().is_none_or(|ch| !decimal(ch) && ch != ',')
}

/// `^KEY\s+[0-9]+\s+(-?[0-9]+[.,][0-9]+)(?:\s|$)` after a weight, else
/// `^KEY:?\s+([0-9]+[.,][0-9]+)(?:\s|$)`.
pub(super) fn column_index<'a>(
    line: &'a str,
    keys: &[&str],
    after_weight: bool,
) -> Option<&'a str> {
    alt(Cursor::new(line), keys, |mut c| {
        if after_weight {
            c.spaces()?;
            c.run(1, ANY, digit)?;
        } else {
            c.eat(":");
        }
        c.spaces()?;
        let start = c.pos();
        if after_weight {
            c.eat("-");
        }
        c.run(1, ANY, digit)?;
        c.one_of(&[".", ","])?;
        c.run(1, ANY, digit)?;
        field_end(c).then(|| c.since(start))
    })
}

/// `\b(?:LOADSHEET|LDSHT|LOAD SHEET)(?:\s+(?:FINAL|PRELIM))?(?:\s+\d{1,2})?\s+(?:ACCEPT|ACKNOW|RCVD)`.
pub(super) fn accept_words(text: &str) -> bool {
    search(text, |c| {
        at_word_start(c)?;
        alt(c, &KEYWORDS, |c| {
            let with_status = spaced(c, |k| k.one_of(&STATUSES));
            [with_status, Some(c)].into_iter().flatten().find_map(|c| {
                let with_edition = spaced(c, |k| k.run(1, 2, decimal));
                [with_edition, Some(c)]
                    .into_iter()
                    .flatten()
                    .find_map(|mut c| {
                        c.spaces()?;
                        c.one_of(&["ACCEPT", "ACKNOW", "RCVD"])
                    })
            })
        })
    })
    .is_some()
}

/// `\bACK LOADSHEET`.
pub(super) fn ack_loadsheet(text: &str) -> bool {
    after_word(text, "ACK LOADSHEET", |_| Some(())).is_some()
}

/// `LOADSHEET FINAL,EDNO 01,ACCEPT`.
pub(super) fn accept_commas(text: &str) -> bool {
    search(text, |c| {
        at_word_start(c)?;
        alt(c, &KEYWORDS, |mut c| {
            c.spaces()?;
            c.one_of(&STATUSES)?;
            c.lit(",")?;
            c.skip_spaces();
            c.lit("EDNO")?;
            c.skip_spaces();
            c.run(1, ANY, decimal)?;
            c.lit(",")?;
            c.skip_spaces();
            c.lit("ACCEPT")
        })
    })
    .is_some()
}

/// `ACKNOWLEDGEMENT OF THE FINAL LOADSHEET`.
pub(super) fn accept_of(text: &str) -> bool {
    search(text, |c| {
        alt(c, &["ACKNOWLEDGEMENT", "ACCEPTANCE"], |mut c| {
            c.lit(" OF ")?;
            c.eat("THE ");
            c.one_of(&STATUSES)?;
            c.lit(" LOADSHEET")
        })
    })
    .is_some()
}

/// `FOR QR274/21NOV26`: day, month and year.
pub(super) fn accept_for_date(text: &str) -> Option<[&str; 3]> {
    search(text, |mut c| {
        at_word_start(c)?;
        c.lit("FOR")?;
        c.spaces()?;
        flight_code(c, |mut c| {
            c.lit("/")?;
            let day = c.exactly(2, digit)?;
            let month = c.exactly(3, upper)?;
            let year = c.exactly(2, digit)?;
            c.at_boundary().then_some([day, month, year])
        })
    })
}

/// `EDN[O0]?\s*0*(\d{1,2})\b|LOADSHEET\s*0*(\d{1,2})\b|LOADSHEET ID:\s*(?:FINAL|PRELIM)0*(\d{1,2})\b`.
pub(super) fn accept_edition(text: &str) -> Option<&str> {
    search(text, |c| {
        let mut k = c;
        if k.lit("EDN").is_some()
            && let Some(d) = alt(k, &["O", "0", ""], |mut c| {
                c.skip_spaces();
                word_digits(c, decimal)
            })
        {
            return Some(d);
        }
        let mut k = c;
        k.lit("LOADSHEET")?;
        let mut gap = k;
        gap.skip_spaces();
        if let Some(d) = word_digits(gap, decimal) {
            return Some(d);
        }
        k.lit(" ID:")?;
        k.skip_spaces();
        k.one_of(&STATUSES)?;
        word_digits(k, decimal)
    })
}

/// `(?:FLIGHT NUMBER:\s*|FOR\s+)(flight)\b`.
pub(super) fn accept_flight(text: &str) -> Option<&str> {
    search(text, |c| {
        let mut k = c;
        let after = if k.lit("FLIGHT NUMBER:").is_some() {
            k.skip_spaces();
            k
        } else {
            k.lit("FOR")?;
            k.spaces()?;
            k
        };
        let start = after.pos();
        flight_code(after, |e| e.at_boundary().then(|| e.since(start)))
    })
}

/// `([A-Z]{3,4})[-/]([A-Z]{3,4})` and what `end` asks after it.
fn airport_pair<'a>(
    mut c: Cursor<'a>,
    end: impl Fn(Cursor<'a>) -> bool,
) -> Option<(&'a str, &'a str)> {
    let departure = c.run(3, 4, upper)?;
    c.one_of(&["-", "/"])?;
    let start = c.pos();
    greedy(c, 3, 4, upper, |e| {
        end(e).then(|| (departure, e.since(start)))
    })
}

/// `SECTOR: YPPH-OMDB` first, then the pair after the flight (`FOR QR274/21NOV AMS-DOH`),
/// then a pair at the start of a line.
pub(super) fn accept_sector(text: &str) -> Option<(&str, &str)> {
    search(text, |mut c| {
        c.lit("SECTOR:")?;
        c.skip_spaces();
        airport_pair(c, |e| e.at_boundary())
    })
    .or_else(|| search(text, sector_after_flight))
    .or_else(|| {
        search(text, |c| {
            crlf_line_start(c).then_some(())?;
            airport_pair(c, field_end)
        })
    })
}

/// `\bFOR\s+(flight)(?:/\d{2}[A-Z]{3}(?:\d{2})?)?\s+([A-Z]{3,4})[-/]([A-Z]{3,4})\b`.
fn sector_after_flight(mut c: Cursor<'_>) -> Option<(&str, &str)> {
    at_word_start(c)?;
    c.lit("FOR")?;
    c.spaces()?;
    flight_code(c, |c| {
        let mut k = c;
        let dated = (k.lit("/").is_some()
            && k.exactly(2, decimal).is_some()
            && k.exactly(3, upper).is_some())
        .then(|| {
            let mut year = k;
            if year.exactly(2, decimal).is_some() {
                year
            } else {
                k
            }
        });
        [dated, Some(c)].into_iter().flatten().find_map(|mut c| {
            c.spaces()?;
            airport_pair(c, |e| e.at_boundary())
        })
    })
}

/// A regex `(?mR)^`: the start of the text or of a line.
fn crlf_line_start(c: Cursor<'_>) -> bool {
    match c.prev() {
        None | Some('\n') => true,
        Some('\r') => c.peek() != Some('\n'),
        Some(_) => false,
    }
}

pub(super) struct Request<'a> {
    pub origin: Option<&'a str>,
}

/// `\b(?:LOADSHEET|LDSHT|LOAD SHEET)\s+(?:REQ|REQUEST)\b`, and the origin a `/ORIG` on that
/// or the next two lines gives.
pub(super) fn request(text: &str) -> Option<Request<'_>> {
    search(text, |c| {
        at_word_start(c)?;
        alt(c, &KEYWORDS, |mut c| {
            c.spaces()?;
            alt(c, &["REQ", "REQUEST"], |c| {
                c.at_boundary().then(|| Request {
                    origin: request_origin(text, c.pos()),
                })
            })
        })
    })
}

/// `(?:[^\n]*(?:\r?\n[^\n]*){0,2}?/ORIG\s+([A-Z]{3,4}))?` from `from`: the greedy first
/// line and the lazy rest make the third line win over the second, and that over the first,
/// each read from its end.
fn request_origin(text: &str, from: usize) -> Option<&str> {
    let first = (from, line_end(text, from));
    let second = (first.1 < text.len()).then(|| (first.1 + 1, line_end(text, first.1 + 1)));
    let third = second
        .filter(|&(_, end)| end < text.len())
        .map(|(_, end)| (end + 1, line_end(text, end + 1)));
    [third, second, Some(first)]
        .into_iter()
        .flatten()
        .find_map(|(start, end)| {
            text[start..end]
                .rmatch_indices('/')
                .find_map(|(i, _)| origin_at(&text[start + i..]))
        })
}

fn line_end(text: &str, from: usize) -> usize {
    text[from..].find('\n').map_or(text.len(), |i| from + i)
}

/// `/ORIG\s+([A-Z]{3,4})`.
fn origin_at(s: &str) -> Option<&str> {
    let mut c = Cursor::new(s);
    c.lit("/ORIG")?;
    c.spaces()?;
    c.run(3, 4, upper)
}
