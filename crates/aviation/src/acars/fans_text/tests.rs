use serde_json::{Value, json};

use super::*;
use crate::acars::{AcarsApp, decode};

fn fixtures() -> Vec<Value> {
    serde_json::from_str(include_str!("../fixtures/fans-text-fixtures.json")).unwrap()
}

/// JSON compared numerically, so 56 equals 56.0; the fixture's last digit may read one ulp off.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => match (x.as_f64(), y.as_f64()) {
            (Some(x), Some(y)) => (x - y).abs() <= 1e-12 * x.abs().max(1.0),
            _ => false,
        },
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w)))
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(v, w)| same(v, w))
        }
        _ => a == b,
    }
}

fn to_json<T: Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap()
}

#[test]
fn parsers_match_shared_fixtures() {
    let mut failures = Vec::new();
    for (i, f) in fixtures().iter().enumerate() {
        let text = f["text"].as_str().unwrap();
        let env = parse_envelope(text).expect("envelope");
        let mut got_env = to_json(&env);
        got_env.as_object_mut().unwrap().remove("prefix");
        if !same(&got_env, &f["envelope"]) {
            failures.push(format!(
                "{i} envelope: expected {} got {got_env}",
                f["envelope"]
            ));
        }
        let (key, got) = if f.get("atis").is_some() {
            ("atis", to_json(&parse_atis(&env.text)))
        } else if f.get("afn").is_some() {
            ("afn", to_json(&parse_afn(&env.text)))
        } else {
            ("clearance", to_json(&parse_clearance(&env.text)))
        };
        if !same(&got, &f[key]) {
            failures.push(format!("{i} {key}: expected {} got {got}", f[key]));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn fixtures_parse_and_decode_like_xng() {
    for f in fixtures() {
        let label = f["label"].as_str().unwrap();
        let text = f["text"].as_str().unwrap();
        assert_eq!(
            to_json(&parse_envelope(text)),
            to_json(&xng_acars::fans_text::parse_envelope(text)),
            "{text:?}"
        );
        assert_eq!(
            to_json(&parse(text)),
            to_json(&xng_acars::fans_text::parse(text)),
            "{text:?}"
        );
        for downlink in [true, false] {
            assert_eq!(
                to_json(&decode(label, text, downlink).app),
                to_json(&xng_acars::decode(label, text, downlink).app),
                "{label} {text:?}"
            );
        }
    }
}

#[test]
fn decode_emits_fans_text_app() {
    for f in fixtures() {
        let label = f["label"].as_str().unwrap();
        let d = decode(label, f["text"].as_str().unwrap(), true);
        assert!(
            matches!(d.app, Some(AcarsApp::FansText(_))),
            "label {label}: {:?}",
            d.app
        );
        let v = to_json(&d.app);
        assert_eq!(v["app"], "fans_text");
        assert_eq!(v["gs_addr"], f["envelope"]["ground_address"]);
    }
}

#[test]
fn a_jaero_line_break_is_given_back_as_the_one_the_crc_covered() {
    let signed = "TI2/KJFK ATIS A\r\nWIND CALM";
    let crc = format!("{:04X}", crc16_genibus(signed.as_bytes()));
    let jaero = format!("/NYCDLYA.{}{crc}", signed.replace("\r\n", "\n\t"));
    let env = parse_envelope(&jaero).expect("envelope");
    assert!(env.crc_ok);
    assert_eq!(env.text, "KJFK ATIS A\r\nWIND CALM");
    assert_eq!(
        to_json(&env),
        to_json(&xng_acars::fans_text::parse_envelope(&jaero))
    );
}

#[test]
fn bare_oceanic_clearance_acknowledgement() {
    let d = decode(
        "B2",
        "/PIKCLYA.CLA 1359 261201 EGGX CLRNCE 045\rXXX9MC CLRD TO KBNA VIA RESNO\rNAT C\rRESNO 56N020W 57N030W 5630N040W 55N050W LOMSI\rFM RESNO/1506 MNTN F360 M084\rEND OF MESSAGE",
        true,
    );
    let v = to_json(&d.app);
    assert_eq!(v["app"], "fans_text");
    assert_eq!(v["gs_addr"], "PIKCLYA");
    assert!(v.get("imi").is_none());
    assert_eq!(v["clearance"]["message_type"], "CLA");
    assert_eq!(v["clearance"]["track"], "C");
    assert_eq!(v["clearance"]["mach"], "0.84");
    assert_eq!(
        v["clearance"]["route"],
        json!("RESNO 56N020W 57N030W 5630N040W 55N050W LOMSI")
    );
}

#[test]
fn b3_requests_are_not_fans_text() {
    let d = decode(
        "B3",
        "/CYWG.DC1/RCD 024\r\nXXX110-CYWG-GATE 12-CYOW\r\nATIS O\r\n-TYP/CRJ9912E",
        true,
    );
    assert!(!matches!(d.app, Some(AcarsApp::FansText(_))));
}

#[test]
fn an_impossible_date_or_position_is_left_out() {
    assert_eq!(fans_timestamp("1200", "250231"), None);
    assert_eq!(
        fans_timestamp("2359", "240229").as_deref(),
        Some("2024-02-29T23:59:00Z")
    );
    assert!(afn_position("N91000E000000").is_none());
    assert!(afn_position("N45605W073300").is_none());
    assert!(afn_position("N45305W07330").is_none());
    let p = afn_position("N45305W073300").expect("position");
    assert!((p.latitude - 45.5083).abs() < 1e-3 && (p.longitude + 73.5).abs() < 1e-3);
}

/// Fixture texts with a few characters changed, cut or doubled, from an alphabet the layouts
/// care about, so every reader meets near misses.
fn mutations(texts: &[&str], rounds: usize) -> Vec<String> {
    const ALPHABET: &[u8] = b" \r\n\t/.-:#_a0123456789ABCDEFGLMNPRSTWZ";
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut next = move |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % n as u64) as usize
    };
    let mut out = Vec::new();
    for text in texts {
        for _ in 0..rounds {
            let mut b = text.as_bytes().to_vec();
            for _ in 0..=next(3) {
                let at = next(b.len() + 1);
                match next(4) {
                    0 if at < b.len() => {
                        b.remove(at);
                    }
                    1 => b.insert(at, ALPHABET[next(ALPHABET.len())]),
                    2 if at < b.len() => b[at] = ALPHABET[next(ALPHABET.len())],
                    _ => b.truncate(at),
                }
            }
            out.extend(String::from_utf8(b).ok());
        }
    }
    out
}

#[test]
fn near_misses_read_like_xng() {
    let fixtures = fixtures();
    let mut texts: Vec<&str> = fixtures
        .iter()
        .map(|f| f["text"].as_str().unwrap())
        .collect();
    texts.push(
        "/PIKCLYA.CLA 1359 261201 EGGX CLRNCE 045\rXXX9MC CLRD TO KBNA VIA RESNO\rNAT C\rRESNO 56N020W 57N030W 5630N040W 55N050W LOMSI\rFM RESNO/1506 MNTN F360 M084\rEND OF MESSAGE",
    );
    for text in mutations(&texts, 200) {
        let text = text.as_str();
        assert_eq!(
            to_json(&parse(text)),
            to_json(&xng_acars::fans_text::parse(text)),
            "{text:?}"
        );
        let body = text.split_once('/').map_or(text, |(_, b)| b);
        for t in [text, body] {
            assert_eq!(
                to_json(&parse_atis(t)),
                to_json(&xng_acars::fans_text::parse_atis(t)),
                "atis {t:?}"
            );
            assert_eq!(
                to_json(&parse_afn(t)),
                to_json(&xng_acars::fans_text::parse_afn(t)),
                "afn {t:?}"
            );
            assert_eq!(
                to_json(&parse_clearance(t)),
                to_json(&xng_acars::fans_text::parse_clearance(t)),
                "clearance {t:?}"
            );
        }
    }
}
