use crate::acars::position::Position;
use sdrmm_dsp::coding::bits::{BitReader, sign_extend};
use serde::Serialize;

fn coordinate(v: u32) -> f64 {
    let r = f64::from(sign_extend(v, 21));
    r * (180.0 - 90.0 / 2f64.powi(19)) / f64::from(0xF_FFFF)
}

fn altitude_ft(v: u32) -> i32 {
    sign_extend(v, 16) * 4
}

fn timestamp_s(v: u32) -> f64 {
    f64::from(v) * 0.125
}

fn speed(v: u32) -> f64 {
    f64::from(v) / 2.0
}

fn vert_speed_fpm(v: u32) -> i32 {
    sign_extend(v, 12) * 16
}

fn distance_nm(v: u32) -> f64 {
    f64::from(v) / 8.0
}

fn heading_deg(v: u32) -> f64 {
    let r = f64::from(sign_extend(v, 12));
    let mut h = r * (180.0 - 90.0 / 2f64.powi(10)) / f64::from(0x7FF);
    if h < 0.0 {
        h += 360.0;
    }
    h
}

fn wind_dir_deg(v: u32) -> f64 {
    let r = f64::from(sign_extend(v, 9));
    let mut d = r * (180.0 - 90.0 / 2f64.powi(7)) / f64::from(0xFF);
    if d < 0.0 {
        d += 360.0;
    }
    d
}

fn temperature_c(v: u32) -> f64 {
    let r = f64::from(sign_extend(v, 12));
    r * (512.0 - 256.0 / 2f64.powi(10)) / f64::from(0x7FF)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportKind {
    Basic,
    Emergency,
    LateralDeviationChange,
    VerticalRateChange,
    AltitudeRange,
    WaypointChange,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BasicReport {
    pub kind: ReportKind,
    pub lat: f64,
    pub lon: f64,
    pub alt_ft: i32,
    pub timestamp_s: f64,
    pub accuracy: u8,
    pub nav_redundancy_ok: bool,
    pub tcas_ok: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "tag", rename_all = "snake_case")]
pub enum AdscTag {
    Ack {
        contract: u8,
    },
    Nack {
        contract: u8,
        reason: u8,
        reason_text: String,
        ext: Option<u8>,
    },
    Noncompliance {
        contract: u8,
        groups: Vec<NoncomplianceGroup>,
    },
    CancelEmergency,
    Report(BasicReport),
    FlightId {
        id: String,
    },
    PredictedRoute {
        next_lat: f64,
        next_lon: f64,
        next_alt_ft: i32,
        next_eta_s: u32,
        next_next_lat: f64,
        next_next_lon: f64,
        next_next_alt_ft: i32,
    },
    EarthRef {
        true_track_valid: bool,
        true_track_deg: f64,
        ground_speed_kt: f64,
        vert_speed_fpm: i32,
    },
    AirRef {
        true_heading_valid: bool,
        true_heading_deg: f64,
        mach: f64,
        vert_speed_fpm: i32,
    },
    Meteo {
        wind_speed_kt: f64,
        wind_dir_valid: bool,
        wind_dir_deg: f64,
        temperature_c: f64,
    },
    AirframeId {
        icao: String,
    },
    IntermediateProjection {
        distance_nm: f64,
        true_track_valid: bool,
        true_track_deg: f64,
        alt_ft: i32,
        eta_s: u32,
    },
    FixedProjection {
        lat: f64,
        lon: f64,
        alt_ft: i32,
        eta_s: u32,
    },
    DisconnectReason {
        code: u8,
        text: String,
    },
    CancelAllContracts,
    CancelContract {
        contract: u8,
    },
    UplinkCancelEmergency {
        contract: u8,
    },
    ContractRequest {
        kind: ContractKind,
        contract: u8,
        groups: Vec<RequestGroup>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContractKind {
    Periodic,
    Event,
    EmergencyPeriodic,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NoncomplianceGroup {
    pub tag: u8,
    pub unrecognized: bool,
    pub group_unavailable: bool,
    pub params: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "request", rename_all = "snake_case")]
pub enum RequestGroup {
    LateralDeviationThreshold {
        nm: f64,
    },
    /// 0 seconds on a periodic contract asks for a single report (a demand contract).
    ReportingInterval {
        seconds: u32,
    },
    FlightIdModulus {
        every_n: u8,
    },
    PredictedRouteModulus {
        every_n: u8,
    },
    EarthRefModulus {
        every_n: u8,
    },
    AirRefModulus {
        every_n: u8,
    },
    MeteoModulus {
        every_n: u8,
    },
    AirframeIdModulus {
        every_n: u8,
    },
    VerticalSpeedThreshold {
        fpm: i32,
    },
    AltitudeRange {
        ceiling_ft: i32,
        floor_ft: i32,
    },
    ReportWaypointChanges,
    AircraftIntent {
        modulus: u8,
        projection_time_min: u8,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AdscMessage {
    pub tags: Vec<AdscTag>,
    pub err: bool,
}

impl AdscMessage {
    /// Where the aircraft said it is. Predicted-route and fixed-projection tags name where it
    /// expects to be, so they never answer this.
    pub fn reported_position(&self) -> Option<Position> {
        self.tags.iter().find_map(|tag| match tag {
            AdscTag::Report(report) => Some(Position {
                latitude: report.lat,
                longitude: report.lon,
            }),
            _ => None,
        })
    }

    /// One-line summary for console, web and desktop message lists: the
    /// first report's position with its speed, heading and weather, or the
    /// first group's readable form (contract, ack, disconnect, ...).
    pub fn summary(&self) -> Option<String> {
        let mut s = self.summary_text()?;
        if self.err {
            s.push_str(" (partial)");
        }
        Some(s)
    }

    fn summary_text(&self) -> Option<String> {
        let first = self.tags.first()?;
        let report = self
            .tags
            .iter()
            .enumerate()
            .find_map(|(at, tag)| match tag {
                AdscTag::Report(r) => Some((at, r)),
                _ => None,
            });
        let Some((at, r)) = report else {
            let (label, value) = tag_item(first)?;
            return Some(format!("ADS-C {label}: {value}"));
        };
        let rest = &self.tags[at + 1..];
        let own = &rest[..rest
            .iter()
            .position(|t| matches!(t, AdscTag::Report(_)))
            .unwrap_or(rest.len())];
        let mut s = format!("ADS-C {}", report_name(r.kind));
        for t in own {
            if let AdscTag::FlightId { id } = t
                && !id.is_empty()
            {
                s.push_str(&format!(" {id}"));
            }
        }
        s.push_str(&format!(
            " {} {} ft at {}",
            coordinate_string(r.lat, r.lon),
            r.alt_ft,
            past_hour_short(r.timestamp_s)
        ));
        for t in own {
            match t {
                AdscTag::EarthRef {
                    true_track_valid,
                    true_track_deg,
                    ground_speed_kt,
                    ..
                } => {
                    s.push_str(&format!(" GS {ground_speed_kt} kt"));
                    if *true_track_valid {
                        s.push_str(&format!(" TRK {true_track_deg:.0}"));
                    }
                }
                AdscTag::AirRef { mach, .. } => s.push_str(&format!(" M{mach:.3}")),
                AdscTag::Meteo {
                    wind_speed_kt,
                    wind_dir_valid,
                    wind_dir_deg,
                    temperature_c,
                } => {
                    if *wind_dir_valid {
                        s.push_str(&format!(" wind {wind_dir_deg:.0}/{wind_speed_kt:.0}"));
                    } else {
                        s.push_str(&format!(" wind {wind_speed_kt:.0} kt"));
                    }
                    s.push_str(&format!(" {temperature_c:.0}°C"));
                }
                _ => {}
            }
        }
        Some(s)
    }

    /// Every group as a readable `(label, value)` line, in message order,
    /// for detail views (TUI detail pane). The wording matches
    /// acars-decoder-typescript's ADS-C plugin.
    pub fn items(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = self.tags.iter().filter_map(tag_item).collect();
        if self.err {
            out.push((
                "Undecoded".to_owned(),
                "groups after this point could not be read".to_owned(),
            ));
        }
        out
    }
}

fn report_name(kind: ReportKind) -> &'static str {
    match kind {
        ReportKind::Basic => "Periodic Report",
        ReportKind::Emergency => "Emergency Report",
        ReportKind::LateralDeviationChange => "Lateral Deviation Event",
        ReportKind::VerticalRateChange => "Vertical Rate Event",
        ReportKind::AltitudeRange => "Altitude Range Event",
        ReportKind::WaypointChange => "Waypoint Change Event",
    }
}

fn group_name(tag: u8) -> String {
    match tag {
        7 => "basic report",
        9 => "emergency report",
        10 => "lateral deviation event",
        12 => "flight ID",
        13 => "predicted route",
        14 => "earth reference",
        15 => "air reference",
        16 => "meteo",
        17 => "airframe ID",
        18 => "vertical rate event",
        19 => "altitude range event",
        20 => "waypoint change event",
        21 => "aircraft intent",
        22 => "intermediate projected intent",
        23 => "fixed projected intent",
        _ => return format!("group {tag}"),
    }
    .to_owned()
}

/// `28.481 N, 78.053 E`.
fn coordinate_string(lat: f64, lon: f64) -> String {
    format!(
        "{:.3} {}, {:.3} {}",
        lat.abs(),
        if lat >= 0.0 { 'N' } else { 'S' },
        lon.abs(),
        if lon >= 0.0 { 'E' } else { 'W' }
    )
}

/// `mm:ss` (or `mm:ss.sss`); ADS-C time has 0.125 s steps.
fn past_hour_short(seconds: f64) -> String {
    let m = (seconds / 60.0).floor();
    let s = seconds - m * 60.0;
    let whole = s.floor();
    let frac = s - whole;
    let frac = if frac > 0.0 {
        format!("{frac:.3}")[1..].to_owned()
    } else {
        String::new()
    };
    format!("{:02}:{:02}{frac}", m as u32, whole as u32)
}

/// `25:06.875 past the hour`.
pub fn past_hour(seconds: f64) -> String {
    format!("{} past the hour", past_hour_short(seconds))
}

/// `9 min 36 s`, `5 min`, `40 s`.
fn duration(seconds: u32) -> String {
    let (m, s) = (seconds / 60, seconds % 60);
    match (m, s) {
        (0, s) => format!("{s} s"),
        (m, 0) => format!("{m} min"),
        (m, s) => format!("{m} min {s} s"),
    }
}

fn noncompliance_text(g: &NoncomplianceGroup) -> String {
    if g.unrecognized {
        return "not recognized".to_owned();
    }
    if g.group_unavailable {
        return "unavailable".to_owned();
    }
    match g.params.len() {
        0 => "partly unavailable".to_owned(),
        n => format!(
            "parameter{} {} unavailable",
            if n == 1 { "" } else { "s" },
            g.params
                .iter()
                .map(u8::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn describe_request(g: &RequestGroup) -> Option<String> {
    let every = |name: &str, n: u8| match n {
        0 => None,
        1 => Some(format!("{name} every report")),
        n => Some(format!("{name} every {n} reports")),
    };
    match g {
        RequestGroup::ReportingInterval { seconds: 0 } => Some("one report now".to_owned()),
        RequestGroup::ReportingInterval { seconds } => {
            Some(format!("every {}", duration(*seconds)))
        }
        RequestGroup::LateralDeviationThreshold { nm } => {
            Some(format!("lateral deviation over {nm} nm"))
        }
        RequestGroup::VerticalSpeedThreshold { fpm } => Some(format!(
            "vertical speed {} {} ft/min",
            if *fpm < 0 { "below" } else { "above" },
            fpm.abs()
        )),
        RequestGroup::AltitudeRange {
            ceiling_ft,
            floor_ft,
        } => Some(format!("altitude outside {floor_ft}-{ceiling_ft} ft")),
        RequestGroup::ReportWaypointChanges => Some("waypoint changes".to_owned()),
        RequestGroup::AircraftIntent { modulus: 0, .. } => None,
        RequestGroup::AircraftIntent {
            modulus,
            projection_time_min,
        } => Some(format!(
            "aircraft intent every {modulus} reports, {projection_time_min} min ahead"
        )),
        RequestGroup::FlightIdModulus { every_n } => every("flight ID", *every_n),
        RequestGroup::PredictedRouteModulus { every_n } => every("predicted route", *every_n),
        RequestGroup::EarthRefModulus { every_n } => every("earth reference", *every_n),
        RequestGroup::AirRefModulus { every_n } => every("air reference", *every_n),
        RequestGroup::MeteoModulus { every_n } => every("meteo", *every_n),
        RequestGroup::AirframeIdModulus { every_n } => every("airframe ID", *every_n),
    }
}

/// One group as a readable `(label, value)`.
fn tag_item(t: &AdscTag) -> Option<(String, String)> {
    let item = |l: &str, v: String| Some((l.to_owned(), v));
    match t {
        AdscTag::Report(r) => item(
            report_name(r.kind),
            format!(
                "{}, {} feet at {}, figure of merit {}{}{}",
                coordinate_string(r.lat, r.lon),
                r.alt_ft,
                past_hour(r.timestamp_s),
                r.accuracy,
                if r.nav_redundancy_ok {
                    ""
                } else {
                    ", no nav redundancy"
                },
                if r.tcas_ok { "" } else { ", TCAS unavailable" }
            ),
        ),
        AdscTag::FlightId { id } => item("Flight ID", id.clone()),
        AdscTag::AirframeId { icao } => item("ICAO Address", icao.clone()),
        AdscTag::EarthRef {
            true_track_valid,
            true_track_deg,
            ground_speed_kt,
            vert_speed_fpm,
        } => item(
            "Earth Reference",
            format!(
                "{}ground speed {ground_speed_kt} knots, vertical speed {vert_speed_fpm} ft/min",
                if *true_track_valid {
                    format!("true track {true_track_deg:.1}°, ")
                } else {
                    String::new()
                }
            ),
        ),
        AdscTag::AirRef {
            true_heading_valid,
            true_heading_deg,
            mach,
            vert_speed_fpm,
        } => item(
            "Air Reference",
            format!(
                "{}Mach {mach:.4}, vertical speed {vert_speed_fpm} ft/min",
                if *true_heading_valid {
                    format!("true heading {true_heading_deg:.1}°, ")
                } else {
                    String::new()
                }
            ),
        ),
        AdscTag::Meteo {
            wind_speed_kt,
            wind_dir_valid,
            wind_dir_deg,
            temperature_c,
        } => item(
            "Meteo",
            format!(
                "wind {}{wind_speed_kt} knots, temperature {temperature_c:.2}°C",
                if *wind_dir_valid {
                    format!("{wind_dir_deg:.1}° at ")
                } else {
                    String::new()
                }
            ),
        ),
        AdscTag::PredictedRoute {
            next_lat,
            next_lon,
            next_alt_ft,
            next_eta_s,
            next_next_lat,
            next_next_lon,
            next_next_alt_ft,
        } => item(
            "Predicted Route",
            format!(
                "next {} at {next_alt_ft} feet in {}, then {} at {next_next_alt_ft} feet",
                coordinate_string(*next_lat, *next_lon),
                duration(*next_eta_s),
                coordinate_string(*next_next_lat, *next_next_lon)
            ),
        ),
        AdscTag::IntermediateProjection {
            distance_nm,
            true_track_valid,
            true_track_deg,
            alt_ft,
            eta_s,
        } => item(
            "Intermediate Projected Intent",
            format!(
                "{distance_nm} nm{}, {alt_ft} feet in {}",
                if *true_track_valid {
                    format!(" on track {true_track_deg:.1}")
                } else {
                    String::new()
                },
                duration(*eta_s)
            ),
        ),
        AdscTag::FixedProjection {
            lat,
            lon,
            alt_ft,
            eta_s,
        } => item(
            "Fixed Projected Intent",
            format!(
                "{} at {alt_ft} feet in {}",
                coordinate_string(*lat, *lon),
                duration(*eta_s)
            ),
        ),
        AdscTag::Ack { contract } => item("Contract Acknowledged", format!("contract {contract}")),
        AdscTag::Nack {
            contract,
            reason_text,
            ext,
            ..
        } => item(
            "Contract Rejected",
            format!(
                "contract {contract}: {reason_text}{}",
                ext.map_or_default(|e| format!(" ({e})"))
            ),
        ),
        AdscTag::Noncompliance { contract, groups } => item(
            "Contract Noncompliance",
            format!(
                "contract {contract}: {}",
                groups
                    .iter()
                    .map(|g| format!("{} {}", group_name(g.tag), noncompliance_text(g)))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ),
        AdscTag::CancelEmergency => {
            item("Emergency Cancelled", "emergency mode cancelled".to_owned())
        }
        AdscTag::DisconnectReason { text, .. } => item("Disconnect", text.clone()),
        AdscTag::CancelAllContracts => item("Cancel All Contracts", "all contracts".to_owned()),
        AdscTag::CancelContract { contract } => {
            item("Cancel Contract", format!("contract {contract}"))
        }
        AdscTag::UplinkCancelEmergency { contract } => {
            item("Cancel Emergency Contract", format!("contract {contract}"))
        }
        AdscTag::ContractRequest {
            kind,
            contract,
            groups,
        } => {
            let demand = *kind == ContractKind::Periodic
                && groups
                    .iter()
                    .any(|g| matches!(g, RequestGroup::ReportingInterval { seconds: 0 }));
            let label = if demand {
                "Demand Contract Request"
            } else {
                match kind {
                    ContractKind::Periodic => "Periodic Contract Request",
                    ContractKind::Event => "Event Contract Request",
                    ContractKind::EmergencyPeriodic => "Emergency Periodic Contract Request",
                }
            };
            let requested: Vec<String> = groups.iter().filter_map(describe_request).collect();
            item(
                label,
                if requested.is_empty() {
                    format!("contract {contract}")
                } else {
                    format!("contract {contract}: {}", requested.join(", "))
                },
            )
        }
    }
}

pub fn parse(buf: &[u8], downlink: bool, dis: bool) -> AdscMessage {
    let mut msg = AdscMessage {
        tags: Vec::new(),
        err: false,
    };
    if dis {
        match buf.first() {
            Some(&b) => {
                let code = b >> 4;
                let text = match code {
                    0 => "reason not specified",
                    1 => "congestion",
                    2 => "application not available",
                    8 => "normal disconnect",
                    _ => "unknown",
                };
                msg.tags.push(AdscTag::DisconnectReason {
                    code,
                    text: text.to_owned(),
                });
            }
            None => msg.err = true,
        }
        return msg;
    }
    if downlink {
        parse_downlink(buf, &mut msg);
    } else {
        parse_uplink(buf, &mut msg);
    }
    msg
}

fn take<'a>(buf: &mut &'a [u8], len: usize) -> Option<&'a [u8]> {
    if buf.len() < len {
        return None;
    }
    let (head, rest) = buf.split_at(len);
    *buf = rest;
    Some(head)
}

fn parse_basic_report(b: &[u8], kind: ReportKind) -> Option<AdscTag> {
    let mut r = BitReader::new(b);
    let lat = coordinate(r.read(21)?);
    let lon = coordinate(r.read(21)?);
    let alt = altitude_ft(r.read(16)?);
    let ts = timestamp_s(r.read(15)?);
    let flags = r.read(7)?;
    Some(AdscTag::Report(BasicReport {
        kind,
        lat,
        lon,
        alt_ft: alt,
        timestamp_s: ts,
        nav_redundancy_ok: flags & 1 == 1,
        accuracy: ((flags >> 1) & 0x7) as u8,
        tcas_ok: (flags >> 4) & 1 == 1,
    }))
}

fn parse_downlink(mut buf: &[u8], msg: &mut AdscMessage) {
    const NACK_REASONS: [&str; 14] = [
        "unknown",
        "Duplicate group tag",
        "Duplicate reporting interval tag",
        "Event contract request with no data",
        "Improper operational mode tag",
        "Cancel request of a contract which does not exist",
        "Requested contract already exists",
        "Undefined contract request tag",
        "Undefined error",
        "Not enough data in request",
        "Invalid altitude range: low limit >= high limit",
        "Vertical speed threshold is 0",
        "Aircraft intent projection time is 0",
        "Lateral deviation threshold is 0",
    ];

    while let Some((&tag, rest)) = buf.split_first() {
        buf = rest;
        let parsed: Option<AdscTag> = match tag {
            3 => take(&mut buf, 1).map(|b| AdscTag::Ack { contract: b[0] }),
            4 => take(&mut buf, 2).and_then(|b| {
                let reason = b[1];
                if reason > 13 {
                    return None;
                }
                let ext = if matches!(reason, 1 | 2 | 7) {
                    Some(take(&mut buf, 1)?[0])
                } else {
                    None
                };
                Some(AdscTag::Nack {
                    contract: b[0],
                    reason,
                    reason_text: NACK_REASONS[reason as usize].to_owned(),
                    ext,
                })
            }),
            5 => parse_noncompliance(&mut buf),
            6 => Some(AdscTag::CancelEmergency),
            7 => take(&mut buf, 10).and_then(|b| parse_basic_report(b, ReportKind::Basic)),
            9 => take(&mut buf, 10).and_then(|b| parse_basic_report(b, ReportKind::Emergency)),
            10 => take(&mut buf, 10)
                .and_then(|b| parse_basic_report(b, ReportKind::LateralDeviationChange)),
            12 => take(&mut buf, 6).and_then(|b| {
                let mut r = BitReader::new(b);
                let mut id = String::with_capacity(8);
                for _ in 0..8 {
                    let mut c = r.read(6)?;
                    if c & 0x20 == 0 {
                        c += 0x40;
                    }
                    id.push(c as u8 as char);
                }
                Some(AdscTag::FlightId {
                    id: id.trim_end().to_owned(),
                })
            }),
            13 => take(&mut buf, 17).and_then(|b| {
                let mut r = BitReader::new(b);
                Some(AdscTag::PredictedRoute {
                    next_lat: coordinate(r.read(21)?),
                    next_lon: coordinate(r.read(21)?),
                    next_alt_ft: altitude_ft(r.read(16)?),
                    next_eta_s: r.read(14)?,
                    next_next_lat: coordinate(r.read(21)?),
                    next_next_lon: coordinate(r.read(21)?),
                    next_next_alt_ft: altitude_ft(r.read(16)?),
                })
            }),
            14 => take(&mut buf, 5).and_then(|b| {
                let mut r = BitReader::new(b);
                let invalid = r.read(1)? == 1;
                Some(AdscTag::EarthRef {
                    true_track_valid: !invalid,
                    true_track_deg: heading_deg(r.read(12)?),
                    ground_speed_kt: speed(r.read(13)?),
                    vert_speed_fpm: vert_speed_fpm(r.read(12)?),
                })
            }),
            15 => take(&mut buf, 5).and_then(|b| {
                let mut r = BitReader::new(b);
                let invalid = r.read(1)? == 1;
                Some(AdscTag::AirRef {
                    true_heading_valid: !invalid,
                    true_heading_deg: heading_deg(r.read(12)?),
                    mach: speed(r.read(13)?) / 1000.0,
                    vert_speed_fpm: vert_speed_fpm(r.read(12)?),
                })
            }),
            16 => take(&mut buf, 4).and_then(|b| {
                let mut r = BitReader::new(b);
                let ws = speed(r.read(9)?);
                let dir_invalid = r.read(1)? == 1;
                Some(AdscTag::Meteo {
                    wind_speed_kt: ws,
                    wind_dir_valid: !dir_invalid,
                    wind_dir_deg: wind_dir_deg(r.read(9)?),
                    temperature_c: temperature_c(r.read(12)?),
                })
            }),
            17 => take(&mut buf, 3).map(|b| AdscTag::AirframeId {
                icao: format!("{:02X}{:02X}{:02X}", b[0], b[1], b[2]),
            }),
            18 => take(&mut buf, 10)
                .and_then(|b| parse_basic_report(b, ReportKind::VerticalRateChange)),
            19 => take(&mut buf, 10).and_then(|b| parse_basic_report(b, ReportKind::AltitudeRange)),
            20 => {
                take(&mut buf, 10).and_then(|b| parse_basic_report(b, ReportKind::WaypointChange))
            }
            22 => take(&mut buf, 8).and_then(|b| {
                let mut r = BitReader::new(b);
                let d = distance_nm(r.read(16)?);
                let invalid = r.read(1)? == 1;
                Some(AdscTag::IntermediateProjection {
                    distance_nm: d,
                    true_track_valid: !invalid,
                    true_track_deg: heading_deg(r.read(12)?),
                    alt_ft: altitude_ft(r.read(16)?),
                    eta_s: r.read(14)?,
                })
            }),
            23 => take(&mut buf, 9).and_then(|b| {
                let mut r = BitReader::new(b);
                Some(AdscTag::FixedProjection {
                    lat: coordinate(r.read(21)?),
                    lon: coordinate(r.read(21)?),
                    alt_ft: altitude_ft(r.read(16)?),
                    eta_s: r.read(14)?,
                })
            }),
            _ => None,
        };
        if let Some(t) = parsed {
            msg.tags.push(t);
        } else {
            msg.err = true;
            return;
        }
    }
}

fn parse_noncompliance(buf: &mut &[u8]) -> Option<AdscTag> {
    let hdr = take(buf, 2)?;
    let contract = hdr[0];
    let group_cnt = hdr[1] as usize;
    let mut groups = Vec::with_capacity(group_cnt);
    for _ in 0..group_cnt {
        let g = take(buf, 2)?;
        let tag = g[0];
        let unrecognized = g[1] & 0x80 != 0;
        let group_unavailable = g[1] & 0x40 != 0;
        let mut params = Vec::new();
        if !unrecognized && !group_unavailable {
            let cnt = (g[1] & 0x0F) as usize;
            let packed = take(buf, cnt.div_ceil(2))?;
            for i in 0..cnt {
                params.push((packed[i / 2] >> (((i + 1) % 2) * 4)) & 0xF);
            }
        }
        groups.push(NoncomplianceGroup {
            tag,
            unrecognized,
            group_unavailable,
            params,
        });
    }
    Some(AdscTag::Noncompliance { contract, groups })
}

fn parse_uplink(mut buf: &[u8], msg: &mut AdscMessage) {
    while let Some((&tag, rest)) = buf.split_first() {
        buf = rest;
        let parsed: Option<AdscTag> = match tag {
            1 => Some(AdscTag::CancelAllContracts),
            2 => take(&mut buf, 1).map(|b| AdscTag::CancelContract { contract: b[0] }),
            6 => take(&mut buf, 1).map(|b| AdscTag::UplinkCancelEmergency { contract: b[0] }),
            7..=9 => {
                let kind = match tag {
                    7 => ContractKind::Periodic,
                    8 => ContractKind::Event,
                    _ => ContractKind::EmergencyPeriodic,
                };
                take(&mut buf, 1).map(|b| AdscTag::ContractRequest {
                    kind,
                    contract: b[0],
                    groups: parse_request_groups(&mut buf),
                })
            }
            _ => None,
        };
        if let Some(t) = parsed {
            msg.tags.push(t);
        } else {
            msg.err = true;
            return;
        }
    }
}

/// Scale code 0 gives 0 seconds: on a periodic contract, a single report now (a demand
/// contract).
fn reporting_interval_secs(field: u8) -> u32 {
    let scale = match field >> 6 {
        0 => 0u32,
        1 => 1,
        2 => 8,
        _ => 64,
    };
    scale * (u32::from(field & 0x3F) + 1)
}

fn parse_request_groups(buf: &mut &[u8]) -> Vec<RequestGroup> {
    let mut groups = Vec::new();
    loop {
        let Some((&tag, rest)) = buf.split_first() else {
            return groups;
        };
        let mut b = rest;
        let parsed: Option<RequestGroup> = match tag {
            10 => take(&mut b, 1).map(|x| RequestGroup::LateralDeviationThreshold {
                nm: f64::from(x[0]) / 8.0,
            }),
            11 => take(&mut b, 1).map(|x| RequestGroup::ReportingInterval {
                seconds: reporting_interval_secs(x[0]),
            }),
            12 => take(&mut b, 1).map(|x| RequestGroup::FlightIdModulus { every_n: x[0] }),
            13 => take(&mut b, 1).map(|x| RequestGroup::PredictedRouteModulus { every_n: x[0] }),
            14 => take(&mut b, 1).map(|x| RequestGroup::EarthRefModulus { every_n: x[0] }),
            15 => take(&mut b, 1).map(|x| RequestGroup::AirRefModulus { every_n: x[0] }),
            16 => take(&mut b, 1).map(|x| RequestGroup::MeteoModulus { every_n: x[0] }),
            17 => take(&mut b, 1).map(|x| RequestGroup::AirframeIdModulus { every_n: x[0] }),
            18 => take(&mut b, 1).map(|x| RequestGroup::VerticalSpeedThreshold {
                fpm: i32::from(x[0] as i8) * 64,
            }),
            19 => take(&mut b, 4).map(|x| RequestGroup::AltitudeRange {
                ceiling_ft: altitude_ft(u32::from_be_bytes([0, 0, x[0], x[1]])),
                floor_ft: altitude_ft(u32::from_be_bytes([0, 0, x[2], x[3]])),
            }),
            20 => Some(RequestGroup::ReportWaypointChanges),
            21 => take(&mut b, 2).map(|x| RequestGroup::AircraftIntent {
                modulus: x[0],
                projection_time_min: x[1],
            }),
            _ => None,
        };
        match parsed {
            Some(g) => {
                groups.push(g);
                *buf = b;
            }
            None => return groups,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_code_zero_asks_for_one_report_now() {
        for value in 0..64u8 {
            assert_eq!(reporting_interval_secs(value), 0, "scale code 0");
        }
        assert_eq!(reporting_interval_secs(0x40), 1);
        assert_eq!(reporting_interval_secs(0x40 | 0x3F), 64);
        assert_eq!(reporting_interval_secs(0x80), 8);
        assert_eq!(reporting_interval_secs(0xC0), 64);
    }

    #[test]
    fn a_zero_reporting_interval_reads_on_to_the_next_group() {
        let mut buf: &[u8] = &[11, 0x00, 12, 4];
        assert_eq!(
            parse_request_groups(&mut buf),
            vec![
                RequestGroup::ReportingInterval { seconds: 0 },
                RequestGroup::FlightIdModulus { every_n: 4 },
            ]
        );
        assert!(buf.is_empty());
    }
}
