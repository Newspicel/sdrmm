//! 146 ATN frames (CPDLC, CM, ADS-C v2 and ACSE over COTP, full and compressed CLNP, both
//! ways) with dumpvdl2 2.6.0's decode of each, from xng (MIT, Kevin Elliott and the xng
//! contributors). Values are random valid encodings, no real flight data. Each frame must
//! decode exactly as xng decodes it and mean what dumpvdl2 says it means.

use serde_json::Value;

use super::{AtnLink, Reassembly};
use crate::vdl2::avlc::{Control, parse_octets};

const FRAMES: &str = include_str!("atn_frames.hex");
const DUMPVDL2: &str = include_str!("atn_frames_dumpvdl2.jsonl");

fn octets(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex"))
        .collect()
}

fn same_json(a: &Value, b: &Value, path: &str, diffs: &mut Vec<String>) {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for k in x.keys().chain(y.keys()) {
                match (x.get(k), y.get(k)) {
                    (Some(p), Some(q)) => same_json(p, q, &format!("{path}/{k}"), diffs),
                    _ => diffs.push(format!("{path}/{k} missing on one side")),
                }
            }
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
            for (i, (p, q)) in x.iter().zip(y).enumerate() {
                same_json(p, q, &format!("{path}[{i}]"), diffs);
            }
        }
        (Value::Number(x), Value::Number(y)) => {
            if (x.as_f64().unwrap() - y.as_f64().unwrap()).abs() > 1e-6 {
                diffs.push(format!("{path}: {x} != {y}"));
            }
        }
        _ if a == b => {}
        _ => diffs.push(format!("{path}: {a} != {b}")),
    }
}

fn find_key<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    match v {
        Value::Object(m) => m
            .get(key)
            .or_else(|| m.values().find_map(|x| find_key(x, key))),
        Value::Array(a) => a.iter().find_map(|x| find_key(x, key)),
        _ => None,
    }
}

/// dumpvdl2's `{deg, min, sec, dir}` as decimal degrees.
fn degrees(v: &Value) -> Option<f64> {
    let d = v["deg"].as_f64()? + v["min"].as_f64()? / 60.0 + v["sec"].as_f64()? / 3600.0;
    Some(if matches!(v["dir"].as_str(), Some("south" | "west")) {
        -d
    } else {
        d
    })
}

fn ours(r: &mut Reassembly, raw: &[u8], now: f64) -> Value {
    let frame = parse_octets(raw).expect("AVLC frame");
    assert!(matches!(frame.control, Control::Info { .. }));
    r.decode_atn(&frame.info, &AtnLink::of(&frame), now)
        .expect("ATN")
}

/// The COTP object of a frame's ATN value, through X.25 when there is one.
fn cotp(atn: &Value) -> &Value {
    let network = atn.get("network").unwrap_or(atn);
    &network["cotp"]
}

#[derive(Default)]
struct Meant {
    positions: usize,
    elements: usize,
}

fn cpdlc_elements(i: usize, cpdlc: &Value, app: &Value) -> usize {
    let mut seen = 0;
    for key in ["atc_uplink_message", "atc_downlink_message"] {
        let Some(m) = find_key(cpdlc, key) else {
            continue;
        };
        assert_eq!(app["message"]["msg_id"], m["header"]["msg_id"], "frame {i}");
        let want: Vec<&str> = m["msg_data"]["msg_elements"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["msg_element"]["choice"].as_str())
            .collect();
        let got: Vec<&str> = app["message"]["elements"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["element"].as_str())
            .collect();
        assert_eq!(want, got, "frame {i}: elements");
        seen += got.len();
    }
    seen
}

fn adsc_position(i: usize, adsc: &Value, app: &Value) -> usize {
    let Some(pos) = find_key(adsc, "position").filter(|p| p.get("lat").is_some()) else {
        return 0;
    };
    let lat = degrees(&pos["lat"]).unwrap();
    let lon = degrees(&pos["lon"]).unwrap();
    let got_lat = app["lat"].as_f64().unwrap_or(f64::NAN);
    assert!(
        (got_lat - lat).abs() < 1e-4,
        "frame {i}: lat {pos} vs {app}"
    );
    assert!(
        (app["lon"].as_f64().unwrap() - lon).abs() < 1e-4,
        "frame {i}: lon"
    );
    1
}

/// What dumpvdl2 decoded above COTP, against ours: the application, the ACSE PDU, CPDLC
/// message ids and elements, ADS-C positions.
fn same_meaning(i: usize, want: &Value, cotp: &Value, meant: &mut Meant) {
    let app = &cotp["app"];
    let application = app["application"].as_str();
    if let Some(acse) = find_key(want, "acse_apdu") {
        assert_eq!(cotp["acse"]["pdu"], acse["choice"], "frame {i}: ACSE PDU");
    }
    if let Some(cpdlc) = find_key(want, "cpdlc") {
        assert_eq!(application, Some("CPDLC"), "frame {i}");
        meant.elements += cpdlc_elements(i, cpdlc, app);
    } else if find_key(want, "context_mgmt").is_some() {
        assert_eq!(application, Some("CM"), "frame {i}");
    } else if let Some(adsc) = find_key(want, "adsc_v2") {
        assert_eq!(application, Some("ADS-C"), "frame {i}");
        meant.positions += adsc_position(i, adsc, app);
    } else if find_key(want, "unknown_proto").is_some() {
        assert!(
            app.is_null(),
            "frame {i}: dumpvdl2 could not decode it, we say {app}"
        );
    }
}

#[test]
fn atn_frames_decode_as_xng_and_mean_what_dumpvdl2_says() {
    let mut r = Reassembly::new();
    let mut xng = xng_mode_vdl2::AvlcDecoder::new();
    let mut meant = Meant::default();
    let mut checked = 0;
    for (i, (line, want)) in FRAMES.lines().zip(DUMPVDL2.lines()).enumerate() {
        let raw = octets(line.split_whitespace().last().expect("octets"));
        let now = i as f64;
        let got = ours(&mut r, &raw, now);
        let theirs = xng
            .decode_octets(&raw, now)
            .and_then(|f| f.atn)
            .expect("xng ATN");
        let mut diffs = Vec::new();
        same_json(&theirs, &got, "", &mut diffs);
        assert!(diffs.is_empty(), "frame {i} ({line:.30}): {diffs:?}");
        let want: Value = serde_json::from_str(want).expect("dumpvdl2 JSON");
        let want_cotp = &want["vdl2"]["avlc"]["x25"]["clnp"]["cotp"];
        same_meaning(i, want_cotp, cotp(&got), &mut meant);
        checked += 1;
    }
    assert_eq!(checked, 146);
    assert!(meant.positions > 5 && meant.elements > 5);
}
