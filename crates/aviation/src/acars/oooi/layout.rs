//! The airline OOOI layouts, read by hand: each function matches what one of xng's patterns
//! matches, leftmost first.

use crate::acars::scan::{Cursor, alnum, decimal, decimal_or_dash, search, search_lines, upper};

/// `[A-Z]{4}|\*{4}`.
fn airport_or_stars<'a>(c: &mut Cursor<'a>) -> Option<&'a str> {
    c.exactly(4, upper).or_else(|| c.exactly(4, |x| x == '*'))
}

/// `[A-Z0-9]{4}|-{4}| {4}`.
fn station_or_blank<'a>(c: &mut Cursor<'a>) -> Option<&'a str> {
    c.exactly(4, alnum)
        .or_else(|| c.exactly(4, |x| x == '-'))
        .or_else(|| c.exactly(4, |x| x == ' '))
}

/// `[A-Z0-9-]{4}`.
fn station_or_dashes<'a>(c: &mut Cursor<'a>) -> Option<&'a str> {
    c.exactly(4, |x| alnum(x) || x == '-')
}

/// `\d{4}\b`.
fn time_word<'a>(c: &mut Cursor<'a>) -> Option<&'a str> {
    let mut k = *c;
    let time = k.exactly(4, decimal)?;
    k.at_boundary().then(|| {
        *c = k;
        time
    })
}

/// `^01(OUT |OFF |ON  |IN  )[A-Z0-9 ]*/DD(hhmm)(origin)(destination)`.
pub(super) fn label49(s: &str) -> Option<[&str; 4]> {
    let mut c = Cursor::new(s);
    c.lit("01")?;
    let event = c.one_of(&["OUT ", "OFF ", "ON  ", "IN  "])?;
    c.run(0, usize::MAX, |x| alnum(x) || x == ' ');
    c.lit("/")?;
    c.day(decimal)?;
    let time = c.exactly(4, decimal)?;
    let origin = airport_or_stars(&mut c)?;
    let destination = airport_or_stars(&mut c)?;
    Some([event, time, origin, destination])
}

/// `^OUT01(hhmm)\d{4}(dep)(arr)?`.
pub(super) fn compact_out(s: &str) -> Option<(&str, &str, Option<&str>)> {
    let mut c = Cursor::new(s);
    c.lit("OUT01")?;
    let time = c.exactly(4, decimal)?;
    c.exactly(4, decimal)?;
    let departure = c.exactly(4, upper)?;
    Some((time, departure, c.exactly(4, upper)))
}

pub(super) struct CompactOff<'a> {
    pub time: &'a str,
    pub departure: &'a str,
    pub arrival: &'a str,
    pub eta: Option<&'a str>,
}

/// `^OFF01(hhmm)(?:DIA\d{2})?(dep)(arr)(eta)?`.
pub(super) fn compact_off<'a>(s: &'a str) -> Option<CompactOff<'a>> {
    let mut c = Cursor::new(s);
    c.lit("OFF01")?;
    let time = c.exactly(4, decimal)?;
    let airports = |mut c: Cursor<'a>| {
        let departure = c.exactly(4, upper)?;
        let arrival = c.exactly(4, upper)?;
        let eta = c.exactly(4, decimal);
        Some(CompactOff {
            time,
            departure,
            arrival,
            eta,
        })
    };
    let mut k = c;
    if k.lit("DIA").is_some()
        && k.exactly(2, decimal).is_some()
        && let Some(off) = airports(k)
    {
        return Some(off);
    }
    airports(c)
}

/// `^(ONN|INN)01(hhmm)([A-Z]{4}|-{4})`.
pub(super) fn compact_on_in(s: &str) -> Option<[&str; 3]> {
    let mut c = Cursor::new(s);
    let event = c.one_of(&["ONN", "INN"])?;
    c.lit("01")?;
    let time = c.exactly(4, decimal)?;
    let station = c.exactly(4, upper).or_else(|| c.exactly(4, |x| x == '-'))?;
    Some([event, time, station])
}

pub(super) struct DayClock<'a> {
    pub event: &'a str,
    pub time: &'a str,
    pub first: &'a str,
    pub second: Option<&'a str>,
}

/// `^(OUT|OFF|ONN|INN)\d{2}A DD (hhmmss)(apt)(?:(apt)\d{6}|\d{4}(apt)?)`.
pub(super) fn day_clock(s: &str) -> Option<DayClock<'_>> {
    let mut c = Cursor::new(s);
    let event = c.one_of(&["OUT", "OFF", "ONN", "INN"])?;
    c.exactly(2, decimal)?;
    c.lit("A")?;
    c.day(decimal)?;
    let time = c.exactly(6, decimal)?;
    let first = c.exactly(4, upper)?;
    let mut k = c;
    let second = match k.exactly(4, upper) {
        Some(a) if k.exactly(6, decimal).is_some() => Some(a),
        _ => {
            c.exactly(4, decimal)?;
            c.exactly(4, upper)
        }
    };
    Some(DayClock {
        event,
        time,
        first,
        second,
    })
}

pub(super) struct DeltaHeader<'a> {
    pub label: &'a str,
    pub departure: &'a str,
    pub arrival: &'a str,
    pub end: usize,
}

/// `^(DD|  )HH(1[0-5]) (stn) (stn)\d\r?\n\t?`.
pub(super) fn delta_header(s: &str) -> Option<DeltaHeader<'_>> {
    let mut c = Cursor::new(s);
    if c.day(decimal).is_none() {
        c.lit("  ")?;
    }
    c.hour(decimal)?;
    let start = c.pos();
    c.lit("1")?;
    c.exactly(1, |x| matches!(x, '0'..='5'))?;
    let label = c.since(start);
    c.lit(" ")?;
    let departure = station_or_blank(&mut c)?;
    c.lit(" ")?;
    let arrival = station_or_blank(&mut c)?;
    c.exactly(1, decimal)?;
    c.newline()?;
    c.eat("\t");
    Some(DeltaHeader {
        label,
        departure,
        arrival,
        end: c.pos(),
    })
}

/// `^(?:\d{4}| {4})`: the flight number or its blank.
fn delta_flight(s: &str) -> Option<Cursor<'_>> {
    let mut c = Cursor::new(s);
    c.exactly(4, decimal)
        .or_else(|| c.exactly(4, |x| x == ' '))?;
    Some(c)
}

/// `[\d ]`.
fn decimal_or_space(c: char) -> bool {
    c == ' ' || decimal(c)
}

/// `[\d -]`.
fn decimal_space_or_dash(c: char) -> bool {
    c == ' ' || decimal_or_dash(c)
}

/// `^F(\d{4})\d{4}[\d-]{4}[\d -]{4}`: the OUT time.
pub(super) fn delta_out(body: &str) -> Option<&str> {
    let mut c = delta_flight(body)?;
    let out = c.exactly(4, decimal)?;
    c.exactly(4, decimal)?;
    c.exactly(4, decimal_or_dash)?;
    c.exactly(4, decimal_space_or_dash)?;
    Some(out)
}

/// `^F([\d-]{4})\d{4}[\d -]{12}([\d -]{4})[\d -]{4}`: the OFF and OUT times.
pub(super) fn delta_off(body: &str) -> Option<[&str; 2]> {
    let mut c = delta_flight(body)?;
    let off = c.exactly(4, decimal_or_dash)?;
    c.exactly(4, decimal)?;
    c.exactly(12, decimal_space_or_dash)?;
    let out = c.exactly(4, decimal_space_or_dash)?;
    c.exactly(4, decimal_space_or_dash)?;
    Some([off, out])
}

/// `^F(\d{4})\d{4} *(?:\r?\n|$)`: the ON time.
pub(super) fn delta_on(body: &str) -> Option<&str> {
    let mut c = delta_flight(body)?;
    let on = c.exactly(4, decimal)?;
    c.exactly(4, decimal)?;
    c.run(0, usize::MAX, |x| x == ' ');
    (c.at_end() || c.newline().is_some()).then_some(on)
}

/// `^F(\d{4})[\d ]{4}[\d ]{4} *$`: the IN time.
pub(super) fn delta_in(line: &str) -> Option<&str> {
    let mut c = delta_flight(line)?;
    let time = c.exactly(4, decimal)?;
    c.exactly(8, decimal_or_space)?;
    c.run(0, usize::MAX, |x| x == ' ');
    c.at_end().then_some(time)
}

/// `^F(\d{4})[\d ]{4}\S`: the IN time.
pub(super) fn delta_summary(line: &str) -> Option<&str> {
    let mut c = delta_flight(line)?;
    let time = c.exactly(4, decimal)?;
    c.exactly(4, decimal_or_space)?;
    c.exactly(1, |x| !x.is_whitespace())?;
    Some(time)
}

/// `,|\s|$`.
fn csv_end(c: &mut Cursor<'_>) -> Option<()> {
    if c.at_end() {
        return Some(());
    }
    c.exactly(1, |x| x == ',' || x.is_whitespace()).map(drop)
}

/// `V\d{2},[^,]*,(stn),(stn),`.
fn csv_route<'a>(c: &mut Cursor<'a>) -> Option<[&'a str; 2]> {
    c.lit("V")?;
    c.exactly(2, decimal)?;
    c.lit(",")?;
    c.run(0, usize::MAX, |x| x != ',');
    c.lit(",")?;
    let departure = station_or_dashes(c)?;
    c.lit(",")?;
    let arrival = station_or_dashes(c)?;
    c.lit(",")?;
    Some([departure, arrival])
}

pub(super) struct CsvVersion<'a> {
    pub kind: &'a str,
    pub departure: &'a str,
    pub arrival: &'a str,
    pub first: &'a str,
    pub second: Option<&'a str>,
    pub third: Option<&'a str>,
}

/// `^(OUT|OFF|ONE),V..,..,(stn),(stn),(\d{4})E(?:([\d-]{4})E(?:(\d{4})E)?)?`, `E` an end.
pub(super) fn csv_version(s: &str) -> Option<CsvVersion<'_>> {
    let mut c = Cursor::new(s);
    let kind = c.one_of(&["OUT", "OFF", "ONE"])?;
    c.lit(",")?;
    let [departure, arrival] = csv_route(&mut c)?;
    let first = c.exactly(4, decimal)?;
    csv_end(&mut c)?;
    let (mut second, mut third) = (None, None);
    if let Some(v) = c.exactly(4, decimal_or_dash)
        && csv_end(&mut c).is_some()
    {
        second = Some(v);
        if let Some(w) = c.exactly(4, decimal)
            && csv_end(&mut c).is_some()
        {
            third = Some(w);
        }
    }
    Some(CsvVersion {
        kind,
        departure,
        arrival,
        first,
        second,
        third,
    })
}

/// `^CAR,V..,..,[A-Z0-9]*,DDMMMYY,(stn),(stn),\d{2},[A-Z]\r?\n` then four `([\d-]{4}),`:
/// the route and the OUT, OFF, ON and IN times.
pub(super) fn csv_car(s: &str) -> Option<[&str; 6]> {
    let mut c = Cursor::new(s);
    c.lit("CAR,V")?;
    c.exactly(2, decimal)?;
    c.lit(",")?;
    c.run(0, usize::MAX, |x| x != ',');
    c.lit(",")?;
    c.run(0, usize::MAX, alnum);
    c.lit(",")?;
    c.exactly(2, decimal)?;
    c.exactly(3, upper)?;
    c.exactly(2, decimal)?;
    c.lit(",")?;
    let departure = station_or_dashes(&mut c)?;
    c.lit(",")?;
    let arrival = station_or_dashes(&mut c)?;
    c.lit(",")?;
    c.exactly(2, decimal)?;
    c.lit(",")?;
    c.exactly(1, upper)?;
    c.newline()?;
    let mut times = [""; 4];
    for t in &mut times {
        *t = c.exactly(4, decimal_or_dash)?;
        c.lit(",")?;
    }
    let [out, off, on, inn] = times;
    Some([departure, arrival, out, off, on, inn])
}

/// `\bOUT:\s*(t)\s+OFF:\s*(t)\s*\r?\n\s*IN:\s*(t)\s+ON:\s*(t)`: OUT, OFF, IN, ON.
pub(super) fn colon_times(s: &str) -> Option<[&str; 4]> {
    search(s, |mut c| {
        if !c.at_boundary() {
            return None;
        }
        c.lit("OUT:")?;
        c.skip_spaces();
        let out = c.exactly(4, decimal_or_dash)?;
        c.spaces()?;
        c.lit("OFF:")?;
        c.skip_spaces();
        let off = c.exactly(4, decimal_or_dash)?;
        let gap = c.pos();
        c.skip_spaces();
        if !c.since(gap).contains('\n') {
            return None;
        }
        c.lit("IN:")?;
        c.skip_spaces();
        let inn = c.exactly(4, decimal_or_dash)?;
        c.spaces()?;
        c.lit("ON:")?;
        c.skip_spaces();
        let on = c.exactly(4, decimal_or_dash)?;
        Some([out, off, inn, on])
    })
}

/// `[A-Z0-9]{3,8}/DD/DD`, an Air Canada flight and its days.
fn air_canada_flight(c: &mut Cursor<'_>) -> Option<()> {
    c.run(3, 8, alnum)?;
    c.lit("/")?;
    c.day(decimal)?;
    c.lit("/")?;
    c.day(decimal)?;
    Some(())
}

/// ` ([A-Z]{3}) (\d{4})Z`.
fn air_canada_station_time<'a>(c: &mut Cursor<'a>) -> Option<[&'a str; 2]> {
    c.lit(" ")?;
    let station = c.exactly(3, upper)?;
    c.lit(" ")?;
    let time = c.exactly(4, decimal)?;
    c.lit("Z")?;
    Some([station, time])
}

/// `^PSHBK FLT/DD/DD (stn) (hhmm)Z`.
pub(super) fn pushback(s: &str) -> Option<[&str; 2]> {
    let mut c = Cursor::new(s);
    c.lit("PSHBK ")?;
    air_canada_flight(&mut c)?;
    air_canada_station_time(&mut c)
}

/// `^(KIND) FLT/DD/DD (stn) (hhmm)Z\s*$` for one of `kinds`: the kind, station and time.
pub(super) fn air_canada_line<'a>(s: &'a str, kinds: &[&'a str]) -> Option<[&'a str; 3]> {
    let mut c = Cursor::new(s);
    let kind = c.one_of(kinds)?;
    c.lit(" ")?;
    air_canada_flight(&mut c)?;
    let [station, time] = air_canada_station_time(&mut c)?;
    c.skip_spaces();
    c.at_end().then_some([kind, station, time])
}

/// `^AGFSR FLT/DD/DD/([A-Z]{3})([A-Z]{3})/\d{4}Z/`.
pub(super) fn agfsr(s: &str) -> Option<[&str; 2]> {
    let mut c = Cursor::new(s);
    c.lit("AGFSR ")?;
    air_canada_flight(&mut c)?;
    c.lit("/")?;
    let departure = c.exactly(3, upper)?;
    let arrival = c.exactly(3, upper)?;
    c.lit("/")?;
    c.exactly(4, decimal)?;
    c.lit("Z/")?;
    Some([departure, arrival])
}

/// `^:PAD11\r?\nUTC\r?\nARRIVAL- [A-Z0-9]{4,6} +[A-Z0-9]{2}\d{1,4} *\r?\n(?:STAND \S+ +)?WORD (\d{4}) //`.
pub(super) fn arrival_uplink<'a>(s: &'a str, word: &str) -> Option<&'a str> {
    let mut c = Cursor::new(s);
    c.lit(":PAD11")?;
    c.newline()?;
    c.lit("UTC")?;
    c.newline()?;
    c.lit("ARRIVAL- ")?;
    c.run(4, 6, alnum)?;
    c.run(1, usize::MAX, |x| x == ' ')?;
    c.exactly(2, alnum)?;
    c.run(1, 4, decimal)?;
    c.run(0, usize::MAX, |x| x == ' ');
    c.newline()?;
    let time = |mut c: Cursor<'a>| {
        c.lit(word)?;
        c.lit(" ")?;
        let t = c.exactly(4, decimal)?;
        c.lit(" //")?;
        Some(t)
    };
    let mut k = c;
    if k.lit("STAND ").is_some()
        && k.run(1, usize::MAX, |x| !x.is_whitespace()).is_some()
        && k.run(1, usize::MAX, |x| x == ' ').is_some()
        && let Some(t) = time(k)
    {
        return Some(t);
    }
    time(c)
}

/// `^\dPAD11/SLOT\r?\n\t?FLT REG\r?\n\t?STD \d{4} STA \d{4}\r?\n\t?ATD (\d{4})\b`.
pub(super) fn slot_uplink(s: &str) -> Option<&str> {
    let mut c = Cursor::new(s);
    c.exactly(1, decimal)?;
    c.lit("PAD11/SLOT")?;
    c.newline()?;
    c.eat("\t");
    c.exactly(2, alnum)?;
    c.run(1, 4, decimal)?;
    c.lit(" ")?;
    c.run(4, 6, alnum)?;
    c.newline()?;
    c.eat("\t");
    c.lit("STD ")?;
    c.exactly(4, decimal)?;
    c.lit(" STA ")?;
    c.exactly(4, decimal)?;
    c.newline()?;
    c.eat("\t");
    c.lit("ATD ")?;
    time_word(&mut c)
}

/// `^ETA,V..,..,(stn),(stn),(\d{4})\b`.
pub(super) fn csv_eta(s: &str) -> Option<[&str; 3]> {
    let mut c = Cursor::new(s);
    c.lit("ETA,")?;
    let [departure, arrival] = csv_route(&mut c)?;
    Some([departure, arrival, time_word(&mut c)?])
}

pub(super) struct HeaderEstimate<'a> {
    pub kind: &'a str,
    pub departure: &'a str,
    pub arrival: &'a str,
    pub end: usize,
}

/// `(?:^|,)\d[0-9A-Z]\d{2} (POSRPT|ETA|INRANG|DEPDLY)[ /]+[A-Z0-9]{1,8} *(?:/ORGDATE\d{4})?/(?:DD +)?(stn)/(stn)\b`.
pub(super) fn header_estimate(s: &str) -> Option<HeaderEstimate<'_>> {
    search(s, |c| {
        let anchored = if c.pos() == 0 {
            estimate_header_at(c)
        } else {
            None
        };
        anchored.or_else(|| {
            let mut c = c;
            c.lit(",")?;
            estimate_header_at(c)
        })
    })
}

fn estimate_header_at(mut c: Cursor<'_>) -> Option<HeaderEstimate<'_>> {
    c.exactly(1, decimal)?;
    c.exactly(1, alnum)?;
    c.exactly(2, decimal)?;
    c.lit(" ")?;
    let kind = c.one_of(&["POSRPT", "ETA", "INRANG", "DEPDLY"])?;
    c.run(1, usize::MAX, |x| x == ' ' || x == '/')?;
    c.run(1, 8, alnum)?;
    c.run(0, usize::MAX, |x| x == ' ');
    let mut k = c;
    if k.lit("/ORGDATE").is_some()
        && k.exactly(4, decimal).is_some()
        && let Some(h) = estimate_route(k, kind)
    {
        return Some(h);
    }
    estimate_route(c, kind)
}

/// `/(?:DD +)?(stn)/(stn)\b`.
fn estimate_route<'a>(mut c: Cursor<'a>, kind: &'a str) -> Option<HeaderEstimate<'a>> {
    c.lit("/")?;
    let route = |mut c: Cursor<'a>| {
        let departure = c.exactly(4, alnum)?;
        c.lit("/")?;
        let arrival = c.exactly(4, alnum)?;
        c.at_boundary().then(|| HeaderEstimate {
            kind,
            departure,
            arrival,
            end: c.pos(),
        })
    };
    let mut k = c;
    if k.day(decimal).is_some()
        && k.run(1, usize::MAX, |x| x == ' ').is_some()
        && let Some(h) = route(k)
    {
        return Some(h);
    }
    route(c)
}

/// `(?:^|[/\s])ETA ?(\d{4})\b`.
pub(super) fn estimate_tag<'a>(s: &'a str) -> Option<&'a str> {
    let value = |mut c: Cursor<'a>| {
        c.lit("ETA")?;
        let mut k = c;
        if k.eat(" ")
            && let Some(t) = time_word(&mut k)
        {
            return Some(t);
        }
        time_word(&mut c)
    };
    search(s, |c| {
        let anchored = if c.pos() == 0 { value(c) } else { None };
        anchored.or_else(|| {
            let mut c = c;
            c.exactly(1, |x| x == '/' || x.is_whitespace())?;
            value(c)
        })
    })
}

/// `(?m)^ATD (\d{4})/ETD \d{4}\b`.
pub(super) fn depdly_atd(s: &str) -> Option<&str> {
    search_lines(s, |mut c| {
        c.lit("ATD ")?;
        let atd = c.exactly(4, decimal)?;
        c.lit("/ETD ")?;
        time_word(&mut c)?;
        Some(atd)
    })
}

/// `^ETA ?RPT\r?\nETA (\d{4})\b`.
pub(super) fn gol_eta(s: &str) -> Option<&str> {
    let mut c = Cursor::new(s);
    c.lit("ETA")?;
    c.eat(" ");
    c.lit("RPT")?;
    c.newline()?;
    c.lit("ETA ")?;
    time_word(&mut c)
}

/// `^V\d{2}CA\d{3}/`.
fn sas_header(s: &str) -> Option<Cursor<'_>> {
    let mut c = Cursor::new(s);
    c.lit("V")?;
    c.exactly(2, decimal)?;
    c.lit("CA")?;
    c.exactly(3, decimal)?;
    c.lit("/")?;
    Some(c)
}

/// `^V..CA.../ETA-\d{2}/(\d{4})/`.
pub(super) fn sas_eta(s: &str) -> Option<&str> {
    let mut c = sas_header(s)?;
    c.lit("ETA-")?;
    c.exactly(2, decimal)?;
    c.lit("/")?;
    let eta = c.exactly(4, decimal)?;
    c.lit("/")?;
    Some(eta)
}

/// `^V..CA.../OFFRP/(stn)/(stn)/DD/(\d{4})/(?:ETA(\d{4})/)?`.
pub(super) fn sas_offrp(s: &str) -> Option<([&str; 3], Option<&str>)> {
    let mut c = sas_header(s)?;
    c.lit("OFFRP/")?;
    let departure = c.exactly(4, alnum)?;
    c.lit("/")?;
    let arrival = c.exactly(4, alnum)?;
    c.lit("/")?;
    c.day(decimal)?;
    c.lit("/")?;
    let off = c.exactly(4, decimal)?;
    c.lit("/")?;
    Some(([departure, arrival, off], sas_eta_tag(c)))
}

/// `ETA(\d{4})/`.
fn sas_eta_tag(mut c: Cursor<'_>) -> Option<&str> {
    c.lit("ETA")?;
    let eta = c.exactly(4, decimal)?;
    c.lit("/")?;
    Some(eta)
}

/// `^ETA\d{2}A DD \d{6}[A-Z]{3}\d{1,4} (apt)(apt)DD(\d{4})`.
pub(super) fn klm_eta(s: &str) -> Option<[&str; 3]> {
    let mut c = Cursor::new(s);
    c.lit("ETA")?;
    c.exactly(2, decimal)?;
    c.lit("A")?;
    c.day(decimal)?;
    c.exactly(6, decimal)?;
    c.exactly(3, upper)?;
    c.run(1, 4, decimal)?;
    c.lit(" ")?;
    let departure = c.exactly(4, upper)?;
    let arrival = c.exactly(4, upper)?;
    c.day(decimal)?;
    Some([departure, arrival, c.exactly(4, decimal)?])
}

/// `^PRESENT POSITION REPORT\r?\nDMY \d{6},UTC \d{6},.*,ETA (\d{4})\b`.
pub(super) fn present_position(s: &str) -> Option<&str> {
    let mut c = Cursor::new(s);
    c.lit("PRESENT POSITION REPORT")?;
    c.newline()?;
    c.lit("DMY ")?;
    c.exactly(6, decimal)?;
    c.lit(",UTC ")?;
    c.exactly(6, decimal)?;
    c.lit(",")?;
    c.last_on_line(|mut c| {
        c.lit(",ETA ")?;
        time_word(&mut c)
    })
}

/// `^/ETA (\d{4})/LAT `.
pub(super) fn label3a_eta(s: &str) -> Option<&str> {
    let mut c = Cursor::new(s);
    c.lit("/ETA ")?;
    let eta = c.exactly(4, decimal)?;
    c.lit("/LAT ")?;
    Some(eta)
}

/// `^/[A-Z0-9]{2}\d{1,4}/ETA\d{2}/\d{6}/(apt)/(apt)/[A-Z]{4}/\S*\r?\n(\d{4})/`.
pub(super) fn finnair_eta(s: &str) -> Option<[&str; 3]> {
    let mut c = Cursor::new(s);
    c.lit("/")?;
    c.exactly(2, alnum)?;
    c.run(1, 4, decimal)?;
    c.lit("/ETA")?;
    c.exactly(2, decimal)?;
    c.lit("/")?;
    c.exactly(6, decimal)?;
    c.lit("/")?;
    let departure = c.exactly(4, upper)?;
    c.lit("/")?;
    let arrival = c.exactly(4, upper)?;
    c.lit("/")?;
    c.exactly(4, upper)?;
    c.lit("/")?;
    c.run(0, usize::MAX, |x| !x.is_whitespace());
    c.newline()?;
    let eta = c.exactly(4, decimal)?;
    c.lit("/")?;
    Some([departure, arrival, eta])
}

/// `(?m)\ATRAKK \d{4} [\s\S]*?^ETA (\d{4}) EFOB`.
pub(super) fn trakk_eta(s: &str) -> Option<&str> {
    let mut c = Cursor::new(s);
    c.lit("TRAKK ")?;
    c.exactly(4, decimal)?;
    c.lit(" ")?;
    c.each_line_start(|mut c| {
        c.lit("ETA ")?;
        let eta = c.exactly(4, decimal)?;
        c.lit(" EFOB")?;
        Some(eta)
    })
}

/// `(?m)^\t?(?:-\s+)?FPR\r?\n\t?\. FLT \d{1,4} +[A-Z]{3}-[A-Z]{3} SKD ARR`: where it ends.
pub(super) fn fpr_header(s: &str) -> Option<usize> {
    let rest = |mut c: Cursor<'_>| {
        c.lit("FPR")?;
        c.newline()?;
        c.eat("\t");
        c.lit(". FLT ")?;
        c.run(1, 4, decimal)?;
        c.run(1, usize::MAX, |x| x == ' ')?;
        c.exactly(3, upper)?;
        c.lit("-")?;
        c.exactly(3, upper)?;
        c.lit(" SKD ARR")?;
        Some(c.pos())
    };
    search_lines(s, |mut c| {
        c.eat("\t");
        let mut k = c;
        if k.lit("-").is_some()
            && k.spaces().is_some()
            && let Some(end) = rest(k)
        {
            return Some(end);
        }
        rest(c)
    })
}

/// Each `(?m)^\t?  (OUT|OFF|ON|IN) {2}(\d{4}) ` in `s`: the event and its time.
pub(super) fn fpr_times(s: &str) -> impl Iterator<Item = [&str; 2]> {
    s.split('\n').filter_map(|line| {
        let mut c = Cursor::new(line);
        c.eat("\t");
        c.lit("  ")?;
        let event = c.one_of(&["OUT", "OFF", "ON", "IN"])?;
        c.lit("  ")?;
        let time = c.exactly(4, decimal)?;
        c.lit(" ")?;
        Some([event, time])
    })
}

/// `(?m)^\t?-  FLT# \d{1,4}-\d{2} +(stn) +\d{2}:\d{2}\r?\n\t?PART 117 +RLS \d+ +ACT DEP (\d{4})\b`.
pub(super) fn united_duty(s: &str) -> Option<[&str; 2]> {
    let spaces = |c: &mut Cursor<'_>| c.run(1, usize::MAX, |x| x == ' ').map(drop);
    search_lines(s, |mut c| {
        c.eat("\t");
        c.lit("-  FLT# ")?;
        c.run(1, 4, decimal)?;
        c.lit("-")?;
        c.exactly(2, decimal)?;
        spaces(&mut c)?;
        let station = c.exactly(4, alnum)?;
        spaces(&mut c)?;
        c.exactly(2, decimal)?;
        c.lit(":")?;
        c.exactly(2, decimal)?;
        c.newline()?;
        c.eat("\t");
        c.lit("PART 117")?;
        spaces(&mut c)?;
        c.lit("RLS ")?;
        c.run(1, usize::MAX, decimal)?;
        spaces(&mut c)?;
        c.lit("ACT DEP ")?;
        Some([station, time_word(&mut c)?])
    })
}
