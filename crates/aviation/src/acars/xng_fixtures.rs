//! xng's shared fixtures (MIT, Kevin Elliott and the xng contributors; acars-decoder-typescript
//! and the Airframes event digger read the same files), checked against what they expect and
//! against xng's own decode of each text.

use serde_json::Value;

use super::{
    AcarsApp, AppDecode,
    adsc::{self, AdscMessage, AdscTag, BasicReport, ReportKind},
    decode, miam, position,
    xng_equivalence::assert_decode_matches,
};

fn cases(json: &str) -> Vec<Value> {
    let doc: Value = serde_json::from_str(json).unwrap();
    match doc {
        Value::Array(cases) => cases,
        doc => doc["cases"].as_array().unwrap().clone(),
    }
}

fn adsc_cases() -> Vec<Value> {
    cases(include_str!("fixtures/adsc-fixtures.json"))
}

fn miam_cases() -> Vec<Value> {
    cases(include_str!("fixtures/miam-fixtures.json"))
}

fn position_cases() -> Vec<Value> {
    cases(include_str!("fixtures/position-round4-fixtures.json"))
}

fn qseries_cases() -> Vec<Value> {
    cases(include_str!("fixtures/qseries-fixtures.json"))
}

fn short_ops_doc() -> Value {
    serde_json::from_str(include_str!("fixtures/short-label-ops-fixtures.json")).unwrap()
}

fn str_of<'a>(case: &'a Value, key: &str) -> &'a str {
    case[key].as_str().unwrap()
}

/// JSON equality with room for the last bits of a double.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            (x.as_f64().unwrap() - y.as_f64().unwrap()).abs() < 1e-9
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(v, w)| same(v, w))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w)))
        }
        _ => a == b,
    }
}

fn adsc(label: &str, text: &str, downlink: bool) -> AdscMessage {
    match decode(label, text, downlink).app {
        Some(AcarsApp::Adsc { message, .. }) => message,
        other => panic!("{text}: not ADS-C: {other:?}"),
    }
}

#[test]
fn adsc_matches_shared_fixtures() {
    let mut failures = Vec::new();
    for case in adsc_cases() {
        let (label, text) = (str_of(&case, "label"), str_of(&case, "text"));
        let expected = &case["expected"];
        let downlink = expected["downlink"].as_bool().unwrap();
        assert_decode_matches(label, text, downlink);
        let Some(AcarsApp::Adsc { envelope, message }) = decode(label, text, downlink).app else {
            failures.push(format!("{text}: not decoded as ADS-C"));
            continue;
        };
        let got = serde_json::json!({
            "downlink": downlink,
            "crc_ok": envelope.crc_ok,
            "err": message.err,
            "tags": serde_json::to_value(&message.tags).unwrap(),
        });
        if !same(&got, expected) {
            failures.push(format!("{text}:\n  expected {expected}\n  got      {got}"));
        }
        assert!(message.summary().is_some(), "{text}");
        assert!(!message.items().is_empty(), "{text}");
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn adsc_reads_like_the_typescript_plugin() {
    let report = adsc(
        "B6",
        "/CCUCAYA.ADSB-17889071440C9BC0888C9E9B41F17150501AE1888CA04AD0C156070E758200D1453F9BAB548CA0073148261B77808CA000E69A8D840000F6999A740001037B49E561189913F4161",
        true,
    );
    let summary = report.summary().unwrap();
    assert!(
        summary.starts_with("ADS-C Periodic Report EVA095 28.481 N, 78.053 E 35996 ft at 44:29"),
        "{summary}"
    );
    assert!(
        summary.contains("GS 432.5 kt TRK 297 M0.847 wind 295/56 -53°C"),
        "{summary}"
    );
    let labels: Vec<String> = report.items().into_iter().map(|(l, _)| l).collect();
    for l in [
        "Periodic Report",
        "Flight ID",
        "Predicted Route",
        "Earth Reference",
        "Air Reference",
        "Meteo",
        "Fixed Projected Intent",
        "ICAO Address",
    ] {
        assert!(labels.iter().any(|x| x == l), "missing {l} in {labels:?}");
    }

    let contracts = adsc(
        "A6",
        "/OAKODYA.ADS.N391HA07000BC80C000D010E0110000F011500010801140A28F071",
        false,
    );
    let periodic = "contract 0: every 9 min 36 s, predicted route every report, earth reference every report, air reference every report";
    assert_eq!(
        contracts.items(),
        vec![
            ("Periodic Contract Request".to_owned(), periodic.to_owned()),
            (
                "Event Contract Request".to_owned(),
                "contract 1: waypoint changes, lateral deviation over 5 nm".to_owned()
            ),
        ]
    );
    assert_eq!(
        contracts.summary().unwrap(),
        format!("ADS-C Periodic Contract Request: {periodic}")
    );

    let demand = adsc("A6", "/MGQCAYA.ADS.A6-EBY072E0B000E010F015CE2\r\n", false);
    assert_eq!(
        demand.items().last().unwrap(),
        &(
            "Demand Contract Request".to_owned(),
            "contract 46: one report now, earth reference every report, air reference every report"
                .to_owned()
        )
    );

    let noncompliance = adsc("B6", "/BNECAYA.ADS.VH-QPK0504030E013010800F400000", true);
    assert_eq!(
        noncompliance.items().last().unwrap().1,
        "contract 4: earth reference parameter 3 unavailable, meteo not recognized, air reference unavailable"
    );

    let dis = adsc("B6", "/YULE2YA.DIS.N858NW80E659", true);
    assert_eq!(
        dis.summary().unwrap(),
        "ADS-C Disconnect: normal disconnect"
    );

    let partial = adsc("B6", "/BNECAYA.ADS.VH-QPK036CEE01020000", true);
    assert!(partial.err);
    assert_eq!(
        partial.summary().unwrap(),
        "ADS-C Contract Acknowledged: contract 108 (partial)"
    );

    assert_eq!(adsc::past_hour(1506.875), "25:06.875 past the hour");
    assert_eq!(adsc::past_hour(2669.0), "44:29 past the hour");
}

#[test]
fn an_adsc_summary_stays_within_its_report() {
    let report = |lat| {
        AdscTag::Report(BasicReport {
            kind: ReportKind::Basic,
            lat,
            lon: 0.0,
            alt_ft: 30000,
            timestamp_s: 60.0,
            accuracy: 7,
            nav_redundancy_ok: true,
            tcas_ok: true,
        })
    };
    let earth = |ground_speed_kt| AdscTag::EarthRef {
        true_track_valid: false,
        true_track_deg: 0.0,
        ground_speed_kt,
        vert_speed_fpm: 0,
    };
    let m = AdscMessage {
        tags: vec![report(1.0), earth(100.0), report(2.0), earth(200.0)],
        err: false,
    };
    let s = m.summary().unwrap();
    assert!(s.ends_with("GS 100 kt"), "{s}");
    assert_eq!(m.items().len(), 4);
}

fn single_transfer(text: &str) -> Option<miam::CorePdu> {
    match miam::parse(text) {
        Some(miam::MiamFrame::SingleTransfer(p)) => Some(p),
        _ => None,
    }
}

fn opt(value: Option<String>) -> Value {
    value.map_or(Value::Null, Value::from)
}

#[test]
fn miam_frames_match_shared_fixtures() {
    for case in miam_cases() {
        let (name, text) = (str_of(&case, "name"), str_of(&case, "text"));
        let e = &case["expected"];
        assert_eq!(
            miam::parse(text).map(|f| serde_json::to_value(f).unwrap()),
            xng_acars::miam::parse(text).map(|f| serde_json::to_value(f).unwrap()),
            "{name}"
        );
        let Some(p) = single_transfer(text) else {
            assert_eq!(e["decoded"], false, "{name}: not decoded");
            continue;
        };
        assert_eq!(e["decoded"], true, "{name}");
        assert_eq!(Value::from(p.version), e["version"], "{name} version");
        assert_eq!(
            p.msg_num.map(Value::from),
            Some(e["msg_num"].clone()),
            "{name}"
        );
        assert_eq!(
            Value::from(p.compressed),
            e["compressed"],
            "{name} compressed"
        );
        assert_eq!(p.crc.map(Value::from), Some(e["crc"].clone()), "{name} crc");
        assert_eq!(
            p.crc_ok.map(Value::from),
            Some(e["crc_ok"].clone()),
            "{name}"
        );
        assert_eq!(Value::from(p.complete), e["complete"], "{name} complete");
        assert_eq!(opt(p.tail), e["tail"], "{name} tail");
        assert_eq!(opt(p.label), e["label"], "{name} label");
        assert_eq!(opt(p.sublabel), e["sublabel"], "{name} sublabel");
        assert_eq!(opt(p.text), e["inner_text"], "{name} text");
    }
}

fn inner_of(text: &str) -> Option<AppDecode> {
    match decode("MA", text, true).app {
        Some(AcarsApp::Miam { inner, .. }) => inner.map(|b| *b),
        _ => None,
    }
}

fn inner(name: &str) -> Option<AppDecode> {
    let case = miam_cases()
        .into_iter()
        .find(|c| c["name"] == name)
        .unwrap();
    inner_of(str_of(&case, "text"))
}

/// The message inside is decoded wherever xng decodes it, behind the same sublabel; what its
/// application layer reads is compared where both sides have the decoder.
#[test]
fn miam_inner_messages_decode_where_xng_decodes_them() {
    for case in miam_cases() {
        let (name, text) = (str_of(&case, "name"), str_of(&case, "text"));
        let ours = inner_of(text);
        let theirs = match xng_acars::decode("MA", text, true).app {
            Some(xng_acars::AcarsApp::Miam { inner, .. }) => inner,
            _ => None,
        };
        assert_eq!(ours.is_some(), theirs.is_some(), "{name}");
        if let (Some(ours), Some(theirs)) = (ours, theirs) {
            assert_eq!(ours.sublabel, theirs.sublabel, "{name}");
            assert_eq!(
                ours.oooi.map(|o| serde_json::to_value(o).unwrap()),
                theirs.oooi.map(|o| serde_json::to_value(o).unwrap()),
                "{name}"
            );
        }
    }
    assert_eq!(
        inner("v1_deflate_a350_rep216").unwrap().sublabel.as_deref(),
        Some("DF")
    );
    assert!(
        inner("v1_deflate_truncated").is_some(),
        "a cut frame reads up to its last block"
    );
    assert!(
        inner("v1_bad_crc").is_none(),
        "a failed CRC keeps the message out"
    );
    assert!(inner("v2_plain_label80").unwrap().app.is_none());
}

#[test]
fn positions_match_shared_fixtures() {
    let mut failures = Vec::new();
    for case in position_cases() {
        let (name, label, text) = (
            str_of(&case, "name"),
            str_of(&case, "label"),
            str_of(&case, "text"),
        );
        let lat = case["expected"]["latitude"].as_f64().unwrap();
        let lon = case["expected"]["longitude"].as_f64().unwrap();
        assert_eq!(
            position::decode(label, text),
            xng_acars::position::decode(label, text).map(|p| position::Position {
                latitude: p.latitude,
                longitude: p.longitude,
            }),
            "{name}"
        );
        match position::decode(label, text) {
            Some(p) if (p.latitude - lat).abs() < 1e-5 && (p.longitude - lon).abs() < 1e-5 => {}
            got => failures.push(format!("{name}: got {got:?}, want {lat}, {lon}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn other_texts_on_the_round4_labels_have_no_position() {
    for (label, text) in [
        ("17", "01ERDCXXX123 /080556ZSPDPANC 32959 300.5 -20.8"),
        ("18", "FRE01MRJCCRJTT08080554 O ANHD CK OLIVE"),
        ("41", "MSG01,080548,MESSAGE,V2 RELEASED FOR ZFW INCREASE"),
        ("2F", "HELLO"),
        ("38", "/AY0123/OFF01/081226/EFHK/EPKK//"),
        (
            "80",
            "3401 ETA 01HC/08 ENAL/ENGM .LN-XXX /ETA 0630/FOB 0350",
        ),
        ("16", "055918,21170,0655, 158,N 28.896 E 276.382"),
    ] {
        assert_eq!(position::decode(label, text), None, "{label} {text}");
    }
}

#[test]
fn qseries_reports_match_shared_fixtures() {
    let mut failures = Vec::new();
    for case in qseries_cases() {
        let (name, label, text) = (
            str_of(&case, "name"),
            str_of(&case, "label"),
            str_of(&case, "text"),
        );
        assert_decode_matches(label, text, true);
        let e = &case["expected"];
        let d = decode(label, text, true);
        let o = serde_json::to_value(d.oooi.clone().unwrap_or_default()).unwrap();
        let time_key = match label {
            "QP" => "gtout",
            "QQ" => "wloff",
            "QR" => "wlin",
            _ => "gtin",
        };
        for (want, got) in [
            (&e["departure"], &o["depa"]),
            (&e["arrival"], &o["dsta"]),
            (&e["time"], &o[time_key]),
        ] {
            if want != got {
                failures.push(format!("{name}: oooi expected {want} got {got}"));
            }
        }
        let Some(AcarsApp::QSeries(q)) = d.app else {
            failures.push(format!("{name}: no QSeries app"));
            continue;
        };
        let Some(r) = q.report else {
            failures.push(format!("{name}: no report"));
            continue;
        };
        let g = serde_json::to_value(&r).unwrap();
        for (fixture_key, key) in [
            ("fuel", "fuel"),
            ("station", "ops_station"),
            ("door_closed", "door_closed"),
            ("door_open", "door_open"),
            ("parking_brake", "parking_brake"),
            ("cargo_closed", "cargo_door_closed"),
            ("cargo_open", "cargo_door_open"),
            ("engine_start", "engine_start"),
            ("engine_stop", "engine_stop"),
            ("apu_minutes", "apu_minutes"),
            ("flight", "flight"),
        ] {
            if e[fixture_key] != g[key] {
                failures.push(format!(
                    "{name}: {key} expected {} got {}",
                    e[fixture_key], g[key]
                ));
            }
        }
        if str_of(e, "remaining") != r.remaining {
            failures.push(format!(
                "{name}: remaining expected {} got {:?}",
                e["remaining"], r.remaining
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn only_report_labels_carry_a_qseries_report() {
    for (label, text) in [
        ("Q0", ""),
        ("QQ", "KJFKKBOS1015\r\n001FE011015N40123W073456"),
    ] {
        assert_decode_matches(label, text, true);
        let Some(AcarsApp::QSeries(q)) = decode(label, text, true).app else {
            panic!("no QSeries for {label}")
        };
        assert!(q.report.is_none(), "{label}");
    }
}

#[test]
fn short_ops_match_shared_fixtures() {
    let mut failures = Vec::new();
    for case in short_ops_doc()["cases"].as_array().unwrap() {
        let (name, label, text) = (
            str_of(case, "name"),
            str_of(case, "label"),
            str_of(case, "text"),
        );
        assert_decode_matches(label, text, true);
        let want = &case["expected"];
        let Some(AcarsApp::ShortOps(r)) = decode(label, text, true).app else {
            failures.push(format!("{name}: not decoded"));
            continue;
        };
        let got = serde_json::to_value(&r).unwrap();
        for key in [
            "event",
            "time",
            "flight",
            "callsign",
            "departure",
            "arrival",
            "day",
            "door",
            "door_state",
            "text",
            "date",
        ] {
            let Some(w) = want.get(key) else { continue };
            let g = got.get(key).unwrap_or(&Value::Null);
            if g != w {
                failures.push(format!("{name}: {key} expected {w} got {g}"));
            }
        }
        let rem = got.get("remaining").and_then(Value::as_str).unwrap_or("");
        if rem != str_of(want, "remaining") {
            failures.push(format!(
                "{name}: remaining expected {} got {rem}",
                want["remaining"]
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn short_ops_rejects_are_not_decoded() {
    for reject in short_ops_doc()["rejects"].as_array().unwrap() {
        let (label, text) = (str_of(reject, "label"), str_of(reject, "text"));
        assert_decode_matches(label, text, true);
        let app = decode(label, text, true).app;
        assert!(
            !matches!(app, Some(AcarsApp::ShortOps(_))),
            "{}: {app:?}",
            reject["why"]
        );
    }
}

#[test]
fn short_reports_fill_the_oooi_fields() {
    let d = decode("24", "INN01YX4410/08080559KLGAKDSM055912 61", true);
    let o = d.oooi.unwrap();
    assert_eq!(o.gtin.as_deref(), Some("0559"));
    assert_eq!(o.dsta.as_deref(), Some("KDSM"));
}

#[test]
fn non_ascii_digits_are_no_door_time() {
    let d = decode(
        "4J",
        "08054J KLGA KDSM7 /FN 4410 /L1 DOOR OPEN 0\u{1D7D9}0000",
        true,
    );
    assert!(!matches!(d.app, Some(AcarsApp::ShortOps(ref r)) if r.event == Some("door")));
}

fn every_fixture_text() -> Vec<(String, String)> {
    let mut texts: Vec<(String, String)> = adsc_cases()
        .iter()
        .chain(&position_cases())
        .chain(&qseries_cases())
        .chain(short_ops_doc()["cases"].as_array().unwrap())
        .map(|c| (str_of(c, "label").to_owned(), str_of(c, "text").to_owned()))
        .collect();
    texts.extend(
        miam_cases()
            .iter()
            .map(|c| ("MA".to_owned(), str_of(c, "text").to_owned())),
    );
    texts
}

/// A character of several bytes anywhere in a text never breaks a reader.
#[test]
fn wide_characters_anywhere_never_panic() {
    for (label, text) in every_fixture_text() {
        let bounds: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
        for at in bounds {
            for wide in ["é", "\u{1D7D9}"] {
                let mut bent = text.clone();
                bent.insert_str(at, wide);
                for downlink in [true, false] {
                    let _ = decode(&label, &bent, downlink);
                }
                let _ = decode(
                    &label,
                    &text.replacen(text.get(at..=at).unwrap_or(""), wide, 1),
                    true,
                );
            }
        }
    }
}
