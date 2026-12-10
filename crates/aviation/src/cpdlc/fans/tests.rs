use serde_json::{Value, json};

use super::*;

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

/// The ARINC 622 payload of `text`, without the envelope and the CRC trailer.
fn body(text: &str) -> Vec<u8> {
    let h = &text["/KZNYCYA.AT1.N123AB".len()..];
    hex(&h[..h.len() - 4])
}

fn values(m: &CpdlcMessage, i: usize) -> Value {
    Value::Object(m.elements[i].values.clone())
}

fn assert_matches_xng(bytes: &[u8], downlink: bool) {
    let ours = decode(bytes, downlink).map(|m| serde_json::to_value(m).unwrap());
    let theirs =
        xng_acars::cpdlc::decode(bytes, downlink).map(|m| serde_json::to_value(m).unwrap());
    assert_eq!(ours, theirs, "{bytes:02x?} downlink={downlink}");
}

const VECTORS: &[(&str, bool)] = &[
    (
        "263822543EA972A34B8B1E64C78D62458B6AD3590A2D4A915A44853A73182142428B52A458E73164CCD90009425969362D293505900F08A0C287161448B192BACE8352081B30011E00368002280040",
        false,
    ),
    (
        "06A789327CDA72406545CB9023294FA732CD48F6A300D8A53772",
        false,
    ),
    ("6A96B8E600", true),
    ("21D0755D84AD067448398722949A7521C8AB4A1C8EAB5C", false),
    ("E208239514CB91039720", false),
    (
        "A094D88C3D903BB465D0723053B2E5123CFA53279400014B0894A2C6A73CBD8F52447AF1244CB4C9B94600089D65C84314892694587510528B1A9CF41169D440C1AB36A0",
        true,
    ),
    ("A094D88C3D903BB465D0723053B2E5123CFA5327940001", true),
    ("2023A268E2499326", false),
    ("600145D34910", true),
    ("215B659D84995674293583561CB9906744E9AF40", false),
    ("028000", true),
    ("01878988", true),
    ("0197a808", true),
    ("018aaeac40", true),
    ("01ce85e640", false),
    ("018b894a7c29cc40", true),
    ("01ccb180", false),
    ("01cf42", false),
    ("019c8ed3e4", true),
    ("019f28", true),
    ("01a488", true),
    ("01a04bb50658", true),
    ("01d1cbb5065c", false),
    ("01dac2830a18", false),
    ("01a739e00fa0ac59b4", true),
    ("01baa5da832c246500", false),
    ("018b428d3e7a1a07d0", true),
];

#[test]
fn every_vector_decodes_like_xng() {
    for &(h, downlink) in VECTORS {
        assert_matches_xng(&hex(h), downlink);
        assert_matches_xng(&hex(h), !downlink);
    }
}

#[test]
fn random_payloads_decode_like_xng() {
    let mut state = 0x2545_F491_4F6C_DD1D_u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for _ in 0..4000 {
        let len = (next() % 40) as usize;
        let bytes: Vec<u8> = (0..len).map(|_| next() as u8).collect();
        assert_matches_xng(&bytes, next() % 2 == 0);
    }
}

#[test]
fn route_clearances_use_the_route_plans_shape() {
    let m = decode(&hex(VECTORS[0].0), false).unwrap();
    assert!(m.complete);
    assert_eq!(m.elements[0].id, "UM80");
    let mut rc = m.elements[0].values["route_clearance"].clone();
    rc.as_object_mut().unwrap().remove("text");
    assert_eq!(
        rc,
        json!({
            "departure_airport": "KJFK",
            "destination_airport": "EGLL",
            "departure_runway": "31L",
            "departure_procedure": {"name": "DEEZZ5", "transition": "BETTE"},
            "arrival_runway": "27R",
            "arrival_procedure": {"name": "BNN1A"},
            "route": [
                {"fix": "BETTE"},
                {"airway": "N123"},
                {"lat": 50.0, "lon": -40.5},
                {"fix": "MERIT", "deg": 90, "nm": 12},
                {"place_bearings": [
                    {"fix": "ABC", "deg": 45, "true": true},
                    {"fix": "DEF", "deg": 300},
                ]},
                {"track": "NATA", "points": [
                    {"lat": 51.0, "lon": -30.0},
                    {"lat": 52.0, "lon": -20.0},
                ]},
            ],
        })
    );

    let m = decode(&hex(VECTORS[1].0), false).unwrap();
    let text = "Airway intercept Q99, Route ROSLY 41\u{b0}12.3'N 70\u{b0}0.6'W J79";
    assert_eq!(m.text, format!("CLEARED TO LOMSI VIA {text}"));
    assert_eq!(
        values(&m, 0),
        json!({
            "position": {"fix": "LOMSI"},
            "route_clearance": {
                "airway_intercept": "Q99",
                "route": [{"fix": "ROSLY", "lat": 41.205, "lon": -70.01}, {"airway": "J79"}],
                "text": text,
            },
        })
    );
}

#[test]
fn wilco_downlink() {
    let m = decode(&hex("6A96B8E600"), true).unwrap();
    assert_eq!((m.min, m.mrn), (Some(21), Some(11)));
    assert_eq!(m.timestamp.as_deref(), Some("11:35:38"));
    assert_eq!(m.text, "WILCO");
    assert_eq!(m.elements[0].id, "DM0");
    assert!(m.complete);
}

#[test]
fn contact_with_position_unit_and_frequency() {
    let m = decode(
        &hex("21D0755D84AD067448398722949A7521C8AB4A1C8EAB5C"),
        false,
    )
    .unwrap();
    assert_eq!(m.min, Some(3));
    assert_eq!(m.timestamp.as_deref(), Some("20:07:21"));
    let e = &m.elements[0];
    assert_eq!(e.id, "UM118");
    assert_eq!(e.text, "AT VANDA CONTACT CHRISTCHURCH CONTROL 128.100 MHz");
    assert_eq!(
        values(&m, 0),
        json!({
            "position": {"fix": "VANDA"},
            "unit_name": {"facility": "CHRISTCHURCH", "function": "control"},
            "frequency": {"mhz": 128.1},
        })
    );
}

#[test]
fn climb_and_report_two_elements() {
    let m = decode(&hex("E208239514CB91039720"), false).unwrap();
    assert_eq!((m.min, m.mrn), (Some(4), Some(4)));
    assert_eq!(m.text, "CLIMB TO AND MAINTAIN FL400, REPORT LEVEL FL400");
    assert_eq!(m.elements[1].id, "UM129");
    assert_eq!(values(&m, 0), json!({"altitude": {"fl": 400}}));
}

#[test]
fn position_report() {
    let m = decode(&hex(VECTORS[5].0), true).unwrap();
    assert!(m.complete);
    let ids: Vec<&str> = m.elements.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, ["DM48", "DM67"]);
    let pr = &m.elements[0].values["position_report"];
    assert_eq!(pr["position"], json!({"lat": 52.67833, "lon": 7.23333}));
    assert_eq!(pr["altitude"], json!({"fl": 400}));
    assert_eq!(
        pr["next_fix"],
        json!({"fix": "GORLO", "deg": 161, "nm": 0.5})
    );
    assert_eq!(pr["speed"], json!({"mach": 0.84}));
    assert_eq!(
        pr["winds"],
        json!({"wind_direction": 330, "wind_speed": {"kt": 35}})
    );
    assert!(
        m.elements[0]
            .text
            .starts_with("POSITION REPORT 52\u{b0}40.7'N 7\u{b0}14.0'E, ")
    );
    assert_eq!(m.elements[1].text, "DIRECT REFSO EST 0535");
}

#[test]
fn connect_request_and_confirm() {
    let m = decode(&hex("2023A268E2499326"), false).unwrap();
    assert_eq!(m.text, "DIII LABEL B");
    assert_eq!(
        values(&m, 0),
        json!({"facility_designation": "DIII", "tp4_table": "labelB"})
    );
    let m = decode(&hex("600145D34910"), true).unwrap();
    assert_eq!(m.elements[0].id, "DM73");
    assert_eq!(m.elements[0].values["version_number"], json!(1));
}

#[test]
fn a_pair_of_values_fills_both_brackets() {
    let cases = [
        (
            "/KZNYCYA.AT1.N123AB0399090A7C2A95725995408EEC",
            "CROSS BOBTU BETWEEN FL330 AND FL370",
            json!({"position": {"fix": "BOBTU"}, "altitude": {"fl": 330}, "altitude_2": {"fl": 370}}),
        ),
        (
            "/KZNYCYA.AT1.N123AB039B297320D8600D78EBBA",
            "CROSS KLAX BETWEEN 12:00 AND 13:30",
            json!({"position": {"airport": "KLAX"}, "time": {"hh": 12, "mm": 0}, "time_2": {"hh": 13, "mm": 30}}),
        ),
        (
            "/KZNYCYA.AT1.N123AB03B3A4512150A31C",
            "AT 09:05 EXPECT 250 kts TO 280 kts",
            json!({"time": {"hh": 9, "mm": 5}, "speed": {"kt": 250}, "speed_2": {"kt": 280}}),
        ),
        (
            "/KZNYCYA.AT1.N123AB03B409362D29353475407F57",
            "AT MERIT EXPECT M0.78 TO M0.82",
            json!({"position": {"fix": "MERIT"}, "speed": {"mach": 0.78}, "speed_2": {"mach": 0.82}}),
        ),
        (
            "/KZNYCYA.AT1.N123AB03B4E348545C10AB",
            "AT FL240 EXPECT 280 kts TO 300 kts",
            json!({"altitude": {"fl": 240}, "speed": {"kt": 280}, "speed_2": {"kt": 300}}),
        ),
    ];
    for (text, sentence, expected) in cases {
        let m = decode(&body(text), false).unwrap();
        assert!(m.complete, "{text}");
        assert_eq!(m.text, sentence);
        assert_eq!(values(&m, 0), expected);
        assert_matches_xng(&body(text), false);
    }
}

#[test]
fn values_outside_the_legal_range_stop_the_decode() {
    let m = decode(&body("/KZNYCYA.AT1.N123AB03AF03FEDB15"), false);
    assert!(m.is_none_or(|m| !m.complete && m.elements.is_empty()));
    let m = decode(&body("/KZNYCYA.AT1.N123AB23FC000000FED4"), true);
    assert!(m.is_none_or(|m| !m.complete));
}

#[test]
fn a_bracket_inside_an_argument_is_not_a_placeholder() {
    let m = decode(&hex("00D1DB830AE8"), false).unwrap();
    assert_eq!(m.elements[0].tag, "uM163ICAOfacilitydesignationTp4table");
    assert_eq!(m.text, "[AB] LABEL A");
}

#[test]
fn truncated_is_incomplete() {
    let m = decode(&hex(VECTORS[6].0), true);
    assert!(m.is_none_or(|m| !m.complete));
}

#[test]
fn rejects_empty() {
    assert!(decode(&[], true).is_none());
}
