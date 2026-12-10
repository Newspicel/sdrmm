use serde_json::Value;

use super::*;
use crate::acars::{AcarsApp, decode};

fn fixtures() -> Vec<Value> {
    serde_json::from_str(include_str!("../fixtures/agm-uplink-fixtures.json")).unwrap()
}

fn json<T: Serialize>(v: &T) -> Value {
    serde_json::to_value(v).unwrap()
}

#[test]
fn parsers_match_shared_fixtures() {
    let mut failures = Vec::new();
    for f in fixtures() {
        let name = f["name"].as_str().unwrap();
        let text = f["text"].as_str().unwrap();
        let mut check = |what: &str, got: Value| {
            if got != f[what] {
                failures.push(format!("{name} {what}: expected {} got {got}", f[what]));
            }
        };
        if let Some(env) = parse_envelope(text) {
            check("agm", json(&env));
            check("atis", json(&parse_atis(&env.body)));
            check("pdc", json(&parse_pdc(&env.body)));
        } else {
            check("agm", Value::Null);
            let u = parse_undelivered_header(text).expect("undelivered");
            check("undelivered", json(&u));
            let env = fans_text::parse_envelope(&u.text).expect("TI2 envelope");
            assert_eq!(env.imi, "TI2");
            check("atis", json(&fans_text::parse_atis(&env.text)));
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
            json(&parse(text)),
            json(&xng_acars::agm_uplink::parse(text))
        );
        assert_eq!(
            json(&parse_undelivered(text)),
            json(&xng_acars::agm_uplink::parse_undelivered(text))
        );
        let ours = decode(label, text, false).app;
        let theirs = xng_acars::decode(label, text, false).app;
        if matches!(
            ours,
            Some(AcarsApp::AgmUplink(_) | AcarsApp::Undelivered(_))
        ) {
            assert_eq!(json(&ours), json(&theirs), "{text:?}");
            assert_eq!(
                ours.as_ref().and_then(crate::acars::summary),
                theirs.as_ref().and_then(xng_acars::summary)
            );
        }
    }
}

#[test]
fn decode_routes_c1_and_hx() {
    for f in fixtures() {
        let label = f["label"].as_str().unwrap();
        let text = f["text"].as_str().unwrap();
        let d = decode(label, text, false);
        let has_content = !f["atis"].is_null() || !f["pdc"].is_null();
        match (label, &d.app) {
            ("C1", Some(AcarsApp::AgmUplink(a))) => {
                assert!(has_content, "{}", f["name"]);
                assert_eq!(json(&a.pdc), f["pdc"]);
            }
            ("C1", app) => assert!(
                !has_content && !matches!(app, Some(AcarsApp::AgmUplink(_))),
                "{}",
                f["name"]
            ),
            ("HX", Some(AcarsApp::Undelivered(u))) => {
                assert_eq!(u.undelivered.label, "A9");
                assert!(
                    u.uplink
                        .summary()
                        .starts_with("D-ATIS ZSSS arrival T 0530Z")
                );
            }
            _ => panic!("{}: {:?}", f["name"], d.app),
        }
    }
}

#[test]
fn summaries() {
    let f = fixtures();
    let pdc = f
        .iter()
        .find(|x| x["name"] == "Qantas PDC on the dash line")
        .unwrap();
    let a = parse(pdc["text"].as_str().unwrap()).unwrap();
    assert_eq!(a.summary(), "PDC QF9968 YPPH->YANG AVNEX5 sq 7215");
    let atis = f
        .iter()
        .find(|x| {
            x["name"]
                .as_str()
                .unwrap()
                .starts_with("Qantas D-ATIS with")
        })
        .unwrap();
    let a = parse(atis["text"].as_str().unwrap()).unwrap();
    assert_eq!(a.summary(), "D-ATIS YPPH S 0532Z (SYDAXQF)");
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
    let texts: Vec<&str> = fixtures
        .iter()
        .map(|f| f["text"].as_str().unwrap())
        .collect();
    for text in mutations(&texts, 200) {
        let text = text.as_str();
        assert_eq!(
            json(&parse(text)),
            json(&xng_acars::agm_uplink::parse(text)),
            "{text:?}"
        );
        assert_eq!(
            json(&parse_undelivered(text)),
            json(&xng_acars::agm_uplink::parse_undelivered(text)),
            "{text:?}"
        );
        assert_eq!(
            json(&parse_pdc(text)),
            json(&xng_acars::agm_uplink::parse_pdc(text)),
            "pdc {text:?}"
        );
        assert_eq!(
            json(&parse_atis(text)),
            json(&xng_acars::agm_uplink::parse_atis(text)),
            "atis {text:?}"
        );
    }
}
