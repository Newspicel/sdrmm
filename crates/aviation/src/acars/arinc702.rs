//! ARINC 702 FMS reports on H1 read element by element: RES responses, REQ element lists, the
//! `/DT` destination of progress and position reports, PWI winds and LDI takeoff data.
//!
//! Ported from xng (MIT OR Apache-2.0, Kevin Elliott and the xng contributors), itself a port of
//! acars-decoder-typescript; all are tested against `fixtures/arinc702-fms-fixtures.json`.
//!
//! ```text
//! RESPWI/AC,55/TS055917,081226/DI055915,055917,055917F626
//! REQPOS,DT.PR.RPC8E5
//! PRG/DTKLAX,25L,71,062920,042/FNTST710/CA/TS055911,081226795D
//! PWI/WD350,HECTO,277055,350M45.STILE,.../DD300250067.238257052:,,,,/CB300246040...
//! LDI/RW35R,S,P18,,0,,1774,,P6,U03,260017,2,01,0,,,158163168,...:CYYC,H1008,,,/CG207
//! ```
//!
//! - `/AK` (acknowledged) and `/AC` (accepted) answer an uplink; the value after the comma
//!   identifies it; `/DI` holds three hhmmss times on accepted replies.
//! - `/DT`: airport, runway, predicted fuel at destination (hundreds of pounds), ETA hhmmss,
//!   report stimulus (ARINC 702A-5 Att. 7 §7; values kept as sent). The 9-field form
//!   (`DT,KMDW,31R,62,031854,524,<pos>,171,73`) adds the distance to destination in nm.
//! - `/WD<FL>,<wpt>,<dddsss>[,<FL><M|P><temp>].…` cruise winds per waypoint; `/CB` climb and
//!   `/DD` descent winds are `<FL3><dir3><kt3>` groups.
//! - LDI `/RW`: per runway (`.`-separated) field 8 OAT, 10 wind, 16 V1/VR/V2; after `:` the
//!   airport and QNH (`H1008` hPa, `A2992` inHg).
//!
//! Only messages with a valid ARINC 702 CRC (either algorithm) are read.

use sdrmm_dsp::{crc16_genibus, crc16_x25};
use serde::Serialize;

/// CRC-16/IBM-SDLC with its four nibbles in reverse order, as some FMS send it.
fn crc16_ibm_sdlc_nibble_rev(data: &[u8]) -> u16 {
    let c = crc16_x25(data);
    ((c & 0xf) << 12) | (((c >> 4) & 0xf) << 8) | (((c >> 8) & 0xf) << 4) | ((c >> 12) & 0xf)
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Response {
    /// `AK` or `AC`.
    pub code: String,
    /// `acknowledged` or `accepted`.
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// `/DI` times, hhmmss.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub times: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Destination {
    pub airport: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runway: Option<String>,
    /// Predicted fuel at destination, pounds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fuel_lb: Option<u32>,
    /// hhmmss.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eta: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distance_nm: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub report_stimulus: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WaypointWind {
    pub fl: u32,
    pub waypoint: String,
    pub direction: u32,
    pub speed: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LevelWind {
    pub fl: u32,
    pub direction: u32,
    pub speed: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TakeoffRunway {
    pub runway: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oat: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wind_direction: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wind_speed: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub v1: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vr: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub v2: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Qnh {
    pub value: f64,
    /// `hPa` or `inHg`.
    pub unit: &'static str,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FmsReport {
    /// Message type as sent: `PRG`, `PWI`, `LDI`, `POS`, `RESPWI`, `REQPOS`, ...
    pub imi: String,
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flight_number: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response: Option<Response>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub requested: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destination: Option<Destination>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cruise_winds: Vec<WaypointWind>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub climb_winds: Vec<LevelWind>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub descent_winds: Vec<LevelWind>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub takeoff_runways: Vec<TakeoffRunway>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub airport: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub qnh: Option<Qnh>,
    /// Trailing checksum, `0x` and four lowercase hex digits.
    pub checksum: String,
}

impl FmsReport {
    /// One-line console summary, e.g. `PRG KLAX/25L ETA 062920` or
    /// `RESPWI accepted 55`.
    pub fn summary(&self) -> String {
        let mut s = self.imi.clone();
        if let Some(r) = &self.response {
            s += &format!(" {}", r.status);
            if let Some(x) = &r.reference {
                s += &format!(" {x}");
            }
        }
        if !self.requested.is_empty() {
            s += &format!(" {}", self.requested.join("."));
        }
        if let Some(d) = &self.destination {
            s += &format!(" {}", d.airport);
            if let Some(rw) = &d.runway {
                s += &format!("/{rw}");
            }
            if let Some(eta) = &d.eta {
                s += &format!(" ETA {eta}");
            }
        }
        let levels = self.cruise_winds.len() + self.climb_winds.len() + self.descent_winds.len();
        if levels > 0 {
            s += &format!(" {levels} winds");
        }
        if let Some(rw) = self.takeoff_runways.first() {
            s += &format!(" RW{}", rw.runway);
            if let (Some(v1), Some(vr), Some(v2)) = (rw.v1, rw.vr, rw.v2) {
                s += &format!(" V1 {v1} VR {vr} V2 {v2}");
            }
        }
        s
    }
}

fn name(t: &str) -> Option<&'static str> {
    Some(match t {
        "LDI" => "Load Distribution Information",
        "PER" => "Performance Report",
        "POS" => "Position Report",
        "PRG" => "Progress Report",
        "PWI" => "Pilot Weather Information",
        "REQ" => "Request",
        "RES" => "Response",
        "FPN" => "Flight Plan",
        "INR" => "In-Range Report",
        _ => return None,
    })
}

fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn hhmmss(s: &str) -> bool {
    digits(s) && s.len() == 6 && s[..2] < *"24" && s[2..4] < *"60" && s[4..] < *"60"
}

/// `M45` = -45, `P6` = 6.
fn signed(s: &str) -> Option<i32> {
    let (sign, n) = match s.as_bytes().first()? {
        b'M' => (-1, &s[1..]),
        b'P' => (1, &s[1..]),
        _ => return None,
    };
    if !digits(n) || n.len() > 3 {
        return None;
    }
    n.parse::<i32>().ok().map(|n| sign * n)
}

/// `DDDSSS` / `DDDSS` wind, direction at most 360, speed at most 200.
fn wind(s: &str) -> Option<(u32, u32)> {
    if !digits(s) || !(5..=6).contains(&s.len()) {
        return None;
    }
    let d: u32 = s[..3].parse().ok()?;
    let k: u32 = s[3..].parse().ok()?;
    (d <= 360 && k <= 200).then_some((d, k))
}

/// Parse an ARINC 702 FMS report. `text` is the H1 text after the sublabel.
pub fn parse(text: &str) -> Option<FmsReport> {
    if !text.is_ascii() {
        return None;
    }
    let cleaned: String = text
        .chars()
        .filter(|&c| c != '\r' && c != '\n')
        .collect::<String>()
        .replace("- #MD", "");
    let cleaned = cleaned.trim_end();
    if cleaned.len() < 8 {
        return None;
    }
    let (data, csum) = cleaned.split_at(cleaned.len() - 4);
    let crc = u16::from_str_radix(csum, 16).ok()?;
    if crc16_ibm_sdlc_nibble_rev(data.as_bytes()) != crc && crc16_genibus(data.as_bytes()) != crc {
        return None;
    }

    let mut fields = data.split('/');
    let head = fields.next()?;
    let (imi, head_rest) = head.split_once(',').unwrap_or((head, ""));
    let (imi, description) = if imi.starts_with("POS") {
        ("POS".to_owned(), "Position Report".to_owned())
    } else if imi.len() == 6 && matches!(&imi[..3], "RES" | "REQ") {
        let sub = name(&imi[3..])?;
        (imi.to_owned(), format!("{} for {}", name(&imi[..3])?, sub))
    } else if matches!(imi, "PRG" | "PWI" | "LDI") {
        (imi.to_owned(), name(imi)?.to_owned())
    } else {
        return None;
    };

    let mut r = FmsReport {
        imi,
        description,
        flight_number: None,
        response: None,
        requested: Vec::new(),
        destination: None,
        cruise_winds: Vec::new(),
        climb_winds: Vec::new(),
        descent_winds: Vec::new(),
        takeoff_runways: Vec::new(),
        airport: None,
        qnh: None,
        checksum: format!("0x{crc:04x}"),
    };

    if r.imi.starts_with("REQ")
        && !head_rest.is_empty()
        && head_rest
            .split('.')
            .all(|c| c.len() == 2 && c.bytes().all(|b| b.is_ascii_uppercase()))
    {
        r.requested = head_rest.split('.').map(str::to_owned).collect();
    }

    let mut times = Vec::new();
    for f in fields {
        if f.len() < 2 {
            continue;
        }
        let (iei, v) = f.split_at(2);
        match iei {
            "AK" | "AC" => {
                let reference = v.split(',').nth(1).filter(|s| {
                    (1..=4).contains(&s.len())
                        && s.bytes()
                            .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
                });
                r.response = Some(Response {
                    code: iei.to_owned(),
                    status: if iei == "AK" {
                        "acknowledged"
                    } else {
                        "accepted"
                    },
                    reference: reference.map(str::to_owned),
                    times: Vec::new(),
                });
            }
            "DI" => {
                let t: Vec<&str> = v.split(',').collect();
                if t.iter().all(|x| hhmmss(x)) {
                    times = t.into_iter().map(str::to_owned).collect();
                }
            }
            "FN" if !v.is_empty() => r.flight_number = Some(v.to_owned()),
            "DT" => r.destination = destination(v),
            "WD" => cruise_winds(v, &mut r.cruise_winds),
            "CB" => r.climb_winds = level_winds(v).unwrap_or_default(),
            "DD" => r.descent_winds = level_winds(v).unwrap_or_default(),
            "RW" if r.imi == "LDI" => takeoff(v, &mut r),
            _ => {}
        }
    }
    if let Some(resp) = r.response.as_mut() {
        resp.times = times;
    }
    if r.imi == "POS" && r.destination.is_none() {
        return None;
    }
    Some(r)
}

fn destination(v: &str) -> Option<Destination> {
    let d: Vec<&str> = v.split(',').map(str::trim).collect();
    let (airport, runway, fuel, eta, distance, stimulus) = match d.len() {
        9 => (d[1], d[2], d[3], d[4], Some(d[5]), d[8]),
        4 => (d[0], d[1], d[2], d[3], None, ""),
        5 => (d[0], d[1], d[2], d[3], None, d[4]),
        _ => return None,
    };
    if airport.len() != 4 || !airport.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    let opt = |s: &str| (!s.is_empty()).then(|| s.to_owned());
    Some(Destination {
        airport: airport.to_owned(),
        runway: opt(runway),
        fuel_lb: digits(fuel)
            .then(|| fuel.parse::<u32>().ok().and_then(|f| f.checked_mul(100)))
            .flatten(),
        eta: hhmmss(eta).then(|| eta.to_owned()),
        distance_nm: distance
            .filter(|s| digits(s) && s.len() <= 5)
            .and_then(|s| s.parse().ok()),
        report_stimulus: (!stimulus.is_empty()
            && stimulus.len() <= 3
            && stimulus
                .bytes()
                .all(|b| b.is_ascii_digit() || b.is_ascii_uppercase()))
        .then(|| stimulus.to_owned()),
    })
}

/// `DDDSSS` (or `DDDSS`) cruise wind. Jet stream speeds pass 200 kt, so the
/// cap is looser than [`wind`]'s.
fn cruise_wind(s: &str) -> Option<(u32, u32)> {
    if !digits(s) || !(5..=6).contains(&s.len()) {
        return None;
    }
    let d: u32 = s[..3].parse().ok()?;
    let k: u32 = s[3..].parse().ok()?;
    (d <= 360 && k <= 400).then_some((d, k))
}

fn cruise_winds(v: &str, out: &mut Vec<WaypointWind>) {
    if v.len() < 4 || !digits(&v[..3]) {
        return;
    }
    let Ok(fl) = v[..3].parse::<u32>() else {
        return;
    };
    for g in v[4..].split('.') {
        if g.len() < 4 {
            continue;
        }
        let p: Vec<&str> = g.split(',').collect();
        let Some((direction, speed)) = p.get(1).and_then(|w| cruise_wind(w)) else {
            continue;
        };
        let temperature = p
            .get(2)
            .filter(|t| t.len() > 3)
            .and_then(|t| signed(&t[3..]));
        out.push(WaypointWind {
            fl,
            waypoint: p[0].to_owned(),
            direction,
            speed,
            temperature,
        });
    }
}

fn level_winds(v: &str) -> Option<Vec<LevelWind>> {
    let groups = v.split(':').next()?;
    groups
        .split('.')
        .map(|g| {
            if g.len() != 9 || !digits(g) {
                return None;
            }
            let direction: u32 = g[3..6].parse().ok()?;
            if direction > 360 {
                return None;
            }
            Some(LevelWind {
                fl: g[..3].parse().ok()?,
                direction,
                speed: g[6..].parse().ok()?,
            })
        })
        .collect()
}

fn takeoff(v: &str, r: &mut FmsReport) {
    let (runways, airport) = v.split_once(':').unwrap_or((v, ""));
    for part in runways.split('.') {
        let f: Vec<&str> = part.split(',').collect();
        let mut rw = TakeoffRunway {
            runway: f[0].to_owned(),
            oat: None,
            wind_direction: None,
            wind_speed: None,
            v1: None,
            vr: None,
            v2: None,
        };
        if let Some(t) = f.get(8).filter(|t| t.len() <= 3) {
            rw.oat = signed(t);
        }
        if let Some((d, k)) = f.get(10).and_then(|w| wind(w)) {
            rw.wind_direction = Some(d);
            rw.wind_speed = Some(k);
        }
        if let Some(s) = f.get(16).filter(|s| s.len() == 9 && digits(s)) {
            let n = |i: usize| s[i..i + 3].parse::<u32>().ok();
            if let (Some(v1), Some(vr), Some(v2)) = (n(0), n(3), n(6))
                && v1 <= vr
                && vr <= v2
                && v1 >= 80
                && v2 <= 220
            {
                (rw.v1, rw.vr, rw.v2) = (Some(v1), Some(vr), Some(v2));
            }
        }
        r.takeoff_runways.push(rw);
    }
    let mut a = airport.split(',');
    r.airport = a.next().filter(|s| !s.is_empty()).map(str::to_owned);
    if let Some(q) = a.next().filter(|q| q.len() == 5 && digits(&q[1..])) {
        let Ok(n) = q[1..].parse::<f64>() else {
            return;
        };
        r.qnh = match q.as_bytes()[0] {
            b'H' => Some(Qnh {
                value: n,
                unit: "hPa",
            }),
            b'A' => Some(Qnh {
                value: n / 100.0,
                unit: "inHg",
            }),
            _ => None,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use serde_json::{Value, json};

    use crate::acars::{AcarsApp, decode};

    fn fixtures() -> Vec<Value> {
        let v: Value =
            serde_json::from_str(include_str!("fixtures/arinc702-fms-fixtures.json")).unwrap();
        v["cases"].as_array().unwrap().clone()
    }

    /// The fixture shape of a parsed report, nulls for absent groups.
    fn shape(r: &FmsReport) -> Value {
        let g = serde_json::to_value(r).unwrap();
        let list = |k: &str| g.get(k).cloned().unwrap_or(Value::Null);
        let response = r
            .response
            .as_ref()
            .map(|x| json!({"code": x.code, "reference": x.reference, "times": x.times}));
        let destination = r.destination.as_ref().map(|d| {
            json!({
                "airport": d.airport, "runway": d.runway, "fuel_lb": d.fuel_lb,
                "eta": d.eta, "distance_nm": d.distance_nm, "report_stimulus": d.report_stimulus,
            })
        });
        let runways = (!r.takeoff_runways.is_empty()).then(|| {
            r.takeoff_runways
                .iter()
                .map(|t| {
                    json!({"runway": t.runway, "oat": t.oat, "wind_direction": t.wind_direction,
                           "wind_speed": t.wind_speed, "v1": t.v1, "vr": t.vr, "v2": t.v2})
                })
                .collect::<Vec<_>>()
        });
        json!({
            "imi": r.imi,
            "response": response,
            "requested": list("requested"),
            "destination": destination,
            "cruise_winds": list("cruise_winds"),
            "climb_winds": list("climb_winds"),
            "descent_winds": list("descent_winds"),
            "takeoff_runways": runways,
            "airport": r.airport,
            "qnh": r.qnh.as_ref().map(|q| json!({"value": q.value, "unit": q.unit})),
        })
    }

    fn same(a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Value::Number(x), Value::Number(y)) => {
                (x.as_f64().unwrap() - y.as_f64().unwrap()).abs() < 1e-9
            }
            (Value::Array(x), Value::Array(y)) => {
                x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(p, q))
            }
            (Value::Object(x), Value::Object(y)) => x.keys().chain(y.keys()).all(|k| {
                same(
                    x.get(k).unwrap_or(&Value::Null),
                    y.get(k).unwrap_or(&Value::Null),
                )
            }),
            _ => a == b,
        }
    }

    #[test]
    fn parser_matches_shared_fixtures() {
        let mut failures = Vec::new();
        for c in fixtures() {
            let name = c["name"].as_str().unwrap();
            let Some(r) = parse(c["text"].as_str().unwrap()) else {
                failures.push(format!("{name}: not parsed"));
                continue;
            };
            let got = shape(&r);
            for (k, w) in c["expected"].as_object().unwrap() {
                if k != "full" && !same(&got[k], w) {
                    failures.push(format!("{name} {k}: expected {w} got {}", got[k]));
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn fixtures_parse_and_decode_like_xng() {
        let extra = [
            "#M1BPRG/DTKLAX,25L,71,062920,042/FNTST710/CA/TS055911,081226795D",
            "- #MDREQPOS,DT.PR.RPC8E5",
            "RESPWI/AK,71/TS055921,0812265024",
            "PWI/WD350,EBINY,99999999999999999999,350M45.ELENN,270085,350M470BAD",
        ];
        let fixtures = fixtures();
        let texts = fixtures
            .iter()
            .map(|c| c["text"].as_str().unwrap())
            .chain(extra);
        for text in texts {
            let ours = serde_json::to_value(parse(text)).unwrap();
            let theirs = serde_json::to_value(xng_acars::arinc702::parse(text)).unwrap();
            assert_eq!(ours, theirs, "{text:?}");
            let downlink = !text.starts_with("PWI");
            let ours = decode("H1", text, downlink).app;
            let theirs = xng_acars::decode("H1", text, downlink).app;
            if matches!(ours, Some(AcarsApp::Fms(_))) {
                assert_eq!(
                    serde_json::to_value(&ours).unwrap(),
                    serde_json::to_value(&theirs).unwrap(),
                    "{text:?}"
                );
                assert_eq!(
                    ours.as_ref().and_then(crate::acars::summary),
                    theirs.as_ref().and_then(xng_acars::summary)
                );
            }
        }
    }

    #[test]
    fn decode_routes_h1_reports_here() {
        for c in fixtures() {
            let text = c["text"].as_str().unwrap();
            let d = decode("H1", text, !text.starts_with("PWI"));
            assert!(
                matches!(d.app, Some(AcarsApp::Fms(_))),
                "{}: {:?}",
                c["name"],
                d.app
            );
        }
        let d = decode(
            "H1",
            "#M1BPRG/DTKLAX,25L,71,062920,042/FNTST710/CA/TS055911,081226795D",
            true,
        );
        assert!(matches!(d.app, Some(AcarsApp::Fms(_))));
        let d = decode("H1", "- #MDREQPOS,DT.PR.RPC8E5", false);
        assert!(matches!(d.app, Some(AcarsApp::Fms(_))));
    }

    #[test]
    fn rejects_bad_crc_and_other_reports() {
        assert!(parse("RESPWI/AK,71/TS055921,0812265024").is_none());
        assert!(parse("POSN43312W123174,EASON,215754,370,EBINY,220601,ELENN,M48,02216,185/TS215754,0921227A40").is_none());
        assert!(parse("FTX/hello0000").is_none());
    }

    #[test]
    fn libacars_block_joins_are_removed() {
        let r = parse("REQPOS,DT.P- #MDR.RPC8E5").unwrap();
        assert_eq!(r.requested, ["DT", "PR", "RP"]);
    }

    #[test]
    fn overlong_cruise_wind_is_skipped_not_a_panic() {
        let r =
            parse("PWI/WD350,EBINY,99999999999999999999,350M45.ELENN,270085,350M470BAD").unwrap();
        assert_eq!(r.cruise_winds.len(), 1);
        assert_eq!(r.cruise_winds[0].waypoint, "ELENN");
        assert_eq!(
            (r.cruise_winds[0].direction, r.cruise_winds[0].speed),
            (270, 85)
        );
    }
}
