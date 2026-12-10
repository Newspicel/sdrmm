//! The hand-written gate layouts against xng's regex ones: on the gate tests' texts, every
//! line of them, every cut and every one-character change, and on lines made for the edges.

use serde_json::Value;

use super::{parse, parse_report};

const LABELS: [&str; 20] = [
    "B3", "10", "11", "21", "25", "HX", "3E", "32", "33", "48", "3M", "3T", "5Z", "C1", "41", "42",
    "40", "RA", "H1", "4C",
];

/// Characters that sit on the edges of the patterns: line ends, separators, a Unicode digit, a
/// combining mark (a word character), a superscript (not one) and a no-break space.
const CHANGES: [char; 18] = [
    ' ', '\t', '\n', '\r', '-', '.', ':', '/', '(', '5', 'A', 'Z', '\u{663}', '\u{E9}', '\u{301}',
    '\u{B2}', '_', '\u{A0}',
];

const EDGES: [&str; 30] = [
    "GATE 12PCA",
    "GATE 12P",
    "ARR GATE IS ISA12",
    "ARR GATE ISA12 ASSIGNED",
    "ARR GATE B44  ASSIGNED X",
    "GATE 13 EN SALX",
    "GATE 13 EN SAL.",
    "GATE 13E EN SAL",
    "GATE J-12A MIA",
    "ARRIVAL- GTNED BA1447A",
    "ARRIVAL- GTNED BA14471",
    "GATE \u{663}\u{664}",
    "GATE A\u{663}B \u{301}",
    "FLT 9E3456/2 ABC-DEF GATE C3",
    "FLT A12345 ABC-DEF\r\nGATE C3",
    "-  FLT 1234 AUS-DFW GATE Z9 X",
    "QUDFWXAAA.1FLT YX4704 RDU-LGA\r\nGATE 12PCA",
    "QUMGL1AAZ~1CONNECTING GATES\r\nZRH/FCO ETA 2\u{663}59\r\nGATE A32 BAG CLAIM 23",
    "QUMGL1AAZ~1CONNECTING GATES\r\nZRH/FCO ETA 1\u{663}59\r\nGATE A32 BAG CLAIM 23",
    "VA1007, ARR BAY: 45A",
    "PARKING PREASSIGNED:138",
    "AIRSIDE \u{A0}ARRIVAL GATE IS: B12",
    "IN-RANGE FROM AA\u{301}\r\nGATE: 1D",
    "NXM\u{301}\r\nGATE  A04  POS  A62",
    "A SU LLEGADA GATE J16\u{301} Y LLEGADA GATE J17",
    "INR,221156\u{301}\r\nGATE:514",
    "QUHDQITOO.1ARR GATE INFO\tLAX ARRIVAL GATE\t26B \r\r\nX",
    "X\nBFL ARRIVAL GATE 4\u{663} \r\nRPA N1 YX4450 ORD MSN ETA=0542 GATE=16\u{301}",
    "QUNDCULUA~1.~GATE CHANGE\u{301}\r\nUA\u{663}942/21 KIAD LPPT\r\nGATE 4 AVAIL 06:30X\r\nGATE 43 AVAIL 06:3\u{663}",
    "HI SIR, MU9062 SWA/HFE, PARK BAY 6\u{B2}",
];

fn json<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap()
}

fn assert_reads_like_xng(text: &str) {
    assert_eq!(
        json(&parse(text)),
        json(&xng_acars::gate::parse(text)),
        "{text:?}"
    );
    for label in LABELS {
        assert_eq!(
            json(&parse_report(label, text)),
            json(&xng_acars::gate::parse_report(label, text)),
            "{label} {text:?}"
        );
    }
}

/// Every cut of `text`, and `text` with one character changed or put in: `per_place` of the
/// [`CHANGES`] at each place, a different few at the next.
fn variants(text: &str, per_place: usize) -> Vec<String> {
    let mut out = vec![text.to_owned()];
    for (n, (i, _)) in text.char_indices().enumerate() {
        out.push(text[..i].to_owned());
        let next = text[i..].chars().next().map_or(i, |c| i + c.len_utf8());
        let changes = CHANGES
            .iter()
            .cycle()
            .skip(n * 5 % CHANGES.len())
            .take(per_place);
        for c in changes {
            out.push(format!("{}{c}{}", &text[..i], &text[next..]));
            out.push(format!("{}{c}{}", &text[..i], &text[i..]));
        }
    }
    out
}

fn texts() -> Vec<String> {
    serde_json::from_str(include_str!("../fixtures/gate-texts.json")).unwrap()
}

#[test]
fn gate_texts_read_like_xng() {
    for text in texts() {
        assert_reads_like_xng(&text);
        for line in text.split(['\r', '\n']) {
            assert_reads_like_xng(line);
        }
    }
}

#[test]
fn edge_lines_and_their_changes_read_like_xng() {
    for text in EDGES {
        for v in variants(text, CHANGES.len()) {
            assert_reads_like_xng(&v);
        }
    }
}

#[test]
fn changed_gate_texts_read_like_xng() {
    for text in texts() {
        for v in variants(&text, 4) {
            assert_reads_like_xng(&v);
        }
    }
}
