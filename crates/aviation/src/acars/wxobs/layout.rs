//! The weather report layouts, read by hand: each function matches what one of xng's patterns
//! matches.

use crate::acars::scan::{
    Cursor, after_word, alnum, alt, digit, greedy, is_word, lazy, registration, upper,
};

const ANY: usize = usize::MAX;

fn not_newline(c: char) -> bool {
    c != '\n'
}

fn one_of_chars(c: &mut Cursor<'_>, chars: &str) -> Option<char> {
    let ch = c.peek().filter(|ch| chars.contains(*ch))?;
    c.lit(ch.encode_utf8(&mut [0; 4]))?;
    Some(ch)
}

/// `^(ABS|SB0|EB0)([0-9]{3})([A-Z]{2})_(.*)$`: the text after the underscore.
pub(super) fn amdar_header(line: &str) -> Option<&str> {
    let mut c = Cursor::new(line);
    c.one_of(&["ABS", "SB0", "EB0"])?;
    c.exactly(3, digit)?;
    c.exactly(2, upper)?;
    c.lit("_")?;
    c.rest_of_text()
}

/// `^(.{8})([A-Z]{4})([A-Z]{4})\s*[0-9]*\s*$`: tail, departure, arrival.
pub(super) fn compact_header(rest: &str) -> Option<(&str, &str, &str)> {
    let mut c = Cursor::new(rest);
    let tail = c.exactly(8, not_newline)?;
    let departure = c.exactly(4, upper)?;
    let arrival = c.exactly(4, upper)?;
    c.skip_spaces();
    c.run(0, ANY, digit);
    c.skip_spaces();
    c.at_end().then_some((tail, departure, arrival))
}

/// An aircraft type at the start of a header field (`B737MAX`, `B777-300ER`, `A321N`):
/// what follows it.
pub(super) fn aircraft_type_rest(f: &str) -> Option<&str> {
    let c = Cursor::new(f);
    let after = boeing_7(c)
        .or_else(|| {
            let mut k = c;
            k.lit("B3")?;
            one_of_chars(&mut k, "89")?;
            k.lit("M")?;
            Some(k)
        })
        .or_else(|| airbus_3(c))
        .or_else(|| {
            let mut k = c;
            k.lit("A2")?;
            one_of_chars(&mut k, "01")?;
            k.lit("N")?;
            Some(k)
        })
        .or_else(|| {
            let mut k = c;
            k.lit("E1")?;
            one_of_chars(&mut k, "79")?;
            k.exactly(1, digit)?;
            Some(k)
        })?;
    after.rest_of_text()
}

/// `B7[0-9][0-9A-Z](?:[0-9]?MAX|-[0-9]{1,3}[A-Z]{0,2})?`.
fn boeing_7(mut c: Cursor<'_>) -> Option<Cursor<'_>> {
    c.lit("B7")?;
    c.exactly(1, digit)?;
    c.exactly(1, alnum)?;
    let mut max = c;
    max.run(0, 1, digit);
    if max.lit("MAX").is_some() {
        return Some(max);
    }
    let mut max = c;
    if max.lit("MAX").is_some() {
        return Some(max);
    }
    let mut series = c;
    if series.lit("-").is_some() && series.run(1, 3, digit).is_some() {
        series.run(0, 2, upper);
        return Some(series);
    }
    Some(c)
}

/// `A3[0-8][0-9N](?:-[0-9]{3})?`.
fn airbus_3(mut c: Cursor<'_>) -> Option<Cursor<'_>> {
    c.lit("A3")?;
    c.exactly(1, |ch| ('0'..='8').contains(&ch))?;
    c.exactly(1, |ch| ch.is_ascii_digit() || ch == 'N')?;
    let mut series = c;
    if series.lit("-").is_some() && series.exactly(3, digit).is_some() {
        return Some(series);
    }
    Some(c)
}

/// `^[0-9]{n}$`.
pub(super) fn all_digits(s: &str, n: usize) -> bool {
    s.len() == n && s.bytes().all(|b| b.is_ascii_digit())
}

/// `^(N[1-9][0-9A-Z]{1,4}|[A-Z0-9]{1,2}-[A-Z0-9]{3,5})$`.
pub(super) fn is_tail(f: &str) -> bool {
    let mut c = Cursor::new(f);
    let n_number = c.lit("N").is_some()
        && c.exactly(1, |ch| ('1'..='9').contains(&ch)).is_some()
        && c.run(1, 4, alnum).is_some()
        && c.at_end();
    if n_number {
        return true;
    }
    let mut c = Cursor::new(f);
    c.run(1, 2, alnum).is_some()
        && c.lit("-").is_some()
        && c.run(3, 5, alnum).is_some()
        && c.at_end()
}

/// `^(?:[A-Z]{2,3}|[A-Z][0-9]|[0-9][A-Z])[0-9][0-9A-Z]{0,4}$`.
pub(super) fn is_flight(f: &str) -> bool {
    fn number(mut c: Cursor<'_>) -> Option<()> {
        c.exactly(1, digit)?;
        c.run(0, 4, alnum);
        c.at_end().then_some(())
    }
    let c = Cursor::new(f);
    greedy(c, 2, 3, upper, number).is_some()
        || {
            let mut k = c;
            k.exactly(1, upper).is_some() && k.exactly(1, digit).is_some() && number(k).is_some()
        }
        || {
            let mut k = c;
            k.exactly(1, digit).is_some() && k.exactly(1, upper).is_some() && number(k).is_some()
        }
}

/// One readable ACMS line,
/// `N3821.8,W07728.5,301535,08583,-00.8,287,022,DC,00000,0,`, its values in order.
pub(super) struct CsvPoint<'a> {
    pub north_south: &'a str,
    pub lat_deg: &'a str,
    pub lat_min: &'a str,
    pub lat_tenths: &'a str,
    pub east_west: &'a str,
    pub lon_deg: &'a str,
    pub lon_min: &'a str,
    pub lon_tenths: &'a str,
    pub day: &'a str,
    pub hour: &'a str,
    pub minute: &'a str,
    pub altitude: &'a str,
    pub temperature: &'a str,
    pub wind_direction: &'a str,
    pub wind_speed: &'a str,
    pub phase: &'a str,
}

pub(super) fn csv_point(line: &str) -> Option<CsvPoint<'_>> {
    let mut c = Cursor::new(line);
    let north_south = c.one_of(&["N", "S"])?;
    let lat_deg = c.exactly(2, digit)?;
    let lat_min = c.exactly(2, digit)?;
    c.lit(".")?;
    let lat_tenths = c.exactly(1, digit)?;
    c.lit(",")?;
    let east_west = c.one_of(&["E", "W"])?;
    let lon_deg = c.exactly(3, digit)?;
    let lon_min = c.exactly(2, digit)?;
    c.lit(".")?;
    let lon_tenths = c.exactly(1, digit)?;
    c.lit(",")?;
    let day = c.exactly(2, digit)?;
    let hour = c.exactly(2, digit)?;
    let minute = c.exactly(2, digit)?;
    c.lit(",")?;
    c.run(0, 1, char::is_whitespace);
    let start = c.pos();
    c.eat("-");
    c.run(1, ANY, digit)?;
    let altitude = c.since(start);
    c.lit(",")?;
    c.run(0, 1, char::is_whitespace);
    let start = c.pos();
    c.one_of(&["-", "+"]);
    c.run(1, ANY, digit)?;
    c.lit(".")?;
    c.exactly(1, digit)?;
    let temperature = c.since(start);
    c.lit(",")?;
    let wind_direction = c.exactly(3, digit)?;
    c.lit(",")?;
    let wind_speed = c.exactly(3, digit)?;
    c.lit(",")?;
    let phase = c.exactly(2, upper)?;
    c.lit(",")?;
    csv_point_end(c).then_some(CsvPoint {
        north_south,
        lat_deg,
        lat_min,
        lat_tenths,
        east_west,
        lon_deg,
        lon_min,
        lon_tenths,
        day,
        hour,
        minute,
        altitude,
        temperature,
        wind_direction,
        wind_speed,
        phase,
    })
}

/// `([0-9]{5})?,([01])?,(?:0,)?$`.
fn csv_point_end(c: Cursor<'_>) -> bool {
    let mut five = c;
    let with_five = five.exactly(5, digit).is_some();
    [with_five.then_some(five), Some(c)]
        .into_iter()
        .flatten()
        .any(|mut c| {
            if c.lit(",").is_none() {
                return false;
            }
            let mut flag = c;
            let with_flag = flag.exactly(1, |ch| ch == '0' || ch == '1').is_some();
            [with_flag.then_some(flag), Some(c)]
                .into_iter()
                .flatten()
                .any(|mut c| {
                    if c.lit(",").is_none() {
                        return false;
                    }
                    let mut zero = c;
                    (zero.lit("0,").is_some() && zero.at_end()) || c.at_end()
                })
        })
}

/// `^ *-?[0-9]{1,n}$`.
pub(super) fn padded_number(s: &str, n: usize) -> bool {
    let mut c = Cursor::new(s);
    c.run(0, ANY, |ch| ch == ' ');
    c.eat("-");
    c.run(1, n, digit).is_some() && c.at_end()
}

/// `^[ +-][0-9][0-9][0-9-]$`.
pub(super) fn is_compact_temperature(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 4
        && matches!(b[0], b' ' | b'+' | b'-')
        && b[1].is_ascii_digit()
        && b[2].is_ascii_digit()
        && (b[3].is_ascii_digit() || b[3] == b'-')
}

pub(super) struct A3mHeader<'a> {
    pub descent: bool,
    pub takeoff: bool,
    pub departure: &'a str,
    pub arrival: &'a str,
    pub icao: bool,
    pub end: usize,
}

/// `^([AD])3([MB])([0-9])([0-9]{2})([0-9]{4})?(?:([A-Z]{3}) ([A-Z]{3}) ?|([A-Z]{4})([A-Z]{4}))`.
pub(super) fn a3m_header(text: &str) -> Option<A3mHeader<'_>> {
    let mut c = Cursor::new(text);
    let kind = c.one_of(&["A", "D"])?;
    c.lit("3")?;
    let report = c.one_of(&["M", "B"])?;
    c.exactly(3, digit)?;
    let mut timed = c;
    if timed.exactly(4, digit).is_some() {
        c = timed;
    }
    let (departure, arrival, icao, c) = iata_pair(c)
        .map(|(d, a, k)| (d, a, false, k))
        .or_else(|| icao_pair(c).map(|(d, a, k)| (d, a, true, k)))?;
    Some(A3mHeader {
        descent: kind == "D",
        takeoff: report == "B",
        departure,
        arrival,
        icao,
        end: c.pos(),
    })
}

/// `([A-Z]{3}) ([A-Z]{3}) ?`.
fn iata_pair(mut c: Cursor<'_>) -> Option<(&str, &str, Cursor<'_>)> {
    let departure = c.exactly(3, upper)?;
    c.lit(" ")?;
    let arrival = c.exactly(3, upper)?;
    c.eat(" ");
    Some((departure, arrival, c))
}

/// `([A-Z]{4})([A-Z]{4})`.
fn icao_pair(mut c: Cursor<'_>) -> Option<(&str, &str, Cursor<'_>)> {
    let departure = c.exactly(4, upper)?;
    let arrival = c.exactly(4, upper)?;
    Some((departure, arrival, c))
}

/// `([0-9]{3})([0-9]{3})[A-Z]`: wind direction and speed.
fn wind_group(mut c: Cursor<'_>) -> Option<((&str, &str), Cursor<'_>)> {
    let direction = c.exactly(3, digit)?;
    let speed = c.exactly(3, digit)?;
    c.exactly(1, upper)?;
    Some(((direction, speed), c))
}

pub(super) struct Position<'a> {
    pub north_south: &'a str,
    pub lat_deg: &'a str,
    pub lat_min: &'a str,
    pub east_west: &'a str,
    pub lon_deg: &'a str,
    pub lon_min: &'a str,
}

/// One 30 second A3M/D3M observation; `day` only on takeoff reports.
pub(super) struct A3mGroup<'a> {
    pub position: Option<Position<'a>>,
    pub day: Option<&'a str>,
    pub time: Option<&'a str>,
    pub altitude: &'a str,
    pub minus: bool,
    pub temperature: &'a str,
    pub wind: Option<(&'a str, &'a str)>,
    pub end: usize,
}

/// `([NS])([0-9]{2})([0-9]{3})([EW])([0-9]{3})([0-9]{3})`.
fn a3m_position<'a>(c: &mut Cursor<'a>) -> Option<Position<'a>> {
    let mut k = *c;
    let position = Position {
        north_south: k.one_of(&["N", "S"])?,
        lat_deg: k.exactly(2, digit)?,
        lat_min: k.exactly(3, digit)?,
        east_west: k.one_of(&["E", "W"])?,
        lon_deg: k.exactly(3, digit)?,
        lon_min: k.exactly(3, digit)?,
    };
    *c = k;
    Some(position)
}

/// The next observation of a climb or descent report, read from the start of `s`.
pub(super) fn a3m_group(s: &str, takeoff: bool) -> Option<A3mGroup<'_>> {
    let mut c = Cursor::new(s);
    let position = a3m_position(&mut c);
    if takeoff {
        takeoff_group(c, position)
    } else {
        cruise_group(c, position)
    }
}

/// `()([0-9]{4})?([0-9]{4})([PM])([0-9]{3})([0-9]{3})([0-9]{3})[A-Z][0-9]{4}`.
fn cruise_group<'a>(c: Cursor<'a>, position: Option<Position<'a>>) -> Option<A3mGroup<'a>> {
    let mut timed = c;
    let time = timed.exactly(4, digit);
    let rest = |mut c: Cursor<'a>| {
        let altitude = c.exactly(4, digit)?;
        let sign = c.one_of(&["P", "M"])?;
        let temperature = c.exactly(3, digit)?;
        let direction = c.exactly(3, digit)?;
        let speed = c.exactly(3, digit)?;
        c.exactly(1, upper)?;
        c.exactly(4, digit)?;
        Some((altitude, sign, temperature, (direction, speed), c.pos()))
    };
    let (time, (altitude, sign, temperature, wind, end)) = time
        .and_then(|t| rest(timed).map(|r| (Some(t), r)))
        .or_else(|| rest(c).map(|r| (None, r)))?;
    Some(A3mGroup {
        position,
        day: None,
        time,
        altitude,
        minus: sign == "M",
        temperature,
        wind: Some(wind),
        end,
    })
}

/// `(?:([0-9]{2})([0-9]{4}))?(-[0-9]{3}|[0-9]{4})([PM])([0-9]{3})(?:([0-9]{3})([0-9]{3})[A-Z])?[0-9]{4}\s*`.
fn takeoff_group<'a>(c: Cursor<'a>, position: Option<Position<'a>>) -> Option<A3mGroup<'a>> {
    let mut stamped = c;
    let stamp = stamped
        .exactly(2, digit)
        .and_then(|day| Some((day, stamped.exactly(4, digit)?)));
    let rest = |mut c: Cursor<'a>| {
        let start = c.pos();
        if c.lit("-").is_some() {
            c.exactly(3, digit)?;
        } else {
            c.exactly(4, digit)?;
        }
        let altitude = c.since(start);
        let sign = c.one_of(&["P", "M"])?;
        let temperature = c.exactly(3, digit)?;
        let (wind, mut c) = wind_group(c)
            .and_then(|(w, mut k)| {
                k.exactly(4, digit)?;
                Some((Some(w), k))
            })
            .or_else(|| {
                let mut k = c;
                k.exactly(4, digit)?;
                Some((None, k))
            })?;
        c.skip_spaces();
        Some((altitude, sign, temperature, wind, c.pos()))
    };
    let (stamp, (altitude, sign, temperature, wind, end)) = stamp
        .and_then(|s| rest(stamped).map(|r| (Some(s), r)))
        .or_else(|| rest(c).map(|r| (None, r)))?;
    Some(A3mGroup {
        position,
        day: stamp.map(|s| s.0),
        time: stamp.map(|s| s.1),
        altitude,
        minus: sign == "M",
        temperature,
        wind,
        end,
    })
}

/// `^-?[0-9]{1,2}(?:\.[0-9])?$`.
pub(super) fn is_temperature(s: &str) -> bool {
    let mut c = Cursor::new(s);
    c.eat("-");
    if c.run(1, 2, digit).is_none() {
        return false;
    }
    let mut tenths = c;
    (tenths.lit(".").is_some() && tenths.exactly(1, digit).is_some() && tenths.at_end())
        || c.at_end()
}

/// `^-?[0-9]{lo,hi}$`.
pub(super) fn signed_digits(s: &str, lo: usize, hi: usize) -> bool {
    let mut c = Cursor::new(s);
    c.eat("-");
    c.run(lo, hi, digit).is_some() && c.at_end()
}

/// `^-?[0-9]{1,4}\.[0-9][0-9]$`, the sign only when `signed`.
pub(super) fn is_hundredths(s: &str, signed: bool) -> bool {
    let mut c = Cursor::new(s);
    if signed {
        c.eat("-");
    }
    c.run(1, 4, digit).is_some()
        && c.lit(".").is_some()
        && c.exactly(2, digit).is_some()
        && c.at_end()
}

/// `^-?[0-9]{1,3}\.[0-9]+$`.
pub(super) fn is_decimal_degrees(s: &str) -> bool {
    let mut c = Cursor::new(s);
    c.eat("-");
    c.run(1, 3, digit).is_some()
        && c.lit(".").is_some()
        && c.run(1, ANY, digit).is_some()
        && c.at_end()
}

/// A narrow TRP line: time, latitude, longitude, flight level, weight, true airspeed, and
/// where they end.
pub(super) struct Narrow<'a> {
    pub time: &'a str,
    pub values: [&'a str; 5],
    pub end: usize,
}

/// `^([0-9]{6})\s+(-?[0-9]{1,2}\.[0-9]+)\s+(-?[0-9]{1,3}\.[0-9]+)\s+([0-9]{1,3})\s+([0-9]+\.[0-9])\s+([0-9]{3})`.
pub(super) fn narrow(line: &str) -> Option<Narrow<'_>> {
    let mut c = Cursor::new(line);
    let time = c.exactly(6, digit)?;
    c.spaces()?;
    let lat = decimal(&mut c, 2, None)?;
    c.spaces()?;
    let lon = decimal(&mut c, 3, None)?;
    c.spaces()?;
    let level = c.run(1, 3, digit)?;
    c.spaces()?;
    let start = c.pos();
    c.run(1, ANY, digit)?;
    c.lit(".")?;
    c.exactly(1, digit)?;
    let weight = c.since(start);
    c.spaces()?;
    let tas = c.exactly(3, digit)?;
    Some(Narrow {
        time,
        values: [lat, lon, level, weight, tas],
        end: c.pos(),
    })
}

/// `^(/A[0-9]+)?\s*([0-9]{6}\s.*)$`: whether the `/A` column is there, and the point.
pub(super) fn slash_line(line: &str) -> Option<(bool, &str)> {
    fn point(mut c: Cursor<'_>) -> Option<&str> {
        c.skip_spaces();
        let from = c;
        c.exactly(6, digit)?;
        c.exactly(1, char::is_whitespace)?;
        c.rest_of_text()?;
        Some(from.rest())
    }
    let mut c = Cursor::new(line);
    if c.lit("/A").is_some()
        && let Some(p) = greedy(c, 1, ANY, digit, point)
    {
        return Some((true, p));
    }
    point(Cursor::new(line)).map(|p| (false, p))
}

/// A wide TRP line, its values as sent.
pub(super) struct Wide<'a> {
    pub latitude: &'a str,
    pub longitude: &'a str,
    pub altitude: &'a str,
    pub true_airspeed: &'a str,
    pub wind_speed: &'a str,
    pub wind_direction: &'a str,
    pub temperature: &'a str,
}

/// `^\s*(-?[0-9]{1,2}\.[0-9]{4})\s*(-?[0-9]{1,3}\.[0-9]{4})([0-9]{5})([0-9]{5})([0-9]{4})[0-9]\.[0-9]{3}[0-9]\.[0-9]{3}\s*(-?[0-9]+\.[0-9][0-9])\s*(-?[0-9]+\.[0-9][0-9])\s*[0-9]+(-?[0-9]{1,3})(\s+[0-9]+\w*)$`.
pub(super) fn wide(line: &str) -> Option<Wide<'_>> {
    let mut c = Cursor::new(line);
    c.skip_spaces();
    let latitude = decimal(&mut c, 2, Some(4))?;
    c.skip_spaces();
    let longitude = decimal(&mut c, 3, Some(4))?;
    let altitude = c.exactly(5, digit)?;
    c.exactly(5, digit)?;
    let true_airspeed = c.exactly(4, digit)?;
    for _ in 0..2 {
        c.exactly(1, digit)?;
        c.lit(".")?;
        c.exactly(3, digit)?;
    }
    c.skip_spaces();
    let wind_speed = signed_hundredths(&mut c)?;
    c.skip_spaces();
    let wind_direction = signed_hundredths(&mut c)?;
    c.skip_spaces();
    let temperature = greedy(c, 1, ANY, digit, |c| {
        let start = c.pos();
        let mut signed = c;
        let has_sign = signed.lit("-").is_some();
        [has_sign.then_some(signed), Some(c)]
            .into_iter()
            .flatten()
            .find_map(|c| greedy(c, 1, 3, digit, |e| wide_end(e).then(|| e.since(start))))
    })?;
    Some(Wide {
        latitude,
        longitude,
        altitude,
        true_airspeed,
        wind_speed,
        wind_direction,
        temperature,
    })
}

/// `(\s+[0-9]+\w*)$`.
fn wide_end(mut c: Cursor<'_>) -> bool {
    if c.spaces().is_none() || c.run(1, ANY, digit).is_none() {
        return false;
    }
    c.run(0, ANY, is_word);
    c.at_end()
}

/// `-?[0-9]{1,whole}\.[0-9]+`, or exactly `places` decimals when given.
fn decimal<'a>(c: &mut Cursor<'a>, whole: usize, places: Option<usize>) -> Option<&'a str> {
    let mut k = *c;
    let start = k.pos();
    k.eat("-");
    k.run(1, whole, digit)?;
    k.lit(".")?;
    match places {
        Some(n) => k.exactly(n, digit)?,
        None => k.run(1, ANY, digit)?,
    };
    *c = k;
    Some(k.since(start))
}

/// `-?[0-9]+\.[0-9][0-9]`.
fn signed_hundredths<'a>(c: &mut Cursor<'a>) -> Option<&'a str> {
    decimal(c, ANY, Some(2))
}

/// `^A3[0-9]/A3[0-9]{4},[0-9],[0-9]/C1TRP,`.
pub(super) fn is_c1trp(text: &str) -> bool {
    let mut c = Cursor::new(text);
    c.lit("A3").is_some()
        && c.exactly(1, digit).is_some()
        && c.lit("/A3").is_some()
        && c.exactly(4, digit).is_some()
        && c.lit(",").is_some()
        && c.exactly(1, digit).is_some()
        && c.lit(",").is_some()
        && c.exactly(1, digit).is_some()
        && c.lit("/C1TRP,").is_some()
}

/// `^/?WX02[A-Z]{2}([0-9]{2})([A-Z]{4})([A-Z]{4})(.*)$`: day, departure, arrival and the
/// rest of the line.
pub(super) fn wx02_header(line: &str) -> Option<[&str; 4]> {
    let mut c = Cursor::new(line);
    c.eat("/");
    c.lit("WX02")?;
    c.exactly(2, upper)?;
    let day = c.exactly(2, digit)?;
    let departure = c.exactly(4, upper)?;
    let arrival = c.exactly(4, upper)?;
    Some([day, departure, arrival, c.rest_of_text()?])
}

/// `^ ?([NS ])([0-9]{5})([EW ])([0-9]{6})([0-9]{2})([0-9]{2})([0-9]{4})([PM ])([0-9]{3})([0-9]{3})([0-9]{3})`.
pub(super) fn wx02_line(line: &str) -> Option<[&str; 11]> {
    alt(Cursor::new(line), &[" ", ""], |mut c| {
        Some([
            c.exactly(1, |ch| matches!(ch, 'N' | 'S' | ' '))?,
            c.exactly(5, digit)?,
            c.exactly(1, |ch| matches!(ch, 'E' | 'W' | ' '))?,
            c.exactly(6, digit)?,
            c.exactly(2, digit)?,
            c.exactly(2, digit)?,
            c.exactly(4, digit)?,
            c.exactly(1, |ch| matches!(ch, 'P' | 'M' | ' '))?,
            c.exactly(3, digit)?,
            c.exactly(3, digit)?,
            c.exactly(3, digit)?,
        ])
    })
}

/// A Qantas PO6 report, its values as sent.
pub(super) struct Po6<'a> {
    pub departure: &'a str,
    pub arrival: &'a str,
    pub day: &'a str,
    pub month: &'a str,
    pub hour: &'a str,
    pub minute: &'a str,
    pub temperature: &'a str,
    pub altitude: &'a str,
    pub phase: &'a str,
    /// North or south, degrees, minutes, east or west, degrees, minutes.
    pub position: [&'a str; 6],
}

/// `^PO6[0-9]{10}\s*[0-9]{1,4}([A-Z]{4})([A-Z]{4})([0-9]{2})([0-9]{2})([0-9]{2})([0-9]{2})[ 0-9]{4}\s*-?[0-9]{1,2}\.[0-9]\s*(-?[0-9]{1,2}\.[0-9])\s*([0-9]{1,5})[01]\.[0-9]{3}\s*[0-9]{1,6}.*?[0-9]([A-Z]{3,4})[0-9].*?(position)`.
pub(super) fn po6(text: &str) -> Option<Po6<'_>> {
    let mut c = Cursor::new(text);
    c.lit("PO6")?;
    c.exactly(10, digit)?;
    c.skip_spaces();
    c.run(1, 4, digit)?;
    let departure = c.exactly(4, upper)?;
    let arrival = c.exactly(4, upper)?;
    let day = c.exactly(2, digit)?;
    let month = c.exactly(2, digit)?;
    let hour = c.exactly(2, digit)?;
    let minute = c.exactly(2, digit)?;
    c.exactly(4, |ch| ch == ' ' || ch.is_ascii_digit())?;
    c.skip_spaces();
    decimal(&mut c, 2, Some(1))?;
    c.skip_spaces();
    let temperature = decimal(&mut c, 2, Some(1))?;
    c.skip_spaces();
    let start = c.pos();
    let (altitude, phase, position) = greedy(c, 1, 5, digit, |mut c| {
        let altitude = c.since(start);
        c.exactly(1, |ch| ch == '0' || ch == '1')?;
        c.lit(".")?;
        c.exactly(3, digit)?;
        c.skip_spaces();
        greedy(c, 1, 6, digit, |c| lazy(c, 0, ANY, not_newline, po6_phase))
            .map(|(phase, position)| (altitude, phase, position))
    })?;
    Some(Po6 {
        departure,
        arrival,
        day,
        month,
        hour,
        minute,
        temperature,
        altitude,
        phase,
        position,
    })
}

/// `[0-9]([A-Z]{3,4})[0-9].*?(position)`.
fn po6_phase(mut c: Cursor<'_>) -> Option<(&str, [&str; 6])> {
    c.exactly(1, digit)?;
    let start = c.pos();
    greedy(c, 3, 4, upper, |mut c| {
        let phase = c.since(start);
        c.exactly(1, digit)?;
        lazy(c, 0, ANY, not_newline, po6_position).map(|p| (phase, p))
    })
}

/// `([NS])\s*([0-9]{1,2})([0-9]{2}\.[0-9])([EW])\s*([0-9]{1,3})([0-9]{2}\.[0-9])`.
fn po6_position(mut c: Cursor<'_>) -> Option<[&str; 6]> {
    let north_south = c.one_of(&["N", "S"])?;
    c.skip_spaces();
    let start = c.pos();
    greedy(c, 1, 2, digit, |mut c| {
        let lat_deg = c.since(start);
        let lat_min = minutes(&mut c)?;
        let east_west = c.one_of(&["E", "W"])?;
        c.skip_spaces();
        let start = c.pos();
        greedy(c, 1, 3, digit, |mut c| {
            let lon_deg = c.since(start);
            let lon_min = minutes(&mut c)?;
            Some([north_south, lat_deg, lat_min, east_west, lon_deg, lon_min])
        })
    })
}

/// `[0-9]{2}\.[0-9]`.
fn minutes<'a>(c: &mut Cursor<'a>) -> Option<&'a str> {
    let mut k = *c;
    let start = k.pos();
    k.exactly(2, digit)?;
    k.lit(".")?;
    k.exactly(1, digit)?;
    *c = k;
    Some(k.since(start))
}

/// `\bSAT:\s*([-+]?[0-9]{1,2}(?:\.[0-9])?)(?:[^0-9.]|$)`.
pub(super) fn sat(rest: &str) -> Option<&str> {
    after_word(rest, "SAT:", |mut c| {
        c.skip_spaces();
        let start = c.pos();
        c.one_of(&["-", "+"]);
        greedy(c, 1, 2, digit, |c| {
            let mut tenths = c;
            if tenths.lit(".").is_some() && tenths.exactly(1, digit).is_some() && sat_end(tenths) {
                return Some(tenths.since(start));
            }
            sat_end(c).then(|| c.since(start))
        })
    })
}

fn sat_end(c: Cursor<'_>) -> bool {
    c.peek().is_none_or(|ch| !ch.is_ascii_digit() && ch != '.')
}

/// `\bALT:\s*(-?[0-9]{1,5})\b`.
pub(super) fn altitude(rest: &str) -> Option<&str> {
    after_word(rest, "ALT:", |mut c| {
        c.skip_spaces();
        let start = c.pos();
        c.eat("-");
        greedy(c, 1, 5, digit, |e| e.at_boundary().then(|| e.since(start)))
    })
}

/// `\bGMT:\s*([0-9]{2}):?([0-9]{2})(?::?([0-9]{2}))?(?:[^0-9:]|$)`.
pub(super) fn gmt(rest: &str) -> Option<(&str, &str, Option<&str>)> {
    after_word(rest, "GMT:", |mut c| {
        c.skip_spaces();
        let hours = c.exactly(2, digit)?;
        alt(c, &[":", ""], |mut c| {
            let minutes = c.exactly(2, digit)?;
            let seconds = alt(c, &[":", ""], |mut c| {
                let s = c.exactly(2, digit)?;
                gmt_end(c).then_some(s)
            });
            match seconds {
                Some(s) => Some((hours, minutes, Some(s))),
                None => gmt_end(c).then_some((hours, minutes, None)),
            }
        })
    })
}

fn gmt_end(c: Cursor<'_>) -> bool {
    c.peek().is_none_or(|ch| !ch.is_ascii_digit() && ch != ':')
}

/// `\bAID:\s*\.?([A-Z0-9]{1,2}-?[A-Z0-9]{2,5})\b`.
pub(super) fn aid(rest: &str) -> Option<&str> {
    after_word(rest, "AID:", |mut c| {
        c.skip_spaces();
        c.eat(".");
        let start = c.pos();
        registration(c, 5, |e| e.at_boundary().then(|| e.since(start)))
    })
}
