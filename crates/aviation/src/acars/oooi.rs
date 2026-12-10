//! OOOI (OUT / OFF / ON / IN) event extraction from ACARS message text.
//!
//! Many ACARS labels carry the standard gate/wheels flight events plus the
//! departure / destination airports and an estimated time of arrival, in a
//! fixed per-label text layout. This module is a clean-room port of
//! f00b4r0/acarsdec's `label.c` (`DecodeLabel` + the per-label `label_*`
//! helpers), facts only, reimplemented in safe Rust with bounds checks and
//! field validation that acarsdec's raw `memcpy`s omit.
//!
//! The emitted field names match acarsdec's `output.c` JSON exactly:
//! `depa` (departure airport, `sa`), `dsta` (destination, `da`), `eta`,
//! `gtout` (gate-out, `gout`), `gtin` (gate-in, `gin`), `wloff`
//! (wheels-off, `woff`), `wlin` (wheels-on, `won`).
//!
//! Ported from xng (MIT, Kevin Elliott and the xng contributors), `xng-acars/src/oooi.rs`.

use serde::Serialize;

mod layout;

/// Decoded OOOI fields. Empty fields are omitted from serialization; an
/// all-empty result is reported as `None` by [`decode`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Oooi {
    /// Departure airport (acarsdec `sa`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depa: Option<String>,
    /// Destination airport (acarsdec `da`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dsta: Option<String>,
    /// Estimated time of arrival, HHMM UTC.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eta: Option<String>,
    /// Gate-out (OUT) time, HHMM UTC (acarsdec `gout`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gtout: Option<String>,
    /// Gate-in (IN) time, HHMM UTC (acarsdec `gin`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gtin: Option<String>,
    /// Wheels-off (OFF) time, HHMM UTC (acarsdec `woff`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wloff: Option<String>,
    /// Wheels-on (ON) time, HHMM UTC (acarsdec `won`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wlin: Option<String>,
}

impl Oooi {
    fn is_empty(&self) -> bool {
        self.depa.is_none()
            && self.dsta.is_none()
            && self.eta.is_none()
            && self.gtout.is_none()
            && self.gtin.is_none()
            && self.wloff.is_none()
            && self.wlin.is_none()
    }
}

/// A 4-character airport identifier: letters/digits only, no spaces or
/// padding. Returns `None` (the field is dropped) when the slice is missing
/// or implausible: acarsdec copies the bytes unconditionally; we validate.
fn airport(txt: &[u8], at: usize) -> Option<String> {
    let s = txt.get(at..at + 4)?;
    if s.iter()
        .all(|&c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        Some(String::from_utf8_lossy(s).into_owned())
    } else {
        None
    }
}

/// A 4-digit HHMM time field. Validates the hours/minutes range.
fn time4(txt: &[u8], at: usize) -> Option<String> {
    let s = txt.get(at..at + 4)?;
    if !s.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let hh = (s[0] - b'0') * 10 + (s[1] - b'0');
    let mm = (s[2] - b'0') * 10 + (s[3] - b'0');
    if hh > 23 || mm > 59 {
        return None;
    }
    Some(String::from_utf8_lossy(s).into_owned())
}

/// `txt[at] == c`?
fn at_is(txt: &[u8], at: usize, c: u8) -> bool {
    txt.get(at) == Some(&c)
}

fn starts(txt: &[u8], prefix: &[u8]) -> bool {
    txt.len() >= prefix.len() && &txt[..prefix.len()] == prefix
}

/// A 4- or 6-digit HHMM[SS] value, returned as HHMM.
fn clock(s: &str) -> Option<String> {
    let b = s.as_bytes();
    if b.len() != 4 && b.len() != 6 {
        return None;
    }
    if b.len() == 6 && (!b[4].is_ascii_digit() || !b[5].is_ascii_digit() || (b[4] - b'0') > 5) {
        return None;
    }
    time4(b, 0)
}

/// A 4-character ICAO-style airport (`----` and other padding rejected).
fn icao(s: &str) -> Option<String> {
    if s.len() == 4 {
        airport(s.as_bytes(), 0)
    } else {
        None
    }
}

/// A 3-letter IATA station (`---` and `///` rejected).
fn iata(t: &[u8], at: usize) -> Option<String> {
    let s = t.get(at..at + 3)?;
    if s.iter().all(u8::is_ascii_uppercase) {
        Some(String::from_utf8_lossy(s).into_owned())
    } else {
        None
    }
}

/// Puts `time` (HHMM) in the field for `event` (OUT/OFF/ON/IN).
fn set_event(o: &mut Oooi, event: &str, time: Option<String>) {
    let Some(time) = time else { return };
    match event {
        "OUT" => o.gtout = Some(time),
        "OFF" => o.wloff = Some(time),
        "ON" | "ONN" => o.wlin = Some(time),
        "IN" | "INN" => o.gtin = Some(time),
        _ => {}
    }
}

fn has_time(o: &Oooi) -> bool {
    o.gtout.is_some() || o.wloff.is_some() || o.wlin.is_some() || o.gtin.is_some()
}

fn decode_report(label: &str, text: &str) -> Option<Oooi> {
    match label {
        "31" => csv_eta_report(text).or_else(|| airline_report(text)),
        "80" => airline_report(text)
            .or_else(|| header_estimate(text))
            .or_else(|| gol_eta(text)),
        "33" => airline_report(text).or_else(|| gol_eta(text)),
        "30" | "32" | "82" | "8D" => airline_report(text),
        "28" => header_estimate(text),
        "83" => sas_eta(text).or_else(|| header_estimate(text)),
        "8B" => sas_offrp(text),
        "10" => delta_report(label, text)
            .or_else(|| day_clock_report(text))
            .or_else(|| arrival_uplink(text))
            .or_else(|| slot_uplink(text))
            .or_else(|| arrival_eta_uplink(text))
            .or_else(|| klm_eta(text)),
        "11" | "12" | "13" | "14" => delta_report(label, text)
            .or_else(|| numbered_report(text))
            .or_else(|| united_report(text))
            .or_else(|| compact_report(text))
            .or_else(|| day_clock_report(text))
            .or_else(|| csv_version_report(text))
            .or_else(|| {
                if label == "11" {
                    arrival_uplink(text).or_else(|| arrival_eta_uplink(text))
                } else {
                    None
                }
            })
            .or_else(|| {
                if label == "14" {
                    present_position(text)
                } else {
                    None
                }
            }),
        "15" => delta_report(label, text).or_else(|| united_report(text)),
        "16" => csv_car_report(text).or_else(|| united_report(text)),
        "17" | "18" => united_report(text),
        "C1" => colon_times_report(text)
            .or_else(|| fpr_report(text))
            .or_else(|| united_duty_report(text)),
        "RA" => colon_times_report(text),
        "40" => fpr_report(text),
        "1M" => finnair_eta(text),
        "3A" => label3a_eta(text),
        "81" => trakk_eta(text),
        "4T" => pushback_report(text)
            .or_else(|| air_canada_event(text))
            .or_else(|| agfsr_report(text))
            .or_else(|| air_canada_eta(text)),
        "22" => numbered_report(text).or_else(|| label22_csv(text)),
        "44" => label44_report(text),
        "49" => label49_report(text),
        "QC" | "QD" | "QE" | "QF" => text_report(text).or_else(|| station_report(label, text)),
        _ => None,
    }
}

/// `1101 OFFRP  0001/21 KDCA/KSEA .N535AS\r\n/OUT 1258/OFF 1318/FOB 0391/ETA 1822`
/// (also SUMMRY, OUTRP, ONRP, INRP; `JetBlue` prefixes `/FB 0242/AD TJSJ/<pos>,`).
fn airline_report(text: &str) -> Option<Oooi> {
    let first = text.split(['\r', '\n']).next().unwrap_or("");
    let (kw_at, kw) = ["OUTRP", "OFFRP", "ONRP", "INRP", "SUMMRY"]
        .iter()
        .find_map(|kw| {
            first.match_indices(kw).find_map(|(i, _)| {
                let before_ok = i == 0 || first.as_bytes()[i - 1] == b' ';
                let after_ok = first.as_bytes().get(i + kw.len()) == Some(&b' ');
                (before_ok && after_ok).then_some((i, *kw))
            })
        })?;
    let after = &text[kw_at + kw.len()..];
    let mut words = after.split_whitespace();
    let flight_day = words.next()?;
    let route = words.next()?;
    if !flight_day.contains('/') {
        return None;
    }
    let (dep, arr) = route.split_once('/')?;
    let mut o = Oooi {
        depa: icao(dep),
        dsta: icao(arr),
        ..Oooi::default()
    };
    let rest = &after[after.find(route)? + route.len()..];
    for tag in rest.split('/') {
        let mut kv = tag.split_whitespace();
        let (Some(key), Some(val)) = (kv.next(), kv.next()) else {
            continue;
        };
        match key {
            "OUT" | "OFF" | "ON" | "IN" => set_event(&mut o, key, clock(val)),
            "ETA" => o.eta = clock(val),
            _ => {}
        }
    }
    has_time(&o).then_some(o)
}

/// `OUT01    ETH309/22220151HKJKHAAB\r\n0151 ...` on labels 11-14, and
/// `OFF01YX5763/21212240KDCAKLGA224047  77` (HHMMSS inline) on label 22.
fn numbered_report(text: &str) -> Option<Oooi> {
    let text = strip_block_header(text);
    let event = ["OUT", "OFF", "ONN", "INN"]
        .into_iter()
        .find(|e| text.starts_with(&format!("{e}01")))?;
    let slash = text.find('/')?;
    let flight = &text[5..slash];
    let flight_ok = flight
        .bytes()
        .all(|c| c == b' ' || c.is_ascii_alphanumeric());
    if flight.is_empty() || flight.len() > 10 || !flight_ok {
        return None;
    }
    let t = &text.as_bytes()[slash + 1..];
    if t.len() < 16 || !t[..8].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let mut o = Oooi {
        depa: airport(t, 8),
        dsta: airport(t, 12),
        ..Oooi::default()
    };
    o.depa.as_ref()?;
    let tail = text.get(slash + 17..)?;
    let time = if let Some(line) = tail
        .strip_prefix("\r\n")
        .or_else(|| tail.strip_prefix('\n'))
    {
        let line = line.strip_prefix('\t').unwrap_or(line);
        line.get(..4).and_then(clock)
    } else {
        tail.get(..6).and_then(clock)
    };
    set_event(&mut o, event, time);
    has_time(&o).then_some(o)
}

/// Label 49 flight-phase report whose code is an OOOI event:
/// `01OFF     APZ136/211728KIADRKSI\r\n+  383182.8+ 21.1`. 01 + code (4,
/// padded) + callsign + `/` + DDHHMM + origin + destination; the header time
/// is the event time. Phase pairs (`TOIC`, `ERDC`, ...) carry no OOOI time.
/// Same as acars-decoder-typescript `Label_49` (#578).
fn label49_report(text: &str) -> Option<Oooi> {
    let [event, time, origin, destination] = layout::label49(text)?;
    let mut o = Oooi {
        depa: icao(origin),
        dsta: icao(destination),
        ..Oooi::default()
    };
    set_event(&mut o, event.trim_end(), clock(time));
    has_time(&o).then_some(o)
}

/// Label 22 `OFF02\r\nKOAK,KLAS,1839,17.2`.
fn label22_csv(text: &str) -> Option<Oooi> {
    let body = text.strip_prefix("OFF02")?.trim_start_matches(['\r', '\n']);
    let f: Vec<&str> = body.split(',').collect();
    if f.len() < 3 {
        return None;
    }
    let mut o = Oooi {
        depa: icao(f[0]),
        dsta: icao(f[1]),
        ..Oooi::default()
    };
    set_event(&mut o, "OFF", clock(f[2]));
    has_time(&o).then_some(o)
}

/// Label 44 `OFF02,N35575W115081,KHND,KPSP,1121,0458,0530,016.8`
/// (position, departure, arrival, MMDD, event time; OFF also has an ETA).
fn label44_report(text: &str) -> Option<Oooi> {
    let body = text.strip_prefix("00").unwrap_or(text);
    let f: Vec<&str> = body.split(',').collect();
    if f.len() < 6 {
        return None;
    }
    let event = ["OFF", "ON", "IN"].into_iter().find(|e| {
        f[0].len() == e.len() + 2
            && f[0].starts_with(e)
            && matches!(&f[0][e.len()..], "01" | "02" | "03")
    })?;
    let mut o = Oooi {
        depa: icao(f[2]),
        dsta: icao(f[3]),
        ..Oooi::default()
    };
    set_event(&mut o, event, clock(f[5]));
    if event == "OFF" {
        o.eta = f.get(6).and_then(|v| clock(v));
    }
    has_time(&o).then_some(o)
}

/// `-------------------OUT REPORT\r\nDEP RCKU,OUT 1118,FOB 106` on QE/QF/QC/QD,
/// also `M77ASC4873---OUT REPORT,DEP ZSQD,...` and `...INNRPT\n\tDES ZGSZ,...`.
fn text_report(text: &str) -> Option<Oooi> {
    let s = match text.find('-') {
        Some(i) if i == 0 || i == 10 => text[i..].trim_start_matches('-'),
        _ => text,
    };
    let event = ["OUT", "OFF", "ONN", "INN", "ON", "IN"]
        .into_iter()
        .find(|e| s.starts_with(e))?;
    let s = s[event.len()..].trim_start_matches(' ');
    let body = s.strip_prefix("REPORT").or_else(|| s.strip_prefix("RPT"))?;
    let mut o = Oooi::default();
    for field in body.split(',') {
        let mut kv = field.split_whitespace();
        let (Some(key), Some(val)) = (kv.next(), kv.next()) else {
            continue;
        };
        match key {
            "DEP" => o.depa = icao(val),
            "DES" => o.dsta = icao(val),
            "ETA" => o.eta = clock(val),
            "OUT" | "OFF" | "ON" | "IN" => set_event(&mut o, key, clock(val)),
            _ => {}
        }
    }
    has_time(&o).then_some(o)
}

/// Short layout with 3-letter IATA stations (`---`/`///` when unknown):
/// QE `MEL2019       60WSI` (OUT, destination at 16), QF `PHL1412GSO...`
/// (OFF, destination at 7), QC `IAD2128` (ON), QD `SFO164100792` (IN).
/// The station goes in `depa` as in acarsdec's 4-character QC/QD layouts.
fn station_report(label: &str, text: &str) -> Option<Oooi> {
    let t = text.as_bytes();
    let head = t.get(..3)?;
    if !(head.iter().all(u8::is_ascii_uppercase) || head == b"---" || head == b"///") {
        return None;
    }
    let time = time4(t, 3)?;
    let mut o = Oooi {
        depa: iata(t, 0),
        ..Oooi::default()
    };
    match label {
        "QE" => {
            o.gtout = Some(time);
            o.dsta = iata(t, 16);
        }
        "QF" => {
            o.wloff = Some(time);
            o.dsta = iata(t, 7);
        }
        "QC" => o.wlin = Some(time),
        _ => o.gtin = Some(time),
    }
    Some(o)
}

/// United slash reports: `/14 OFF EVENT      / KIAD KMCO 21 145718/TIME 1457`,
/// `/17 POST RPT       / KORD KAUS 21 214146/TIME 2140` (IN),
/// `/18 POST TIMES SECS/ KSFO KDFW 20 042934/IN TIME0428` (IN) and
/// `/18 FLT TIMES SECS / DGAA KIAD 20 094735\r\n/M13 OUT TIME 221610...`.
fn united_report(text: &str) -> Option<Oooi> {
    let parts: Vec<&str> = text.splitn(4, '/').collect();
    if parts.len() < 3 || !parts[0].is_empty() {
        return None;
    }
    let kind: Vec<&str> = parts[1].split_whitespace().collect();
    let route: Vec<&str> = parts[2].split_whitespace().collect();
    if kind.len() < 2
        || route.len() < 2
        || !matches!(kind[0], "13" | "14" | "15" | "16" | "17" | "18")
    {
        return None;
    }
    let mut o = Oooi {
        depa: icao(route[0]),
        dsta: icao(route[1]),
        ..Oooi::default()
    };
    let reported = || {
        let v = parts.get(3)?.trim_start();
        let v = v
            .strip_prefix("IN ")
            .unwrap_or(v)
            .strip_prefix("TIME")?
            .trim_start();
        v.get(..4).and_then(clock)
    };
    match kind[1..] {
        [e @ ("OUT" | "OFF" | "ON" | "IN"), "EVENT"] => set_event(&mut o, e, reported()),
        ["POST", "RPT"] if kind[0] == "17" => set_event(&mut o, "IN", reported()),
        ["POST", "TIMES", "SECS"] if kind[0] == "18" => set_event(&mut o, "IN", reported()),
        ["FLT", "TIMES", "SECS"] if kind[0] == "18" => {
            for line in text.lines() {
                let w: Vec<&str> = line.split_whitespace().collect();
                if let [m, e, "TIME", v] = w[..]
                    && matches!(m, "/M13" | "/M14" | "/M15" | "/M16")
                {
                    set_event(&mut o, e, clock(v));
                }
            }
        }
        _ => return None,
    }
    has_time(&o).then_some(o)
}

/// Drops a C-Band `M<nn>A<airline><flight>` block header
/// (`M99ANH0218INN01...`, `M70ADL0065201915 ...`).
fn strip_block_header(text: &str) -> &str {
    let t = text.as_bytes();
    let is_header = t.len() > 10
        && t[0].is_ascii_uppercase()
        && t[1].is_ascii_digit()
        && t[2].is_ascii_digit()
        && t[3].is_ascii_uppercase()
        && t[4..6]
            .iter()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        && t[6..10].iter().all(u8::is_ascii_digit);
    if is_header { &text[10..] } else { text }
}

/// British Airways, the numbered form without the flight and `/`:
/// 11 `OUT0105400525LSZHEGLL`, 12 `OFF010247DIA02KEWREGLL0859BAB708...` (ETA),
/// 13 `ONN010223CYVR`, 14 `INN010611EGLL 484 480  56  54` / `INN011053----`.
/// Iberia leaves out the OUT destination and the OFF `DIA` block:
/// `OUT0118321827LSZH.FOB19560`, `OFF010652LSZHLEMD`, `INN010817EGLL.FOB6920`.
fn compact_report(text: &str) -> Option<Oooi> {
    let mut o = Oooi::default();
    if let Some((time, departure, arrival)) = layout::compact_out(text) {
        o.depa = icao(departure);
        o.dsta = arrival.and_then(icao);
        set_event(&mut o, "OUT", clock(time));
    } else if let Some(c) = layout::compact_off(text) {
        o.depa = icao(c.departure);
        o.dsta = icao(c.arrival);
        o.eta = c.eta.and_then(clock);
        set_event(&mut o, "OFF", clock(c.time));
    } else if let Some([event, time, station]) = layout::compact_on_in(text) {
        o.dsta = icao(station);
        set_event(&mut o, event, clock(time));
    }
    has_time(&o).then_some(o)
}

/// JAL (label 10) and ANA (label 11): event, version, `A`, day, HHMMSS:
/// `OUT04A21204409KSFO2044RJTT`, `ONN04A21200226YSSY2002`,
/// `OFF01A21070436RJSSRJCC070421`. OUT/OFF name the departure then the
/// arrival, ON/IN the arrival.
fn day_clock_report(text: &str) -> Option<Oooi> {
    let c = layout::day_clock(strip_block_header(text))?;
    let mut o = Oooi::default();
    if matches!(c.event, "OUT" | "OFF") {
        o.depa = icao(c.first);
        o.dsta = c.second.and_then(icao);
    } else {
        o.dsta = icao(c.first);
    }
    set_event(&mut o, c.event, clock(c.time));
    has_time(&o).then_some(o)
}

/// Delta: `<DD><HH><label> <dep> <arr><n>` then four-digit fields:
/// 13 OUT `210513 KLAX KATL6\r\n07830550038005490542` (flight, OUT, fuel, ...),
/// 10 OFF `...\r\n07830603037905520549054205500550` (flight, OFF, fuel, three
/// times, OUT, OUT), 15 ON `...\r\n081805460086` (flight, ON, fuel),
/// 14 IN `...\r\n0694062900810084`, 11 IN with the ON time last on the line.
/// Checked on flights that sent several: DL816 L15 0045, L14 0056, L11
/// `0056 ... 0045`; NW783 L13 0550 repeated as the OUT of its L10 at 0603.
/// Some aircraft leave the day, airports and flight blank
/// (`  0313          6\r\n    033200740328...`) or send `----` before takeoff.
fn delta_report(label: &str, text: &str) -> Option<Oooi> {
    let text = strip_block_header(text);
    let h = layout::delta_header(text)?;
    if h.label != label {
        return None;
    }
    let body = text.get(h.end..)?;
    let mut o = Oooi {
        depa: icao(h.departure),
        dsta: icao(h.arrival),
        ..Oooi::default()
    };
    match label {
        "13" => set_event(&mut o, "OUT", clock(layout::delta_out(body)?)),
        "10" => {
            let [off, out] = layout::delta_off(body)?;
            set_event(&mut o, "OFF", clock(off));
            set_event(&mut o, "OUT", clock(out));
        }
        "15" => set_event(&mut o, "ON", clock(layout::delta_on(body)?)),
        "14" => {
            let line = body.split(['\r', '\n']).next().unwrap_or("");
            set_event(&mut o, "IN", clock(layout::delta_in(line)?));
        }
        "11" => {
            let line = body
                .split(['\r', '\n'])
                .next()
                .unwrap_or("")
                .trim_end_matches(' ');
            set_event(&mut o, "IN", clock(layout::delta_summary(line)?));
            if line.len() >= 16 {
                set_event(&mut o, "ON", line.get(line.len() - 4..).and_then(clock));
            }
        }
        _ => return None,
    }
    has_time(&o).then_some(o)
}

/// Cathay Pacific `OUT,V02,CX 837 20261121 1,CYVR,VHHH,2044,2036,----, 1179`,
/// `OFF,V02,CX 837 20261121 1,CYVR,VHHH,2044,2104,1004, 1175` (OUT, OFF, ETA)
/// and `ONE,V02,CX 105 20261122 1,VHHH,YMML,0124,   96`.
fn csv_version_report(text: &str) -> Option<Oooi> {
    let c = layout::csv_version(text)?;
    let mut o = Oooi {
        depa: icao(c.departure),
        dsta: icao(c.arrival),
        ..Oooi::default()
    };
    match c.kind {
        "OUT" => set_event(&mut o, "OUT", clock(c.first)),
        "OFF" => {
            if let Some(off) = c.second {
                set_event(&mut o, "OFF", clock(off));
            }
            set_event(&mut o, "OUT", clock(c.first));
            o.eta = c.third.and_then(clock);
        }
        _ => set_event(&mut o, "ON", clock(c.first)),
    }
    has_time(&o).then_some(o)
}

/// Cathay Pacific end of flight summary (label 16), OUT, OFF, ON, IN:
/// `CAR,V03,CX 181 20261122 1,CX0181,22NOV26,VHHH,YSSY,01,Y\r\n1655,1721,0151,0157,...`.
fn csv_car_report(text: &str) -> Option<Oooi> {
    let [departure, arrival, out, off, on, inn] = layout::csv_car(text)?;
    let mut o = Oooi {
        depa: icao(departure),
        dsta: icao(arrival),
        ..Oooi::default()
    };
    set_event(&mut o, "OUT", clock(out));
    set_event(&mut o, "OFF", clock(off));
    set_event(&mut o, "ON", clock(on));
    set_event(&mut o, "IN", clock(inn));
    has_time(&o).then_some(o)
}

/// `SkyWest` end of flight report (uplink, C1 or RA):
/// `OUT: 0538    OFF: 0551\r\n  IN: 0712     ON: 0649\r\nDOOR: 0713`.
fn colon_times_report(text: &str) -> Option<Oooi> {
    let [out, off, inn, on] = layout::colon_times(text)?;
    let mut o = Oooi::default();
    set_event(&mut o, "OUT", clock(out));
    set_event(&mut o, "OFF", clock(off));
    set_event(&mut o, "IN", clock(inn));
    set_event(&mut o, "ON", clock(on));
    has_time(&o).then_some(o)
}

/// Air Canada pushback `PSHBK AC0281/21/22 YVR 0603Z/    Z/    Z/0605Z`
/// (label 4T) as the OUT time; the station is IATA, so it goes in `depa`
/// like the QE/QF short layouts.
fn pushback_report(text: &str) -> Option<Oooi> {
    let [station, time] = layout::pushback(text)?;
    let mut o = Oooi {
        depa: Some(station.to_string()),
        ..Oooi::default()
    };
    set_event(&mut o, "OUT", clock(time));
    has_time(&o).then_some(o)
}

/// Air Canada `ATD AC0128/22/22 YVR 0740Z` (sent at pushback, the OUT) and
/// `ARV AC0856/21/22 LHR 0823Z` (sent at touchdown, the ON); IATA station.
fn air_canada_event(text: &str) -> Option<Oooi> {
    let [kind, station, time] = layout::air_canada_line(text, &["ATD", "ARV"])?;
    let mut o = Oooi::default();
    if kind == "ATD" {
        o.depa = Some(station.to_string());
        set_event(&mut o, "OUT", clock(time));
    } else {
        o.dsta = Some(station.to_string());
        set_event(&mut o, "ON", clock(time));
    }
    has_time(&o).then_some(o)
}

/// Air Canada flight status report (label 4T), the last four of its 20
/// fields are OUT, OFF, ON and IN (`----`, `****` or blank until reached):
/// `AGFSR AC0856/21/22/YYZLHR/0823Z/733/5128.7N00028.0W/000/RL OUT/.../0127/0150/0823/----`.
/// The phase can hold a `/` (`TAXI/I`), so the fields are counted from the end.
fn agfsr_report(text: &str) -> Option<Oooi> {
    let [departure, arrival] = layout::agfsr(text)?;
    let fields: Vec<&str> = text.trim_end_matches(['\r', '\n']).split('/').collect();
    if fields.len() != 20 && fields.len() != 21 {
        return None;
    }
    let last = &fields[fields.len() - 4..];
    let mut o = Oooi {
        depa: Some(departure.to_string()),
        dsta: Some(arrival.to_string()),
        ..Oooi::default()
    };
    set_event(&mut o, "OUT", clock(last[0].trim()));
    set_event(&mut o, "OFF", clock(last[1].trim()));
    set_event(&mut o, "ON", clock(last[2].trim()));
    set_event(&mut o, "IN", clock(last[3].trim()));
    has_time(&o).then_some(o)
}

/// British Airways arrival uplink at Heathrow (labels 10/11), sent after
/// on-blocks; ATA is the IN time:
/// `:PAD11\r\nUTC\r\nARRIVAL- GZBJI BA130  \r\nSTAND 563  ATA 0847 //`.
fn arrival_uplink(text: &str) -> Option<Oooi> {
    let ata = layout::arrival_uplink(text, "ATA")?;
    let mut o = Oooi::default();
    set_event(&mut o, "IN", clock(ata));
    has_time(&o).then_some(o)
}

/// Iberia slot uplink (label 10), sent after departure; ATD is the
/// off-block (OUT) time: `4PAD11/SLOT\n\tIB154 ECOOL\n\tSTD 0335 STA 1310\n\tATD 0357`.
fn slot_uplink(text: &str) -> Option<Oooi> {
    let atd = layout::slot_uplink(text)?;
    let mut o = Oooi::default();
    set_event(&mut o, "OUT", clock(atd));
    has_time(&o).then_some(o)
}

/// Air Canada arrival estimates (label 4T), IATA station:
/// `ETA AC0842/21/22 FRA 1010Z` (about 1.5 h out) and
/// `EAA AC0856/21/22 LHR 0831Z` (updated, about 20 min out).
fn air_canada_eta(text: &str) -> Option<Oooi> {
    let [_, station, time] = layout::air_canada_line(text, &["ETA", "EAA"])?;
    let eta = clock(time)?;
    Some(Oooi {
        dsta: Some(station.to_string()),
        eta: Some(eta),
        ..Oooi::default()
    })
}

/// Cathay Pacific arrival estimate (label 31):
/// `ETA,V01,CX 111 20261121 1,VHHH,YSSY,2009,  144`.
fn csv_eta_report(text: &str) -> Option<Oooi> {
    let [departure, arrival, time] = layout::csv_eta(text)?;
    let eta = clock(time)?;
    Some(Oooi {
        depa: icao(departure),
        dsta: icao(arrival),
        eta: Some(eta),
        ..Oooi::default()
    })
}

/// British Airways arrival uplink before on-blocks (labels 10/11):
/// `:PAD11\r\nUTC\r\nARRIVAL- GXWBB BA066  \r\nSTAND 305  ETA 0658 //`.
fn arrival_eta_uplink(text: &str) -> Option<Oooi> {
    Some(Oooi {
        eta: Some(clock(layout::arrival_uplink(text, "ETA")?)?),
        ..Oooi::default()
    })
}

/// Airline header reports with an ETA (labels 80, 83, 28): position reports
/// `3N01 POSRPT UAE709    /22 OMDB/FIMP .A6-EXO\r\nPOS .../TAS 506/ETA 0959`,
/// `3N01 POSRPT/1665/ORGDATE0437/15 LTAJ/EDDL .TC-CPD\r\n/POS -----/N49368/-/ETA0551`,
/// Avianca `3N01 POSRPT 0054/SKBO/LFPG .N786AV/03A04:38\r\n.../ETA 0510`,
/// estimates `3401 ETA    0317/22 LFPG/LIRF .EI-DTN\r\n/ETA 0650/FOB 0058`,
/// in range `3702 INRANG 2223/22 KSEA/KPDX  N622QX /ETA 0515/EFD 063`, and the
/// departure delay report `3001 DEPDLY 0187/22 KORD/MMMX .XA-VXZ\r\nATD 0713/ETD 0705/...`
/// (ATD is the OUT time).
fn header_estimate(text: &str) -> Option<Oooi> {
    let h = layout::header_estimate(text)?;
    let rest = text.get(h.end..)?;
    let mut o = Oooi {
        depa: icao(h.departure),
        dsta: icao(h.arrival),
        ..Oooi::default()
    };
    if h.kind == "DEPDLY" {
        o.gtout = Some(clock(layout::depdly_atd(rest)?)?);
    } else {
        o.eta = Some(clock(layout::estimate_tag(rest)?)?);
    }
    Some(o)
}

/// GOL (labels 33 and 80): `ETA RPT\r\nETA 0912`, `ETARPT\r\nETA 0845`.
fn gol_eta(text: &str) -> Option<Oooi> {
    Some(Oooi {
        eta: Some(clock(layout::gol_eta(text)?)?),
        ..Oooi::default()
    })
}

/// SAS (label 83), about 30 minutes out: `V09CA033/ETA-30/0550/`.
fn sas_eta(text: &str) -> Option<Oooi> {
    Some(Oooi {
        eta: Some(clock(layout::sas_eta(text)?)?),
        ..Oooi::default()
    })
}

/// SAS takeoff report (label 8B): `V09CA032/OFFRP/ESSA/EKCH/22/0505/ETA0602/`.
fn sas_offrp(text: &str) -> Option<Oooi> {
    let ([departure, arrival, off], eta) = layout::sas_offrp(text)?;
    Some(Oooi {
        depa: icao(departure),
        dsta: icao(arrival),
        wloff: Some(clock(off)?),
        eta: eta.and_then(clock),
        ..Oooi::default()
    })
}

/// KLM (label 10): `ETA31A22055150KLC1708 ELLXEHAM220602EHAM  30`.
fn klm_eta(text: &str) -> Option<Oooi> {
    let [departure, arrival, eta] = layout::klm_eta(text)?;
    Some(Oooi {
        depa: icao(departure),
        dsta: icao(arrival),
        eta: Some(clock(eta)?),
        ..Oooi::default()
    })
}

/// Present position report (label 14):
/// `PRESENT POSITION REPORT\r\nDMY 211126,UTC 052937,LAT N41.561,...,FOB 15135,ETA 0600`.
fn present_position(text: &str) -> Option<Oooi> {
    Some(Oooi {
        eta: Some(clock(layout::present_position(text)?)?),
        ..Oooi::default()
    })
}

/// Position report (label 3A): `/ETA 0905/LAT N 49.194/LON E 14.547/ALT 29999/FB 70`.
fn label3a_eta(text: &str) -> Option<Oooi> {
    Some(Oooi {
        eta: Some(clock(layout::label3a_eta(text)?)?),
        ..Oooi::default()
    })
}

/// Finnair (label 1M): `/AY0531/ETA01/221126/EFHK/EFRO/EFOU/2JK0\r\n0626/EFRO03/`
/// (departure, arrival, alternate, then the ETA).
fn finnair_eta(text: &str) -> Option<Oooi> {
    let [departure, arrival, eta] = layout::finnair_eta(text)?;
    Some(Oooi {
        depa: icao(departure),
        dsta: icao(arrival),
        eta: Some(clock(eta)?),
        ..Oooi::default()
    })
}

/// Waypoint report (label 81): `TRAKK 0627 FL370 FOB18.3\r\nAVERE 0645/HAR 0702\r\nETA 0754 EFOB 12.3`.
fn trakk_eta(text: &str) -> Option<Oooi> {
    Some(Oooi {
        eta: Some(clock(layout::trakk_eta(text)?)?),
        ..Oooi::default()
    })
}

/// American flight progress report (label 40, and C1 behind an `AGM` header):
/// `FPR\r\n. FLT 1407 PHX-DFW SKD ARR 2355L\r\n...\r\n  OUT  0421 ...\r\n  OFF  0434 ...`.
/// Its stations are IATA, so only the times are kept.
fn fpr_report(text: &str) -> Option<Oooi> {
    let end = layout::fpr_header(text)?;
    let mut o = Oooi::default();
    for [event, time] in layout::fpr_times(text.get(end..)?) {
        set_event(&mut o, event, clock(time));
    }
    has_time(&o).then_some(o)
}

/// United crew duty uplink (label C1) sent at pushback; ACT DEP is the OUT time:
/// `-  FLT# 2464-21    KSFO     04:40\r\nPART 117        RLS 1   ACT DEP 0439`.
fn united_duty_report(text: &str) -> Option<Oooi> {
    let [station, departure] = layout::united_duty(text)?;
    Some(Oooi {
        depa: icao(station),
        gtout: Some(clock(departure)?),
        ..Oooi::default()
    })
}

/// Extract OOOI fields for `label` from message `text`. Returns `None` when
/// the label is not OOOI-bearing or no plausible field is found.
pub fn decode(label: &str, text: &str) -> Option<Oooi> {
    if let Some(o) = decode_report(label, text) {
        return Some(o);
    }

    let t = text.as_bytes();
    let mut o = Oooi::default();

    if label.starts_with('Q') {
        q_series(label, t, &mut o)?;
    } else {
        numbered(label, t, &mut o)?;
    }
    if o.is_empty() { None } else { Some(o) }
}

/// The acarsdec fixed layouts of the `Q` labels.
fn q_series(label: &str, t: &[u8], o: &mut Oooi) -> Option<()> {
    match label {
        "Q1" => {
            o.depa = airport(t, 0);
            o.gtout = time4(t, 4);
            o.wloff = time4(t, 8);
            o.wlin = time4(t, 12);
            o.gtin = time4(t, 16);
            o.dsta = airport(t, 24);
        }
        "Q2" => {
            o.depa = airport(t, 0);
            o.eta = time4(t, 4);
        }
        "QA" => {
            o.depa = airport(t, 0);
            o.gtout = time4(t, 4);
        }
        "QB" => {
            o.depa = airport(t, 0);
            o.wloff = time4(t, 4);
        }
        "QC" => {
            o.depa = airport(t, 0);
            o.wlin = time4(t, 4);
        }
        "QD" => {
            o.depa = airport(t, 0);
            o.gtin = time4(t, 4);
        }
        "QE" => {
            o.depa = airport(t, 0);
            o.gtout = time4(t, 4);
            o.dsta = airport(t, 8);
        }
        "QF" => {
            o.depa = airport(t, 0);
            o.wloff = time4(t, 4);
            o.dsta = airport(t, 8);
        }
        "QG" => {
            o.depa = airport(t, 0);
            o.gtout = time4(t, 4);
            o.gtin = time4(t, 8);
        }
        "QH" => {
            o.depa = airport(t, 0);
            o.gtout = time4(t, 4);
        }
        "QK" => {
            o.depa = airport(t, 0);
            o.wlin = time4(t, 4);
            o.dsta = airport(t, 8);
        }
        "QL" => {
            o.dsta = airport(t, 0);
            o.gtin = time4(t, 8);
            o.depa = airport(t, 13);
        }
        "QM" => {
            o.dsta = airport(t, 0);
            o.depa = airport(t, 8);
        }
        "QN" => {
            o.dsta = airport(t, 4);
            o.eta = time4(t, 8);
        }
        "QP" => {
            o.depa = airport(t, 0);
            o.dsta = airport(t, 4);
            o.gtout = time4(t, 8);
        }
        "QQ" => {
            o.depa = airport(t, 0);
            o.dsta = airport(t, 4);
            o.wloff = time4(t, 8);
        }
        "QR" => {
            o.depa = airport(t, 0);
            o.dsta = airport(t, 4);
            o.wlin = time4(t, 8);
        }
        "QS" => {
            o.depa = airport(t, 0);
            o.dsta = airport(t, 4);
            o.gtin = time4(t, 8);
        }
        "QT" => {
            o.depa = airport(t, 0);
            o.dsta = airport(t, 4);
            o.gtout = time4(t, 8);
            o.gtin = time4(t, 12);
        }
        _ => return None,
    }
    Some(())
}

/// The acarsdec fixed layouts of the numbered labels.
fn numbered(label: &str, t: &[u8], o: &mut Oooi) -> Option<()> {
    match label {
        "10" => {
            if !starts(t, b"ARR01") {
                return None;
            }
            o.dsta = airport(t, 12);
            o.eta = time4(t, 16);
        }
        "11" => {
            if t.get(13..17) != Some(b"/DS ") {
                return None;
            }
            o.dsta = airport(t, 17);
            if t.get(21..26) != Some(b"/ETA ") {
                return None;
            }
            o.eta = time4(t, 26);
        }
        "12" | "1G" | "83" => {
            if !at_is(t, 4, b',') {
                return None;
            }
            o.depa = airport(t, 0);
            o.dsta = airport(t, 5);
        }
        "15" => {
            if !starts(t, b"FST01") {
                return None;
            }
            o.depa = airport(t, 5);
            o.dsta = airport(t, 9);
        }
        "17" => {
            if !starts(t, b"ETA ") {
                return None;
            }
            o.eta = time4(t, 4);
            if !at_is(t, 8, b',') {
                return None;
            }
            o.depa = airport(t, 9);
            if !at_is(t, 13, b',') {
                return None;
            }
            o.dsta = airport(t, 14);
        }
        "20" => {
            if !starts(t, b"RST") {
                return None;
            }
            o.depa = airport(t, 22);
            o.dsta = airport(t, 26);
        }
        "21" => {
            if !at_is(t, 6, b',') {
                return None;
            }
            o.depa = airport(t, 7);
            if !at_is(t, 11, b',') {
                return None;
            }
            o.dsta = airport(t, 12);
        }
        "2N" => {
            if !starts(t, b"TKO01") || !at_is(t, 11, b'/') {
                return None;
            }
            o.depa = airport(t, 20);
            o.dsta = airport(t, 24);
        }
        "2Z" => {
            o.dsta = airport(t, 0);
        }
        "33" => {
            if !at_is(t, 0, b',') || !at_is(t, 20, b',') {
                return None;
            }
            o.depa = airport(t, 21);
            if !at_is(t, 25, b',') {
                return None;
            }
            o.dsta = airport(t, 26);
        }
        "39" => {
            if !starts(t, b"GTA01") || !at_is(t, 15, b'/') {
                return None;
            }
            o.depa = airport(t, 24);
            o.dsta = airport(t, 28);
        }
        "45" => {
            if !at_is(t, 0, b'A') {
                return None;
            }
            o.dsta = airport(t, 1);
        }
        "80" => {
            if t.get(6..11) != Some(b"/DEST") || !at_is(t, 11, b'/') {
                return None;
            }
            o.dsta = airport(t, 12);
        }
        "8D" => {
            if !at_is(t, 4, b',') || !at_is(t, 35, b',') {
                return None;
            }
            o.depa = airport(t, 36);
            if !at_is(t, 40, b',') {
                return None;
            }
            o.dsta = airport(t, 41);
        }
        "8E" | "8S" => {
            if !at_is(t, 4, b',') {
                return None;
            }
            o.dsta = airport(t, 0);
            o.eta = time4(t, 5);
        }
        _ => return None,
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qf_off_destination_report() {
        let o = decode("QF", "KEWR2210KATL").unwrap();
        assert_eq!(o.depa.as_deref(), Some("KEWR"));
        assert_eq!(o.wloff.as_deref(), Some("2210"));
        assert_eq!(o.dsta.as_deref(), Some("KATL"));
    }

    #[test]
    fn qf_three_char_iata_station_layout() {
        let o = decode("QF", "EWR2210ATL").unwrap();
        assert_eq!(o.depa.as_deref(), Some("EWR"));
        assert_eq!(o.wloff.as_deref(), Some("2210"));
        assert_eq!(o.dsta.as_deref(), Some("ATL"));
    }

    #[test]
    fn qq_off_report() {
        let o = decode("QQ", "KEWRKSWF20041942").unwrap();
        assert_eq!(o.depa.as_deref(), Some("KEWR"));
        assert_eq!(o.dsta.as_deref(), Some("KSWF"));
        assert_eq!(o.wloff.as_deref(), Some("2004"));
    }

    #[test]
    fn qq_off_report_with_destination_only() {
        let o = decode("QQ", "KEWRKDFW1829OS KDFW /FUL0306/MO 1816/APH 0000000").unwrap();
        assert_eq!(o.depa.as_deref(), Some("KEWR"));
        assert_eq!(o.dsta.as_deref(), Some("KDFW"));
        assert_eq!(o.wloff.as_deref(), Some("1829"));
    }

    #[test]
    fn q2_eta_report() {
        let o = decode("Q2", "KSFO0830").unwrap();
        assert_eq!(o.depa.as_deref(), Some("KSFO"));
        assert_eq!(o.eta.as_deref(), Some("0830"));
    }

    #[test]
    fn qp_out_report_full() {
        let o = decode("QP", "KLAXKJFK1305").unwrap();
        assert_eq!(o.depa.as_deref(), Some("KLAX"));
        assert_eq!(o.dsta.as_deref(), Some("KJFK"));
        assert_eq!(o.gtout.as_deref(), Some("1305"));
    }

    #[test]
    fn qs_in_report_full() {
        let o = decode("QS", "KLAXKJFK2247").unwrap();
        assert_eq!(o.depa.as_deref(), Some("KLAX"));
        assert_eq!(o.dsta.as_deref(), Some("KJFK"));
        assert_eq!(o.gtin.as_deref(), Some("2247"));
    }

    #[test]
    fn label_20_rst() {
        let txt = "RST0000000000000000000KORDKSFO";
        let o = decode("20", txt).unwrap();
        assert_eq!(o.depa.as_deref(), Some("KORD"));
        assert_eq!(o.dsta.as_deref(), Some("KSFO"));
    }

    #[test]
    fn non_oooi_label_is_none() {
        assert!(decode("H1", "#DFB engine data").is_none());
        assert!(decode("SA", "0EV121314V").is_none());
        assert!(decode("QF", "??").is_none());
    }

    #[test]
    fn empty_link_test_yields_nothing() {
        assert!(decode("Q0", "").is_none());
    }

    fn times(o: &Oooi) -> [Option<&str>; 4] {
        [
            o.gtout.as_deref(),
            o.wloff.as_deref(),
            o.wlin.as_deref(),
            o.gtin.as_deref(),
        ]
    }

    #[test]
    fn airline_offrp_label_80() {
        let o = decode(
            "80",
            "1101 OFFRP  0001/21 KDCA/KSEA .N535AS\r\n/OUT 1258/OFF 1318/FOB 0391/ETA 1822/CAB 1254",
        )
        .unwrap();
        assert_eq!(o.depa.as_deref(), Some("KDCA"));
        assert_eq!(o.dsta.as_deref(), Some("KSEA"));
        assert_eq!(times(&o), [Some("1258"), Some("1318"), None, None]);
        assert_eq!(o.eta.as_deref(), Some("1822"));
    }

    #[test]
    fn airline_summary_label_80() {
        let o = decode(
            "80",
            "3501 SUMMRY 3390/20 KPHX/KILN .N337AZ\r\n/OUT 1600/FOB 0541\r\n/OFF 1615/FOB ----\r\n/ON  1930/FOB ----\r\n/IN  1937/FOB 0224",
        )
        .unwrap();
        assert_eq!(
            times(&o),
            [Some("1600"), Some("1615"), Some("1930"), Some("1937")]
        );
    }

    #[test]
    fn airline_single_line_outrp() {
        let o = decode(
            "80",
            "1001 OUTRP 1925/21 KBOS/MMGL .XA-VSX/OUT 1245/FOB  171",
        )
        .unwrap();
        assert_eq!(o.depa.as_deref(), Some("KBOS"));
        assert_eq!(o.dsta.as_deref(), Some("MMGL"));
        assert_eq!(o.gtout.as_deref(), Some("1245"));
    }

    #[test]
    fn airline_reports_on_jetblue_labels() {
        let out = decode(
            "30",
            " /FB 0069/AD ----/N 42.372,W 71.028,1001 OUTRP  0940/22 KBOS/---- .N2086J\r\n/OUT 0348/FOB 0069",
        )
        .unwrap();
        assert_eq!(out.depa.as_deref(), Some("KBOS"));
        assert_eq!(out.dsta, None);
        assert_eq!(out.gtout.as_deref(), Some("0348"));

        let off = decode(
            "31",
            " /FB 0242/AD TJSJ/N 28.420,W 81.307,1101 OFFRP  2133/22 KMCO/TJSJ .N506JB\r\n/OUT 0328/OFF 0349/FOB 0242/ETA 0618",
        )
        .unwrap();
        assert_eq!(times(&off), [Some("0328"), Some("0349"), None, None]);
        assert_eq!(off.eta.as_deref(), Some("0618"));

        let on = decode(
            "32",
            "/FB 0131/AD KBOS/N4222.1,W07100.2,1201 ONRP   0150/22 KSAV/KBOS .N3189J\r\n/ON  0328/FOB 0131",
        )
        .unwrap();
        assert_eq!(on.wlin.as_deref(), Some("0328"));

        let inn = decode(
            "33",
            " /FB 0080/AD KBOS/N 42.371,W 71.006,1301 INRP   2166/21 KRSW/KBOS .N558JB\r\n/ON  1547/IN  1552/FOB 0080",
        )
        .unwrap();
        assert_eq!(inn.depa.as_deref(), Some("KRSW"));
        assert_eq!(times(&inn), [None, None, Some("1547"), Some("1552")]);
    }

    #[test]
    fn airline_inrp_label_8d_and_outrp_label_82() {
        let o = decode(
            "8D",
            "13H3 INRP   2513/21 EKCH/EGPH .OY-KBR\r\n/ON 1825/IN 1828",
        )
        .unwrap();
        assert_eq!(o.depa.as_deref(), Some("EKCH"));
        assert_eq!(times(&o), [None, None, Some("1825"), Some("1828")]);

        let o = decode(
            "82",
            "1001 OUTRP  0602/21 YSSY/RKSI .HL7626\r\n/OUT 2347/FOB 3084",
        )
        .unwrap();
        assert_eq!(o.gtout.as_deref(), Some("2347"));
    }

    #[test]
    fn label_80_position_report_is_not_oooi() {
        assert!(
            decode(
                "80",
                "3N01 POSRPT 0581/27 KIAD/MSLP .N962AV\r\n/POS N38541W077244"
            )
            .is_none()
        );
    }

    #[test]
    fn numbered_reports_labels_11_to_14() {
        let o = decode("11", "OUT01    ETH309/22220151HKJKHAAB\r\n0151 16510600").unwrap();
        assert_eq!(o.depa.as_deref(), Some("HKJK"));
        assert_eq!(o.dsta.as_deref(), Some("HAAB"));
        assert_eq!(o.gtout.as_deref(), Some("0151"));

        let o = decode("12", "OFF01    CSN654/21212021EGKKZHCC\r\n2021 5490936  98").unwrap();
        assert_eq!(o.wloff.as_deref(), Some("2021"));

        let o = decode("13", "ONN01   WJA2251/21220021MMPRCYYC\r\n00210167").unwrap();
        assert_eq!(o.wlin.as_deref(), Some("0021"));

        let o = decode("14", "INN01UAE179    /21211019OMDBEPWA\r\n1017 1761011").unwrap();
        assert_eq!(o.gtin.as_deref(), Some("1017"));

        let o = decode("13", "ONN011317EGJB").unwrap();
        assert_eq!(o.dsta.as_deref(), Some("EGJB"));
        assert_eq!(o.wlin.as_deref(), Some("1317"));
    }

    #[test]
    fn british_airways_compact_reports() {
        let o = decode("11", "OUT0105400525LSZHEGLL").unwrap();
        assert_eq!(
            (o.depa.as_deref(), o.dsta.as_deref()),
            (Some("LSZH"), Some("EGLL"))
        );
        assert_eq!(o.gtout.as_deref(), Some("0540"));

        let o = decode("12", "OFF010247DIA02KEWREGLL0859BAB7080926130450READY ").unwrap();
        assert_eq!(
            (o.depa.as_deref(), o.dsta.as_deref()),
            (Some("KEWR"), Some("EGLL"))
        );
        assert_eq!(o.wloff.as_deref(), Some("0247"));
        assert_eq!(o.eta.as_deref(), Some("0859"));

        let o = decode("14", "INN010611EGLL 484 480  56  54").unwrap();
        assert_eq!(o.dsta.as_deref(), Some("EGLL"));
        assert_eq!(o.gtin.as_deref(), Some("0611"));

        let o = decode("14", "INN011053----").unwrap();
        assert_eq!(o.dsta, None);
        assert_eq!(o.gtin.as_deref(), Some("1053"));

        assert!(decode("16", "MVT01063100EGLLELLX000048000048021").is_none());
    }

    #[test]
    fn jal_and_ana_day_clock_reports() {
        let o = decode("10", "OUT04A21204409KSFO2044RJTT").unwrap();
        assert_eq!(
            (o.depa.as_deref(), o.dsta.as_deref()),
            (Some("KSFO"), Some("RJTT"))
        );
        assert_eq!(o.gtout.as_deref(), Some("2044"));

        let o = decode("10", "ONN04A21200226YSSY2002").unwrap();
        assert_eq!((o.depa.as_deref(), o.dsta.as_deref()), (None, Some("YSSY")));
        assert_eq!(o.wlin.as_deref(), Some("2002"));

        let o = decode("10", "M34AJL0111OUT04A22003718RJTT0037RJOO").unwrap();
        assert_eq!(o.gtout.as_deref(), Some("0037"));

        let o = decode("11", "OFF01A21070436RJSSRJCC070421").unwrap();
        assert_eq!(
            (o.depa.as_deref(), o.dsta.as_deref()),
            (Some("RJSS"), Some("RJCC"))
        );
        assert_eq!(o.wloff.as_deref(), Some("0704"));

        let o = decode(
            "14",
            "M99ANH0218INN01ANA218    /21212126EDDMRJTT\n\t2124192 ",
        )
        .unwrap();
        assert_eq!(
            (o.depa.as_deref(), o.dsta.as_deref()),
            (Some("EDDM"), Some("RJTT"))
        );
        assert_eq!(o.gtin.as_deref(), Some("2124"));

        assert!(decode("10", "ETA04M22062329   VTBS090161  340Y").is_none());
    }

    #[test]
    fn delta_reports() {
        let o = decode(
            "13",
            "210513 KLAX KATL6\r\n07830550038005490542            ",
        )
        .unwrap();
        assert_eq!(
            (o.depa.as_deref(), o.dsta.as_deref()),
            (Some("KLAX"), Some("KATL"))
        );
        assert_eq!(o.gtout.as_deref(), Some("0550"));
        assert_eq!(o.wloff, None);

        let o = decode(
            "10",
            "210610 KLAX KATL6\r\n07830603037905520549054205500550            ",
        )
        .unwrap();
        assert_eq!(o.wloff.as_deref(), Some("0603"));
        assert_eq!(o.gtout.as_deref(), Some("0550"));

        let o = decode(
            "10",
            "212010 KORD KATL6\r\n2894200502051942        19411941000000000000",
        )
        .unwrap();
        assert_eq!(o.wloff.as_deref(), Some("2005"));
        assert_eq!(o.gtout.as_deref(), Some("1941"));

        let o = decode(
            "15",
            "210015 KSAT KBOS6\r\n081600450059\r\n000000903094901036000000000000001160000148",
        )
        .unwrap();
        assert_eq!(o.wlin.as_deref(), Some("0045"));

        let o = decode(
            "15",
            "M70ADL0065201915 KLAX NZAA6\n\t006519470293\n\t      391944456540488833007827   ",
        )
        .unwrap();
        assert_eq!(o.dsta.as_deref(), Some("NZAA"));
        assert_eq!(o.wlin.as_deref(), Some("1947"));

        let o = decode("14", "210014 KSAT KBOS6\r\n0816005600560059").unwrap();
        assert_eq!(o.gtin.as_deref(), Some("0056"));

        let o = decode("14", "212214 KJFK KSFO6\r\n03632222        ").unwrap();
        assert_eq!(o.gtin.as_deref(), Some("2222"));

        let o = decode(
            "11",
            "210111 KSAT KBOS6\r\n081600560056111390  0       0011600001490045\r\n\r\n",
        )
        .unwrap();
        assert_eq!(
            (o.gtin.as_deref(), o.wlin.as_deref()),
            (Some("0056"), Some("0045"))
        );

        let o = decode(
            "11",
            "210511 KSLC KBOS8\r\n07020454    111200  0                   0449\r\n",
        )
        .unwrap();
        assert_eq!(
            (o.gtin.as_deref(), o.wlin.as_deref()),
            (Some("0454"), Some("0449"))
        );

        assert!(decode("13", "210514 KDTW KLAX6\r\n0694062900810084").is_none());
        assert!(
            decode(
                "12",
                "212212 KSFO KATL6\r\n2253\r\nLONG LINE OF DEPARTURES\r\n"
            )
            .is_none()
        );
        assert!(
            decode(
                "17",
                "210617 KDTW EDDF7\r\n/FN 0086\r\nAGPED   06103900727-602750290039682"
            )
            .is_none()
        );
    }

    #[test]
    fn cathay_skywest_and_air_canada_reports() {
        let o = decode(
            "11",
            "OUT,V02,CX 837 20261121 1,CYVR,VHHH,2044,2036,----, 1179",
        )
        .unwrap();
        assert_eq!(
            (o.depa.as_deref(), o.dsta.as_deref()),
            (Some("CYVR"), Some("VHHH"))
        );
        assert_eq!(o.gtout.as_deref(), Some("2044"));

        let o = decode("13", "ONE,V02,CX 105 20261122 1,VHHH,YMML,0124,   96").unwrap();
        assert_eq!(o.wlin.as_deref(), Some("0124"));

        let o = decode(
            "RA",
            "SOULS: 69\r\nCARGO:  1280 ZFW: 64946\r\n\r\n OUT: 0353    OFF: 0409\r\n  IN: 0601     ON: 0551\r\nDOOR: 0603\r\n",
        )
        .unwrap();
        assert_eq!(o.gtout.as_deref(), Some("0353"));
        assert_eq!(o.wloff.as_deref(), Some("0409"));
        assert_eq!(o.wlin.as_deref(), Some("0551"));
        assert_eq!(o.gtin.as_deref(), Some("0601"));

        let o = decode("4T", "PSHBK AC0281/21/22 YVR 0603Z/    Z/    Z/0605Z").unwrap();
        assert_eq!(o.depa.as_deref(), Some("YVR"));
        assert_eq!(o.gtout.as_deref(), Some("0603"));
        assert_eq!(
            decode("4T", "ETA AC0404/21/21 YUL 1510Z")
                .unwrap()
                .eta
                .as_deref(),
            Some("1510")
        );
    }

    #[test]
    fn air_canada_status_and_event_reports() {
        let o = decode("4T", "ATD AC0128/22/22 YVR 0740Z").unwrap();
        assert_eq!(
            (o.depa.as_deref(), o.gtout.as_deref()),
            (Some("YVR"), Some("0740"))
        );
        let o = decode("4T", "ARV AC0856/21/22 LHR 0823Z").unwrap();
        assert_eq!(
            (o.dsta.as_deref(), o.wlin.as_deref()),
            (Some("LHR"), Some("0823"))
        );
        assert_eq!(
            decode("4T", "EAA AC7267/21/22 YYZ 0908Z")
                .unwrap()
                .eta
                .as_deref(),
            Some("0908")
        );

        let o = decode("4T", "AGFSR AC0842/21/22/YYZFRA/0853Z/839/5146.5N00231.5W/389/CRUISE/0137/0342/M54/277016/0261/112/500/0242/0257/****/****").unwrap();
        assert_eq!(times(&o), [Some("0242"), Some("0257"), None, None]);
        assert_eq!(
            (o.depa.as_deref(), o.dsta.as_deref()),
            (Some("YYZ"), Some("FRA"))
        );
        let o = decode("4T", "AGFSR AC0856/21/22/YYZLHR/0823Z/733/5128.7N00028.0W/000/RL OUT/0118/0527/P08/085005/0111/090/106/0127/0150/0823/----").unwrap();
        assert_eq!(times(&o), [Some("0127"), Some("0150"), Some("0823"), None]);
        let o = decode("4T", "AGFSR AC0328/22/22/YYCYUL/0826Z/144/5057.2N11149.2W/270/LEVEL /0105/0012/M44/349019/0289/097/27 /0741/0810/    /    ").unwrap();
        assert_eq!(times(&o), [Some("0741"), Some("0810"), None, None]);
        let o = decode("4T", "AGFSR AC2359/21/22/LAXYVR/0447Z/103/4912.1N12310.8W/262/TAXI/I/0033/0051/P4 /100004/0054/100/49 /0206/0223/0447/    ").unwrap();
        assert_eq!(times(&o), [Some("0206"), Some("0223"), Some("0447"), None]);
        assert!(decode("4T", "AGFSR AC0842/21/22/YYZFRA/0853Z/839/5146.5N00231.5W/389/CRUISE/0137/0342/0242/0257/****/****").is_none());
    }

    #[test]
    fn cathay_off_and_summary_reports() {
        let o = decode(
            "12",
            "OFF,V02,CX 837 20261121 1,CYVR,VHHH,2044,2104,1004, 1175",
        )
        .unwrap();
        assert_eq!(times(&o), [Some("2044"), Some("2104"), None, None]);
        let o = decode(
            "12",
            "OFF,V03,CX 83  20261121 2,KLAX,VHHH,0437,0500,CX,1711",
        )
        .unwrap();
        assert_eq!(times(&o), [Some("0437"), Some("0500"), None, None]);
        let o = decode("12", "OFF,V01,CX 314220261121 1,VIDP,VHHH,1008,1029,,  473").unwrap();
        assert_eq!(
            (o.depa.as_deref(), o.wloff.as_deref()),
            (Some("VIDP"), Some("1029"))
        );
        let o = decode(
            "12",
            "OFF,V02,CX 837 20261121 1,CYVR,VHHH,2044,----,----, 1175",
        )
        .unwrap();
        assert_eq!(times(&o), [Some("2044"), None, None, None]);

        let o = decode("16", "CAR,V03,CX 181 20261122 1,CX0181,22NOV26,VHHH,YSSY,01,Y\r\n1655,1721,0151,0157,1655,0829,---,--------,--------, ").unwrap();
        assert_eq!(
            times(&o),
            [Some("1655"), Some("1721"), Some("0151"), Some("0157")]
        );
        assert_eq!(
            (o.depa.as_deref(), o.dsta.as_deref()),
            (Some("VHHH"), Some("YSSY"))
        );
    }

    #[test]
    fn iberia_reports_and_ground_uplinks() {
        let o = decode("11", "OUT0118321827LSZH.FOB19560").unwrap();
        assert_eq!(
            (o.depa.as_deref(), o.dsta.as_deref(), o.gtout.as_deref()),
            (Some("LSZH"), None, Some("1832"))
        );
        let o = decode("12", "OFF010652LSZHLEMD").unwrap();
        assert_eq!(
            (o.dsta.as_deref(), o.wloff.as_deref()),
            (Some("LEMD"), Some("0652"))
        );
        let o = decode("14", "INN010817EGLL.FOB6920").unwrap();
        assert_eq!(o.gtin.as_deref(), Some("0817"));

        let o = decode("10", ":PAD11\r\nUTC\r\nARRIVAL- GZBJI BA130  \r\nSTAND 563  ATA 0847 //\r\n\r\n\r\nA350/A380/B777/B787 LHR ARRIVALS ONLY.").unwrap();
        assert_eq!(o.gtin.as_deref(), Some("0847"));
        let o = decode("10", ":PAD11\r\nUTC\r\nARRIVAL- GNEOZ BA1440 \r\nATA 0851 //\r\n\r\n*** HEATHROW EARLY ARRIVALS ***").unwrap();
        assert_eq!(o.gtin.as_deref(), Some("0851"));
        let o = decode("10", "4PAD11/SLOT\n\tIB154 ECOOL\n\tSTD 0335 STA 1310\n\tATD 0357\n\tDLY 0022 93 0015 89 0007\n\t").unwrap();
        assert_eq!(times(&o), [Some("0357"), None, None, None]);
    }

    #[test]
    fn delta_blank_and_dashed_headers() {
        let o = decode(
            "13",
            "  0313          6\r\n    033200740328    173165061208",
        )
        .unwrap();
        assert_eq!(
            (o.depa.as_deref(), o.gtout.as_deref()),
            (None, Some("0332"))
        );
        let o = decode(
            "13",
            "  0113 ---- ----6\r\n000001550198--------            ",
        )
        .unwrap();
        assert_eq!(o.gtout.as_deref(), Some("0155"));
        let o = decode(
            "10",
            "  0110 ---- ----6\r\n0000----0196------------01550155            ",
        )
        .unwrap();
        assert_eq!(times(&o), [Some("0155"), None, None, None]);
        let o = decode(
            "10",
            "  1410          6\r\n    14440344----            1444083617028547",
        )
        .unwrap();
        assert_eq!(o.wloff.as_deref(), Some("1444"));
        let o = decode(
            "11",
            "  2311          6\r\n    23290109003163                      2322\r\n\r\n",
        )
        .unwrap();
        assert_eq!(
            (o.gtin.as_deref(), o.wlin.as_deref()),
            (Some("2329"), Some("2322"))
        );
        let o = decode("14", "  2314          6\r\n    23290109    ").unwrap();
        assert_eq!(o.gtin.as_deref(), Some("2329"));
    }

    #[test]
    fn arrival_estimates() {
        let o = decode("4T", "ETA AC0842/21/22 FRA 1010Z").unwrap();
        assert_eq!(
            (o.dsta.as_deref(), o.eta.as_deref()),
            (Some("FRA"), Some("1010"))
        );
        assert_eq!(times(&o), [None, None, None, None]);
        let o = decode("4T", "EAA AC0856/21/22 LHR 0831Z").unwrap();
        assert_eq!(o.eta.as_deref(), Some("0831"));
        assert!(decode("4T", "EAA AC0856/21/22 LHR 2531Z").is_none());

        let o = decode("31", "ETA,V01,CX 111 20261121 1,VHHH,YSSY,2009,  144").unwrap();
        assert_eq!(
            (o.depa.as_deref(), o.dsta.as_deref(), o.eta.as_deref()),
            (Some("VHHH"), Some("YSSY"), Some("2009"))
        );

        let o = decode(
            "12",
            "OFF,V02,CX 837 20261121 1,CYVR,VHHH,2044,2104,1004, 1175",
        )
        .unwrap();
        assert_eq!(o.eta.as_deref(), Some("1004"));
        let o = decode(
            "12",
            "OFF,V03,CX 83  20261121 2,KLAX,VHHH,0437,0500,CX,1711",
        )
        .unwrap();
        assert_eq!(o.eta, None);

        let o = decode("11", ":PAD11\r\nUTC\r\nARRIVAL- GXWBB BA066  \r\nSTAND 305  ETA 0658 //\r\nON STAND- UNKNOWN //").unwrap();
        assert_eq!((o.eta.as_deref(), o.gtin.as_deref()), (Some("0658"), None));
        let o = decode(
            "10",
            ":PAD11\r\nUTC\r\nARRIVAL- GXWBB BA066  \r\nETA 0658 //",
        )
        .unwrap();
        assert_eq!(o.eta.as_deref(), Some("0658"));
    }

    #[test]
    fn impossible_days_and_unknown_codes_are_not_reports() {
        assert!(decode("13", "992513 KLAX KATL6\r\n07830550038005490542").is_none());
        assert!(decode("13", "219913 KLAX KATL6\r\n07830550038005490542").is_none());
        assert!(decode("10", "OUT04A99204409KSFO2044RJTT").is_none());
        assert!(decode("13", "INC,V02,CX 140 20261122 1,YPPH,VHHH,1556").is_none());
        assert!(decode("13", "ONA,V02,CX 105 20261122 1,VHHH,YMML,0124").is_none());
        assert!(decode("4T", "PSHBK AC0281/99/00 YVR 0000Z/    Z/    Z/0605Z").is_none());
    }

    #[test]
    fn numbered_report_with_non_ascii_tail_does_not_panic() {
        assert!(decode("11", "OUT01ETH309/22220151HKJKHAAé0151").is_none());
    }

    #[test]
    fn label_49_oooi_reports() {
        let o = decode(
            "49",
            "01OFF     APZ136/211728KIADRKSI\r\n+  383182.8+ 21.1215102230851",
        )
        .unwrap();
        assert_eq!(o.depa.as_deref(), Some("KIAD"));
        assert_eq!(o.dsta.as_deref(), Some("RKSI"));
        assert_eq!(o.wloff.as_deref(), Some("1728"));

        let o = decode(
            "49",
            "01IN      UAL770/050912LEBLKORD\r\n+  0     0.0+ 12.0",
        )
        .unwrap();
        assert_eq!(o.gtin.as_deref(), Some("0912"));

        assert!(decode("49", "01ERDCUAL770    /042300LEBLKORD\r\n+31994297.4- 11.1").is_none());
        assert!(decode("49", "01OUT **********/**************\r\n*****").is_none());
        assert!(decode("49", "01OUT     APZ136/002359KIADRKSI\r\n+").is_none());
        assert!(decode("49", "01OFF     APZ136/212400KIADRKSI\r\n+").is_none());
    }

    #[test]
    fn label_22_off_reports() {
        let o = decode("22", "OFF01YX5763/21212240KDCAKLGA224047  77").unwrap();
        assert_eq!(o.depa.as_deref(), Some("KDCA"));
        assert_eq!(o.dsta.as_deref(), Some("KLGA"));
        assert_eq!(o.wloff.as_deref(), Some("2240"));

        let o = decode("22", "OFF02\r\nKOAK,KLAS,1839,17.2").unwrap();
        assert_eq!(o.depa.as_deref(), Some("KOAK"));
        assert_eq!(o.wloff.as_deref(), Some("1839"));
    }

    #[test]
    fn label_44_off_report() {
        let o = decode("44", "OFF02,N35575W115081,KHND,KPSP,1121,0458,0530,016.8").unwrap();
        assert_eq!(o.depa.as_deref(), Some("KHND"));
        assert_eq!(o.dsta.as_deref(), Some("KPSP"));
        assert_eq!(o.wloff.as_deref(), Some("0458"));
        assert_eq!(o.eta.as_deref(), Some("0530"));
        assert!(decode("44", "/FB 0083/AD KRDU/N3823.5,W07507.3,INA03,KRDU,2337").is_none());
    }

    #[test]
    fn q_series_text_reports() {
        let o = decode(
            "QE",
            "-------------------OUT REPORT\r\nDEP RCKU,OUT 1118,FOB 106",
        )
        .unwrap();
        assert_eq!(o.depa.as_deref(), Some("RCKU"));
        assert_eq!(o.gtout.as_deref(), Some("1118"));

        let o = decode(
            "QE",
            "M77ASC4873-------------------OUT REPORT,DEP ZSQD,OUT 2350,FOB 110",
        )
        .unwrap();
        assert_eq!(o.depa.as_deref(), Some("ZSQD"));
        assert_eq!(o.gtout.as_deref(), Some("2350"));

        let o = decode(
            "QF",
            "----------OFF REPORT\r\nDEP RCKU,OFF 1124,DES RCSS,FOB 106",
        )
        .unwrap();
        assert_eq!(o.dsta.as_deref(), Some("RCSS"));
        assert_eq!(o.wloff.as_deref(), Some("1124"));

        let o = decode("QC", "-------ON REPORT\r\nDES RCKU,ON 0843,FOB 111").unwrap();
        assert_eq!(o.dsta.as_deref(), Some("RCKU"));
        assert_eq!(o.wlin.as_deref(), Some("0843"));

        let o = decode(
            "QD",
            "M55AZH9110------------INNRPT\n\tDES ZGSZ,N 22380E113495,IN 165807,FOB ,DEP ZBAA",
        )
        .unwrap();
        assert_eq!(o.depa.as_deref(), Some("ZBAA"));
        assert_eq!(o.dsta.as_deref(), Some("ZGSZ"));
        assert_eq!(o.gtin.as_deref(), Some("1658"));
    }

    #[test]
    fn q_series_iata_station_reports() {
        let o = decode("QE", "MEL2019       60WSI").unwrap();
        assert_eq!(o.depa.as_deref(), Some("MEL"));
        assert_eq!(o.dsta.as_deref(), Some("WSI"));
        assert_eq!(o.gtout.as_deref(), Some("2019"));

        let o = decode("QE", "---1116       29---").unwrap();
        assert_eq!(o.depa, None);
        assert_eq!(o.dsta, None);
        assert_eq!(o.gtout.as_deref(), Some("1116"));

        let o = decode("QF", "PHL1412GSOOS GSO/FUL0628").unwrap();
        assert_eq!(o.dsta.as_deref(), Some("GSO"));

        let o = decode("QC", "IAD2128").unwrap();
        assert_eq!(o.depa.as_deref(), Some("IAD"));
        assert_eq!(o.wlin.as_deref(), Some("2128"));

        let o = decode("QD", "SFO164100792").unwrap();
        assert_eq!(o.gtin.as_deref(), Some("1641"));

        let o = decode("QC", "KIAD2128").unwrap();
        assert_eq!(o.depa.as_deref(), Some("KIAD"));
        assert_eq!(o.wlin.as_deref(), Some("2128"));
    }

    #[test]
    fn q_series_blank_time_gives_no_time() {
        assert!(decode("QP", "KSEAKORD    0276     ").is_none_or(|o| o.gtout.is_none()));
    }

    #[test]
    fn united_slash_reports() {
        let o = decode(
            "14",
            "/14 OFF EVENT      / KIAD KMCO 21 145718/TIME 1457\r\n/AU 17542332",
        )
        .unwrap();
        assert_eq!(o.depa.as_deref(), Some("KIAD"));
        assert_eq!(o.dsta.as_deref(), Some("KMCO"));
        assert_eq!(o.wloff.as_deref(), Some("1457"));

        let o = decode(
            "17",
            "/17 POST RPT       / KORD KAUS 21 214146/TIME 2140\r\n/FOB 0068",
        )
        .unwrap();
        assert_eq!(o.gtin.as_deref(), Some("2140"));

        let o = decode(
            "18",
            "/18 POST TIMES SECS/ KSFO KDFW 20 042934/IN TIME0428/PDOOR 042934",
        )
        .unwrap();
        assert_eq!(o.gtin.as_deref(), Some("0428"));

        let o = decode(
            "18",
            "/18 FLT TIMES SECS / DGAA KIAD 20 094735\r\n/M11 PDOOR TIME 220923\r\n/M13 OUT TIME 221610\r\n/M14 OFF TIME 223552\r\n/M15 ON TIME 093824\r\n/M16 IN TIME 094635\r\n/M17 POS",
        )
        .unwrap();
        assert_eq!(o.depa.as_deref(), Some("DGAA"));
        assert_eq!(
            times(&o),
            [Some("2216"), Some("2235"), Some("0938"), Some("0946")]
        );

        assert!(decode("12", "/12 CREW EVENT     / KMSP KORD 21 222646/TIME 2226").is_none());
    }

    #[test]
    fn header_estimates() {
        let eta = |label: &str, text: &str| {
            let o = decode(label, text).unwrap();
            (o.depa, o.dsta, o.eta)
        };
        let s = |v: &str| Some(v.to_string());
        assert_eq!(
            eta(
                "80",
                "3N01 POSRPT UAE709    /22 OMDB/FIMP .A6-EXO\r\nPOS N224617E0553655/ALT 319/MCH 001/FOB 0406\r\nTME 0438/WND -110 8/OAT -39/TAS 506/ETA 0959"
            ),
            (s("OMDB"), s("FIMP"), s("0959"))
        );
        assert_eq!(
            eta(
                "80",
                "3N01 POSRPT/1665/ORGDATE0437/15 LTAJ/EDDL .TC-CPD\r\n/POS -----/N49368/-/ETA0551/FOB 14240"
            ),
            (s("LTAJ"), s("EDDL"), s("0551"))
        );
        assert_eq!(
            eta(
                "80",
                "/FB 0057/AD KBOS/N4226.2,W07058.2,3P01 POSRPT  1922/22 KDJT/KBOS .N3138J\r\n/UTC 043916/POS N4226.2 W07058.2/ALT 01386\r\n/SPD 112/FOB 0057/ETA 0441"
            ),
            (s("KDJT"), s("KBOS"), s("0441"))
        );
        assert_eq!(
            eta(
                "83",
                "3N01 POSRPT 0054/SKBO/LFPG .N786AV/03A04:38\r\n/POS N47218 W001503/FL 40001/TAS 495/SAT - 52\r\n/SWND    39/DWND - 117/FOB 10100/ETA 0510"
            ),
            (s("SKBO"), s("LFPG"), s("0510"))
        );
        assert_eq!(
            eta(
                "80",
                "3401 ETA    0317/22 LFPG/LIRF .EI-DTN\r\n/ETA 0650/FOB 0058"
            ),
            (s("LFPG"), s("LIRF"), s("0650"))
        );
        assert_eq!(
            eta("80", "3701 INRANG 0574/22 KSAN/KSEA .N586AS\r\n/ETA 0554"),
            (s("KSAN"), s("KSEA"), s("0554"))
        );
        assert_eq!(
            eta(
                "28",
                "3702 INRANG 2223/22 KSEA/KPDX  N622QX /ETA 0515/EFD 063"
            ),
            (s("KSEA"), s("KPDX"), s("0515"))
        );

        let o = decode("80", "3001 DEPDLY 0187/22 KORD/MMMX .XA-VXZ\r\nATD 0713/ETD 0705/ETO 0733/FOB 13297\r\n35A/0008").unwrap();
        assert_eq!(
            (o.depa.as_deref(), o.gtout.as_deref(), o.eta),
            (Some("KORD"), Some("0713"), None)
        );

        assert!(decode("80", "3N01 POSRPT 0381/22 KCVG/EDDP .D-AJFK\r\n/POS N42527W081184/ALT +35001/MCH 0807/FOB 0524").is_none());
        assert!(
            decode(
                "80",
                "3A01 OPSCTL 3163/02 KRFD/KMHT .N1013A\r\nOUT 0450 OFF0505 \r\nETA0654"
            )
            .is_none()
        );
    }

    #[test]
    fn other_estimates() {
        let eta = |label: &str, text: &str| decode(label, text).unwrap().eta;
        let s = |v: &str| Some(v.to_string());
        assert_eq!(eta("33", "ETA RPT\r\nETA 0912"), s("0912"));
        assert_eq!(eta("80", "ETARPT\r\nETA 0845"), s("0845"));
        assert_eq!(eta("83", "V09CA033/ETA-30/0550/"), s("0550"));
        assert_eq!(
            eta(
                "14",
                "PRESENT POSITION REPORT\r\nDMY 211126,UTC 052937,LAT N41.561,LON W1.427,CAS 271,WD -102,WS 106,ALT 350,FOB 15135,ETA 0600"
            ),
            s("0600")
        );
        assert_eq!(
            eta("3A", "/ETA 0905/LAT N 49.194/LON E 14.547/ALT 29999/FB 70"),
            s("0905")
        );
        assert_eq!(
            eta(
                "81",
                "TRAKK 0627 FL370 FOB18.3\r\nAVERE 0645/HAR 0702\r\nETA 0754 EFOB 12.3\r\n"
            ),
            s("0754")
        );
        assert_eq!(
            eta(
                "11",
                "216023/INRANG/DS PANC/ETA 0538/FOB  24300\r\n/APU AVAIL/UPL NO"
            ),
            s("0538")
        );

        let o = decode(
            "1M",
            "/AY0531/ETA01/221126/EFHK/EFRO/EFOU/2JK0\r\n0626/EFRO03/   ",
        )
        .unwrap();
        assert_eq!(
            (o.depa.as_deref(), o.dsta.as_deref(), o.eta.as_deref()),
            (Some("EFHK"), Some("EFRO"), Some("0626"))
        );

        let o = decode("10", "ETA31A22055150KLC1708 ELLXEHAM220602EHAM  30").unwrap();
        assert_eq!(
            (o.depa.as_deref(), o.dsta.as_deref(), o.eta.as_deref()),
            (Some("ELLX"), Some("EHAM"), Some("0602"))
        );
    }

    #[test]
    fn round5_oooi_reports() {
        let o = decode("8B", "V09CA032/OFFRP/ESSA/EKCH/22/0505/ETA0602/").unwrap();
        assert_eq!(
            (o.depa.as_deref(), o.dsta.as_deref()),
            (Some("ESSA"), Some("EKCH"))
        );
        assert_eq!(
            (o.wloff.as_deref(), o.eta.as_deref()),
            (Some("0505"), Some("0602"))
        );

        let o = decode(
            "40",
            "FPR\r\n. FLT 1407 PHX-DFW SKD ARR 2355L\r\n                 A PLUS 14 0009L\r\n                   PLN     0051L\r\n  OUT  0421             0219  TOT / CTR\r\n  OFF  0434             0215      /\r\nWETAL  0439     123/    0197      /",
        )
        .unwrap();
        assert_eq!(times(&o), [Some("0421"), Some("0434"), None, None]);

        let o = decode(
            "C1",
            ".TULYVAA 220558\n\tAGM\n\tAN N786AN/FI AA0996\n\t-   FPR\n\t. FLT 996  EZE-DFW SKD ARR 0630L\n\t                 A PLUS 14 0644L\n\t                   PLN     1028L\n\t  OUT  0538             1904  TOT / CTR\n\t  OFF  0554             1890      /\n\tR212J  0559     096/    1827      /",
        )
        .unwrap();
        assert_eq!(times(&o), [Some("0538"), Some("0554"), None, None]);

        let o = decode(
            "C1",
            ".NDCULUA 220440\r\nAGM\r\nAN N496UA\r\n-  FLT# 2464-21    KSFO     04:40\r\nPART 117        RLS 1   ACT DEP 0439\r\nCCO TIME(ZULU)\r\n",
        )
        .unwrap();
        assert_eq!(
            (o.depa.as_deref(), o.gtout.as_deref()),
            (Some("KSFO"), Some("0439"))
        );

        assert!(decode(
            "C1",
            ".NDCULUA 220506\r\nAGM\r\nAN N76523\r\n-  FLT# 2056-21   KLAX      05:06\r\nPART 117        RLS 3  EST DEP 0535\r\n"
        )
        .is_none());
    }
}
