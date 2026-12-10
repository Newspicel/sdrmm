//! The ATN upper layers (ULCS, ICAO Doc 9705 SV IV and Doc 9880 Part IV) between COTP and the
//! ATN-B1 applications. Ported from xng (MIT, Kevin Elliott and the xng contributors).
//!
//! COTP user data whose first octet has bit 8 set is an X.225 short-form SPDU, then one X.226
//! presentation octet (unaligned PER), then an ACSE-apdu. Otherwise session and presentation
//! use the null encoding and the data is X.226 Fully-encoded-data: presentation context 1
//! carries an ACSE-apdu, 3 the application PDU itself; data that is neither is read as a bare
//! ACSE-apdu, as CPDLC aborts in COTP DR TPDUs are.
//!
//! The ACSE user-information is an EXTERNAL whose `arbitrary` BIT STRING is the application
//! PDU. An AARQ's calling AE-qualifier names the application (22 CPDLC, 1 CM, 0 ADS-C);
//! otherwise each is tried in the direction the frame was sent. Every structure must use its
//! whole buffer, which keeps one application's PDU from being read as another's. The decoded
//! trees are kept (`acse_asn1`, `app_asn1`); `acse` and `app` summarise them.

use serde_json::{Value, json};

use super::per::{choice, decode_complete, value_bytes};
use super::summary::{acse_summary, application_summary};

/// ICAO application types (AE-qualifier form 2).
const APP_ADS: i64 = 0;
const APP_CM: i64 = 1;
const APP_CPDLC: i64 = 22;
/// The presentation octet's low bits for unaligned PER (X.226 Amd 1).
const UNALIGNED_PER: u8 = 2;

/// The keys [`parse`] may set on a COTP node.
pub const KEYS: &[&str] = &[
    "session",
    "acse",
    "acse_asn1",
    "presentation_context",
    "app",
    "app_asn1",
    "app_undecoded_len",
    "app_undecoded",
    "acse_undecoded_len",
];

/// Decodes COTP user data through session, presentation and ACSE. `air` is true when the
/// aircraft sent it, false for a ground station and `None` when unknown, which tries both
/// directions. The object holds any of `session`, `acse`, `presentation_context` and
/// `app`; `None` when the data is none of these.
pub fn parse(user: &[u8], air: Option<bool>) -> Option<Value> {
    let first = *user.first()?;
    if first & 0x80 != 0 {
        return parse_spdu(user, air);
    }
    parse_fully_encoded_data(user, air).or_else(|| parse_acse(user, air))
}

fn spdu_name(id: u8) -> Option<&'static str> {
    Some(match id {
        0xE8 => "Short Connect",
        0xF0 => "Short Accept",
        0xD8 => "Short Accept Continue",
        0xE0 => "Short Refuse",
        0xA0 => "Short Refuse Continue",
        _ => return None,
    })
}

/// An X.225 short-form SPDU, its X.226 PPDU octet and the ACSE-apdu after them. The ATN uses
/// no SPDU parameters, so the p-bit must be clear.
fn parse_spdu(b: &[u8], air: Option<bool>) -> Option<Value> {
    let head = *b.first()?;
    let id = head & 0xF8;
    let name = spdu_name(id)?;
    if head & 0x04 != 0 {
        return None;
    }
    let mut session = json!({ "spdu_id": id, "spdu_type": name });
    if id == 0xE0 {
        let special = head & 0x03;
        session["refusal"] = json!(if special & 1 != 0 {
            "persistent"
        } else {
            "transient"
        });
        session["transport_connection"] = json!(if special & 2 != 0 {
            "release"
        } else {
            "retain"
        });
    }
    let mut out = json!({ "session": session });
    let Some(&ppdu) = b.get(1) else {
        return Some(out);
    };
    if ppdu & 0x03 != UNALIGNED_PER {
        return None;
    }
    if let Some(acse) = b.get(2..).filter(|a| !a.is_empty()) {
        if let Some(Value::Object(m)) = parse_acse(acse, air) {
            for (k, v) in m {
                out[k] = v;
            }
        } else {
            out["acse_undecoded_len"] = json!(acse.len());
            out["app_undecoded"] = json!(hex(acse));
        }
    }
    Some(out)
}

/// X.226 Fully-encoded-data, the null session and presentation encoding. An application PDU
/// that does not decode leaves the data to the bare ACSE-apdu attempt.
fn parse_fully_encoded_data(b: &[u8], air: Option<bool>) -> Option<Value> {
    let fed = decode_complete("Fully-encoded-data", b)?;
    let pdv = &fed[0];
    let (alt, bits) = choice(&pdv["presentation-data-values"])?;
    if alt != "arbitrary" {
        return None;
    }
    let data = value_bytes(bits)?;
    match pdv["presentation-context-identifier"].as_i64()? {
        1 => {
            let mut v = parse_acse(&data, air)?;
            v["presentation_context"] = json!(1);
            Some(v)
        }
        3 => {
            let mut v = json!({ "presentation_context": 3 });
            put_app(&mut v, &data, air, &Hints::default());
            v.get("app").is_some().then_some(v)
        }
        _ => None,
    }
}

/// What the ACSE around an application PDU says of it.
#[derive(Default)]
struct Hints<'a> {
    ae_qualifier: Option<i64>,
    acse: Option<&'a str>,
}

/// An ACSE-apdu (ACSE-1, ULCS profile) and the application PDU in its user-information.
fn parse_acse(b: &[u8], air: Option<bool>) -> Option<Value> {
    let tree = decode_complete("ACSE-apdu", b)?;
    let (kind, apdu) = choice(&tree)?;
    let mut out = json!({ "acse": acse_summary(kind, apdu), "acse_asn1": tree.clone() });
    let ae_qualifier = (kind == "aarq")
        .then(|| {
            apdu.get("calling-AE-qualifier")?
                .get("ae-qualifier-form2")?
                .as_i64()
        })
        .flatten();
    let Some(info) = apdu.get("user-information") else {
        return Some(out);
    };
    let Some(("arbitrary", bits)) = choice(&info[0]["encoding"]) else {
        return Some(out);
    };
    if let Some(data) = value_bytes(bits) {
        let hints = Hints {
            ae_qualifier,
            acse: Some(kind),
        };
        put_app(&mut out, &data, air, &hints);
    }
    Some(out)
}

/// Decodes an application PDU into `out`: `app_asn1` and `app` when it is one, else the
/// undecoded octets.
fn put_app(out: &mut Value, data: &[u8], air: Option<bool>, hints: &Hints) {
    let directions: &[bool] = match air {
        Some(true) => &[true],
        Some(false) => &[false],
        None => &[true, false],
    };
    for &downlink in directions {
        if let Some(app) = application(data, downlink, hints) {
            out["app"] = application_summary(&app, data, downlink);
            out["app_asn1"] = json!({ "key": app.key, "type": app.ty, "value": app.value });
            return;
        }
    }
    out["app_undecoded_len"] = json!(data.len());
    out["app_undecoded"] = json!(hex(data));
}

/// An application PDU as decoded: its feed key, ASN.1 type and value. The value is `None` for
/// a CPDLC start or send without a message.
pub struct Application {
    pub key: &'static str,
    pub ty: String,
    pub value: Option<Value>,
}

/// The application PDU in an `arbitrary` BIT STRING: CPDLC, then CM, then ADS-C v2.
fn application(data: &[u8], downlink: bool, hints: &Hints) -> Option<Application> {
    let wants = |app: i64| hints.ae_qualifier.is_none_or(|q| q == app);
    if wants(APP_CPDLC)
        && let Some((ty, value)) = cpdlc(data, downlink, hints.acse)
    {
        return Some(Application {
            key: "cpdlc",
            ty,
            value,
        });
    }
    if wants(APP_CM) {
        let ty = if downlink {
            "CMAircraftMessage"
        } else {
            "CMGroundMessage"
        };
        if let Some(v) = decode_complete(ty, data) {
            return Some(Application {
                key: "context_mgmt",
                ty: ty.into(),
                value: Some(v),
            });
        }
    }
    if wants(APP_ADS)
        && let Some((ty, v)) = adsc(data, downlink)
    {
        return Some(Application {
            key: "adsc_v2",
            ty,
            value: Some(v),
        });
    }
    None
}

/// The protected CPDLC PDU type of a direction and the ATC message type it carries.
pub fn cpdlc_types(downlink: bool) -> (&'static str, &'static str) {
    if downlink {
        ("ProtectedAircraftPDUs", "ATCDownlinkMessage")
    } else {
        ("ProtectedGroundPDUs", "ATCUplinkMessage")
    }
}

/// CPDLC (Doc 9880 Part I). Aborts appear in ABRT APDUs only; elsewhere the bits are more
/// likely another application, a CM contact response say.
fn cpdlc(data: &[u8], downlink: bool, acse: Option<&str>) -> Option<(String, Option<Value>)> {
    let (outer, inner) = cpdlc_types(downlink);
    let pdus = decode_complete(outer, data)?;
    let (alt, v) = choice(&pdus)?;
    let msg = match (alt, downlink) {
        ("startdown", true) => &v["startDownlinkMessage"],
        ("send", _) | ("startup", false) => v,
        ("abortUser" | "abortProvider", _) => {
            return acse
                .is_none_or(|k| k == "abrt")
                .then(|| (outer.to_string(), Some(pdus.clone())));
        }
        _ => return None,
    };
    match msg.get("protectedMessage") {
        None => Some((inner.into(), None)),
        Some(bits) => {
            let m = decode_complete(inner, &value_bytes(bits)?)?;
            Some((inner.into(), Some(m)))
        }
    }
}

/// The ADS message type a v2 ADS PDU carries, and where.
fn adsc_inner<'a>(alt: &str, v: &'a Value) -> Option<(&'static str, &'a Value)> {
    Some(match alt {
        "aDS-report-PDU" => ("ADSReport", &v["ic-report"]["aDSMessage"]),
        "aDS-accepted-PDU" => ("ADSAccept", &v["ic-report"]["aDSMessage"]),
        "aDS-rejected-PDU" => ("ADSReject", &v["ic-reject"]["aDSMessage"]),
        "aDS-ncn-PDU" => ("ADSNonCompliance", &v["ic-ncn"]["aDSMessage"]),
        "aDS-positive-acknowledgement-PDU" => (
            "ADSPositiveAcknowledgement",
            &v["ic-positive-ack"]["aDSPositiveAck"],
        ),
        "aDS-contract-PDU" => (
            "ADSRequestContract",
            &v["ic-contract-request"]["aDSMessage"],
        ),
        _ => return None,
    })
}

/// ADS-C v2 (Doc 9880 Part I). Reports, acknowledgements and contract requests carry the ADS
/// message as a BIT STRING, decoded in a second pass; the other PDUs are returned whole.
fn adsc(data: &[u8], downlink: bool) -> Option<(String, Value)> {
    let (outer, key) = if downlink {
        ("ADSAircraftPDUs", "adsAircraftPdu")
    } else {
        ("ADSGroundPDUs", "adsGroundPdu")
    };
    let pdus = decode_complete(outer, data)?;
    let (alt, v) = choice(&pdus[key])?;
    if let Some((inner, msg)) = adsc_inner(alt, v) {
        let m = decode_complete(inner, &value_bytes(msg)?)?;
        return Some((inner.into(), m));
    }
    let whole = matches!(
        alt,
        "aDS-cancel-positive-acknowledgement-PDU"
            | "aDS-cancel-negative-acknowledgement-PDU"
            | "aDS-cancel-all-contracts-PDU"
            | "aDS-cancel-contract-PDU"
            | "aDS-provider-abort-PDU"
            | "aDS-user-abort-PDU"
    );
    whole.then(|| (outer.into(), pdus.clone()))
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpdlc::atn::{BitWriter, build_downlink_wilco_for_test, fully_encoded};

    /// A CM logon request: flight GAF159 and the long TSAP, the other optionals absent.
    fn cm_logon_request() -> (Vec<u8>, usize) {
        let mut b = BitWriter::default();
        b.push(0, 1).push(0, 2).push(0, 6).push(4, 3);
        for c in b"GAF159" {
            b.push(u64::from(*c), 7);
        }
        b.bytes(&[0x41, 0x47, 0x41, 0x46, 0x00]);
        b.push(1, 1).bytes(&[0x3F, 0x44, 0x7A]);
        b.push(1, 1)
            .bytes(&[0, 0, 0x41, 0x43, 0x52, 0x30, 0x30, 0x31, 1, 1, 1]);
        let n = b.len();
        (b.octets(), n)
    }

    fn oid_bytes(arcs: &[u64]) -> Vec<u8> {
        let mut out = vec![(arcs[0] * 40 + arcs[1]) as u8];
        for &a in &arcs[2..] {
            let mut tmp = vec![(a & 0x7F) as u8];
            let mut v = a >> 7;
            while v > 0 {
                tmp.push(((v & 0x7F) as u8) | 0x80);
                v >>= 7;
            }
            tmp.reverse();
            out.extend(tmp);
        }
        out
    }

    #[test]
    fn short_connect_carries_aarq_with_cm_logon() {
        let (cm, cm_bits) = cm_logon_request();
        let mut b = BitWriter::default();
        b.push(0, 1).push(0, 3).push(0, 1);
        b.push(0b000001100000001, 15);
        b.push(0, 1).push(4, 7).bytes(&[0x2B, 27, 3, 1]);
        let arcs = oid_bytes(&[1, 3, 27, 1, 4146298, 0]);
        b.push(0, 1)
            .push(0, 1)
            .push(0, 1)
            .push(arcs.len() as u64, 7)
            .bytes(&arcs);
        b.push(0, 1).push(0, 1).push(0, 1).push(1, 7).bytes(&[1]);
        b.push(0, 1).push(0, 3).push(2, 2).bit_string(&cm, cm_bits);
        let mut frame = vec![0xE8, 0x02];
        frame.extend(b.octets());
        let v = parse(&frame, Some(true)).expect("ULCS");
        assert_eq!(v["session"]["spdu_type"], "Short Connect");
        assert_eq!(v["acse"]["pdu"], "aarq");
        assert_eq!(
            v["acse"]["application_context_name"],
            json!([1, 3, 27, 3, 1])
        );
        assert_eq!(
            v["acse"]["calling_ap_title"],
            json!([1, 3, 27, 1, 4146298, 0])
        );
        assert_eq!(v["acse"]["calling_ae_qualifier"], 1);
        assert_eq!(v["app"]["application"], "CM");
        assert_eq!(v["app"]["pdu"], "logon-request");
        assert_eq!(v["app"]["flight_id"], "GAF159");
    }

    #[test]
    fn short_refuse_with_aare_reject() {
        let mut b = BitWriter::default();
        b.push(0, 1).push(1, 3).push(0, 1).push(0, 11);
        b.push(0, 1).push(4, 7).bytes(&[0x2B, 27, 3, 1]);
        b.push(0, 1).push(1, 2);
        b.push(0, 1).push(0, 1).push(1, 4);
        let mut frame = vec![0xE0 | 0x02, 0x02];
        frame.extend(b.octets());
        let v = parse(&frame, Some(false)).expect("ULCS");
        assert_eq!(v["session"]["spdu_type"], "Short Refuse");
        assert_eq!(v["session"]["refusal"], "transient");
        assert_eq!(v["session"]["transport_connection"], "release");
        assert_eq!(v["acse"]["result_text"], "reject (permanent)");
        assert_eq!(v["acse"]["source_diagnostic"]["text"], "no-reason-given");
        assert!(v.get("app").is_none());
    }

    #[test]
    fn fully_encoded_data_carries_cpdlc() {
        let v = parse(&fully_encoded(&build_downlink_wilco_for_test()), Some(true)).expect("ULCS");
        assert_eq!(v["presentation_context"], 3);
        assert_eq!(v["app"]["application"], "CPDLC");
        assert_eq!(v["app"]["pdu"], "send");
        assert_eq!(v["app"]["message"]["elements"][0]["element"], "dM0NULL");
        assert_eq!(v["app_asn1"]["type"], "ATCDownlinkMessage");
    }

    #[test]
    fn an_unknown_direction_tries_both() {
        let v = parse(&fully_encoded(&build_downlink_wilco_for_test()), None).expect("ULCS");
        assert_eq!(v["app"]["direction"], "downlink");
    }

    #[test]
    fn bare_abrt_carries_cpdlc_user_abort() {
        let mut app = BitWriter::default();
        app.push(0, 1).push(0, 2).push(0, 1).push(0, 4);
        let n = app.len();
        let mut b = BitWriter::default();
        b.push(0, 1).push(4, 3).push(0, 1).push(0b11, 2);
        b.push(0, 1).push(0, 1);
        b.push(0, 1).push(0, 3);
        b.push(0, 1)
            .push(0, 3)
            .push(2, 2)
            .bit_string(&app.octets(), n);
        let v = parse(&b.octets(), Some(true)).expect("ULCS");
        assert_eq!(v["acse"]["pdu"], "abrt");
        assert_eq!(v["acse"]["abort_source"], "acse-service-user");
        assert_eq!(v["acse"]["abort_diagnostic"], "no-reason-given");
        assert_eq!(v["app"]["pdu"], "abort-user");
    }

    #[test]
    fn spdu_with_parameters_is_rejected() {
        assert!(parse(&[0xEC, 0x02, 0x00], None).is_none());
    }

    #[test]
    fn data_that_is_no_application_stays_undecoded() {
        let v = parse(&fully_encoded(&[0xFF, 0xFF, 0xFF]), Some(true));
        assert!(v.is_none_or(|v| v.get("app").is_none()));
    }
}
