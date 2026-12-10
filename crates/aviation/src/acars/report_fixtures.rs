//! xng's shared report fixtures (maintenance round 6, loadsheets, weather observations) read
//! by our parsers, and every report parser held against xng's on them.

use serde_json::Value;

use super::{AcarsApp, decode, loadsheet, maintenance, military, wxobs};

const MAINTENANCE: &str = include_str!("fixtures/maintenance-round6-fixtures.json");
const LOADSHEET: &str = include_str!("fixtures/loadsheet-fixtures.json");
const WEATHER: &str = include_str!("fixtures/weather-obs-fixtures.json");
/// Texts from xng's report unit tests and `real_messages`.
const SAMPLES: &str = include_str!("fixtures/report-samples.json");

const REPORT_APPS: [&str; 4] = ["military", "loadsheet", "maintenance", "weather_obs"];

fn json<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap()
}

fn texts() -> Vec<(String, String)> {
    let doc: Value = serde_json::from_str(MAINTENANCE).unwrap();
    let maintenance = doc["cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| ("H1", &c["text"]));
    let loadsheets: Vec<Value> = serde_json::from_str(LOADSHEET).unwrap();
    let weather: Vec<Value> = serde_json::from_str(WEATHER).unwrap();
    let samples: Vec<Value> = serde_json::from_str(SAMPLES).unwrap();
    maintenance
        .chain(
            loadsheets
                .iter()
                .map(|f| (f["label"].as_str().unwrap(), &f["text"])),
        )
        .chain(
            weather
                .iter()
                .map(|f| (f["label"].as_str().unwrap_or("H1"), &f["text"])),
        )
        .chain(samples.iter().map(|t| ("H1", t)))
        .map(|(label, text)| (label.to_owned(), text.as_str().unwrap().to_owned()))
        .collect()
}

fn assert_parsers_match_xng(text: &str) {
    assert_eq!(
        json(&maintenance::parse(text)),
        json(&xng_acars::maintenance::parse(text)),
        "maintenance {text:?}"
    );
    assert_eq!(
        json(&maintenance::parse_mdc_continuation(text)),
        json(&xng_acars::maintenance::parse_mdc_continuation(text)),
        "mdc continuation {text:?}"
    );
    assert_eq!(
        json(&maintenance::parse_ei_command(text)),
        json(&xng_acars::maintenance::parse_ei_command(text)),
        "ei command {text:?}"
    );
    assert_eq!(
        json(&military::parse(text)),
        json(&xng_acars::military::parse(text)),
        "military {text:?}"
    );
    assert_eq!(
        loadsheet::may_be_loadsheet(text),
        xng_acars::loadsheet::may_be_loadsheet(text),
        "may be loadsheet {text:?}"
    );
    assert_eq!(
        json(&loadsheet::parse(text)),
        json(&xng_acars::loadsheet::parse(text)),
        "loadsheet {text:?}"
    );
    assert_eq!(
        wxobs::airbus_wx02(text),
        xng_acars::wxobs::airbus_wx02(text),
        "wx02 {text:?}"
    );
    assert_eq!(
        json(&wxobs::parse(text)),
        json(&xng_acars::wxobs::parse(text)),
        "wxobs {text:?}"
    );
}

#[test]
fn report_parsers_match_xng_on_every_fixture() {
    for (_, text) in texts() {
        assert_parsers_match_xng(&text);
    }
}

#[test]
fn report_parsers_match_xng_on_cut_texts() {
    for (_, text) in texts() {
        for (i, _) in text.char_indices().step_by(7) {
            assert_parsers_match_xng(&text[..i]);
            assert_parsers_match_xng(&text[i..]);
        }
    }
}

/// Pieces the mutation test splices in: separators, digits of other scripts, marks and the
/// words the layouts key on, so each hand-written reader meets its edge cases.
const MUTATIONS: [&str; 40] = [
    " ", "  ", "\n", "\r", "\r\n", "\t", "0", "00", "1", "9", "/", "-", ".", ",", ":", "A", "L",
    "M", "N", "S", "W", "Z", "_", "\u{0660}", "\u{0967}", "\u{FF11}", "\u{0301}", "\u{00B2}",
    "\u{00E9}", "\u{00A0}", "\u{3000}", "ED", "EDNO", "MAX", "Op. Max", "/ORIG ", "FINAL", "REQ",
    "ACCEPT", "TTL",
];

struct Lcg(u64);

impl Lcg {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % n.max(1)
    }
}

fn mutate(text: &str, rng: &mut Lcg) -> String {
    let mut out = text.to_owned();
    for _ in 0..=rng.below(3) {
        let bounds: Vec<usize> = out
            .char_indices()
            .map(|(i, _)| i)
            .chain([out.len()])
            .collect();
        let at = bounds[rng.below(bounds.len())];
        let piece = MUTATIONS[rng.below(MUTATIONS.len())];
        match rng.below(3) {
            0 => out.insert_str(at, piece),
            1 => {
                let end = out[at..].chars().next().map_or(at, |c| at + c.len_utf8());
                out.replace_range(at..end, piece);
            }
            _ => {
                let end = out[at..].chars().next().map_or(at, |c| at + c.len_utf8());
                out.replace_range(at..end, "");
            }
        }
    }
    out
}

fn assert_loadsheet_and_weather_match_xng(text: &str) {
    assert_eq!(
        json(&loadsheet::parse(text)),
        json(&xng_acars::loadsheet::parse(text)),
        "loadsheet {text:?}"
    );
    assert_eq!(
        json(&wxobs::parse(text)),
        json(&xng_acars::wxobs::parse(text)),
        "wxobs {text:?}"
    );
}

#[test]
fn loadsheet_and_weather_match_xng_on_mutated_texts() {
    let mut rng = Lcg(0x10ad_5eed_0b5e_77ed);
    for (_, text) in texts() {
        for _ in 0..40 {
            assert_loadsheet_and_weather_match_xng(&mutate(&text, &mut rng));
        }
    }
}

#[test]
fn loadsheet_and_weather_edge_cases_match_xng() {
    let cases = [
        "LOADSHEET REQ /ORIG AAA\n/ORIG BBB\r\n/ORIG CCCC X\n/ORIG DDD",
        "LOADSHEET REQ x/ORIG AAA /ORIG BBBB\nnone",
        "LDSHT REQUEST\n\n/ORIG\nKLAX",
        "LOAD SHEET REQEST /ORIG AAA",
        "LOADSHEET FINAL ED00\nAI160/21 21NOV26\nZFW 1234",
        "LOADSHEET FINAL EDN0 1200\nAI160/2 01JAN25 LGWAMD VT-ALP 3/15/123\nZFW 99",
        "LOADSHEET FINAL EDNO 07Z\nEDNO H040098-KO/002\nZFW 9",
        "LOADSHEET FINAL\nFINAL002 X\nAB12C/7 LGW-AMD G-ABCDEFG 12/3\nTOW 12 Op.  MAX 5",
        "LOADSHEET 0900\nQR274/21NOV26 DOH-AMS\nZFW ACTUAL: 214843 312967 op. max\nTOW 288543 17,42 Max",
        "LOADSHEET\nXY1/09\nAMD/LGW\nLAW 1234 MAX1300 L\nDOI 5,61,2 BI -3.5. LIZFW 33. MAC TOW: 30,58\n",
        "LOADSHEET\nXY1/09\nDOW 184097 5,61\nZFW MAC 21,8\nLDG MAC: 22.5\nPAX/ 4/ 33 /302 TTL 342\nPAX 255 145/96/9/5\nPAX 3 PLUS 2",
        "LOADSHEET\nXY1/09\nCREW 3/15/123\nTOB 342.\nTYPE B77W-ER\nNOTOC:YESX NOTOC NO\nUOM/ KILO\nUNDLD 12 BW12\nTAKEOFF FUEL 73700\nTRIP FUEL: 66100",
        "LOADSHEET\nXY1/09\nFLT KJFK-0EGLL\nDTE 2026-11-21\nZFW 2",
        "LOADSHEET ACCEPT FOR QR274/21NOV26 AMS-DOH\nFLIGHT NUMBER: QR274X\nEDN0\nLOADSHEET ID: PRELIM07",
        "ACCEPTANCE OF THE FINAL LOADSHEET\nSECTOR: YPPH/OMDBX\rAMS-DOH\n",
        "LOADSHEET FINAL,EDNO 01,ACCEPT\r\nAMS/DOH",
        "QTR1,HKJK,OTHH,211126,1401,LOADSHEET FINAL,EDNO 01,ACCEPT",
        "LOADSHEET 12 ACKNOW LOADSHEET1",
        "WEATHER/POSITION REPORT AID:.N801XX GMT:1422 SAT:+05 ALT:-370",
        "WEATHER/POSITION REPORT AID:N8-01XXXX GMT:14:2259 SAT:-54.25 SAT:4 ALT: 123456 ALT:12",
        "TRP KSEA KLAX\n/A1234567 rest\n/A12 123456 47.1 -122.3 350 1234.5 450 1 2 3\n0 0 -50 1 1",
        "TRP KSEA KLAX\n 47.1234-122.12341234567890123412.3456.789 12.34-96.33 1234-5 7x\n",
        "PO60000123456 412YSSYYBBN0812213011 04 2.1-21.6 214500.712 70212' '''1CLMB7 19 0 0 0 0S 3301.2E15210.4",
        "PO60000123456412YSSYYBBN08122130110004 2.1-21.6 21450.712 7021 1CRZ12DESC9 S 301.2E 1210.4",
        "A3B710KLAXKPAEN39459W11951708063000483400M054237080G0009\r\n-054M0123456",
        "A3M701LAX SEA N39459W11951700483400M054237080G0009",
        "/WX02EN08KATLKBOS  34012 08401214071503 0602700410",
    ];
    for text in cases {
        assert_loadsheet_and_weather_match_xng(text);
    }
}

fn app_name(app: &Value) -> &str {
    app.get("app").and_then(Value::as_str).unwrap_or_default()
}

#[test]
fn decode_reports_like_xng() {
    for (label, text) in texts() {
        for downlink in [true, false] {
            let ours = json(&decode(&label, &text, downlink).app);
            let theirs = json(&xng_acars::decode(&label, &text, downlink).app);
            if REPORT_APPS.contains(&app_name(&ours)) || REPORT_APPS.contains(&app_name(&theirs)) {
                assert_eq!(ours, theirs, "decode {label} {text:?} downlink={downlink}");
            }
        }
    }
}

fn maintenance_fixtures() -> Vec<Value> {
    let doc: Value = serde_json::from_str(MAINTENANCE).unwrap();
    doc["cases"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["ports"].as_array().unwrap().iter().any(|p| p == "xng"))
        .cloned()
        .collect()
}

fn close_maintenance(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            (x.as_f64().unwrap() - y.as_f64().unwrap()).abs() < 1e-6
        }
        _ => a == b,
    }
}

#[test]
fn maintenance_parser_matches_shared_fixtures() {
    let mut failures = Vec::new();
    for f in maintenance_fixtures() {
        let name = f["name"].as_str().unwrap();
        let got = maintenance::parse(f["text"].as_str().unwrap());
        let want = &f["expect"];
        if want.is_null() {
            if got.is_some() {
                failures.push(format!("{name}: expected no report, got {got:?}"));
            }
            continue;
        }
        let Some(r) = got else {
            failures.push(format!("{name}: not decoded"));
            continue;
        };
        let g = serde_json::to_value(&r).unwrap();
        for (key, w) in want.as_object().unwrap() {
            let mut v = g.get(key).cloned().unwrap_or(Value::Null);
            if key == "time" {
                v = v
                    .as_str()
                    .map_or(Value::Null, |s| Value::from(s.replace(':', "")));
            }
            if key == "apu" {
                for (k, x) in w.as_object().unwrap() {
                    let y = v.get(k).cloned().unwrap_or(Value::Null);
                    if !close_maintenance(&y, x) {
                        failures.push(format!("{name} apu.{k}: expected {x} got {y}"));
                    }
                }
                continue;
            }
            if !close_maintenance(&v, w) {
                failures.push(format!("{name} {key}: expected {w} got {v}"));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} difference(s):\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn decode_emits_maintenance_app_on_h1() {
    for f in maintenance_fixtures() {
        if f["expect"].is_null() {
            continue;
        }
        let d = decode("H1", f["text"].as_str().unwrap(), true);
        assert!(
            matches!(d.app, Some(AcarsApp::Maintenance(_))),
            "{}: {:?}",
            f["name"],
            d.app
        );
    }
}

fn fixture_text(name: &str) -> String {
    let doc: Value = serde_json::from_str(MAINTENANCE).unwrap();
    doc["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .unwrap()["text"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn doors_page_year_bad_clock_and_title_only() {
    let r = maintenance::parse(&fixture_text("emirates_doors_page")).unwrap();
    assert_eq!((r.year, r.month, r.day), (Some(2026), Some(12), Some(8)));
    let bad = "<REP512B PRECESION PILOT REPORT - DOORS PAGE>\r\nDATE:99-99-26\r\n\
               L1 DOOR OPEN   :08,25:12:30 ..,..:..:..\r\nL1 DOOR CLOSED :08,05:40:02\r\n";
    let r = maintenance::parse(bad).unwrap();
    assert_eq!(r.doors.len(), 1);
    assert_eq!(r.doors[0].state, "closed");
    assert_eq!((r.year, r.month, r.day), (None, None, None));
    let title_only = "<REP100 SOMETHING DOOR PAGE>\r\nTHIS BODY IS NOT DOOR TIMES 12345";
    assert!(maintenance::parse(title_only).is_none_or(|r| r.family != "door_report"));
}

#[test]
fn datafuel_altitude_window() {
    let r = maintenance::parse("OP DATAFUEL\r\n0558 99999 2.15 0.7").unwrap();
    assert_eq!(r.time.as_deref(), Some("05:58:00"));
    assert_eq!(r.altitude_ft, None);
}

#[test]
fn qantas_apu_with_bare_cr() {
    let text = fixture_text("qantas_r86_apu_usage").replace("\r\n", "\r");
    let r = maintenance::parse(&text).unwrap();
    assert_eq!(r.tail.as_deref(), Some("VH-XQA"));
    assert_eq!(r.timestamp, Some(1796709549));
    assert_eq!(r.apu.unwrap().hours, Some(22042));
}

#[test]
fn a220_position_only_on_r715() {
    let text = fixture_text("a220_r001").replace(",40050,00", ",38.8533,-77.0425");
    let r = maintenance::parse(&text).unwrap();
    assert_eq!(r.latitude, None);
}

#[test]
fn embraer_mm_rejects_bad_day_and_null_island() {
    let feb = maintenance::parse("MM1200000231ACB\r\n05065502 361 13\r\n");
    assert!(feb.is_none_or(|r| r.family != "embraer_mm"));
    let zero =
        maintenance::parse("MM05584612080000.000000/0.000000\r\n055641152102 13\r\n").unwrap();
    assert_eq!(zero.latitude, None);
}

#[test]
fn wrapped_c1_with_bare_cr() {
    let text = fixture_text("a330_r02_no_digit_line").replace("\r\n", "\r");
    let lf = maintenance::parse(&fixture_text("a330_r02_no_digit_line")).unwrap();
    let cr = maintenance::parse(&text).unwrap();
    assert!(lf.tail.is_some());
    assert_eq!(
        (cr.tail, cr.timestamp, cr.departure),
        (lf.tail, lf.timestamp, lf.departure)
    );
}

fn loadsheet_fixtures() -> Vec<Value> {
    serde_json::from_str(LOADSHEET).unwrap()
}

/// Compare JSON numerically, so 33 (JS) equals 33.0 (f64 in Rust).
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w)))
        }
        _ => a == b,
    }
}

#[test]
fn loadsheet_parser_matches_shared_fixtures() {
    let mut failures = Vec::new();
    for f in loadsheet_fixtures() {
        let got = serde_json::to_value(loadsheet::parse(f["text"].as_str().unwrap())).unwrap();
        if !same(&got, &f["expected"]) {
            failures.push(format!(
                "{} ({}):\n  expected {}\n  got      {}",
                f["id"], f["description"], f["expected"], got
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} fixture(s) differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn decode_emits_loadsheet_app_on_any_label() {
    for f in loadsheet_fixtures() {
        let label = f["label"].as_str().unwrap();
        let d = decode(label, f["text"].as_str().unwrap(), false);
        let is_ls = matches!(d.app, Some(AcarsApp::Loadsheet(_)));
        assert_eq!(
            is_ls,
            !f["expected"].is_null(),
            "{} label {label}: {:?}",
            f["id"],
            d.app
        );
        if is_ls {
            let v = serde_json::to_value(&d.app).unwrap();
            assert_eq!(v["app"], "loadsheet");
            assert_eq!(v["kind"], f["expected"]["kind"]);
        }
    }
}

fn weather_fixtures() -> Vec<Value> {
    serde_json::from_str(WEATHER).unwrap()
}

fn close_weather(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            (x.as_f64().unwrap() - y.as_f64().unwrap()).abs() < 1e-5
        }
        _ => a == b,
    }
}

#[test]
fn weather_parser_matches_shared_fixtures() {
    let mut failures = Vec::new();
    for (i, f) in weather_fixtures().iter().enumerate() {
        let text = f["text"].as_str().unwrap();
        let got = wxobs::parse(text);
        let want = &f["expect"];
        match (got, want.is_null()) {
            (None, true) => {}
            (Some(r), false) => {
                let g = serde_json::to_value(&r).unwrap();
                for key in ["tail", "flight", "departure", "arrival"] {
                    if !close_weather(&g[key], &want[key]) {
                        failures.push(format!("#{i} {key}: expected {} got {}", want[key], g[key]));
                    }
                }
                let (go, wo) = (
                    g["observations"].as_array().unwrap(),
                    want["observations"].as_array().unwrap(),
                );
                if go.len() != wo.len() {
                    failures.push(format!(
                        "#{i}: {} observations, expected {}",
                        go.len(),
                        wo.len()
                    ));
                    continue;
                }
                for (j, (a, b)) in go.iter().zip(wo).enumerate() {
                    let (a, b) = (a.as_object().unwrap(), b.as_object().unwrap());
                    let keys: std::collections::BTreeSet<_> = a.keys().chain(b.keys()).collect();
                    for k in keys {
                        let (x, y) = (
                            a.get(k).unwrap_or(&Value::Null),
                            b.get(k).unwrap_or(&Value::Null),
                        );
                        if !close_weather(x, y) {
                            failures.push(format!("#{i} obs {j} {k}: expected {y} got {x}"));
                        }
                    }
                }
            }
            (got, _) => failures.push(format!("#{i}: expected {want}, got {got:?}")),
        }
    }
    assert!(
        failures.is_empty(),
        "{} difference(s):\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn decode_emits_weather_app_on_h1() {
    for f in weather_fixtures() {
        let d = decode("H1", f["text"].as_str().unwrap(), true);
        let is_wx = matches!(d.app, Some(AcarsApp::WeatherObs(_)));
        assert_eq!(is_wx, !f["expect"].is_null(), "{}: {:?}", f["text"], d.app);
    }
}
