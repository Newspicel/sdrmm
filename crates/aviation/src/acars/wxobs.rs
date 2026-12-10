//! Weather observations aircraft send on H1: position, time, pressure
//! altitude, static air temperature and (where sent) wind, phase and true
//! airspeed. A port of acars-decoder-typescript `Label_H1_AMDAR`,
//! `Label_H1_A3M_D3M`, `Label_H1_TRP`, `Label_H1_WX02`, `Label_H1_PO6` and
//! `Label_H1_WxPosReport`; all three are tested against
//! `tests/fixtures/weather-obs-fixtures.json`, so change them together.
//!
//! - Boeing ACMS (AMDAR style) `ABS…AA_/BA_`, `EB0…AA_/AB_` readable lines
//!   (`N3821.8,W07728.5,301535,08583,-00.8,287,022,DC,00000,0,`) and
//!   `ABS…DA_`, `SB0…BA_`, `EB0…AA_` compact lines (lat/lon in thousandths of
//!   a degree, HHMM, feet, temperature in tenths with `-` for a missing tenths
//!   digit, wind).
//! - `A3M` climb / `D3M` descent reports: 30 second observations, ddmmm /
//!   dddmmm positions, altitude in tens of feet, P/M temperature (tenths with
//!   IATA airports, whole degrees with ICAO airports), wind.
//! - `TRP`, `TRP#` (Alaska) and `A38`/`A39` `C1TRP` weather track reports:
//!   position, flight level or feet, true airspeed, wind (`TRP` layouts:
//!   the 8th and 9th values after the time, direction signed) and
//!   temperature.
//! - Alaska `A3B` climb reports from the runway, read like `A3M`.
//! - Airbus ACMS `WX02` reports (ACMS reports 281/286, alone or behind the
//!   ACMS header): thousandths of a degree, HHMM, tens of feet, tenths.
//! - Qantas `PO6` position reports and Sun Country `WEATHER/POSITION REPORT`.
//!
//! Ported from xng (MIT, Kevin Elliott and the xng contributors).

mod layout;

use serde::Serialize;

/// One observation; fields the report does not carry are `None`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Observation {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latitude: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub longitude: Option<f64>,
    /// Day of the month.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub day: Option<u32>,
    /// Seconds since midnight UTC.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time: Option<u32>,
    /// Pressure altitude, feet.
    pub altitude: i32,
    /// Static air temperature, degrees C.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wind_direction: Option<u16>,
    /// Knots.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wind_speed: Option<u16>,
    /// Knots.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub true_airspeed: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
}

/// A decoded weather report.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct WeatherReport {
    /// `amdar`, `climb`, `descent` or `track`.
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flight: Option<String>,
    /// ICAO code, or IATA on A3M/D3M reports that send IATA codes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub departure: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arrival: Option<String>,
    pub observations: Vec<Observation>,
}

impl WeatherReport {
    pub fn summary(&self) -> String {
        let route = match (&self.departure, &self.arrival) {
            (Some(d), Some(a)) => format!(" {d}->{a}"),
            _ => String::new(),
        };
        format!(
            "WXOBS {}{} {} observations",
            self.kind,
            route,
            self.observations.len()
        )
    }
}

/// Decode an H1 weather report (text after any `#DFB` sublabel). `None` when
/// the text is not one or carries no observation.
pub fn parse(text: &str) -> Option<WeatherReport> {
    let text = text.strip_prefix("#DFB").unwrap_or(text);
    let r = if text.starts_with("ABS") || text.starts_with("SB0") || text.starts_with("EB0") {
        parse_amdar(text)
    } else if text.starts_with("A3M") || text.starts_with("D3M") || text.starts_with("A3B") {
        parse_a3m_d3m(text)
    } else if text.starts_with("TRP ") {
        parse_trp(text)
    } else if text.trim_start().starts_with("TRP#") {
        parse_hash_trp(text.trim())
    } else if text.starts_with("A38/") || text.starts_with("A39/") {
        parse_c1trp(text)
    } else if text.starts_with("/WX02") || text.starts_with("WX02") {
        parse_wx02(text)
    } else if let Some(body) = airbus_wx02(text) {
        parse_wx02(body)
    } else if text.starts_with("PO6") {
        parse_po6(text)
    } else if let Some(rest) = text.strip_prefix(WX_POS_PREFIX) {
        parse_wx_pos(rest)
    } else {
        None
    }?;
    (!r.observations.is_empty()).then_some(r)
}

/// The WX02 body behind an Airbus ACMS header
/// (`A321,044821,1,1,TB000000/REP286,00,00,4//WX02...`), if there is one.
/// Those reports are weather first: the decoder asks this before the
/// maintenance parsers.
pub fn airbus_wx02(text: &str) -> Option<&str> {
    if !text.starts_with("A3") {
        return None;
    }
    let i = text.find("//WX02")?;
    (i <= 60 && text[..i].contains("/REP28")).then(|| &text[i + 1..])
}

/// Lines split on CRLF, LF or a bare CR (CRLF leaves an empty line, which
/// every caller skips).
fn lines(text: &str) -> Vec<&str> {
    text.split(['\r', '\n']).collect()
}

/// A plausible static air temperature, degrees C.
fn plausible_temperature(t: f64) -> bool {
    (-90.0..=60.0).contains(&t)
}

fn round5(v: f64) -> f64 {
    (v * 1e5).round() / 1e5
}

fn valid_pos(lat: f64, lon: f64) -> bool {
    lat.is_finite() && lon.is_finite() && lat.abs() <= 90.0 && lon.abs() <= 180.0
}

fn is_icao(s: &str) -> bool {
    s.len() == 4 && s.bytes().all(|b| b.is_ascii_uppercase())
}

fn phase_name(code: &str) -> String {
    match code {
        "TO" => "Takeoff",
        "IC" => "Initial Climb",
        "CL" => "Climb",
        "CR" => "Cruise",
        "ER" => "En Route",
        "DC" => "Descent",
        "AP" => "Approach",
        "RO" => "Rollout",
        other => other,
    }
    .to_string()
}

fn parse_amdar(text: &str) -> Option<WeatherReport> {
    let ls = lines(text);
    let rest = layout::amdar_header(ls[0])?;
    let mut r = WeatherReport {
        kind: "amdar",
        ..Default::default()
    };
    if rest.contains(',') {
        if !csv_header(&mut r, rest) {
            return None;
        }
    } else {
        let (tail, departure, arrival) = layout::compact_header(rest)?;
        let tail = tail.trim();
        if !tail.is_empty() {
            r.tail = Some(tail.to_string());
        }
        r.departure = Some(departure.to_string());
        r.arrival = Some(arrival.to_string());
    }
    for line in &ls[1..] {
        if line.trim().is_empty() || *line == ":" {
            continue;
        }
        if let Some(o) = csv_point(line).or_else(|| compact_point(line)) {
            r.observations.push(o);
        }
    }
    Some(r)
}

/// Reads the comma separated header; false when nothing in it was recognized.
fn csv_header(r: &mut WeatherReport, rest: &str) -> bool {
    let mut airports = 0;
    let mut found = 0;
    let mut aircraft_type = false;
    for f in rest.split(',').map(str::trim) {
        if f.is_empty() {
            continue;
        }
        let type_rest = (!aircraft_type)
            .then(|| layout::aircraft_type_rest(f))
            .flatten();
        if is_icao(f) && airports < 2 {
            if airports == 0 {
                r.departure = Some(f.to_string());
            } else {
                r.arrival = Some(f.to_string());
            }
            airports += 1;
            found += 1;
        } else if r.tail.is_none() && layout::is_tail(f) {
            r.tail = Some(f.to_string());
            found += 1;
        } else if type_rest.is_some_and(|t| {
            t.is_empty()
                || (t.len() >= 6 && t.as_bytes()[t.len() - 6..].iter().all(u8::is_ascii_digit))
        }) {
            aircraft_type = true;
            found += 1;
        } else if layout::all_digits(f, 6) {
            found += 1;
        } else if r.flight.is_none() && layout::is_flight(f) {
            r.flight = Some(f.to_string());
            found += 1;
        }
    }
    found > 0
}

fn csv_point(line: &str) -> Option<Observation> {
    let m = layout::csv_point(line)?;
    let n = |s: &str| s.parse::<u32>().unwrap_or_default();
    let (day, hh, mm) = (n(m.day), n(m.hour), n(m.minute));
    if !(1..=31).contains(&day)
        || hh > 23
        || mm > 59
        || n(m.wind_direction) > 360
        || n(m.lat_min) > 59
        || n(m.lon_min) > 59
    {
        return None;
    }
    let mut lat = f64::from(n(m.lat_deg))
        + (f64::from(n(m.lat_min)) + f64::from(n(m.lat_tenths)) / 10.0) / 60.0;
    let mut lon = f64::from(n(m.lon_deg))
        + (f64::from(n(m.lon_min)) + f64::from(n(m.lon_tenths)) / 10.0) / 60.0;
    if m.north_south == "S" {
        lat = -lat;
    }
    if m.east_west == "W" {
        lon = -lon;
    }
    if !valid_pos(lat, lon) {
        return None;
    }
    let temp: f64 = m.temperature.parse().ok()?;
    if !plausible_temperature(temp) {
        return None;
    }
    Some(Observation {
        latitude: Some(round5(lat)),
        longitude: Some(round5(lon)),
        day: Some(day),
        time: Some(hh * 3600 + mm * 60),
        altitude: m.altitude.parse().ok()?,
        temperature: Some(if temp == 0.0 { 0.0 } else { temp }),
        wind_direction: Some(n(m.wind_direction) as u16),
        wind_speed: Some(n(m.wind_speed) as u16),
        phase: Some(phase_name(m.phase)),
        ..Default::default()
    })
}

fn compact_point(line: &str) -> Option<Observation> {
    if line.len() < 33 || !line.is_ascii() {
        return None;
    }
    let (lat, lon, time) = (&line[0..6], &line[6..13], &line[13..17]);
    let (alt, temp, dir, speed) = (&line[17..23], &line[23..27], &line[27..30], &line[30..33]);
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if !layout::padded_number(lat, 5)
        || !layout::padded_number(lon, 6)
        || !digits(time)
        || !layout::padded_number(alt, 6)
        || !layout::is_compact_temperature(temp)
        || !digits(dir)
        || !digits(speed)
    {
        return None;
    }
    let latitude = lat.trim().parse::<f64>().ok()? / 1000.0;
    let longitude = lon.trim().parse::<f64>().ok()? / 1000.0;
    let hh: u32 = time[0..2].parse().ok()?;
    let mm: u32 = time[2..4].parse().ok()?;
    let dir: u16 = dir.parse().ok()?;
    if !valid_pos(latitude, longitude) || hh > 23 || mm > 59 || dir > 360 {
        return None;
    }
    let t = temp.as_bytes();
    let sign = if t[0] == b'-' { -1.0 } else { 1.0 };
    let tenths = if t[3] == b'-' {
        0.0
    } else {
        f64::from(t[3] - b'0')
    };
    let whole: f64 = temp[1..3].parse().ok()?;
    let temperature = sign * (whole + tenths / 10.0);
    if !plausible_temperature(temperature) {
        return None;
    }
    Some(Observation {
        latitude: Some(latitude),
        longitude: Some(longitude),
        time: Some(hh * 3600 + mm * 60),
        altitude: alt.trim().parse().ok()?,
        temperature: Some(if temperature == 0.0 { 0.0 } else { temperature }),
        wind_direction: Some(dir),
        wind_speed: Some(speed.parse().ok()?),
        ..Default::default()
    })
}

fn parse_a3m_d3m(text: &str) -> Option<WeatherReport> {
    let text: String = text.chars().filter(|&c| c != '\r' && c != '\n').collect();
    let h = layout::a3m_header(&text)?;
    let divisor = if h.icao { 1.0 } else { 10.0 };
    let mut r = WeatherReport {
        kind: if h.descent { "descent" } else { "climb" },
        departure: Some(h.departure.to_string()),
        arrival: Some(h.arrival.to_string()),
        ..Default::default()
    };
    let mut pos = h.end;
    while let Some(m) = layout::a3m_group(&text[pos..], h.takeoff) {
        pos += m.end;
        r.observations.push(a3m_observation(&m, divisor));
    }
    Some(r)
}

fn a3m_observation(m: &layout::A3mGroup<'_>, divisor: f64) -> Observation {
    let n = |s: &str| s.parse::<i32>().unwrap_or_default();
    let mut o = Observation {
        altitude: n(m.altitude) * 10,
        ..Default::default()
    };
    if let Some(p) = &m.position
        && n(p.lat_min) < 600
        && n(p.lon_min) < 600
    {
        let lat = f64::from(n(p.lat_deg)) + f64::from(n(p.lat_min)) / 600.0;
        let lon = f64::from(n(p.lon_deg)) + f64::from(n(p.lon_min)) / 600.0;
        if lat <= 90.0 && lon <= 180.0 {
            o.latitude = Some(round5(if p.north_south == "S" { -lat } else { lat }));
            o.longitude = Some(round5(if p.east_west == "W" { -lon } else { lon }));
        }
    }
    if let Some(t) = m.time {
        let (hh, mm): (u32, u32) = (
            t[..2].parse().unwrap_or_default(),
            t[2..].parse().unwrap_or_default(),
        );
        if hh <= 23 && mm <= 59 {
            o.time = Some(hh * 3600 + mm * 60);
            if let Some(d) = m.day.and_then(|d| d.parse::<u32>().ok())
                && (1..=31).contains(&d)
            {
                o.day = Some(d);
            }
        }
    }
    let signed = if m.minus { -1.0 } else { 1.0 } * f64::from(n(m.temperature));
    let other = if divisor == 1.0 { 10.0 } else { 1.0 };
    o.temperature = [divisor, other]
        .iter()
        .map(|d| signed / d)
        .find(|t| plausible_temperature(*t))
        .map(|t| if t == 0.0 { 0.0 } else { t });
    if let Some((direction, speed)) = m.wind
        && n(direction) <= 360
    {
        o.wind_direction = Some(n(direction) as u16);
        o.wind_speed = Some(n(speed) as u16);
    }
    o
}

fn hhmmss(s: &str) -> Option<u32> {
    if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (h, m, sec): (u32, u32, u32) = (
        s[0..2].parse().ok()?,
        s[2..4].parse().ok()?,
        s[4..6].parse().ok()?,
    );
    (h <= 23 && m <= 59 && sec <= 59).then_some(h * 3600 + m * 60 + sec)
}

/// A static air temperature sent as whole degrees or with tenths, when
/// plausible (a missing column shifts the others into its place).
fn temperature(s: &str) -> Option<f64> {
    if !layout::is_temperature(s) {
        return None;
    }
    let t: f64 = s.parse().ok()?;
    plausible_temperature(t).then_some(if t == 0.0 { 0.0 } else { t })
}

/// Latitude and longitude in ten thousandths of a degree, signed, zero
/// padded or not.
fn e4_position(lat: &str, lon: &str) -> Option<(f64, f64)> {
    if !layout::signed_digits(lat, 6, 7) || !layout::signed_digits(lon, 6, 7) {
        return None;
    }
    let (lat, lon) = (
        lat.parse::<f64>().ok()? / 1e4,
        lon.parse::<f64>().ok()? / 1e4,
    );
    valid_pos(lat, lon).then_some((lat, lon))
}

/// The wind as TRP reports send it: speed in knots, then the direction it
/// blows from, signed (-96.33 is 263.67) with hundredths.
fn trp_wind(speed: &str, dir: &str) -> Option<(u16, u16)> {
    if !layout::is_hundredths(speed, false) || !layout::is_hundredths(dir, true) {
        return None;
    }
    let (s, d): (f64, f64) = (speed.parse().ok()?, dir.parse().ok()?);
    if s >= 400.0 || d.abs() > 360.0 {
        return None;
    }
    let deg = ((d + 360.0) % 360.0).round() as u16;
    Some((if deg == 0 { 360 } else { deg }, s.round() as u16))
}

/// `HHMMSS lat lon FL weight TAS ...` and the next line, whose value at
/// `temp_index` is the temperature. The eighth and ninth values after the
/// time, on either line, are the wind.
fn narrow_point(line: &str, next: Option<&str>, temp_index: usize) -> Option<Observation> {
    let line = line.trim();
    let m = layout::narrow(line)?;
    let [lat, lon, level, _, tas] = m.values;
    let time = hhmmss(m.time)?;
    let lat: f64 = lat.parse().ok()?;
    let lon: f64 = lon.parse().ok()?;
    let next = next?;
    let temp = temperature(next.split_whitespace().nth(temp_index)?)?;
    if !valid_pos(lat, lon) {
        return None;
    }
    let values: Vec<&str> = m
        .values
        .into_iter()
        .chain(line[m.end..].split_whitespace())
        .chain(next.split_whitespace())
        .collect();
    let wind = match (values.get(7), values.get(8)) {
        (Some(s), Some(d)) => trp_wind(s, d),
        _ => None,
    };
    Some(Observation {
        latitude: Some(lat),
        longitude: Some(lon),
        time: Some(time),
        altitude: level.parse::<i32>().ok()? * 100,
        temperature: Some(temp),
        true_airspeed: Some(tas.parse().ok()?),
        wind_direction: wind.map(|w| w.0),
        wind_speed: wind.map(|w| w.1),
        ..Default::default()
    })
}

/// Alaska's `TRP#HHMMSS#lat#lon#FL#weight#TAS#...`: the single point layout
/// with `#` between the values, 21 per point, the temperature zero padded.
fn parse_hash_trp(text: &str) -> Option<WeatherReport> {
    let v: Vec<&str> = text.split('#').skip(1).map(str::trim).collect();
    let mut r = WeatherReport {
        kind: "track",
        ..Default::default()
    };
    let digits = |s: &str, lo: usize, hi: usize| {
        (lo..=hi).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
    };
    let mut i = 0;
    while i + 15 <= v.len() {
        let p = &v[i..];
        let Some(time) = hhmmss(p[0]) else { break };
        if !layout::is_decimal_degrees(p[1])
            || !layout::is_decimal_degrees(p[2])
            || !digits(p[3], 1, 3)
            || !digits(p[5], 3, 3)
            || !layout::signed_digits(p[14], 1, 3)
        {
            break;
        }
        let (lat, lon): (f64, f64) = (p[1].parse().ok()?, p[2].parse().ok()?);
        let t = f64::from(p[14].parse::<i32>().ok()?);
        if !valid_pos(lat, lon) || !plausible_temperature(t) {
            break;
        }
        let wind = trp_wind(p[8], p[9]);
        r.observations.push(Observation {
            latitude: Some(lat),
            longitude: Some(lon),
            time: Some(time),
            altitude: p[3].parse::<i32>().ok()? * 100,
            temperature: Some(if t == 0.0 { 0.0 } else { t }),
            true_airspeed: Some(p[5].parse().ok()?),
            wind_direction: wind.map(|w| w.0),
            wind_speed: wind.map(|w| w.1),
            ..Default::default()
        });
        i += 21;
    }
    Some(r)
}

fn parse_trp(text: &str) -> Option<WeatherReport> {
    let ls: Vec<&str> = lines(text)
        .into_iter()
        .filter(|l| !l.trim().is_empty())
        .collect();
    let head: Vec<&str> = ls[0].split_whitespace().collect();
    let mut r = WeatherReport {
        kind: "track",
        ..Default::default()
    };
    if head
        .get(1)
        .is_some_and(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_digit()))
    {
        if let Some(o) = narrow_point(&ls[0][4..], ls.get(1).copied(), 6) {
            r.observations.push(o);
        }
        return Some(r);
    }
    if !head.get(1).is_some_and(|h| is_icao(h)) || !head.get(2).is_some_and(|h| is_icao(h)) {
        return None;
    }
    r.departure = Some(head[1].to_string());
    r.arrival = Some(head[2].to_string());
    let mut i = 1;
    while i < ls.len() {
        let line = ls[i];
        if let Some((column, point)) = layout::slash_line(line) {
            let idx = if column { 4 } else { 2 };
            if let Some(o) = narrow_point(point, ls.get(i + 1).copied(), idx) {
                r.observations.push(o);
                i += 2;
                continue;
            }
        }
        if let Some(m) = layout::wide(line) {
            let lat: f64 = m.latitude.parse().unwrap_or_default();
            let lon: f64 = m.longitude.parse().unwrap_or_default();
            let temp: f64 = m.temperature.parse().unwrap_or_default();
            if valid_pos(lat, lon) && plausible_temperature(temp) {
                let wind = trp_wind(m.wind_speed, m.wind_direction);
                r.observations.push(Observation {
                    latitude: Some(lat),
                    longitude: Some(lon),
                    altitude: m.altitude.parse().unwrap_or_default(),
                    temperature: Some(temp),
                    true_airspeed: Some(m.true_airspeed.parse().unwrap_or_default()),
                    wind_direction: wind.map(|w| w.0),
                    wind_speed: wind.map(|w| w.1),
                    ..Default::default()
                });
            }
        }
        i += 1;
    }
    Some(r)
}

fn parse_c1trp(text: &str) -> Option<WeatherReport> {
    if !layout::is_c1trp(text) {
        return None;
    }
    let groups: Vec<&str> = text.split('/').collect();
    let c1: Vec<&str> = groups[2].split(',').collect();
    let report_time = hhmmss(c1.get(1)?)?;
    let mut r = WeatherReport {
        kind: "track",
        ..Default::default()
    };
    let fl3 = |s: &str| s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit());
    if !(c1.get(2).is_some_and(|s| is_icao(s)) && c1.get(3).is_some_and(|s| is_icao(s))) {
        let fl = c1.get(4)?;
        let Some((lat, lon)) = e4_position(c1.get(2)?, c1.get(3)?).filter(|_| fl3(fl)) else {
            return Some(r);
        };
        let c3 = groups.iter().find(|g| g.starts_with("C3"))?;
        if let Some(temp) = c3[2..].split(',').nth(4).and_then(temperature) {
            r.observations.push(Observation {
                latitude: Some(lat),
                longitude: Some(lon),
                time: Some(report_time),
                altitude: fl.parse::<i32>().ok()? * 100,
                temperature: Some(temp),
                ..Default::default()
            });
        }
        return Some(r);
    }
    if c1[2] != "XXXX" {
        r.departure = Some(c1[2].to_string());
    }
    if c1[3] != "XXXX" {
        r.arrival = Some(c1[3].to_string());
    }
    let mut positions: Vec<Observation> = Vec::new();
    let mut temps: Vec<f64> = Vec::new();
    for g in &groups[3..] {
        if g.len() < 2 || !g.is_ascii() {
            continue;
        }
        let body: Vec<&str> = g[2..].split(',').collect();
        if body.len() == 7
            && temps.is_empty()
            && fl3(body[2])
            && let Some((lat, lon)) = e4_position(body[0], body[1])
        {
            let tas = body[4];
            positions.push(Observation {
                latitude: Some(lat),
                longitude: Some(lon),
                altitude: body[2].parse::<i32>().unwrap_or_default() * 100,
                true_airspeed: ((2..=4).contains(&tas.len())
                    && tas.bytes().all(|b| b.is_ascii_digit()))
                .then(|| tas.parse().ok())
                .flatten(),
                ..Default::default()
            });
            continue;
        }
        if body.len() == 6
            && let Some(t) = temperature(body[5])
        {
            temps.push(t);
        }
    }
    for (i, mut o) in positions.into_iter().enumerate() {
        o.temperature = temps.get(i).copied();
        r.observations.push(o);
    }
    Some(r)
}

fn parse_wx02(text: &str) -> Option<WeatherReport> {
    let norm = text.replace("\r\n", "\n");
    let ls: Vec<&str> = norm.split(['\r', '\n']).collect();
    let [day, departure, arrival, rest] = layout::wx02_header(ls[0])?;
    let day: u32 = day.parse().ok()?;
    let mut r = WeatherReport {
        kind: "amdar",
        departure: Some(departure.to_string()),
        arrival: Some(arrival.to_string()),
        ..Default::default()
    };
    let first = Some(rest).filter(|s| !s.is_empty());
    for line in first.into_iter().chain(ls[1..].iter().copied()) {
        if let Some(m) = layout::wx02_line(line)
            && let Some(o) = wx02_observation(&m, day)
        {
            r.observations.push(o);
        }
    }
    Some(r)
}

/// One WX02 line: north or south, latitude, east or west, longitude, hour, minute,
/// altitude, plus or minus, temperature, wind direction and speed.
fn wx02_observation(m: &[&str; 11], day: u32) -> Option<Observation> {
    let n = |i: usize| m[i].parse::<u32>().unwrap_or_default();
    if n(4) > 23 || n(5) > 59 {
        return None;
    }
    let mut o = Observation {
        altitude: n(6) as i32 * 10,
        time: Some(n(4) * 3600 + n(5) * 60),
        day: (1..=31).contains(&day).then_some(day),
        ..Default::default()
    };
    if m[0] != " " && m[2] != " " {
        let (lat, lon) = (f64::from(n(1)) / 1000.0, f64::from(n(3)) / 1000.0);
        if lat > 90.0 || lon > 180.0 {
            return None;
        }
        o.latitude = Some(if m[0] == "S" { -lat } else { lat });
        o.longitude = Some(if m[2] == "W" { -lon } else { lon });
    }
    if m[7] != " " {
        let t = if m[7] == "M" { -1.0 } else { 1.0 } * f64::from(n(8)) / 10.0;
        if plausible_temperature(t) {
            o.temperature = Some(if t == 0.0 { 0.0 } else { t });
        }
    }
    if n(9) <= 360 {
        o.wind_direction = Some(n(9) as u16);
        o.wind_speed = Some(n(10) as u16);
    }
    Some(o)
}

/// Qantas: `PO6`, ten digits and a number not yet known, origin,
/// destination, DDMM and HHMM, four characters, TAT and SAT, altitude run
/// into the Mach number, gross weight, the flight phase between two digits
/// (`1CLMB7`) and the position in degrees and minutes.
fn parse_po6(text: &str) -> Option<WeatherReport> {
    let text: String = text.chars().filter(|&c| c != '\r' && c != '\n').collect();
    let m = layout::po6(&text)?;
    let n = |s: &str| s.parse::<u32>().unwrap_or_default();
    let [north_south, lat_deg, lat_min, east_west, lon_deg, lon_min] = m.position;
    let sat: f64 = m.temperature.parse().ok()?;
    let (lat_min, lon_min): (f64, f64) = (lat_min.parse().ok()?, lon_min.parse().ok()?);
    if !(1..=31).contains(&n(m.day))
        || !(1..=12).contains(&n(m.month))
        || n(m.hour) > 23
        || n(m.minute) > 59
        || !plausible_temperature(sat)
        || lat_min >= 60.0
        || lon_min >= 60.0
    {
        return None;
    }
    let lat = f64::from(n(lat_deg)) + lat_min / 60.0;
    let lon = f64::from(n(lon_deg)) + lon_min / 60.0;
    if lat > 90.0 || lon > 180.0 {
        return None;
    }
    let phase = match m.phase {
        "CLMB" => "Climb",
        "CRZ" | "CRUZ" => "Cruise",
        "DES" | "DESC" => "Descent",
        other => other,
    };
    Some(WeatherReport {
        kind: "amdar",
        departure: Some(m.departure.to_string()),
        arrival: Some(m.arrival.to_string()),
        observations: vec![Observation {
            latitude: Some(round5(if north_south == "S" { -lat } else { lat })),
            longitude: Some(round5(if east_west == "W" { -lon } else { lon })),
            day: Some(n(m.day)),
            time: Some(n(m.hour) * 3600 + n(m.minute) * 60),
            altitude: m.altitude.parse().ok()?,
            temperature: Some(if sat == 0.0 { 0.0 } else { sat }),
            phase: Some(phase.to_string()),
            ..Default::default()
        }],
        ..Default::default()
    })
}

const WX_POS_PREFIX: &str = "WEATHER/POSITION REPORT";

/// Sun Country: fields read by name wherever they are.
fn parse_wx_pos(rest: &str) -> Option<WeatherReport> {
    let sat = layout::sat(rest)?;
    let alt = layout::altitude(rest)?;
    let t: f64 = sat.parse().ok()?;
    if !plausible_temperature(t) {
        return None;
    }
    let mut o = Observation {
        altitude: alt.parse().ok()?,
        temperature: Some(if t == 0.0 { 0.0 } else { t }),
        ..Default::default()
    };
    if let Some((hh, mm, ss)) = layout::gmt(rest) {
        let (hh, mm): (u32, u32) = (hh.parse().ok()?, mm.parse().ok()?);
        let ss: u32 = ss.map_or(0, |s| s.parse().unwrap_or(0));
        if hh <= 23 && mm <= 59 && ss <= 59 {
            o.time = Some(hh * 3600 + mm * 60 + ss);
        }
    }
    Some(WeatherReport {
        kind: "amdar",
        tail: layout::aid(rest).map(str::to_string),
        observations: vec![o],
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_line() {
        let r = parse("ABS011DA_N975AK  KSANKEWR4\r\n 38932 -991121916035000-563248050XI8:FX0290470000--\r\n 38969 -989431917034999-55-239049XI820;0270470000--").unwrap();
        assert_eq!(r.tail.as_deref(), Some("N975AK"));
        assert_eq!(r.observations[0].temperature, Some(-56.3));
        assert_eq!(r.observations[1].temperature, Some(-55.0));
        assert_eq!(r.observations[0].wind_direction, Some(248));
    }

    #[test]
    fn a3m_icao_whole_degrees() {
        let r = parse("D3M701KLAXKPAEN39459W11951700483400M054237080G0009\r\nN39497W1195263400M055237081G0009\r\n-0004").unwrap();
        assert_eq!(r.kind, "descent");
        assert_eq!(r.observations[0].temperature, Some(-54.0));
        assert_eq!(r.observations[0].time, Some(2880));
        assert_eq!(r.observations[0].altitude, 34000);
    }

    #[test]
    fn wx02_bare_cr_lines() {
        let crlf = "A320,012345,1,1,TB000000/REP286,00,00,4//WX02EN08KATLKBOS\r\nN34012W08401214071503M0602700410XXXX25::J8PSZ\r\nN34101W08392214081702M0922720450XXXX25::B0NXW\r\n";
        let a = parse(crlf).unwrap();
        let b = parse(&crlf.replace("\r\n", "\r")).unwrap();
        assert_eq!(a.observations.len(), 2);
        assert_eq!(b.observations.len(), 2);
        assert_eq!(a.observations[1].altitude, b.observations[1].altitude);
    }

    #[test]
    fn wx_pos_gmt_whole_field() {
        let ok =
            parse("WEATHER/POSITION REPORT AID:N801XX GMT:14:22:59 SAT:-54.2 ALT: 37010").unwrap();
        assert_eq!(ok.observations[0].time, Some(51779));
        let bad =
            parse("WEATHER/POSITION REPORT AID:N801XX GMT:14:22:600 SAT:-54.2 ALT: 37010").unwrap();
        assert_eq!(bad.observations[0].time, None);
    }

    #[test]
    fn non_ascii_digits_do_not_panic() {
        let text = "A320,012345,1,1,TB000000/REP286,00,00,4//WX02EN08KATLKBOS\r\nN34012W08401214\u{0660}71503M0602700410XXXX25::J8PSZ\r\n";
        let _ = parse(text);
        let _ = parse(
            "PO60000123456 412YSSYYBBN\u{0660}81221301104 2.1-21.6 214500.712 70212' '''1CLMB7 19 0 0 0 0S 3301.2E15210.4",
        );
        let _ = parse("A3B710KLAXKPAEN39459W119517\u{0660}8063000483400M054G0009");
    }

    #[test]
    fn not_weather() {
        assert!(
            parse("SB0061EA_B777-300ER 33C-FITW  ACA860  CYVREGLL011226 104955 130DC\r\n")
                .is_none()
        );
        assert!(parse("ABSOLUTELY").is_none());
    }
}
