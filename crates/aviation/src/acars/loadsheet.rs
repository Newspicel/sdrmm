//! Weight and balance loadsheets sent over ACARS.
//!
//! Port of the Airframes reference parser (acars-decoder-typescript
//! `lib/utils/loadsheet.ts`); the rules and field names are shared with the
//! decoder, the event digger and the API, so keep them in step.
//!
//! Most airlines uplink the IATA AHM 517 "LOADSHEET" text, wrapped in their
//! own routing header and on many labels (RA, C1, 2A, 10, 3L, 3T, 22, ...):
//!
//! ```text
//! LOADSHEET FINAL 1359 EDNO1
//! AI160/21      21NOV26
//! LGW AMD VT-ALP   3/15
//! ZFW 214843 MAX 237682  L
//! TOF 73700
//! TOW 288543 MAX 312967
//! ...
//! ```
//!
//! Crews also acknowledge loadsheets ("LOADSHEET FINAL,EDNO 01,ACCEPT",
//! "LDSHT ACCEPT ACK") and request them ("LOADSHEET REQ"); those come back
//! with kind `acceptance` or `request`.
//!
//! Weights are whole numbers in the airline's unit (usually kg;
//! `weight_unit` is set only when the loadsheet says so). Airports are as
//! written (IATA on most loadsheets, ICAO on some).
//!
//! Ported from xng (MIT, Kevin Elliott and the xng contributors).

mod layout;

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LoadsheetKind {
    #[default]
    Loadsheet,
    Acceptance,
    Request,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LoadsheetStatus {
    Final,
    Prelim,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum WeightUnit {
    #[serde(rename = "KG")]
    Kg,
    #[serde(rename = "LB")]
    Lb,
}

/// Which maximum limits the load (the `L` marker on a weight line).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Limiting {
    Zfw,
    Tow,
    Law,
}

/// A decoded loadsheet, loadsheet acceptance or loadsheet request.
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct Loadsheet {
    pub kind: LoadsheetKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<LoadsheetStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edition: Option<u32>,
    /// Issue time as sent, HHMM.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flight_number: Option<String>,
    /// Day of month after the flight number (AI160/21).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flight_day: Option<u32>,
    /// Flight date, YYYY-MM-DD.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub departure: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arrival: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registration: Option<String>,
    /// Crew as sent, cockpit/cabin (3/15) or cockpit/extra/cabin.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crew: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aircraft_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weight_unit: Option<WeightUnit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zfw: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zfw_max: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tof: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tow: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tow_max: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tif: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub law: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub law_max: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limiting: Option<Limiting>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub underload: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dow: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doi: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bw: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bi: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dli: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub li_zfw: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub li_tow: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub li_law: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mac_zfw: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mac_tow: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mac_law: Option<f64>,
    /// Passengers by class or zone as sent (4/33/302).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pax_breakdown: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pax_total: Option<i64>,
    /// Infants (PAX 339 PLUS 3), already counted in `pax_total`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub infants: Option<i64>,
    /// Total on board, crew included.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tob: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notoc: Option<bool>,
}

impl Loadsheet {
    fn new(kind: LoadsheetKind) -> Self {
        Self {
            kind,
            ..Default::default()
        }
    }

    /// One-line summary for console output.
    pub fn summary(&self) -> String {
        let mut s = String::from(match self.kind {
            LoadsheetKind::Acceptance => "LOADSHEET ACCEPT",
            LoadsheetKind::Request => "LOADSHEET REQ",
            LoadsheetKind::Loadsheet => "LOADSHEET",
        });
        match self.status {
            Some(LoadsheetStatus::Final) => s.push_str(" final"),
            Some(LoadsheetStatus::Prelim) => s.push_str(" prelim"),
            None => {}
        }
        if let Some(e) = self.edition {
            s.push_str(&format!(" ed{e}"));
        }
        if let Some(f) = &self.flight_number {
            s.push_str(&format!(" {f}"));
        }
        if let (Some(d), Some(a)) = (&self.departure, &self.arrival) {
            s.push_str(&format!(" {d}->{a}"));
        }
        if let Some(r) = &self.registration {
            s.push_str(&format!(" {r}"));
        }
        if let Some(z) = self.zfw {
            s.push_str(&format!(" ZFW {z}"));
        }
        if let Some(t) = self.tow {
            s.push_str(&format!(" TOW {t}"));
        }
        if let Some(p) = self.pax_total {
            s.push_str(&format!(" PAX {p}"));
        }
        s
    }
}

#[derive(Clone, Copy)]
enum Index {
    Doi,
    Bi,
    Dli,
    LiZfw,
    LiTow,
    LiLaw,
    MacZfw,
    MacTow,
    MacLaw,
}

impl Index {
    fn slot(self, ls: &mut Loadsheet) -> &mut Option<f64> {
        match self {
            Self::Doi => &mut ls.doi,
            Self::Bi => &mut ls.bi,
            Self::Dli => &mut ls.dli,
            Self::LiZfw => &mut ls.li_zfw,
            Self::LiTow => &mut ls.li_tow,
            Self::LiLaw => &mut ls.li_law,
            Self::MacZfw => &mut ls.mac_zfw,
            Self::MacTow => &mut ls.mac_tow,
            Self::MacLaw => &mut ls.mac_law,
        }
    }
}

/// MACZFW 32.5, MAC ZFW: 30.58, LIZFW 33.0, DOI -28.7, DOI 5,61 (decimal
/// comma): each key as it is spelled.
const INDEX_KEYS: [(&[&str], Index); 9] = [
    (&["DOI"], Index::Doi),
    (&["BI"], Index::Bi),
    (&["DLI"], Index::Dli),
    (&["LI ZFW", "LIZFW"], Index::LiZfw),
    (&["LI TOW", "LITOW"], Index::LiTow),
    (&["LI LAW", "LILAW"], Index::LiLaw),
    (&["MAC ZFW", "MACZFW"], Index::MacZfw),
    (&["MAC TOW", "MACTOW"], Index::MacTow),
    (&["MAC LAW", "MACLAW"], Index::MacLaw),
];

/// Weight and index in columns (freighter layout):
///   DOW   184097   5,61
///   ZFW   272172  17,42 286600 Max
///   ZFW MAC 21,8
/// Read after `INDEX_KEYS`, only for fields still unset. The flag marks a weight before the
/// index.
const COLUMN_INDEX: [(&[&str], bool, Index); 7] = [
    (&["DOW"], true, Index::Doi),
    (&["ZFW"], true, Index::LiZfw),
    (&["TOW"], true, Index::LiTow),
    (&["LAW", "LDW", "LW"], true, Index::LiLaw),
    (&["ZFW MAC"], false, Index::MacZfw),
    (&["TOW MAC"], false, Index::MacTow),
    (
        &["LAW MAC", "LDW MAC", "LDG MAC", "LW MAC"],
        false,
        Index::MacLaw,
    ),
];

const LAW_KEYS: [&str; 4] = ["LAW", "LDW", "LGW", "LW"];

const MONTHS: [&str; 12] = [
    "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
];

/// Cheap check: could this text hold a loadsheet? Substring scans (plus the
/// LS header read, only when "LS" occurs, so "LS  PRELIM" with any
/// spacing passes) that cover every header word, plus LDSHT, which only
/// acceptances use.
pub fn may_be_loadsheet(text: &str) -> bool {
    text.contains("LOADSHEET")
        || text.contains("LOAD SHEET")
        || text.contains("L O A D S H E E T")
        || (text.contains("LS") && layout::has_ls_header(text))
        || text.contains("LDSHT")
}

fn clean_lines(text: &str) -> Vec<String> {
    text.replace('\r', "")
        .split('\n')
        .map(|l| {
            let l = l.replace('\t', " ");
            layout::strip_leading_junk(&l).trim_end().to_owned()
        })
        .collect()
}

fn flight_date(dd: &str, mon: &str, yy: &str) -> Option<String> {
    let m = MONTHS.iter().position(|&x| x == mon)?;
    let d: u32 = dd.parse().ok()?;
    if !(1..=31).contains(&d) {
        return None;
    }
    Some(format!("20{yy}-{:02}-{dd}", m + 1))
}

fn int<T: std::str::FromStr>(s: &str) -> Option<T> {
    s.parse().ok()
}

fn status_of(s: &str) -> LoadsheetStatus {
    if s == "FINAL" {
        LoadsheetStatus::Final
    } else {
        LoadsheetStatus::Prelim
    }
}

fn parse_header(ls: &mut Loadsheet, header: &str, next: &[&str]) {
    let first = next.first().copied().unwrap_or("");
    if let Some(s) = layout::status(header).or_else(|| layout::status(first)) {
        ls.status = Some(status_of(s));
    }
    let start = layout::header_word(header).unwrap_or(0);
    let rest = &header[start..];
    if let Some(e) = layout::edition(rest) {
        ls.edition = int(e);
    }
    let stripped = layout::without_editions(rest);
    let stripped = layout::without_dates(&stripped);
    for t in stripped.split_whitespace().skip(1) {
        if layout::is_time_token(t) && ls.time.is_none() {
            ls.time = Some(t[..4].to_owned());
        } else if layout::is_edition_token(t) && ls.edition.is_none() {
            ls.edition = int(t);
        }
    }
    if let Some(f) = layout::named_header(rest) {
        ls.flight_number = Some(f.to_owned());
    }
    if ls.edition.is_none()
        && let Some(e) = layout::final_number(first)
    {
        ls.edition = int(e);
    }
    if ls.edition.is_none()
        && let Some(e) = next.iter().take(3).find_map(|line| layout::edition(line))
    {
        ls.edition = int(e);
    }
}

fn parse_flight_line(ls: &mut Loadsheet, raw: &str) -> bool {
    let line = layout::strip_status_prefix(raw);
    let Some(m) = layout::flight_line(line) else {
        return false;
    };
    if !layout::has_flight_prefix(m.number) {
        return false;
    }
    if let Some([flight, departure, arrival, dd, mon, yy]) = layout::sector_line(line) {
        ls.flight_number = Some(flight.to_owned());
        ls.departure = Some(departure.to_owned());
        ls.arrival = Some(arrival.to_owned());
        if let Some(d) = flight_date(dd, mon, yy) {
            ls.date = Some(d);
        }
        return true;
    }
    if let Some((flight, registration)) = layout::registration_line(line) {
        ls.flight_number = Some(flight.to_owned());
        ls.registration = Some(registration.to_owned());
        return true;
    }
    let date = layout::date(line);
    if m.day.is_none() && date.is_none() {
        return false;
    }
    ls.flight_number = Some(m.number.to_owned());
    if let Some(d) = m.day {
        ls.flight_day = int(d);
    }
    if let Some(d) = date.and_then(|[dd, mon, yy]| flight_date(dd, mon, yy)) {
        ls.date = Some(d);
    }
    let rest = layout::without_dates(m.rest);
    let rest = layout::without_editions(&rest);
    let rest = rest.trim();
    if !rest.is_empty() {
        parse_route_line(ls, layout::strip_leading_date(rest));
    }
    true
}

fn parse_route_line(ls: &mut Loadsheet, line: &str) -> bool {
    let Some(r) = layout::route(line).or_else(|| layout::route_joined(line)) else {
        return false;
    };
    if layout::is_field_key(r.departure) && layout::is_field_key(r.arrival) {
        return false;
    }
    ls.departure = Some(r.departure.to_owned());
    ls.arrival = Some(r.arrival.to_owned());
    if let Some(reg) = r.registration {
        ls.registration = Some(reg.to_owned());
    }
    if let Some(c) = r.crew {
        ls.crew = Some(c.to_owned());
    }
    true
}

fn parse_weight(ls: &mut Loadsheet, line: &str, which: Limiting) {
    let (keys, value, max): (&[&str], _, _) = match which {
        Limiting::Zfw => (&["ZFW"], &mut ls.zfw, &mut ls.zfw_max),
        Limiting::Tow => (&["TOW"], &mut ls.tow, &mut ls.tow_max),
        Limiting::Law => (&LAW_KEYS, &mut ls.law, &mut ls.law_max),
    };
    if value.is_some() {
        return;
    }
    let Some((weight, end)) = layout::weight(line, keys) else {
        return;
    };
    *value = int(weight);
    if let Some(mx) = layout::max_before(line).or_else(|| layout::max_after(&line[end..])) {
        *max = int(mx);
    }
    if ls.limiting.is_none() && layout::limit_mark(line) {
        ls.limiting = Some(which);
    }
}

/// Long loadsheets are split over several messages, and the split can fall
/// inside a value ("TOW 2" for "TOW 288113"). A bare weight on the last line
/// is taken as cut when it is two or more digits shorter than a ZFW, TOW or
/// LAW already read (for those three keys), or when it has at most two
/// digits.
fn is_cut_weight(ls: &Loadsheet, line: &str) -> bool {
    let Some((key, digits)) = layout::cut_weight(line) else {
        return false;
    };
    let digits = digits.len();
    if digits <= 2 {
        return true;
    }
    if !matches!(key, "ZFW" | "TOW" | "LAW" | "LDW" | "LGW" | "LW") {
        return false;
    }
    [ls.zfw, ls.tow, ls.law]
        .into_iter()
        .flatten()
        .map(|v| v.to_string().len())
        .max()
        .is_some_and(|width| digits + 1 < width)
}

fn set_int<'a>(slot: &mut Option<i64>, read: impl FnOnce() -> Option<&'a str>) {
    if slot.is_none()
        && let Some(v) = read()
    {
        *slot = int(v);
    }
}

fn set_index(ls: &mut Loadsheet, idx: Index, read: impl FnOnce() -> Option<String>) {
    let slot = idx.slot(ls);
    if slot.is_none()
        && let Some(v) = read()
    {
        *slot = v.parse().ok();
    }
}

fn parse_body(ls: &mut Loadsheet, lines: &[String]) {
    let mut flight_seen = false;
    let mut route_seen = false;
    let mut since_flight = 0;
    let last = lines.iter().rposition(|l| !l.trim().is_empty());
    for (i, line) in lines.iter().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if Some(i) == last && is_cut_weight(ls, line) {
            continue;
        }
        if flight_seen {
            since_flight += 1;
        }
        if !flight_seen && i < 4 && parse_flight_line(ls, line) {
            flight_seen = true;
            route_seen = ls.departure.is_some();
            continue;
        }
        if flight_seen && !route_seen && since_flight <= 2 && parse_route_line(ls, line) {
            route_seen = true;
            continue;
        }
        parse_fields(ls, line);
    }
}

/// The fields a body line can carry anywhere in the loadsheet.
fn parse_fields(ls: &mut Loadsheet, line: &str) {
    if ls.departure.is_none()
        && let Some((departure, arrival)) = layout::flt_route(line)
    {
        ls.departure = Some(departure.to_owned());
        ls.arrival = Some(arrival.to_owned());
    }
    if ls.date.is_none()
        && let Some(d) = layout::dte(line)
    {
        ls.date = Some(d.to_owned());
    }
    parse_weight(ls, line, Limiting::Zfw);
    parse_weight(ls, line, Limiting::Tow);
    parse_weight(ls, line, Limiting::Law);
    set_int(&mut ls.tof, || {
        layout::keyed_amount(line, &["TOF", "TAKE OFF FUEL", "TAKEOFF FUEL"])
    });
    set_int(&mut ls.tif, || {
        layout::keyed_amount(line, &["TIF", "TF", "BO", "TRIP FUEL", "TRIP"])
    });
    set_int(&mut ls.underload, || layout::underload(line));
    set_int(&mut ls.dow, || layout::spaced_amount(line, "DOW", false));
    set_int(&mut ls.bw, || layout::spaced_amount(line, "BW", true));
    if ls.crew.is_none()
        && let Some(c) = layout::crew_line(line)
    {
        ls.crew = Some(c.to_owned());
    }
    set_int(&mut ls.tob, || layout::tob(line));
    if ls.aircraft_type.is_none()
        && let Some(t) = layout::aircraft_type(line)
    {
        ls.aircraft_type = Some(t.to_owned());
    }
    parse_pax(ls, line);
    for (keys, idx) in INDEX_KEYS {
        set_index(ls, idx, || {
            layout::index_value(line, keys).map(|v| v.replace(',', "."))
        });
    }
    for (keys, after_weight, idx) in COLUMN_INDEX {
        set_index(ls, idx, || {
            layout::column_index(line, keys, after_weight).map(|v| v.replace(',', "."))
        });
    }
    if ls.notoc.is_none()
        && let Some(n) = layout::notoc(line)
    {
        ls.notoc = Some(n == "YES");
    }
    if ls.weight_unit.is_none()
        && let Some(u) = layout::unit(line)
    {
        ls.weight_unit = Some(if u == "LB" {
            WeightUnit::Lb
        } else {
            WeightUnit::Kg
        });
    }
}

fn parse_pax(ls: &mut Loadsheet, line: &str) {
    if ls.pax_total.is_none()
        && let Some((breakdown, total)) = layout::pax_ttl(line)
    {
        ls.pax_breakdown = Some(breakdown.chars().filter(|c| !c.is_whitespace()).collect());
        ls.pax_total = int(total);
    }
    if ls.pax_total.is_none()
        && let Some((total, breakdown)) = layout::pax_total_first(line)
    {
        ls.pax_total = int(total);
        ls.pax_breakdown = Some(breakdown.to_owned());
    }
    set_int(&mut ls.infants, || layout::infants(line));
}

fn parse_acceptance(text: &str) -> Option<Loadsheet> {
    if let Some(c) = layout::accept_csv(text) {
        let mut ls = Loadsheet::new(LoadsheetKind::Acceptance);
        ls.status = Some(status_of(c.status));
        ls.edition = int(c.edition);
        ls.time = Some(c.time.to_owned());
        ls.departure = Some(c.departure.to_owned());
        ls.arrival = Some(c.arrival.to_owned());
        if let Some(f) = layout::accept_csv_flight(text) {
            ls.flight_number = Some(f.to_owned());
        }
        let d = c.date;
        ls.date = Some(format!("20{}-{}-{}", &d[4..6], &d[2..4], &d[0..2]));
        return Some(ls);
    }
    if layout::accept_words(text)
        || layout::ack_loadsheet(text)
        || layout::accept_commas(text)
        || layout::accept_of(text)
    {
        let mut ls = Loadsheet::new(LoadsheetKind::Acceptance);
        if let Some(s) = layout::status(text) {
            ls.status = Some(status_of(s));
        }
        if let Some(e) = layout::accept_edition(text) {
            ls.edition = int(e);
        }
        if let Some(f) = layout::accept_flight(text) {
            ls.flight_number = Some(f.to_owned());
        }
        if let Some([dd, mon, yy]) = layout::accept_for_date(text)
            && let Some(date) = flight_date(dd, mon, yy)
        {
            ls.date = Some(date);
        }
        if let Some((departure, arrival)) = layout::accept_sector(text) {
            ls.departure = Some(departure.to_owned());
            ls.arrival = Some(arrival.to_owned());
        }
        return Some(ls);
    }
    None
}

/// Parse a loadsheet, loadsheet acceptance or loadsheet request from ACARS
/// text. `None` when the text holds none of them.
pub fn parse(text: &str) -> Option<Loadsheet> {
    if text.is_empty() || !may_be_loadsheet(text) {
        return None;
    }
    let lines = clean_lines(text);

    let mut header_idx = None;
    for (i, line) in lines.iter().enumerate() {
        let line = line.trim();
        if layout::weight_start(line) {
            break;
        }
        if layout::header_word(line).is_some() && !layout::not_header(line) {
            header_idx = Some(i);
        }
    }

    if let Some(h) = header_idx {
        let mut ls = Loadsheet::new(LoadsheetKind::Loadsheet);
        let body = &lines[h + 1..];
        let next: Vec<&str> = body
            .iter()
            .map(String::as_str)
            .filter(|l| !l.trim().is_empty())
            .collect();
        parse_header(&mut ls, &lines[h], &next);
        parse_body(&mut ls, body);
        if ls.flight_number.is_some() || ls.zfw.is_some() || ls.tow.is_some() {
            return Some(ls);
        }
    }

    if let Some(ls) = parse_acceptance(text) {
        return Some(ls);
    }

    layout::request(text).map(|request| {
        let mut ls = Loadsheet::new(LoadsheetKind::Request);
        ls.departure = request.origin.map(str::to_owned);
        ls
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cheap_check() {
        assert!(may_be_loadsheet("LDSHT ACCEPT ACK"));
        assert!(!may_be_loadsheet("POSN43220W075123"));
        assert_eq!(parse("REQ POS"), None);
    }

    #[test]
    fn ahm517_final() {
        let ls = parse(
            "LOADSHEET FINAL 1359 EDNO1\nAI160/21      21NOV26\nLGW AMD VT-ALP   3/15\n\
             ZFW 214843 MAX 237682  L\nTOW 288543 MAX 312967\nPAX/4/33/302 TTL 342\nMACZFW   32.5",
        )
        .unwrap();
        assert_eq!(ls.kind, LoadsheetKind::Loadsheet);
        assert_eq!(ls.status, Some(LoadsheetStatus::Final));
        assert_eq!(ls.edition, Some(1));
        assert_eq!(ls.time.as_deref(), Some("1359"));
        assert_eq!(ls.flight_number.as_deref(), Some("AI160"));
        assert_eq!(ls.date.as_deref(), Some("2026-11-21"));
        assert_eq!(ls.registration.as_deref(), Some("VT-ALP"));
        assert_eq!(ls.zfw_max, Some(237682));
        assert_eq!(ls.limiting, Some(Limiting::Zfw));
        assert_eq!(ls.pax_total, Some(342));
        assert_eq!(ls.mac_zfw, Some(32.5));
    }

    #[test]
    fn non_ascii_digits_do_not_panic() {
        let ls =
            parse("LOADSHEET FINAL \u{0967}\u{0968}\u{0969}\u{096A}\nAI160/21 21NOV26\nZFW 123")
                .unwrap();
        assert_eq!(ls.time, None);
        let _ = parse(
            "QTR1,HKJK,OTHH,\u{0967}\u{0968}\u{0969}\u{096A}\u{0967}\u{0968},1401,LOADSHEET FINAL,EDNO 01,ACCEPT",
        );
    }

    #[test]
    fn tonne_decimals_skipped() {
        assert_eq!(
            parse("LOADSHEET FINAL 0900 EDNO2\nZFW 61.4 MAX 62.5\nTOW 70.2"),
            None
        );
    }
}
