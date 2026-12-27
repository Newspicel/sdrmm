//! Completed contacts as an ADIF 3.1.5 file, the format logbook programs import.

use jiff::Timestamp;
use sdrmm_wire::{DecoderEvent, DecoderLogQuery, EventKind, RadioContact};

/// The ADIF band enumeration, edges in hertz.
const BANDS: [(f64, f64, &str); 27] = [
    (135_700.0, 137_800.0, "2190m"),
    (472_000.0, 479_000.0, "630m"),
    (501_000.0, 504_000.0, "560m"),
    (1_800_000.0, 2_000_000.0, "160m"),
    (3_500_000.0, 4_000_000.0, "80m"),
    (5_060_000.0, 5_450_000.0, "60m"),
    (7_000_000.0, 7_300_000.0, "40m"),
    (10_100_000.0, 10_150_000.0, "30m"),
    (14_000_000.0, 14_350_000.0, "20m"),
    (18_068_000.0, 18_168_000.0, "17m"),
    (21_000_000.0, 21_450_000.0, "15m"),
    (24_890_000.0, 24_990_000.0, "12m"),
    (28_000_000.0, 29_700_000.0, "10m"),
    (40_000_000.0, 45_000_000.0, "8m"),
    (50_000_000.0, 54_000_000.0, "6m"),
    (54_000_001.0, 69_900_000.0, "5m"),
    (70_000_000.0, 71_000_000.0, "4m"),
    (144_000_000.0, 148_000_000.0, "2m"),
    (222_000_000.0, 225_000_000.0, "1.25m"),
    (420_000_000.0, 450_000_000.0, "70cm"),
    (902_000_000.0, 928_000_000.0, "33cm"),
    (1_240_000_000.0, 1_300_000_000.0, "23cm"),
    (2_300_000_000.0, 2_450_000_000.0, "13cm"),
    (3_300_000_000.0, 3_500_000_000.0, "9cm"),
    (5_650_000_000.0, 5_925_000_000.0, "6cm"),
    (10_000_000_000.0, 10_500_000_000.0, "3cm"),
    (24_000_000_000.0, 24_250_000_000.0, "1.25cm"),
];

/// Narrows a log query to the only rows a logbook can hold.
pub(crate) fn contacts_only(filter: &mut DecoderLogQuery) {
    filter.kind = Some(EventKind::CONTACT.to_string());
    filter.kinds = None;
}

pub(crate) fn contact(event: &DecoderEvent) -> Option<RadioContact> {
    event.read::<RadioContact>()
}

pub(crate) fn document(contacts: impl Iterator<Item = RadioContact>, now: Timestamp) -> String {
    let mut out = format!(
        "SDRmm\n{}{}{}<EOH>\n",
        field("ADIF_VER", "3.1.5"),
        field("PROGRAMID", "SDRmm"),
        field(
            "CREATED_TIMESTAMP",
            &now.strftime("%Y%m%d %H%M%S").to_string()
        ),
    );
    for contact in contacts {
        out.push_str(&record(&contact));
    }
    out
}

fn record(contact: &RadioContact) -> String {
    let (day_on, time_on) = date_time(&contact.started_at);
    let (day_off, time_off) = date_time(&contact.ended_at);
    let freq = format!("{:.6}", contact.freq_hz / 1e6);
    let given = |value: &Option<String>| value.clone().unwrap_or_default();
    let mut out: String = [
        ("CALL", contact.callsign.clone()),
        ("GRIDSQUARE", given(&contact.grid)),
        ("BAND", band(contact.freq_hz).unwrap_or_default().to_owned()),
        ("FREQ", freq),
        ("MODE", contact.mode.clone()),
        ("SUBMODE", given(&contact.submode)),
        ("QSO_DATE", day_on),
        ("TIME_ON", time_on),
        ("QSO_DATE_OFF", day_off),
        ("TIME_OFF", time_off),
        ("RST_SENT", given(&contact.report_sent)),
        ("RST_RCVD", given(&contact.report_received)),
        ("STATION_CALLSIGN", contact.my_callsign.clone()),
        ("MY_GRIDSQUARE", given(&contact.my_grid)),
    ]
    .iter()
    .map(|(name, value)| field(name, value))
    .collect();
    out.push_str("<EOR>\n");
    out
}

/// One data field; its length counts what is written, which ADIF keeps to printable ASCII.
fn field(name: &str, value: &str) -> String {
    let value: String = value
        .chars()
        .filter(|character| matches!(character, ' '..='~'))
        .collect();
    if value.is_empty() {
        return String::new();
    }
    format!("<{name}:{}>{value}", value.len())
}

fn date_time(at: &str) -> (String, String) {
    at.parse::<Timestamp>().map_or_default(|at| {
        (
            at.strftime("%Y%m%d").to_string(),
            at.strftime("%H%M%S").to_string(),
        )
    })
}

fn band(freq_hz: f64) -> Option<&'static str> {
    BANDS
        .iter()
        .find(|(low, high, _)| (*low..=*high).contains(&freq_hz))
        .map(|(_, _, name)| *name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contact() -> RadioContact {
        RadioContact {
            callsign: "W9XYZ".to_owned(),
            grid: Some("EN37".to_owned()),
            mode: "MFSK".to_owned(),
            submode: Some("FT4".to_owned()),
            freq_hz: 14_080_000.0,
            started_at: "2026-11-07T23:59:45Z".to_owned(),
            ended_at: "2026-11-08T00:00:30.5Z".to_owned(),
            report_sent: Some("-12".to_owned()),
            report_received: Some("+03".to_owned()),
            my_callsign: "K1ABC".to_owned(),
            my_grid: Some("FN42AB".to_owned()),
        }
    }

    #[test]
    fn contacts_become_one_document() {
        let bare = RadioContact {
            callsign: "PJ4/K1ABC".to_owned(),
            grid: None,
            mode: "FT8".to_owned(),
            submode: None,
            freq_hz: 13_000_000.0,
            my_grid: None,
            ..contact()
        };
        let now = "2026-11-08T01:02:03Z".parse().expect("a time");
        assert_eq!(
            document([contact(), bare].into_iter(), now),
            "SDRmm\n\
             <ADIF_VER:5>3.1.5<PROGRAMID:5>SDRmm<CREATED_TIMESTAMP:15>20261108 010203<EOH>\n\
             <CALL:5>W9XYZ<GRIDSQUARE:4>EN37<BAND:3>20m<FREQ:9>14.080000<MODE:4>MFSK\
             <SUBMODE:3>FT4<QSO_DATE:8>20261107<TIME_ON:6>235945<QSO_DATE_OFF:8>20261108\
             <TIME_OFF:6>000030<RST_SENT:3>-12<RST_RCVD:3>+03<STATION_CALLSIGN:5>K1ABC\
             <MY_GRIDSQUARE:6>FN42AB<EOR>\n\
             <CALL:9>PJ4/K1ABC<FREQ:9>13.000000<MODE:3>FT8<QSO_DATE:8>20261107\
             <TIME_ON:6>235945<QSO_DATE_OFF:8>20261108<TIME_OFF:6>000030<RST_SENT:3>-12\
             <RST_RCVD:3>+03<STATION_CALLSIGN:5>K1ABC<EOR>\n"
        );
    }

    #[test]
    fn a_length_counts_the_bytes_written() {
        assert_eq!(field("CALL", "DL\u{d6}1\nAB"), "<CALL:5>DL1AB");
        assert_eq!(field("CALL", "\u{d6}"), "");
        assert_eq!(field("CALL", ""), "");
    }

    #[test]
    fn a_band_holds_its_edges_and_nothing_past_them() {
        for (low, high, name) in BANDS {
            assert_eq!(band(low), Some(name));
            assert_eq!(band(high), Some(name));
        }
        for outside in [0.0, 13_999_999.0, 14_350_001.0, 24_250_000_001.0, f64::NAN] {
            assert_eq!(band(outside), None, "{outside}");
        }
        assert_eq!(band(54_000_001.0), Some("5m"));
    }
}
