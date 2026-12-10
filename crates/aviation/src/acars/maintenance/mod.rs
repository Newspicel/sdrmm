//! Maintenance and engine monitoring reports on H1.
//!
//! Port of acars-decoder-typescript `lib/utils/maintenance.ts` and the
//! `Label_H1_Maintenance` / `Label_H1_Airbus_ACMS` plugins; keep the rules in
//! step with it. Families:
//!
//! | Family | Example start |
//! |---|---|
//! | Bombardier CRJ MDC pages | `PAGE 00001` / `MDC REPORT: ENGINE TREND` |
//! | Boeing PLF present leg faults | `PLF 1 01DEC26 1151 QR A7-BIA QTR51F OTHH/EGPH ...` |
//! | Flight deck effect lists | `FDE1722401130ABZ` |
//! | Boeing APM snapshots | `B03A` / `APM     N47569          UAL1385 KIADKLAX011226070620,...` |
//! | ACMF snapshot files | `ACMF230_CRUISE_20261201102500S.CSV` |
//! | Boeing 747/777 ACMS | `ACM01ACM230FSG-STBE  BAW8DS  KLAXEGLL011226  46ER051803...` |
//! | GE engine reports | `/ILNGE7X.TOF005UA N120211UAL945    261201081716EDDFKORD...` |
//! | United HYD / PNM | `HYDN27246011226KDENCYVR...`, `PNM4G941N15751...KIAHKDFWCRS ...` |
//! | Delta 239 | `239N391DA108012 126 33350777 3371-11163329-16-44278 88...KLAXKMEM` |
//! | Airbus ACMS | `A320,016354,1,1,TB000000/REP021,00,00,4/CCN393FR,DEC01,...` |
//! | Wrapped A330 ACMS | `239025602001010156059` / `R39/A33039,1,1` / body |
//! | Southwest engine snapshots | `8X201,0240,B737-700,261130,WN2443,KSAN,KLAS,...` |
//! | Boeing 787 LRU configuration | `CFG422002 1 30NOV26 1535 CZ B-1167 CSN320 YPPH/ZGGG ...` |
//! | APU start reports | `APU START REPORT` / `472#APU#30-1123:59:52#...` |
//! | Slashed Airbus ACMS | `A01/A32001,1,1/CCN112US,NOV30,231533,KSAT,KPHX,2252/...` |
//! | 701 engine reports | `<701>IEG` / ` CC-BMETAM8165   ER 155301126231834KBOSSBGR...` |
//! | 747-8 CMC real-time pages | `/BLVBOCR.` / ` A RPT15 PG1  L-ELECTRICAL REAL` / ` B OE-LRI 30NOV26 2359 ...` |
//! | 717 fault lists | `/BLVBOCR.` / `ACARS FAULT LIST (CURRENT LIST) PG 1` |
//! | Engine reports (round 6) | `<202>JEG 8` / ` A7-BDCQTR60C TI 440081226042419HKJKHKJK...` |
//! | Boeing named ACMS | `SS0340F_716` / `A6-EGJ UAE707OMDBFSIA081226055902ER`, `AHM321AA_218PH-BVA KLM1TR ...`, `EB0083AA_9 2` |
//! | Alaska B07B, Southwest B43C second block | `B07B` / `4N954AK 2517 KFLLKSEADC081226055654`, `FAUTOAUTOCLOSED110001ON ON` |
//! | A220 CSV reports | `R715V0102,180302,, N3298J,5318410-07,...,KDCA,KBOS,05:59:06,2026:12:08,JBU2355 ,...` |
//! | Embraer MM | `MM0559121208ACB` |
//! | Air France fuel | `OP DATAFUEL` / `0558 36994 ...`, `OP FUELPROBES` |
//! | Emirates doors page | `<REP512B PRECESION PILOT REPORT - DOORS PAGE>` |
//! | Headerless MDC blocks (parameters, engine trend with `LEG:`, fault rows) | `R OB L/E TEMP             -0.5 C` ([`parse_mdc_continuation`]) |
//!
//! `#DFB`/`#CFB` sublabels repeated mid-text where blocks were joined are
//! removed first.
//!
//! Headers are read everywhere; MDC and PLF faults (with the ATA chapter),
//! MDC parameters and the APM values are read from the body.
//!
//! Ported from xng (MIT, Kevin Elliott and the xng contributors).

use serde::Serialize;

pub use self::{
    airbus::parse_airbus_tables, boeing::parse_ei_command, mdc::parse_mdc_continuation,
    round6::DoorEvent,
};
use self::{
    airbus::{airbus_slashed, parse_a380, parse_airbus, parse_airbus_slashed, parse_wrapped},
    airline::{
        parse_delta_239, parse_downlink, parse_engine_701, parse_ge, parse_swa,
        parse_ual_hydraulic, parse_ual_pneumatic,
    },
    boeing::{
        parse_acmf, parse_apm, parse_apu_start, parse_boeing_acms, parse_boeing_ahm, parse_cfg,
        parse_cruise, parse_fde, parse_plf, parse_sb01,
    },
    mdc::parse_mdc,
    post_flight::parse_post_flight,
    round6::{
        parse_737_acms, parse_a220, parse_doors_page, parse_embraer_mm, parse_engine_report,
        parse_fuel_report, parse_named_acms,
    },
};

/// One fault, flight deck effect or maintenance message.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Fault {
    /// `fde`, `message` (maintenance/service message) or `fault` (MDC).
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// Two-digit ATA chapter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ata_chapter: Option<String>,
    /// ATA chapter-section (`32-51`) when the report names it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ata: Option<String>,
    /// System named by the report, else the ATA chapter name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lru: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    /// Systems that reported the fault (717 fault lists, Airbus `/ID`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reported_by: Vec<String>,
    /// Airbus CFDS flight phase (1 power on, 2 engine start, 3 takeoff roll,
    /// 4 takeoff, 5 climb, 6 cruise, 7 descent, 8 approach, 9 landing roll,
    /// 10 engine shutdown).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flight_phase: Option<u32>,
    /// Fault time, seconds since the epoch, when the record has a full date.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<i64>,
}

/// A measured value (engine trend, system parameters, APM).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Parameter {
    pub name: String,
    pub value: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
}

/// A decoded maintenance or engine monitoring report.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct MaintenanceReport {
    /// `airbus_acms`, `mdc`, `plf`, `fde`, `apm`, `acmf_snapshot`,
    /// `boeing_acms`, `ge_engine`, `ual_hydraulic`, `ual_pneumatic`,
    /// `delta_239`, `swa_engine`, `lru_config`, `apu_start`, `boeing_ahm`,
    /// `cruise_report`, `acms_snapshot`, `ei_command`, `engine_report`,
    /// `a220_acms`, `embraer_mm`, `fuel_report`, `door_report`, `airbus_pfr`.
    pub family: &'static str,
    /// Report id as sent (`REP019`, `ENGINE TREND`, `ACM230`, `TOF`); empty
    /// on later parts of an Airbus report, which carry no REP block.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub report: String,
    /// Serial of this copy of the report (Airbus `016940`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aircraft_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parts: Option<u32>,
    /// Engine position (GE engine reports).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flight: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub departure: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arrival: Option<String>,
    /// Report time, seconds since the epoch, when the date is complete.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<i64>,
    /// Report time of day (`HH:MM:SS`) when only that is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time: Option<String>,
    /// Year of a report whose time of day is not sent (doors page).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub month: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub day: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latitude: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub longitude: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub altitude_ft: Option<i64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub faults: Vec<Fault>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parameters: Vec<Parameter>,
    /// APU run (Airbus APU usage and start reports).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apu: Option<Apu>,
    /// The unit a configuration report (787 CFG) is about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lru: Option<Lru>,
    /// MDC leg number (`LEG:05651`) of a headerless engine trend block.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub leg: Option<String>,
    /// ACMS software part (`BCG3C-L200-0004`, A380 `S0586S0785T900200101`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub software: Option<String>,
    /// Door open and close times (Emirates doors page).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub doors: Vec<DoorEvent>,
}

/// One unit and its part numbers, from a Boeing 787 CFG report.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Lru {
    pub name: String,
    /// ATA reference of the unit as sent (`42-20-02`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ata: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hardware_part_number: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hardware_serial_number: Option<String>,
    /// Hardware modification level (HWML).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hardware_mod_level: Option<String>,
}

/// One APU run, from an Airbus APU usage (REP230) or start (REP229) report.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Apu {
    /// APU serial number (ASN).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
    /// APU hours and cycles since new (AHRS, ACYC).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hours: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cycles: Option<u32>,
    /// APU start and stop clocks, HHMMSS UTC.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop: Option<String>,
    /// Fuel the APU burned on this run, in kg (APU BURN).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fuel_burn_kg: Option<u32>,
    /// Minutes the APU ran (APU USAGE).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_minutes: Option<u32>,
}

/// One value of a titled Airbus report table (`C2 ASN   AHRS ...`).
#[derive(Debug, Clone, PartialEq)]
pub struct TableCell {
    /// Table id as sent (`C2`).
    pub table: String,
    /// Value row in the table, from 0.
    pub row: usize,
    /// Column title (`APU START`).
    pub name: String,
    /// Value as sent, with its unit when printed (`87 kg`).
    pub value: String,
}

impl MaintenanceReport {
    fn new(family: &'static str, report: impl Into<String>) -> Self {
        Self {
            family,
            report: report.into(),
            ..Default::default()
        }
    }

    fn param(&mut self, name: &str, value: Option<f64>, unit: Option<&str>) {
        if let Some(value) = value {
            self.parameters.push(Parameter {
                name: name.to_string(),
                value,
                unit: unit.map(str::to_string),
            });
        }
    }

    /// One-line summary for console output.
    pub fn summary(&self) -> String {
        let mut s = format!("MAINT {}", self.name.as_deref().unwrap_or(&self.report));
        if let Some(t) = &self.tail {
            s.push_str(&format!(" {t}"));
        }
        if let (Some(d), Some(a)) = (&self.departure, &self.arrival) {
            s.push_str(&format!(" {d}-{a}"));
        }
        if !self.faults.is_empty() {
            s.push_str(&format!(" ({} faults)", self.faults.len()));
        }
        if let Some(m) = self.apu.as_ref().and_then(|a| a.run_minutes) {
            s.push_str(&format!(" (APU {m} min)"));
        }
        s
    }
}

/// ATA iSpec 2200 chapter name.
pub fn ata_system(chapter: &str) -> Option<&'static str> {
    Some(match chapter {
        "05" => "Time Limits / Maintenance Checks",
        "12" => "Servicing",
        "21" => "Air Conditioning",
        "22" => "Auto Flight",
        "23" => "Communications",
        "24" => "Electrical Power",
        "25" => "Equipment / Furnishings",
        "26" => "Fire Protection",
        "27" => "Flight Controls",
        "28" => "Fuel",
        "29" => "Hydraulic Power",
        "30" => "Ice and Rain Protection",
        "31" => "Indicating / Recording Systems",
        "32" => "Landing Gear",
        "33" => "Lights",
        "34" => "Navigation",
        "35" => "Oxygen",
        "36" => "Pneumatic",
        "37" => "Vacuum",
        "38" => "Water / Waste",
        "41" => "Water Ballast",
        "42" => "Integrated Modular Avionics",
        "44" => "Cabin Systems",
        "45" => "Central Maintenance System",
        "46" => "Information Systems",
        "47" => "Inert Gas System",
        "49" => "Airborne Auxiliary Power",
        "50" => "Cargo and Accessory Compartments",
        "51" => "Standard Practices and Structures",
        "52" => "Doors",
        "53" => "Fuselage",
        "54" => "Nacelles / Pylons",
        "55" => "Stabilizers",
        "56" => "Windows",
        "57" => "Wings",
        "61" => "Propellers",
        "71" => "Power Plant",
        "72" => "Engine",
        "73" => "Engine Fuel and Control",
        "74" => "Ignition",
        "75" => "Air",
        "76" => "Engine Controls",
        "77" => "Engine Indicating",
        "78" => "Exhaust",
        "79" => "Oil",
        "80" => "Starting",
        "83" => "Accessory Gearboxes",
        _ => return None,
    })
}

fn month_number(name: &str) -> Option<u32> {
    const M: [&str; 12] = [
        "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
    ];
    let upper = name.to_ascii_uppercase();
    M.iter().position(|m| *m == upper).map(|i| i as u32 + 1)
}

/// Days from 1970-01-01 to a civil date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        _ => 28,
    }
}

/// UTC epoch seconds; `None` when a part is out of range. Two-digit years
/// are 20xx.
pub fn utc_epoch(year: i64, month: u32, day: u32, h: u32, mi: u32, s: u32) -> Option<i64> {
    if year < 0 {
        return None;
    }
    let year = if year < 100 { year + 2000 } else { year };
    if !(0..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || day < 1
        || day > days_in_month(year, month)
    {
        return None;
    }
    if h > 23 || mi > 59 || s > 59 {
        return None;
    }
    Some(days_from_civil(year, month, day) * 86400 + i64::from(h * 3600 + mi * 60 + s))
}

fn num<T: std::str::FromStr>(s: &str) -> Option<T> {
    s.trim().parse().ok()
}

/// True for a valid HHMMSS clock.
fn is_hhmmss(s: &str) -> bool {
    s.len() == 6
        && s.bytes().all(|b| b.is_ascii_digit())
        && s[0..2] < *"24"
        && s[2..4] < *"60"
        && s[4..6] < *"60"
}

fn hhmmss(s: &str) -> Option<String> {
    let b = s.as_bytes();
    if b.len() < 6 || !b[..6].iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some(format!("{}:{}:{}", &s[0..2], &s[2..4], &s[4..6]))
}

/// The lines of `text`, split at each `\r\n`, `\n\r`, `\n` or `\r`.
fn lines(text: &str) -> Vec<&str> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let (mut start, mut i) = (0, 0);
    while i < b.len() {
        let len = match (b[i], b.get(i + 1)) {
            (b'\r', Some(b'\n')) | (b'\n', Some(b'\r')) => 2,
            (b'\r' | b'\n', _) => 1,
            _ => 0,
        };
        if len == 0 {
            i += 1;
        } else {
            out.push(&text[start..i]);
            i += len;
            start = i;
        }
    }
    out.push(&text[start..]);
    out
}

fn title_case(value: &str) -> String {
    value
        .split_whitespace()
        .map(|w| {
            let lower = w.to_ascii_lowercase();
            if w.len() <= 3 {
                w.to_ascii_uppercase()
            } else {
                let mut c = lower.chars();
                c.next()
                    .map_or_default(|f| f.to_ascii_uppercase().to_string() + c.as_str())
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Decodes an H1 maintenance report (the text after any sublabel prefix).
/// H1 decoding calls this for every H1 body; call it directly only on text
/// whose `- #M1B`-style prefix is already removed. Fields the report does not
/// carry are `None`.
///
/// ```
/// let r = sdrmm_aviation::acars::maintenance::parse(
///     "PLF 2 01DEC26 1151 QR A7-BIA QTR51F OTHH/EGPH\r\nFDE 34211500 A 1010 01DEC26\r\nEOR",
/// )
/// .unwrap();
/// assert_eq!(r.tail.as_deref(), Some("A7-BIA"));
/// assert_eq!(r.faults[0].ata_chapter.as_deref(), Some("34"));
/// assert_eq!(r.engine, None);
/// ```
pub fn parse(text: &str) -> Option<MaintenanceReport> {
    let unwrapped;
    let text = if text.contains("#DFB") || text.contains("#CFB") {
        unwrapped = text.replace("#DFB", "").replace("#CFB", "");
        unwrapped.as_str()
    } else {
        text
    };
    let b = text.as_bytes();
    match b.first()? {
        b'P' if text.starts_with("PAGE ") => parse_mdc(text),
        b'M' if text.starts_with("MDC REPORT:") => parse_mdc(text),
        b'M' if text.starts_with("MPF") => parse_post_flight(text),
        b'P' if text.starts_with("PLF ") => parse_plf(text),
        b'P' if text.starts_with("PNM") => parse_ual_pneumatic(text),
        b'F' if text.starts_with("FDE") => parse_fde(text),
        b'B' | b'A' if text.starts_with("B03A") || text.starts_with("APM ") => parse_apm(text),
        b'A' if text.starts_with("ACMF") || text.starts_with("APM_REPORT") => parse_acmf(text),
        b'A' if text.starts_with("ACM") => parse_boeing_acms(text),
        b'A' if text.starts_with("A38")
            && text.as_bytes().get(3).is_some_and(u8::is_ascii_digit) =>
        {
            parse_a380(text).or_else(|| parse_airbus(text))
        }
        b'A' if text.starts_with("A3") => parse_airbus(text),
        b'A' | b'B'
            if text.starts_with("A53A")
                || text.starts_with("A86B")
                || text.starts_with("B31B")
                || text.starts_with("B43C") =>
        {
            parse_boeing_ahm(text)
        }
        b'C' if text.starts_with("CRZN") => parse_cruise(text),
        b'S' if text.starts_with("SB01") => parse_sb01(text),
        b'A' if airbus_slashed(text).is_some() => parse_airbus_slashed(text),
        b'<' if text.starts_with("<701>") => parse_engine_701(text),
        b'<' => parse_engine_report(text).or_else(|| parse_doors_page(text)),
        b'S' => parse_named_acms(text).or_else(|| parse_737_acms(text)),
        b'A' | b'E' if text.starts_with("AHM") || text.starts_with("EB") => parse_named_acms(text),
        b'B' if text.starts_with("B07B") => parse_737_acms(text),
        b'F' if text.starts_with("FAUTO") => parse_737_acms(text),
        b'R' => parse_wrapped(text).or_else(|| parse_a220(text)),
        b'M' if text.starts_with("MM") => parse_embraer_mm(text),
        b'O' if text.starts_with("OP ") => parse_fuel_report(text),
        b'/' if text.starts_with("/ILNGE7X.") => parse_ge(text),
        b'/' => parse_downlink(text),
        b'H' if text.starts_with("HYD") => parse_ual_hydraulic(text),
        b'2' if text.starts_with("239") => parse_delta_239(text)
            .or_else(|| parse_wrapped(text))
            .or_else(|| parse_mdc(text)),
        b'C' if text.starts_with("CFG") => parse_cfg(text),
        b'A' if text.starts_with("APU START REPORT") => parse_apu_start(text),
        b'0'..=b'9' => parse_wrapped(text)
            .or_else(|| parse_swa(text))
            .or_else(|| parse_mdc(text)),
        _ => None,
    }
}

mod airbus;
mod airline;
mod boeing;
mod mdc;
mod post_flight;
mod round6;
#[cfg(test)]
mod tests;
mod text;
