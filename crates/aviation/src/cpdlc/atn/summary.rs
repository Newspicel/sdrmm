//! Short summaries of the ATN application and ACSE trees: the fields an operator reads. Ported
//! from xng (MIT, Kevin Elliott and the xng contributors).

use serde_json::{Value, json};

use super::per::{choice, decode_complete, value_bytes};
use super::text;
use super::ulcs::{Application, cpdlc_types};

/// The `app` summary of a decoded application PDU.
pub fn application_summary(app: &Application, data: &[u8], downlink: bool) -> Value {
    let value = app.value.as_ref();
    match app.key {
        "cpdlc" => cpdlc_summary(&app.ty, value, data, downlink),
        "context_mgmt" => value.map_or_else(
            || json!({ "application": "CM", "type": app.ty }),
            cm_summary,
        ),
        "adsc_v2" => value.map_or_else(
            || json!({ "application": app.key, "type": app.ty }),
            |v| adsc_summary(&app.ty, v),
        ),
        _ => json!({ "application": app.key, "type": app.ty }),
    }
}

/// CPDLC: the PDU (start, send, forward, aborts), abort reasons and the ATC message with the
/// text of its elements.
fn cpdlc_summary(ty: &str, value: Option<&Value>, data: &[u8], downlink: bool) -> Value {
    let mut out = json!({
        "application": "CPDLC",
        "version": "ATN-B1",
        "direction": if downlink { "downlink" } else { "uplink" },
    });
    let pdus = decode_complete(cpdlc_types(downlink).0, data);
    let Some((alt, v)) = pdus.as_ref().and_then(choice) else {
        out["type"] = json!(ty);
        return out;
    };
    out["pdu"] = json!(match alt {
        "abortUser" => "abort-user",
        "abortProvider" => "abort-provider",
        "forwardresponse" => "forward-response",
        other => other,
    });
    match alt {
        "abortUser" | "abortProvider" | "forwardresponse" => out["reason"] = v.clone(),
        "startdown" => out["mode"] = v.get("mode").cloned().unwrap_or(json!("cpdlc")),
        "forward" => out["forward"] = forward(v),
        _ => {}
    }
    if let Some(m) = value.filter(|_| matches!(ty, "ATCUplinkMessage" | "ATCDownlinkMessage")) {
        out["message"] = text::message(m, downlink);
    }
    out
}

/// A forwarded CPDLC message: the aircraft, when, and the message it carries.
fn forward(v: &Value) -> Value {
    let h = &v["forwardHeader"];
    let mut fwd = json!({
        "aircraft_id": h["aircraftID"],
        "aircraft_address": h["aircraftAddress"]["hex"],
    });
    if let Some(ts) = text::timestamp(&h["dateTime"]) {
        fwd["timestamp"] = json!(ts);
    }
    if let Some((dir, bits)) = choice(&v["forwardMessage"]) {
        let carried_down = dir == "downElementIDs";
        fwd["carried_direction"] = json!(if carried_down { "downlink" } else { "uplink" });
        let inner = if carried_down {
            "ATCDownlinkMessageData"
        } else {
            "ATCUplinkMessageData"
        };
        if let Some(d) = value_bytes(bits).and_then(|b| decode_complete(inner, &b))
            && let (Value::Object(m), Some(o)) =
                (text::message_data(&d, carried_down), fwd.as_object_mut())
        {
            o.extend(m);
        }
    }
    fwd
}

fn cm_pdu(alt: &str) -> &str {
    match alt {
        "cmLogonRequest" => "logon-request",
        "cmLogonResponse" => "logon-response",
        "cmUpdate" => "update",
        "cmContactRequest" => "contact-request",
        "cmContactResponse" => "contact-response",
        "cmForwardRequest" => "forward-request",
        "cmForwardResponse" => "forward-response",
        "cmAbortReason" => "abort",
        other => other,
    }
}

/// Context management: logons with the flight, airports and the applications offered, logon
/// responses, updates, contact and forward requests and responses, aborts.
fn cm_summary(v: &Value) -> Value {
    let mut out = json!({ "application": "CM" });
    let Some((alt, body)) = choice(v) else {
        return out;
    };
    out["pdu"] = json!(cm_pdu(alt));
    match alt {
        "cmLogonRequest" | "cmForwardRequest" => cm_logon(body, &mut out),
        "cmLogonResponse" | "cmUpdate" => cm_applications(
            body,
            &mut out,
            &[
                ("airInitiatedApplications", "air_initiated_applications"),
                (
                    "groundOnlyInitiatedApplications",
                    "ground_only_initiated_applications",
                ),
            ],
        ),
        "cmContactRequest" => out["facility_designation"] = body["facilityDesignation"].clone(),
        "cmContactResponse" | "cmForwardResponse" => out["response"] = body.clone(),
        "cmAbortReason" => out["reason"] = body.clone(),
        _ => {}
    }
    out
}

fn cm_logon(body: &Value, out: &mut Value) {
    for (from, to) in [
        ("aircraftFlightIdentification", "flight_id"),
        ("facilityDesignation", "facility_designation"),
        ("airportDeparture", "airport_departure"),
        ("airportDestination", "airport_destination"),
    ] {
        if let Some(x) = body.get(from) {
            out[to] = x.clone();
        }
    }
    if let Some(etd) = body.get("dateTimeDepartureETD") {
        let (d, t) = (&etd["date"], &etd["time"]);
        if let (Some(y), Some(mo), Some(dd), Some(h), Some(mi)) = (
            d["year"].as_i64(),
            d["month"].as_i64(),
            d["day"].as_i64(),
            t["hours"].as_i64(),
            t["minutes"].as_i64(),
        ) {
            out["etd"] = json!(format!("{y:04}-{mo:02}-{dd:02}T{h:02}:{mi:02}Z"));
        }
    }
    cm_applications(
        body,
        out,
        &[
            (
                "groundInitiatedApplications",
                "ground_initiated_applications",
            ),
            (
                "airOnlyInitiatedApplications",
                "air_only_initiated_applications",
            ),
        ],
    );
}

/// The application lists a CM PDU offers, each entry its AE-qualifier and version.
fn cm_applications(body: &Value, out: &mut Value, lists: &[(&str, &str)]) {
    for (from, to) in lists {
        if let Some(a) = body.get(*from).and_then(Value::as_array) {
            let apps: Vec<Value> = a
                .iter()
                .map(|x| json!({ "ae_qualifier": x["aeQualifier"], "version": x["apVersion"] }))
                .collect();
            out[*to] = json!(apps);
        }
    }
}

/// ADS-C: the PDU and contract, and for reports the position, time and vectors.
fn adsc_summary(ty: &str, v: &Value) -> Value {
    let mut out = json!({ "application": "ADS-C", "version": "ATN-B1", "type": ty });
    let report = match ty {
        "ADSReport" | "ADSAccept" => {
            let (kind, r) = choice(v).unwrap_or(("", &Value::Null));
            if ty == "ADSReport" {
                out["pdu"] = json!(kind);
            } else {
                out["pdu"] = json!("Accept");
                out["contract"] = json!(kind);
            }
            if let Some(e) = r.get("event-type") {
                out["event"] = e.clone();
            }
            r.get("report").unwrap_or(r)
        }
        "ADSReject" | "ADSNonCompliance" | "ADSPositiveAcknowledgement" | "ADSRequestContract" => {
            out["pdu"] = json!(ty.trim_start_matches("ADS"));
            if let Some((kind, _)) = choice(v) {
                out["contract"] = json!(kind);
            }
            return out;
        }
        _ => {
            let pdu = v.get("adsAircraftPdu").or_else(|| v.get("adsGroundPdu"));
            if let Some((kind, _)) = pdu.and_then(choice) {
                out["pdu"] = json!(kind);
            }
            return out;
        }
    };
    adsc_report(report, &mut out);
    out
}

/// A report's contract, position (level in 10 ft) and time, then its vectors.
fn adsc_report(report: &Value, out: &mut Value) {
    if let Some(n) = report.get("contract-number") {
        out["contract_number"] = n.clone();
    }
    if let Some(p) = report.get("position") {
        let deg = |c: &Value, neg: &str| -> Option<f64> {
            let d = c.get("degrees")?.as_f64()?
                + c.get("minutes")?.as_f64()? / 60.0
                + c.get("seconds")?.as_f64()? / 36000.0;
            Some(if c.get("direction")?.as_str()? == neg {
                -d
            } else {
                d
            })
        };
        if let (Some(lat), Some(lon)) = (deg(&p["latitude"], "south"), deg(&p["longitude"], "west"))
        {
            out["lat"] = json!((lat * 1e5).round() / 1e5);
            out["lon"] = json!((lon * 1e5).round() / 1e5);
        }
        if let Some(l) = p.get("level").and_then(Value::as_i64) {
            out["alt_ft"] = json!(l * 10);
        }
    }
    if let Some(t) = report.get("time") {
        out["time"] = t.clone();
    }
    adsc_vectors(report, out);
}

/// Tracks and headings in 0.05 degree, ground speed in 0.5 kt, vertical rates in 10 ft/min.
fn adsc_vectors(report: &Value, out: &mut Value) {
    let num = |v: &Value, k: &str| v.get(k).and_then(Value::as_f64);
    let hundredths = |x: f64| (x * 100.0).round() / 100.0;
    if let Some(g) = report.get("ground-vector") {
        if let Some(t) = num(g, "ground-track") {
            out["track_deg"] = json!(hundredths(t * 0.05));
        }
        if let Some(gs) = num(g, "ground-speed") {
            out["ground_speed_kt"] = json!(gs * 0.5);
        }
        if let Some(vr) = num(g, "vertical-rate") {
            out["vertical_rate_fpm"] = json!(vr * 10.0);
        }
    }
    if let Some(h) = report.get("air-vector").and_then(|a| num(a, "heading")) {
        out["heading_deg"] = json!(hundredths(h * 0.05));
    }
}

/// The fields of the ACSE-apdu summary (`acse`).
pub fn acse_summary(kind: &str, a: &Value) -> Value {
    let mut s = json!({ "pdu": kind });
    let oid = |v: &Value| value_bytes(v).and_then(|b| oid_arcs(&b)).map(Value::from);
    let title = |v: &Value| {
        choice(v)
            .filter(|(k, _)| *k == "ap-title-form2")
            .and_then(|(_, o)| oid(o))
    };
    let mut set = |k: &str, v: Option<Value>| {
        if let Some(v) = v {
            s[k] = v;
        }
    };
    if let Some(v) = a.get("application-context-name") {
        set("application_context_name", oid(v));
    }
    for (src, dst, is_title) in [
        ("called-AP-title", "called_ap_title", true),
        ("called-AE-qualifier", "called_ae_qualifier", false),
        ("calling-AP-title", "calling_ap_title", true),
        ("calling-AE-qualifier", "calling_ae_qualifier", false),
        ("responding-AP-title", "responding_ap_title", true),
        ("responding-AE-qualifier", "responding_ae_qualifier", false),
    ] {
        if let Some(v) = a.get(src) {
            set(
                dst,
                if is_title {
                    title(v)
                } else {
                    v.get("ae-qualifier-form2").cloned()
                },
            );
        }
    }
    if let Some(r) = a.get("result").and_then(Value::as_i64) {
        set("result", Some(json!(r)));
        set("result_text", Some(json!(result_text(r))));
    }
    if let Some((src, d)) = a.get("result-source-diagnostic").and_then(choice) {
        let provider = src == "acse-service-provider";
        let d = d.as_i64().unwrap_or(-1);
        set(
            "source_diagnostic",
            Some(json!({ "source": src, "value": d, "text": source_diagnostic(provider, d) })),
        );
    }
    if let Some(r) = a.get("reason").and_then(Value::as_i64) {
        set("reason", Some(json!(r)));
        set("reason_text", release_reason(kind, r).map(Value::from));
    }
    if let Some(src) = a.get("abort-source").and_then(Value::as_i64) {
        let source = if src == 0 {
            "acse-service-user"
        } else {
            "acse-service-provider"
        };
        set("abort_source", Some(json!(source)));
    }
    set("abort_diagnostic", a.get("abort-diagnostic").cloned());
    s
}

fn result_text(r: i64) -> &'static str {
    match r {
        0 => "accept",
        1 => "reject (permanent)",
        2 => "reject (transient)",
        _ => "unknown",
    }
}

fn release_reason(kind: &str, r: i64) -> Option<&'static str> {
    match (kind, r) {
        (_, 0) => Some("normal"),
        ("rlrq", 1) => Some("urgent"),
        ("rlre", 1) => Some("not-finished"),
        (_, 30) => Some("user-defined"),
        _ => None,
    }
}

/// The arcs of OBJECT IDENTIFIER contents (BER).
fn oid_arcs(bytes: &[u8]) -> Option<Vec<u64>> {
    let mut arcs = Vec::new();
    let mut v: u64 = 0;
    for (i, b) in bytes.iter().enumerate() {
        v = v.checked_mul(128)? | u64::from(b & 0x7F);
        if b & 0x80 == 0 {
            if arcs.is_empty() {
                let first = (v / 40).min(2);
                arcs.push(first);
                arcs.push(v - first * 40);
            } else {
                arcs.push(v);
            }
            v = 0;
        } else if i + 1 == bytes.len() {
            return None;
        }
    }
    Some(arcs)
}

fn source_diagnostic(provider: bool, v: i64) -> &'static str {
    if provider {
        return match v {
            0 => "null",
            1 => "no-reason-given",
            _ => "no-common-acse-version",
        };
    }
    match v {
        0 => "null",
        1 => "no-reason-given",
        2 => "application-context-name-not-supported",
        3 => "calling-AP-title-not-recognized",
        4 => "calling-AP-invocation-identifier-not-recognized",
        5 => "calling-AE-qualifier-not-recognized",
        6 => "calling-AE-invocation-identifier-not-recognized",
        7 => "called-AP-title-not-recognized",
        8 => "called-AP-invocation-identifier-not-recognized",
        9 => "called-AE-qualifier-not-recognized",
        10 => "called-AE-invocation-identifier-not-recognized",
        11 => "authentication-mechanism-name-not-recognized",
        12 => "authentication-mechanism-name-required",
        13 => "authentication-failure",
        _ => "authentication-required",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_identifiers_split_their_first_octet() {
        assert_eq!(oid_arcs(&[0x2B, 27, 3, 1]), Some(vec![1, 3, 27, 3, 1]));
        assert_eq!(oid_arcs(&[0x2B, 0x81]), None);
    }

    #[test]
    fn an_adsc_report_reads_position_and_vectors() {
        let v = json!({ "periodic": { "report": {
            "contract-number": 7,
            "position": {
                "latitude": { "degrees": 50, "minutes": 30, "seconds": 0, "direction": "north" },
                "longitude": { "degrees": 1, "minutes": 30, "seconds": 0, "direction": "west" },
                "level": 3500
            },
            "ground-vector": { "ground-track": 1800, "ground-speed": 900, "vertical-rate": -50 },
            "air-vector": { "heading": 1799 }
        }}});
        let s = adsc_summary("ADSReport", &v);
        assert_eq!(s["pdu"], "periodic");
        assert_eq!(s["contract_number"], 7);
        assert_eq!(s["lat"], 50.5);
        assert_eq!(s["lon"], -1.5);
        assert_eq!(s["alt_ft"], 35_000);
        assert_eq!(s["track_deg"], 90.0);
        assert_eq!(s["ground_speed_kt"], 450.0);
        assert_eq!(s["vertical_rate_fpm"], -500.0);
        assert_eq!(s["heading_deg"], 89.95);
    }

    #[test]
    fn a_cm_logon_names_its_flight_and_applications() {
        let v = json!({ "cmLogonRequest": {
            "aircraftFlightIdentification": "UAL123",
            "dateTimeDepartureETD": {
                "date": { "year": 2026, "month": 6, "day": 11 },
                "time": { "hours": 8, "minutes": 5 }
            },
            "groundInitiatedApplications": [{ "aeQualifier": 22, "apVersion": 1 }]
        }});
        let s = cm_summary(&v);
        assert_eq!(s["pdu"], "logon-request");
        assert_eq!(s["flight_id"], "UAL123");
        assert_eq!(s["etd"], "2026-06-11T08:05Z");
        assert_eq!(s["ground_initiated_applications"][0]["ae_qualifier"], 22);
    }
}
