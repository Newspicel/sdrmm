//! Free-text position-report extraction (ACARS labels `20`/POS, `22`, `4J`,
//! `H1` POS) → latitude / longitude.
//!
//! Clean-room port of the coordinate decoders in airframes' own
//! acars-decoder-typescript (`utils/coordinate_utils.ts`,
//! `utils/arinc_702_helper.ts`, `plugins/Label_20_POS.ts`); facts only,
//! reimplemented. Two packed coordinate conventions appear:
//!
//!   - label `20`/POS uses `decodeStringCoordinates`: the digit run is a
//!     plain scaled decimal degree (`38160` → 38.160°).
//!   - `H1` POS and `4J` `PS`/`POS` use
//!     `decodeStringCoordinatesDecimalMinutes`: the digit run is degrees
//!     followed by tenths of a minute (`43312` → 43° 31.2′ → 43.52°).
//!
//! The older `4J` free-text form (`N5043.5E01121.8`, a literal decimal
//! point separating degrees and decimal-minutes) is also handled.
//!
//! Also read, ported from acars-decoder-typescript `Label_15_FST`,
//! `Label_5Z_OS` and `Label_H1_SWA_Snapshot`: label 15 `FST01` (British
//! Airways; degrees then decimals, five or six latitude digits and seven
//! longitude digits), label 5Z `OS <station> /POS` (American; `N037385` =
//! 37° 38.5′) and the Southwest H1 `72740` snapshot (`N4128.0,W07416.0`).
//!
//! Also ported from acars-decoder-typescript: the Southwest `82740` and
//! `74302` snapshots (same second line as `72740`), Jetstar label 3L
//! (`S 33.984/E151.553 /UTC 0004`), Cathay label 32 `APR,V03`/`APR,V04`,
//! `JetBlue` label 36 `28,E,`, label 16 `POS02` and label 12 `ETR01`
//! (`Label_3L_POS`, `Label_32_APR`, `Label_36_JBU_POS`, `Label_16_POS02`,
//! `Label_12_ETR`).
//!
//! Round 4 (December 2026, module `round4`): label 16 TOD, the label 17
//! comma report, China Southern 18 `POX,`, Frontier 21, Finnair 38,
//! Aeroflot 27 `POS01`, Korean Air 41, China Eastern 11 `POS CAS`, Air
//! France 2F, KLM H1 `(POS-...)`, label 80 `POSRPT` `/POS` tags and the
//! `SkyWest` label 12 `P,E,` short form. Ports of acars-decoder-typescript
//! `Label_16_TOD`, `Label_17_POS`, `Label_18_POX`, `Label_21_POS`,
//! `Label_38_POS`, `Label_27_POS01`, `Label_41_POS`, `Label_11_POS`,
//! `Label_2F_POS`, `Label_H1_Paren`, `Label_80` and `Label_32_CSV_POS`; all
//! test `tests/fixtures/position-round4-fixtures.json`.
//!
//! Ported from xng (MIT, Kevin Elliott and the xng contributors), `xng-acars/src/position.rs`.

use serde::Serialize;

/// A decoded geographic position in signed decimal degrees.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Position {
    pub latitude: f64,
    pub longitude: f64,
}

/// Rust reads `1e999`, `-1` and `NaN` as numbers too, so a digit run is checked first.
fn is_digits(s: &str) -> bool {
    s.bytes().all(|c| c.is_ascii_digit())
}

fn dir_sign(c: u8) -> Option<f64> {
    match c {
        b'N' | b'E' => Some(1.0),
        b'S' | b'W' => Some(-1.0),
        _ => None,
    }
}

/// Split a `N<lat>` `<W/E><lon>` coordinate string into its direction
/// characters and digit runs. Handles both the contiguous
/// (`N12345W123456`) and space-separated (`N12345 W123456`) layouts, per
/// airframes' `CoordinateUtils`. Returns
/// `(lat_dir, lat_digits, lon_dir, lon_digits)`.
fn split_coord(s: &str) -> Option<(u8, &str, u8, &str)> {
    let b = s.as_bytes();
    if b.len() < 13 {
        return None;
    }
    let lat_dir = b[0];
    let lat_digits = s.get(1..6)?;
    let (lon_dir, lon_digits) = if b[6] == b' ' {
        if b.len() < 14 {
            return None;
        }
        (b[7], s.get(8..14)?)
    } else {
        (b[6], s.get(7..13)?)
    };
    if !is_digits(lat_digits) || !is_digits(lon_digits) {
        return None;
    }
    Some((lat_dir, lat_digits, lon_dir, lon_digits))
}

/// Decode a coordinate where the digit run is a plain scaled decimal degree
/// (`38160` → 38.160). Used by label `20`/POS.
pub fn decode_scaled(s: &str) -> Option<Position> {
    let (lat_dir, lat_digits, lon_dir, lon_digits) = split_coord(s)?;
    let lat_sign = dir_sign(lat_dir)?;
    let lon_sign = dir_sign(lon_dir)?;
    if !(lat_dir == b'N' || lat_dir == b'S') || !(lon_dir == b'W' || lon_dir == b'E') {
        return None;
    }
    let lat: f64 = lat_digits.parse().ok()?;
    let lon: f64 = lon_digits.parse().ok()?;
    valid(Position {
        latitude: (lat / 1000.0) * lat_sign,
        longitude: (lon / 1000.0) * lon_sign,
    })
}

/// Decode a coordinate where the digit run is degrees followed by tenths of
/// a minute (`43312` → 43° 31.2′ → 43.52°). Used by `H1` POS and `4J`
/// `PS`/`POS`.
pub fn decode_decimal_minutes(s: &str) -> Option<Position> {
    let (lat_dir, lat_digits, lon_dir, lon_digits) = split_coord(s)?;
    let lat_sign = dir_sign(lat_dir)?;
    let lon_sign = dir_sign(lon_dir)?;
    if !(lat_dir == b'N' || lat_dir == b'S') || !(lon_dir == b'W' || lon_dir == b'E') {
        return None;
    }
    let lat_raw: f64 = lat_digits.parse().ok()?;
    let lon_raw: f64 = lon_digits.parse().ok()?;
    let lat_deg = (lat_raw / 1000.0).trunc();
    let lat_min = (lat_raw % 1000.0) / 10.0;
    let lon_deg = (lon_raw / 1000.0).trunc();
    let lon_min = (lon_raw % 1000.0) / 10.0;
    if lat_min >= 60.0 || lon_min >= 60.0 {
        return None;
    }
    valid(Position {
        latitude: (lat_deg + lat_min / 60.0) * lat_sign,
        longitude: (lon_deg + lon_min / 60.0) * lon_sign,
    })
}

/// Decode a packed degrees-minutes-seconds coordinate, `N 394138W 752038`
/// (39° 41′ 38″, 75° 20′ 38″). Latitude has 6 digits, longitude 6 or 7.
/// Used by label `22` (acars-decoder-typescript `decodeStringCoordinatesDMS`,
/// #572).
pub fn decode_dms(s: &str) -> Option<Position> {
    let s = s.trim();
    let lat_dir = *s.as_bytes().first()?;
    if lat_dir != b'N' && lat_dir != b'S' {
        return None;
    }
    let rest = s[1..].trim_start();
    let lon_at = rest.find(['E', 'W'])?;
    let lat_digits = rest[..lon_at].trim_end();
    let lon_dir = rest.as_bytes()[lon_at];
    let lon_digits = rest[lon_at + 1..].trim_start();
    let dms = |d: &str, lens: &[usize]| -> Option<f64> {
        if !lens.contains(&d.len()) || !d.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let v: u32 = d.parse().ok()?;
        let (deg, min, sec) = (v / 10000, (v / 100) % 100, v % 100);
        if min >= 60 || sec >= 60 {
            return None;
        }
        Some(f64::from(deg) + f64::from(min) / 60.0 + f64::from(sec) / 3600.0)
    };
    let lat = dms(lat_digits, &[6])?;
    let lon = dms(lon_digits, &[6, 7])?;
    if lat > 90.0 || lon > 180.0 {
        return None;
    }
    Some(Position {
        latitude: lat * dir_sign(lat_dir)?,
        longitude: lon * dir_sign(lon_dir)?,
    })
}

/// Decode the older `4J` literal-decimal-point form: `N5043.5E01121.8`
/// (50° 43.5′, 11° 21.8′). The minutes carry an explicit decimal point.
fn decode_literal_dot(s: &str) -> Option<Position> {
    let b = s.as_bytes();
    if b.is_empty() {
        return None;
    }
    let lat_sign = dir_sign(b[0])?;
    if b[0] != b'N' && b[0] != b'S' {
        return None;
    }
    let lon_pos = s[1..].find(['E', 'W'])? + 1;
    let lat_field = &s[1..lon_pos];
    let lon_sign = dir_sign(b[lon_pos])?;
    let lon_field = &s[lon_pos + 1..];

    let lat = parse_deg_min(lat_field, 2)?;
    let lon = parse_deg_min(lon_field, 3)?;
    valid(Position {
        latitude: lat * lat_sign,
        longitude: lon * lon_sign,
    })
}

/// Parse `DDMM.m` (degrees = first `deg_digits` chars, the rest are
/// decimal minutes).
fn parse_deg_min(field: &str, deg_digits: usize) -> Option<f64> {
    if field.len() <= deg_digits {
        return None;
    }
    let (deg, min) = (field.get(..deg_digits)?, field.get(deg_digits..)?);
    let (whole, tenths) = min.split_once('.').unwrap_or((min, ""));
    if ![deg, whole, tenths].into_iter().all(is_digits) {
        return None;
    }
    let deg: f64 = deg.parse().ok()?;
    let min: f64 = min.parse().ok()?;
    if min >= 60.0 {
        return None;
    }
    Some(deg + min / 60.0)
}

/// Extract a position from a free-text position report for `label`. Returns
/// `None` when the label is not a recognized free-text position report or no
/// coordinate is present.
fn first_field(text: &str) -> Option<&str> {
    Some(text.strip_prefix("POS")?.split(',').next()?.trim())
}

pub fn decode(label: &str, text: &str) -> Option<Position> {
    match label {
        "20" => decode_scaled(first_field(text)?),
        "H1" if ["72740,", "82740,", "74302,"]
            .iter()
            .any(|p| text.starts_with(p)) =>
        {
            decode_swa_snapshot(text)
        }
        "H1" if text.starts_with("(POS-") => round4::icao_paren(text),
        "H1" => decode_decimal_minutes(first_field(text)?),
        "4J" => decode_4j(text),
        "22" => {
            let fields: Vec<&str> = text.split(',').collect();
            if fields.len() != 11 {
                return None;
            }
            decode_dms(fields[0])
        }
        "15" => decode_fst01(text),
        "5Z" => decode_5z_os(text),
        "3L" => decode_3l(text),
        "32" => decode_apr(text),
        "36" => decode_jbu(text),
        "16" => decode_pos02(text).or_else(|| round4::label_16_tod(text)),
        "12" => decode_etr(text).or_else(|| round4::skywest_csv(text)),
        "17" => round4::label_17(text),
        "18" => round4::pox(text),
        "21" => round4::frontier_21(text),
        "38" => round4::finnair_38(text),
        "27" => round4::aeroflot_pos01(text),
        "41" => round4::korean_41(text),
        "11" => round4::china_eastern_11(text),
        "2F" => round4::air_france_2f(text),
        "80" => round4::posrpt_80(text),
        _ => None,
    }
}

fn valid(p: Position) -> Option<Position> {
    (p.latitude.abs() <= 90.0 && p.longitude.abs() <= 180.0).then_some(p)
}

/// `FST01EGLLDNAAN481099E0005807370...`: two ICAO codes, then the
/// hemisphere, latitude digits (whole degrees then decimals, 5 or 6 digits),
/// hemisphere and seven longitude digits (four decimals).
fn decode_fst01(text: &str) -> Option<Position> {
    let b = text.as_bytes();
    if !text.starts_with("FST01") || b.len() < 13 + 1 + 5 + 1 + 7 {
        return None;
    }
    if !b[5..13].iter().all(u8::is_ascii_uppercase) {
        return None;
    }
    let lat_sign = match b[13] {
        b'N' => 1.0,
        b'S' => -1.0,
        _ => return None,
    };
    let lat_len = b[14..].iter().take_while(|c| c.is_ascii_digit()).count();
    if !(5..=6).contains(&lat_len) {
        return None;
    }
    let lon_at = 14 + lat_len;
    let lon_sign = match b.get(lon_at)? {
        b'E' => 1.0,
        b'W' => -1.0,
        _ => return None,
    };
    let lon_digits = text.get(lon_at + 1..lon_at + 8)?;
    if !lon_digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let lat: f64 = text[14..lon_at].parse().ok()?;
    let lon: f64 = lon_digits.parse().ok()?;
    valid(Position {
        latitude: lat_sign * lat / 10f64.powi(lat_len as i32 - 2),
        longitude: lon_sign * lon / 10_000.0,
    })
}

/// `N037385` / `W157425`: hemisphere, three degree digits, minutes and
/// tenths of a minute.
fn ddd_mm_m(field: &str, lat: bool) -> Option<f64> {
    let b = field.as_bytes();
    if b.len() != 7 || !b[1..].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let sign = match (b[0], lat) {
        (b'N', true) | (b'E', false) => 1.0,
        (b'S', true) | (b'W', false) => -1.0,
        _ => return None,
    };
    let deg: f64 = field[1..4].parse().ok()?;
    let min: f64 = field[4..7].parse::<f64>().ok()? / 10.0;
    (min < 60.0).then_some(sign * (deg + min / 60.0))
}

/// `OS KBDL /POS043329,N037385,W077219, 36985,...`: American label 5Z
/// position report sent to an operations station.
fn decode_5z_os(text: &str) -> Option<Position> {
    let rest = text.strip_prefix("OS ")?;
    let (_, body) = rest.split_once(" /POS")?;
    let mut fields = body.split(',');
    let time = fields.next()?;
    if time.len() != 6 || !time.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    valid(Position {
        latitude: ddd_mm_m(fields.next()?.trim(), true)?,
        longitude: ddd_mm_m(fields.next()?.trim(), false)?,
    })
}

/// `N4128.0` / `W07416.0`: degrees and decimal minutes.
fn deg_decimal_minutes(field: &str, lat: bool) -> Option<f64> {
    let (sign, rest) = match (field.as_bytes().first()?, lat) {
        (b'N', true) | (b'E', false) => (1.0, &field[1..]),
        (b'S', true) | (b'W', false) => (-1.0, &field[1..]),
        _ => return None,
    };
    let deg_digits = if lat { 2 } else { 3 };
    if rest.len() != deg_digits + 4 || rest.as_bytes()[deg_digits + 2] != b'.' {
        return None;
    }
    Some(sign * parse_deg_min(rest, deg_digits)?)
}

/// Southwest H1 `72740` snapshot: the second line is
/// `hh.mm.ss,phase,?,alt,CAS,Mach,SAT,TAT,N4128.0,W07416.0,gross weight`.
fn decode_swa_snapshot(text: &str) -> Option<Position> {
    let line = text.split(['\r', '\n']).filter(|l| !l.is_empty()).nth(1)?;
    let f: Vec<&str> = line.split(',').collect();
    if f.len() != 11 {
        return None;
    }
    valid(Position {
        latitude: deg_decimal_minutes(f[8], true)?,
        longitude: deg_decimal_minutes(f[9], false)?,
    })
}

/// `N47442W122183`: hemisphere, degrees, minutes and tenths of a minute,
/// exactly 13 characters (label 16 `POS02`, label 12 `ETR01`).
fn packed_dmm(s: &str) -> Option<Position> {
    let b = s.as_bytes();
    if b.len() != 13
        || !b[1..6].iter().all(u8::is_ascii_digit)
        || !b[7..].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    let part = |d: &str, deg_digits: usize| -> Option<f64> {
        let deg: f64 = d[..deg_digits].parse().ok()?;
        let min: f64 = d[deg_digits..].parse::<f64>().ok()? / 10.0;
        (min < 60.0).then_some(deg + min / 60.0)
    };
    let lat_sign = match b[0] {
        b'N' => 1.0,
        b'S' => -1.0,
        _ => return None,
    };
    let lon_sign = match b[6] {
        b'E' => 1.0,
        b'W' => -1.0,
        _ => return None,
    };
    valid(Position {
        latitude: lat_sign * part(&s[1..6], 2)?,
        longitude: lon_sign * part(&s[7..13], 3)?,
    })
}

/// `N 36.589` / `S33.984`: hemisphere, optional space, decimal degrees with
/// three decimals.
fn signed_decimal(field: &str, lat: bool) -> Option<f64> {
    let b = field.as_bytes();
    let sign = match (*b.first()?, lat) {
        (b'N', true) | (b'E', false) => 1.0,
        (b'S', true) | (b'W', false) => -1.0,
        _ => return None,
    };
    let num = field[1..].strip_prefix(' ').unwrap_or(&field[1..]);
    let (deg, dec) = num.split_once('.')?;
    let max_deg = if lat { 2 } else { 3 };
    if deg.is_empty()
        || deg.len() > max_deg
        || dec.len() != 3
        || !deg.bytes().chain(dec.bytes()).all(|c| c.is_ascii_digit())
    {
        return None;
    }
    Some(sign * num.parse::<f64>().ok()?)
}

/// Jetstar label 3L: `S 33.984/E151.553 /UTC 0004`.
fn decode_3l(text: &str) -> Option<Position> {
    let (lat, rest) = text.trim_end().split_once('/')?;
    let (lon, time) = rest.split_once(" /UTC ")?;
    if time.len() != 4 || !time.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    valid(Position {
        latitude: signed_decimal(lat, true)?,
        longitude: signed_decimal(lon, false)?,
    })
}

/// Cathay label 32 `APR,V03,CX 327320261130 1,KMIA,PANC,N050.028,W113.507,
/// 34001, 545` and `APR,V04,CX 105 20261201 1,0-37.841,+144.784,038,009500`.
fn decode_apr(text: &str) -> Option<Position> {
    let f: Vec<&str> = text.trim().split(',').collect();
    if f.first() != Some(&"APR") {
        return None;
    }
    let head = f.get(2)?.as_bytes();
    if head.len() != 17
        || !head[7..15].iter().all(u8::is_ascii_digit)
        || head[15] != b' '
        || !head[16].is_ascii_digit()
    {
        return None;
    }
    let sign_dec = |v: &str, max_deg: usize| -> Option<f64> {
        let (sign, num) = match v.as_bytes().first()? {
            b'+' => (1.0, &v[1..]),
            b'-' => (-1.0, &v[1..]),
            _ => return None,
        };
        let (deg, dec) = num.split_once('.')?;
        if deg.is_empty() || deg.len() > max_deg || dec.len() != 3 {
            return None;
        }
        Some(sign * num.parse::<f64>().ok()?)
    };
    match (f[1], f.len()) {
        ("V03", 9) => {
            let fixed = |v: &str, lat: bool| -> Option<f64> {
                let b = v.as_bytes();
                let sign = match (*b.first()?, lat) {
                    (b'N', true) | (b'E', false) => 1.0,
                    (b'S', true) | (b'W', false) => -1.0,
                    _ => return None,
                };
                if b.len() != 8 || b[4] != b'.' {
                    return None;
                }
                Some(sign * v[1..].parse::<f64>().ok()?)
            };
            valid(Position {
                latitude: fixed(f[5], true)?,
                longitude: fixed(f[6], false)?,
            })
        }
        ("V04", 7) => {
            let lat = f[3];
            if !lat.as_bytes().first()?.is_ascii_digit() {
                return None;
            }
            valid(Position {
                latitude: sign_dec(&lat[1..], 2)?,
                longitude: sign_dec(f[4], 3)?,
            })
        }
        _ => None,
    }
}

/// `JetBlue` label 36 `28,E,01DEC26,010824,N 36.589,W 78.066,36030,...` (also
/// `N3826.2,W07632.5`, degrees and decimal minutes).
fn decode_jbu(text: &str) -> Option<Position> {
    let f: Vec<&str> = text.trim().split(',').collect();
    if f.len() < 10 || f[0] != "28" || f[1] != "E" {
        return None;
    }
    let lat = signed_decimal(f[4], true).or_else(|| deg_decimal_minutes(f[4], true))?;
    let lon = signed_decimal(f[5], false).or_else(|| deg_decimal_minutes(f[5], false))?;
    valid(Position {
        latitude: lat,
        longitude: lon,
    })
}

/// `<flight>/30DDhhmm<orig><dest>`: returns what follows the destination.
fn packed_header(text: &str) -> Option<&str> {
    let (flight, rest) = text.split_once('/')?;
    let b = rest.as_bytes();
    if !(3..=8).contains(&flight.len())
        || b.len() < 16
        || !b[..8].iter().all(u8::is_ascii_digit)
        || !b[8..16].iter().all(u8::is_ascii_uppercase)
    {
        return None;
    }
    Some(&rest[16..])
}

/// Label 16 `POS02    ASA101/30010013EGLLKSEA` then
/// `N47442W122183,5372,001300,...`.
fn decode_pos02(text: &str) -> Option<Position> {
    let mut lines = text.trim().split(['\r', '\n']).filter(|l| !l.is_empty());
    let head = lines.next()?.strip_prefix("POS02")?.trim_start();
    if !packed_header(head)?.is_empty() {
        return None;
    }
    let body = lines.next()?;
    if body.split(',').count() != 13 {
        return None;
    }
    packed_dmm(body.split(',').next()?)
}

/// `GoJet` label 12 `ETR01G74403/30010000KCAEKORD0043N39561W085244714`: ETA
/// (hhmm), then the position.
fn decode_etr(text: &str) -> Option<Position> {
    let rest = packed_header(text.trim().strip_prefix("ETR01")?)?;
    if rest.len() < 17 || !rest.as_bytes()[..4].iter().all(u8::is_ascii_digit) {
        return None;
    }
    packed_dmm(rest.get(4..17)?)
}

/// 4J carries the position in a `/PS` or `/POS ` IEI field.
fn decode_4j(text: &str) -> Option<Position> {
    for part in text.split('/') {
        if let Some(rest) = part.strip_prefix("PS") {
            let coord = rest.split(',').next()?.trim();
            if let Some(p) = decode_decimal_minutes(coord) {
                return Some(p);
            }
        }
        if let Some(rest) = part.strip_prefix("POS") {
            let coord = rest.split(',').next().unwrap_or(rest).trim();
            if let Some(p) = decode_literal_dot(coord) {
                return Some(p);
            }
            if let Some(p) = decode_decimal_minutes(coord) {
                return Some(p);
            }
        }
    }
    None
}

mod round4 {
    use super::{Position, valid};
    use crate::acars::scan::{Cursor, alnum, decimal, is_word, upper};

    fn signed(hemi: &str, v: &str) -> Option<f64> {
        let n: f64 = v.trim().parse().ok()?;
        Some(if hemi == "S" || hemi == "W" { -n } else { n })
    }

    fn pos(lat: f64, lon: f64) -> Option<Position> {
        valid(Position {
            latitude: lat,
            longitude: lon,
        })
    }

    fn clock(s: &str) -> bool {
        let b = s.as_bytes();
        (b.len() == 4 || b.len() == 6)
            && b.iter().all(u8::is_ascii_digit)
            && (s[0..2].parse::<u32>().unwrap_or(99) < 24)
            && (s[2..4].parse::<u32>().unwrap_or(99) < 60)
            && (b.len() == 4 || s[4..6].parse::<u32>().unwrap_or(99) < 60)
    }

    /// `\d{1,whole}\.\d+`.
    fn degrees<'a>(c: &mut Cursor<'a>, whole: usize) -> Option<&'a str> {
        let mut k = *c;
        let start = k.pos();
        k.run(1, whole, decimal)?;
        k.lit(".")?;
        k.run(1, usize::MAX, decimal)?;
        *c = k;
        Some(c.since(start))
    }

    /// `([NS])\s*(\d{1,2}\.\d+)` for `hemispheres` N and S, or the longitude form.
    fn coordinate<'a>(
        c: &mut Cursor<'a>,
        hemispheres: &[&'a str],
        whole: usize,
    ) -> Option<[&'a str; 2]> {
        let mut k = *c;
        let hemi = k.one_of(hemispheres)?;
        k.skip_spaces();
        let value = degrees(&mut k, whole)?;
        *c = k;
        Some([hemi, value])
    }

    fn latitude<'a>(c: &mut Cursor<'a>) -> Option<[&'a str; 2]> {
        coordinate(c, &["N", "S"], 2)
    }

    fn longitude<'a>(c: &mut Cursor<'a>) -> Option<[&'a str; 2]> {
        coordinate(c, &["E", "W"], 3)
    }

    /// `\s*$`.
    fn ends(mut c: Cursor<'_>) -> bool {
        c.skip_spaces();
        c.at_end()
    }

    /// `^\s*([NS])\s*(\d{1,2}\.\d+)\s+([EW])\s*(\d{1,3}\.\d+)\s*$`.
    fn decimal_pair(s: &str) -> Option<[&str; 4]> {
        let mut c = Cursor::new(s);
        c.skip_spaces();
        let [ns, lat] = latitude(&mut c)?;
        c.spaces()?;
        let [ew, lon] = longitude(&mut c)?;
        ends(c).then_some([ns, lat, ew, lon])
    }

    /// `^\s*([NS])\s*(\d{1,2}\.\d+)\s*$` and the longitude form, the whole text.
    fn lone_coordinate<'a>(
        s: &'a str,
        read: fn(&mut Cursor<'a>) -> Option<[&'a str; 2]>,
    ) -> Option<[&'a str; 2]> {
        let mut c = Cursor::new(s);
        c.skip_spaces();
        let coordinate = read(&mut c)?;
        ends(c).then_some(coordinate)
    }

    /// `^[A-Z0-9]{2,8}/\d{2}[A-Z]{3}\d{2} (\d{2}):(\d{2}):(\d{2})$`.
    fn time_of_day_lead(s: &str) -> Option<[&str; 3]> {
        let mut c = Cursor::new(s);
        c.run(2, 8, alnum)?;
        c.lit("/")?;
        c.exactly(2, decimal)?;
        c.exactly(3, upper)?;
        c.exactly(2, decimal)?;
        c.lit(" ")?;
        let h = c.exactly(2, decimal)?;
        c.lit(":")?;
        let m = c.exactly(2, decimal)?;
        c.lit(":")?;
        let s = c.exactly(2, decimal)?;
        c.at_end().then_some([h, m, s])
    }

    /// `055918,21170,0655, 158,N 28.896 E 76.382` (also `N 28.363,W 82.087`,
    /// `N3835.95 W07858.88`, a leading `PC0747/08DEC26 05:59:24`, a `/flight`
    /// after the position and Volotea's value after the position).
    pub fn label_16_tod(text: &str) -> Option<Position> {
        let mut f: Vec<String> = text.split(',').map(str::to_string).collect();
        if f.len() == 6 {
            if let (Some([ns, lat]), Some([ew, lon])) = (
                lone_coordinate(&f[4], latitude),
                lone_coordinate(&f[5], longitude),
            ) {
                let joined = format!("{ns} {lat} {ew} {lon}");
                f.truncate(4);
                f.push(joined);
            } else if decimal_pair(&f[4]).is_some() {
                f.pop();
            }
        }
        if f.len() != 5 {
            return None;
        }
        let time = match time_of_day_lead(&f[0]) {
            Some([h, m, s]) => format!("{h}{m}{s}"),
            None => f[0].clone(),
        };
        if !clock(&time) {
            return None;
        }
        let body = f[4].split('/').next()?.trim();
        if let Some([ns, lat, ew, lon]) = decimal_pair(body) {
            return pos(signed(ns, lat)?, signed(ew, lon)?);
        }
        let parts: Vec<&str> = body.split_whitespace().collect();
        if parts.len() != 2 {
            return None;
        }
        let dm = |p: &str, hemis: &[u8]| -> Option<f64> {
            let (h, v) = (p.get(..1)?, p.get(1..)?);
            if !hemis.contains(&h.as_bytes()[0]) {
                return None;
            }
            let n: f64 = v.parse().ok()?;
            let deg = (n / 100.0).trunc();
            let min = n - deg * 100.0;
            (min < 60.0).then(|| signed(h, &(deg + min / 60.0).to_string()))?
        };
        pos(dm(parts[0], b"NS")?, dm(parts[1], b"EW")?)
    }

    /// `^(\d{6}),(-?\d{1,5}),(\d{4}),\s*\d{0,6},(lat),(lon),DDMMMYY,\s*\d{1,5},\s*\d{1,3},\s*[-+]?\s*\d{1,2}\s*$`.
    fn label_17_fields(s: &str) -> Option<[&str; 5]> {
        let mut c = Cursor::new(s);
        let time = c.exactly(6, decimal)?;
        c.lit(",")?;
        c.eat("-");
        c.run(1, 5, decimal)?;
        c.lit(",")?;
        c.exactly(4, decimal)?;
        c.lit(",")?;
        c.skip_spaces();
        c.run(0, 6, decimal);
        c.lit(",")?;
        let [ns, lat] = latitude(&mut c)?;
        c.lit(",")?;
        let [ew, lon] = longitude(&mut c)?;
        c.lit(",")?;
        c.exactly(2, decimal)?;
        c.exactly(3, upper)?;
        c.exactly(2, decimal)?;
        c.lit(",")?;
        c.skip_spaces();
        c.run(1, 5, decimal)?;
        c.lit(",")?;
        c.skip_spaces();
        c.run(1, 3, decimal)?;
        c.lit(",")?;
        c.skip_spaces();
        c.one_of(&["-", "+"]);
        c.skip_spaces();
        c.run(1, 2, decimal)?;
        ends(c).then_some([time, ns, lat, ew, lon])
    }

    /// `055900,39007,0729, 12320,N 49.037,E 9.659,08DEC26,34310, 54,- 66`.
    pub fn label_17(text: &str) -> Option<Position> {
        let [time, ns, lat, ew, lon] = label_17_fields(text.trim())?;
        if !clock(time) {
            return None;
        }
        pos(signed(ns, lat)?, signed(ew, lon)?)
    }

    /// `^([NSEW])(\d{1,4}\.\d+)$`.
    fn pox_coordinate(s: &str) -> Option<[&str; 2]> {
        let mut c = Cursor::new(s);
        let coordinate = coordinate_tight(&mut c, &["N", "S", "E", "W"], 4)?;
        c.at_end().then_some(coordinate)
    }

    /// `([NSEW])(\d{1,whole}\.\d+)` with nothing between them.
    fn coordinate_tight<'a>(
        c: &mut Cursor<'a>,
        hemispheres: &[&'a str],
        whole: usize,
    ) -> Option<[&'a str; 2]> {
        let mut k = *c;
        let hemi = k.one_of(hemispheres)?;
        let value = degrees(&mut k, whole)?;
        *c = k;
        Some([hemi, value])
    }

    /// `POX,CSN3097 ,08DEC26,055609,ZGGG,RCTP,N023.63,E0119.88,290,...`.
    pub fn pox(text: &str) -> Option<Position> {
        let mut f: Vec<&str> = text.trim().split(',').collect();
        if f.len() == 18 && f[17].trim().is_empty() {
            f.pop();
        }
        if f.len() != 17 || f[0] != "POX" || !clock(f[3]) || f[3].len() != 6 {
            return None;
        }
        let [ns, lat] = pox_coordinate(f[6])?;
        let [ew, lon] = pox_coordinate(f[7])?;
        if !matches!(ns, "N" | "S") || !matches!(ew, "E" | "W") {
            return None;
        }
        pos(signed(ns, lat)?, signed(ew, lon)?)
    }

    /// `^POS(lat)(lon),`.
    fn frontier_fields(s: &str) -> Option<[&str; 4]> {
        let mut c = Cursor::new(s);
        c.lit("POS")?;
        let [ns, lat] = latitude(&mut c)?;
        let [ew, lon] = longitude(&mut c)?;
        c.lit(",")?;
        Some([ns, lat, ew, lon])
    }

    /// Frontier `POSN 33.498W115.566, 124,055924,36998,26032, 57,-51,063742,KPHX`.
    pub fn frontier_21(text: &str) -> Option<Position> {
        if text.split(',').count() != 9 {
            return None;
        }
        let [ns, lat, ew, lon] = frontier_fields(text)?;
        pos(signed(ns, lat)?, signed(ew, lon)?)
    }

    /// `n` times `[^/]*/`.
    fn skip_fields(c: &mut Cursor<'_>, n: usize) -> Option<()> {
        for _ in 0..n {
            c.run(0, usize::MAX, |x| x != '/');
            c.lit("/")?;
        }
        Some(())
    }

    /// `-?\d{1,5}/`.
    fn altitude_field(c: &mut Cursor<'_>) -> Option<()> {
        c.eat("-");
        c.run(1, 5, decimal)?;
        c.lit("/")
    }

    /// `^/[A-Z0-9]{2}\d{1,4}[A-Z]?/\d{6}/(lon)/(lat)/-?\d{1,5}/(?:[^/]*/){6}\s*$`.
    fn finnair_fields(s: &str) -> Option<[&str; 4]> {
        let mut c = Cursor::new(s);
        c.lit("/")?;
        c.exactly(2, alnum)?;
        c.run(1, 4, decimal)?;
        c.run(0, 1, upper);
        c.lit("/")?;
        c.exactly(6, decimal)?;
        c.lit("/")?;
        let [ew, lon] = longitude(&mut c)?;
        c.lit("/")?;
        let [ns, lat] = latitude(&mut c)?;
        c.lit("/")?;
        altitude_field(&mut c)?;
        skip_fields(&mut c, 6)?;
        ends(c).then_some([ns, lat, ew, lon])
    }

    /// Finnair `/AY1671/081226/E 15.310/N 54.118/36025/-------/ /- 61/33077/ 96 /100/`.
    pub fn finnair_38(text: &str) -> Option<Position> {
        let [ns, lat, ew, lon] = finnair_fields(text.trim())?;
        pos(signed(ns, lat)?, signed(ew, lon)?)
    }

    /// `WORD\s*` then `digits` of up to `max`, after an optional sign when `sign`.
    fn labelled_number(c: &mut Cursor<'_>, word: &str, sign: bool, max: usize) -> Option<()> {
        c.lit(word)?;
        c.skip_spaces();
        if sign {
            c.one_of(&["-", "+"]);
            c.skip_spaces();
        }
        c.run(1, max, decimal).map(drop)
    }

    /// `^POS01[A-Z0-9]{3,8}\s*/\d{4}(\d{4})[A-Z]{8} FUEL.. TEMP.. WDIR.. WSPD.. LAT(lat) LON(lon) ETA\d{4}(?: [A-Z]{1,5})? ALT\s*-?\d{1,5}\s*$`.
    fn aeroflot_fields(s: &str) -> Option<[&str; 5]> {
        let mut c = Cursor::new(s);
        c.lit("POS01")?;
        c.run(3, 8, alnum)?;
        c.skip_spaces();
        c.lit("/")?;
        c.exactly(4, decimal)?;
        let time = c.exactly(4, decimal)?;
        c.exactly(8, upper)?;
        labelled_number(&mut c, " FUEL", false, 6)?;
        labelled_number(&mut c, " TEMP", true, 2)?;
        labelled_number(&mut c, " WDIR", false, 5)?;
        labelled_number(&mut c, " WSPD", false, 3)?;
        c.lit(" LAT")?;
        let [ns, lat] = latitude(&mut c)?;
        c.lit(" LON")?;
        let [ew, lon] = longitude(&mut c)?;
        c.lit(" ETA")?;
        c.exactly(4, decimal)?;
        let altitude = |mut c: Cursor<'_>| {
            c.lit(" ALT")?;
            c.skip_spaces();
            c.eat("-");
            c.run(1, 5, decimal)?;
            ends(c).then_some(())
        };
        let mut k = c;
        let waypoint =
            k.lit(" ").is_some() && k.run(1, 5, upper).is_some() && altitude(k).is_some();
        (waypoint || altitude(c).is_some()).then_some([time, ns, lat, ew, lon])
    }

    /// Aeroflot `POS01AFL1000 /07080544UUEEUMKK FUEL 81 ... LATN 57.473 LONE 20.414 ETA0619 TUR ALT 33994`.
    pub fn aeroflot_pos01(text: &str) -> Option<Position> {
        let [time, ns, lat, ew, lon] = aeroflot_fields(text.trim())?;
        if !clock(time) {
            return None;
        }
        pos(signed(ns, lat)?, signed(ew, lon)?)
    }

    /// `^[A-Z]{4}/[A-Z]{4}/\d{2}[A-Z]{3}\d{2}/(?:[^/]*/){4}(\d{4})/\d{4}/(lat)/(lon)/-?\d{1,5}/[^/]*/\s*$`.
    fn korean_fields(s: &str) -> Option<[&str; 5]> {
        let mut c = Cursor::new(s);
        c.exactly(4, upper)?;
        c.lit("/")?;
        c.exactly(4, upper)?;
        c.lit("/")?;
        c.exactly(2, decimal)?;
        c.exactly(3, upper)?;
        c.exactly(2, decimal)?;
        c.lit("/")?;
        skip_fields(&mut c, 4)?;
        let time = c.exactly(4, decimal)?;
        c.lit("/")?;
        c.exactly(4, decimal)?;
        c.lit("/")?;
        let [ns, lat] = latitude(&mut c)?;
        c.lit("/")?;
        let [ew, lon] = longitude(&mut c)?;
        c.lit("/")?;
        altitude_field(&mut c)?;
        skip_fields(&mut c, 1)?;
        ends(c).then_some([time, ns, lat, ew, lon])
    }

    /// Korean Air `RKSI/VVDN/08DEC26/----/27053/ 44/- 49/0558/0753/N 21.580/E119.282/38002/45400/`.
    pub fn korean_41(text: &str) -> Option<Position> {
        let [time, ns, lat, ew, lon] = korean_fields(text.trim())?;
        if !clock(time) {
            return None;
        }
        pos(signed(ns, lat)?, signed(ew, lon)?)
    }

    /// `^POS CAS \d{1,3},LAT (lat),LON (lon),.*\bUTC (\d{6})\b`.
    fn china_eastern_fields(s: &str) -> Option<[&str; 5]> {
        let mut c = Cursor::new(s);
        c.lit("POS CAS ")?;
        c.run(1, 3, decimal)?;
        c.lit(",LAT ")?;
        let [ns, lat] = latitude(&mut c)?;
        c.lit(",LON ")?;
        let [ew, lon] = longitude(&mut c)?;
        c.lit(",")?;
        let time = c.last_on_line(|mut c| {
            if !c.at_boundary() {
                return None;
            }
            c.lit("UTC ")?;
            let time = c.exactly(6, decimal)?;
            c.at_boundary().then_some(time)
        })?;
        Some([time, ns, lat, ew, lon])
    }

    /// China Eastern `POS CAS 274,LAT N 26.893,LON E121.157,ALT 32148,...,UTC 055809,...`.
    pub fn china_eastern_11(text: &str) -> Option<Position> {
        let [time, ns, lat, ew, lon] = china_eastern_fields(text.trim())?;
        if !clock(time) {
            return None;
        }
        pos(signed(ns, lat)?, signed(ew, lon)?)
    }

    /// `[+-]\d{1,max}`.
    fn signed_digits<'a>(c: &mut Cursor<'a>, max: usize) -> Option<&'a str> {
        let mut k = *c;
        let start = k.pos();
        k.one_of(&["+", "-"])?;
        k.run(1, max, decimal)?;
        *c = k;
        Some(c.since(start))
    }

    /// `^(\d{4})([+-]\d{1,4})([+-]\d{1,5})/-?\d{1,5}(?:\s|$)`.
    fn air_france_fields(s: &str) -> Option<[&str; 3]> {
        let mut c = Cursor::new(s);
        let time = c.exactly(4, decimal)?;
        let lat = signed_digits(&mut c, 4)?;
        let lon = signed_digits(&mut c, 5)?;
        c.lit("/")?;
        c.eat("-");
        c.run(1, 5, decimal)?;
        (c.at_end() || c.peek().is_some_and(char::is_whitespace)).then_some([time, lat, lon])
    }

    /// Air France `0557+3976-7211/41348` (hundredths of a degree).
    pub fn air_france_2f(text: &str) -> Option<Position> {
        let [time, lat, lon] = air_france_fields(text.trim())?;
        if !clock(time) {
            return None;
        }
        let lat: f64 = lat.parse().ok()?;
        let lon: f64 = lon.parse().ok()?;
        pos(lat / 100.0, lon / 100.0)
    }

    /// `^\(POS-\w+\s+-?(DD)(MM)([NS])(DDD)(MM)([EW])/(\d{6})\s+F\d{3}\s+RMK/FUEL\s+\d{1,3}\.\d\s+M\d\.\d{2}\)\s*$`.
    fn paren_fields(s: &str) -> Option<[&str; 7]> {
        let mut c = Cursor::new(s);
        c.lit("(POS-")?;
        c.run(1, usize::MAX, is_word)?;
        c.spaces()?;
        c.eat("-");
        let lat_deg = c.exactly(2, decimal)?;
        let lat_min = c.exactly(2, decimal)?;
        let ns = c.one_of(&["N", "S"])?;
        let lon_deg = c.exactly(3, decimal)?;
        let lon_min = c.exactly(2, decimal)?;
        let ew = c.one_of(&["E", "W"])?;
        c.lit("/")?;
        let time = c.exactly(6, decimal)?;
        c.spaces()?;
        c.lit("F")?;
        c.exactly(3, decimal)?;
        c.spaces()?;
        c.lit("RMK/FUEL")?;
        c.spaces()?;
        c.run(1, 3, decimal)?;
        c.lit(".")?;
        c.exactly(1, decimal)?;
        c.spaces()?;
        c.lit("M")?;
        c.exactly(1, decimal)?;
        c.lit(".")?;
        c.exactly(2, decimal)?;
        c.lit(")")?;
        ends(c).then_some([lat_deg, lat_min, ns, lon_deg, lon_min, ew, time])
    }

    /// KLM `(POS-KLM569 -5020N00303E/055331 F370 RMK/FUEL 6.4 M0.81)`.
    pub fn icao_paren(text: &str) -> Option<Position> {
        let [lat_deg, lat_min, ns, lon_deg, lon_min, ew, time] = paren_fields(text)?;
        let n = |v: &str| v.parse::<f64>().ok();
        if n(lat_min)? >= 60.0 || n(lon_min)? >= 60.0 || !clock(time) {
            return None;
        }
        let lat = n(lat_deg)? + n(lat_min)? / 60.0;
        let lon = n(lon_deg)? + n(lon_min)? / 60.0;
        pos(signed(ns, &lat.to_string())?, signed(ew, &lon.to_string())?)
    }

    /// `^\d[0-9A-Z]\d{2} POSRPT `.
    fn is_posrpt(s: &str) -> bool {
        let mut c = Cursor::new(s);
        c.exactly(1, decimal).is_some()
            && c.exactly(1, alnum).is_some()
            && c.exactly(2, decimal).is_some()
            && c.lit(" POSRPT ").is_some()
    }

    /// `^([NS])(\d{2})(\d{2}\.\d)([EW])(\d{3})(\d{2}\.\d)$`.
    fn position_minutes(s: &str) -> Option<[&str; 6]> {
        let mut c = Cursor::new(s);
        let minutes = |c: &mut Cursor<'_>| {
            let start = c.pos();
            c.exactly(2, decimal)?;
            c.lit(".")?;
            c.exactly(1, decimal)?;
            Some(start)
        };
        let ns = c.one_of(&["N", "S"])?;
        let lat_deg = c.exactly(2, decimal)?;
        let start = minutes(&mut c)?;
        let lat_min = c.since(start);
        let ew = c.one_of(&["E", "W"])?;
        let lon_deg = c.exactly(3, decimal)?;
        let start = minutes(&mut c)?;
        let lon_min = c.since(start);
        c.at_end()
            .then_some([ns, lat_deg, lat_min, ew, lon_deg, lon_min])
    }

    /// `^([NS])(\d{4,5})([EW])(\d{5,6})$`.
    fn position_thousandths(s: &str) -> Option<[&str; 4]> {
        let mut c = Cursor::new(s);
        let ns = c.one_of(&["N", "S"])?;
        let lat = c.run(4, 5, decimal)?;
        let ew = c.one_of(&["E", "W"])?;
        let lon = c.run(5, 6, decimal)?;
        c.at_end().then_some([ns, lat, ew, lon])
    }

    /// Label 80 `3N01 POSRPT ...` with a `/POS N3239.4W11539.7` (degrees and
    /// decimal minutes) or `/POS N33148W117264` (thousandths) tag.
    pub fn posrpt_80(text: &str) -> Option<Position> {
        if !is_posrpt(text.trim_start()) {
            return None;
        }
        let tag = text
            .split('/')
            .map(str::trim)
            .find_map(|p| p.strip_prefix("POS "))?
            .trim();
        if let Some([ns, lat_deg, lat_min, ew, lon_deg, lon_min]) = position_minutes(tag) {
            let m1: f64 = lat_min.parse().ok()?;
            let m2: f64 = lon_min.parse().ok()?;
            if m1 >= 60.0 || m2 >= 60.0 {
                return None;
            }
            let lat = lat_deg.parse::<f64>().ok()? + m1 / 60.0;
            let lon = lon_deg.parse::<f64>().ok()? + m2 / 60.0;
            return pos(signed(ns, &lat.to_string())?, signed(ew, &lon.to_string())?);
        }
        let [ns, lat, ew, lon] = position_thousandths(tag)?;
        let lat = lat.parse::<f64>().ok()? / 1000.0;
        let lon = lon.parse::<f64>().ok()? / 1000.0;
        pos(signed(ns, &lat.to_string())?, signed(ew, &lon.to_string())?)
    }

    /// `^P,[A-Z],YYYY-MM-DD hh:mm:ss,\d*,[A-Z],(lat)\s+(lon),\s*$`.
    fn skywest_fields(s: &str) -> Option<[&str; 4]> {
        let mut c = Cursor::new(s);
        c.lit("P,")?;
        c.exactly(1, upper)?;
        c.lit(",")?;
        for (n, separator) in [(4, "-"), (2, "-"), (2, " "), (2, ":"), (2, ":"), (2, ",")] {
            c.exactly(n, decimal)?;
            c.lit(separator)?;
        }
        c.run(0, usize::MAX, decimal);
        c.lit(",")?;
        c.exactly(1, upper)?;
        c.lit(",")?;
        let [ns, lat] = latitude(&mut c)?;
        c.spaces()?;
        let [ew, lon] = longitude(&mut c)?;
        c.lit(",")?;
        ends(c).then_some([ns, lat, ew, lon])
    }

    /// `SkyWest` label 12 `P,E,2026-12-08 05:59:05,4650,R,N 38.798 W 104.699,`.
    pub fn skywest_csv(text: &str) -> Option<Position> {
        let [ns, lat, ew, lon] = skywest_fields(text.trim())?;
        pos(signed(ns, lat)?, signed(ew, lon)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn label_20_pos_scaled() {
        let p = decode(
            "20",
            "POSN38160W077075,,211733,360,OTT,212041,,N42,19689,40,544",
        )
        .unwrap();
        assert!(close(p.latitude, 38.160), "lat {}", p.latitude);
        assert!(close(p.longitude, -77.075), "lon {}", p.longitude);
    }

    #[test]
    fn label_20_pos_with_a_separating_space() {
        let p = decode("20", "POS N38160W077075,,211733,360,OTT").unwrap();
        assert!(close(p.latitude, 38.160), "lat {}", p.latitude);
        assert!(close(p.longitude, -77.075), "lon {}", p.longitude);
    }

    #[test]
    fn label_20_pos_east_longitude() {
        let p = decode("20", "POSN32249E045047,,082806,380,DEBNI").unwrap();
        assert!(close(p.latitude, 32.249));
        assert!(close(p.longitude, 45.047));
    }

    #[test]
    fn h1_pos_decimal_minutes() {
        let p = decode(
            "H1",
            "POSN43312W123174,EASON,215754,370,EBINY,220601,ELENN,M48,02216,185/TS215754,0921227A40",
        )
        .unwrap();
        assert!(close(p.latitude, 43.52), "lat {}", p.latitude);
        assert!(close(p.longitude, -123.29), "lon {}", p.longitude);
    }

    #[test]
    fn h1_pos_variant_2() {
        let p = decode(
            "H1",
            "POSN45209W122550,PEGTY,220309,134,MINNE,220424,HISKU,M6,060013,269,366,355K,292K,730A5B",
        )
        .unwrap();
        assert!(close(p.latitude, 45.348), "lat {}", p.latitude);
        assert!(close(p.longitude, -122.917), "lon {}", p.longitude);
    }

    #[test]
    fn label_4j_packed_ps() {
        let p = decode(
            "4J",
            "POS/ID91459S,BANKR31,/DC03032024,142813/MR64,0/ET31539/PSN39277W077359,142800,240,N39300W077110,031430,N38560W077150,M28,27619,MT370/CG311,160,350/FB732/VR329071",
        )
        .unwrap();
        assert!(close(p.latitude, 39.462), "lat {}", p.latitude);
        assert!(close(p.longitude, -77.598), "lon {}", p.longitude);
    }

    #[test]
    fn label_4j_legacy_literal_dot() {
        let p = decode(
            "4J",
            "4J01 POSWX 0318/20 ETAD/ETAD .00318S\n/POS N5043.5E01121.8/OVR 0817",
        )
        .unwrap();
        assert!(close(p.latitude, 50.0 + 43.5 / 60.0), "lat {}", p.latitude);
        assert!(
            close(p.longitude, 11.0 + 21.8 / 60.0),
            "lon {}",
            p.longitude
        );
    }

    #[test]
    fn label_22_dms() {
        let p = decode(
            "22",
            "N 394138W 752038,-------,140706,11549, ,      , ,M  1,31175  14,  79,",
        )
        .unwrap();
        assert!(close(p.latitude, 39.6939), "{}", p.latitude);
        assert!(close(p.longitude, -75.3439), "{}", p.longitude);
        let p = decode(
            "22",
            "S 335612E1511038,-------,140706,11549, ,      , ,M  1,31175  14,  79,",
        )
        .unwrap();
        assert!(close(p.latitude, -33.9367) && close(p.longitude, 151.1772));
        assert!(
            decode(
                "22",
                "N 396038W 752038,-------,140706,11549, ,      , ,M  1,31175  14,  79,"
            )
            .is_none()
        );
        assert!(decode("22", "N 394138W 752038,-------,140706").is_none());
        assert!(decode("22", "OFF01YX5763/21212240KDCAKLGA224047  77").is_none());
    }

    #[test]
    fn fst01_short_and_long_haul() {
        let p = decode(
            "15",
            "FST01LSGGEGLLN51156E0002939129  22  22     25245      312  15541535",
        )
        .unwrap();
        assert!(close(p.latitude, 51.156) && close(p.longitude, 0.2939));
        let p = decode(
            "15",
            "FST01EGLLKDFWN360723W0941883380 126 637 M54C072066194187450  00560011",
        )
        .unwrap();
        assert!(close(p.latitude, 36.0723) && close(p.longitude, -94.1883));
        assert!(decode("15", "FST01EGLLKJFKN951560W0002939129").is_none());
        assert!(decode("15", "REQPOS").is_none());
    }

    #[test]
    fn label_5z_os_position() {
        let p = decode(
            "5Z",
            "OS PHNL /POS053128,N021026,W157425, 10041,452,309, 11 ,168120,127,013,0114",
        )
        .unwrap();
        assert!(close(p.latitude, 21.0433) && close(p.longitude, -157.7083));
        assert!(decode("5Z", "OS KDFW /IR KDFW0653").is_none());
        assert!(decode("5Z", "OS KBDL /POS043329,N037785,W077219, 36985").is_none());
    }

    #[test]
    fn swa_snapshot_position() {
        let t = "72740,0944,B737-700,261130,WN4801,KPIT,KDAL,2919,SW2501\r\n15.33.46,CR,1498,35983,263.2,.794,-53.5,-25.8,N4014.7,W08215.7,139760\r\n   0.67,FHP,AIR";
        let p = decode("H1", t).unwrap();
        assert!(close(p.latitude, 40.245) && close(p.longitude, -82.2617));
        let bare_cr = t.replace("\r\n", "\r");
        let p = decode("H1", &bare_cr).unwrap();
        assert!(close(p.latitude, 40.245) && close(p.longitude, -82.2617));
    }

    #[test]
    fn swa_82740_and_74302_snapshots() {
        let t = "82740,8906,B737-8MAX,261201,WN3138,KMSY,KAUS,1870,SM2502\r\n00.13.32,AP,2570,00626,151.0,.230,+014.8,0018.0,N3012.7,W09739.8,142880\r\n  90.35,FHP,AIR";
        let p = decode("H1", t).unwrap();
        assert!(close(p.latitude, 30.2117) && close(p.longitude, -97.6633));
        let t = "74302,0948,B737-700,261201,WN0320,KDAL,KMCO,1406,SW2501\r\n00.01.01,TO,0500,02240,190.7,.299,009.3,014.3,N3248.9,W09649.2,126040\r\n1959,021.6";
        let p = decode("H1", t).unwrap();
        assert!(close(p.latitude, 32.815) && close(p.longitude, -96.82));
    }

    #[test]
    fn jetstar_3l() {
        let p = decode("3L", "S 33.984/E151.553 /UTC 0004").unwrap();
        assert!(close(p.latitude, -33.984) && close(p.longitude, 151.553));
        assert!(decode("3L", "S 93.984/E151.553 /UTC 0004").is_none());
    }

    #[test]
    fn cathay_apr() {
        let p = decode(
            "32",
            "APR,V04,CX 105 20261201 1,0-37.841,+144.784,038,009500",
        )
        .unwrap();
        assert!(close(p.latitude, -37.841) && close(p.longitude, 144.784));
        let p = decode(
            "32",
            "APR,V03,CX 327320261130 1,KMIA,PANC,N050.028,W113.507,34001, 545",
        )
        .unwrap();
        assert!(close(p.latitude, 50.028) && close(p.longitude, -113.507));
        assert!(decode("32", "APR,V09,CX 105 20261201 1,0-37.841,+144.784").is_none());
    }

    #[test]
    fn jetblue_36() {
        let p = decode(
            "36",
            "28,E,01DEC26,010824,N 36.589,W 78.066,36030, 12320,KMCO,KLGA,KLGA,31/,/",
        )
        .unwrap();
        assert!(close(p.latitude, 36.589) && close(p.longitude, -78.066));
        let p = decode(
            "36",
            "28,E,01DEC26,003330,N3826.2,W07632.5,36997,8000,KTPA,KBOS,KBOS,27/,/",
        )
        .unwrap();
        assert!(close(p.latitude, 38.437) && close(p.longitude, -76.5417));
    }

    #[test]
    fn pos02_and_etr01() {
        let p = decode("16", "POS02    ASA101/30010013EGLLKSEA\r\nN47442W122183,5372,001300,+176,-145,36,195,0019,-536,207,0.348,+3,24.0").unwrap();
        assert!(close(p.latitude, 47.7367) && close(p.longitude, -122.305));
        let p = decode("12", "ETR01G74403/30010000KCAEKORD0043N39561W085244714").unwrap();
        assert!(close(p.latitude, 39.935) && close(p.longitude, -85.4067));
        assert!(decode("12", "ETR01G74403/30010000KCAEKORD0043N39961W085244714").is_none());
    }

    #[test]
    fn a_damaged_coordinate_places_nothing() {
        for (label, text) in [
            ("20", "POSN99999W999999"),
            ("20", "POSN1e999W123174"),
            ("H1", "POSN43999W123999"),
            ("H1", "POSN4-312W123174"),
            ("H1", "POSN95312W123174"),
            ("4J", "/POSN50NaNE011NaN"),
            ("4J", "/POSN5043.5E19921.8"),
            ("4J", "/POSN50-3.5E01121.8"),
        ] {
            assert_eq!(decode(label, text), None, "{label} {text}");
        }
    }

    #[test]
    fn rejects_non_position() {
        assert!(decode("20", "RST something").is_none());
        assert!(decode("H1", "#DFB engine data").is_none());
        assert!(decode("Q0", "").is_none());
        assert!(decode("4J", "no position here").is_none());
    }

    #[test]
    fn scaled_vs_decimal_minutes_differ() {
        let scaled = decode_scaled("N43312W123174").unwrap();
        let dm = decode_decimal_minutes("N43312W123174").unwrap();
        assert!(close(scaled.latitude, 43.312));
        assert!(close(dm.latitude, 43.52));
    }
}
