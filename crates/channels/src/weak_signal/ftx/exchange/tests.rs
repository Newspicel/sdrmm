use sdrmm_wire::{DecoderEvent, EventKind};

use super::{
    super::encoder::{FT4_TX, FT8_TX},
    *,
};

const DIAL_HZ: f64 = 14_074_000.0;
const EVEN: &str = "2026-11-07T15:00:00Z";
const ODD: &str = "2026-11-07T15:00:15Z";

fn exchange(mode: &'static TxMode, my_call: &str, my_grid: &str) -> FtxExchange {
    let mut exchange = FtxExchange::new(mode);
    exchange
        .set(&json!({ "my_call": my_call, "my_grid": my_grid }))
        .expect("valid settings");
    exchange
}

fn k1abc() -> FtxExchange {
    exchange(&FT8_TX, "K1ABC", "FN42")
}

fn decode(text: &str, snr_db: f32, slot: Option<&str>) -> DecoderEvent {
    let message = WsjtMessage {
        text: text.to_owned(),
        snr_db,
        audio_hz: 1_200.0,
        time_offset_s: 0.1,
        hard_errors: 0,
        slot: slot.map(str::to_owned),
    };
    DecoderEvent::tagged(EventKind::named("ft8"), &message)
}

fn picked(
    exchange: &mut FtxExchange,
    text: &str,
    snr_db: f32,
    slot: Option<&str>,
) -> Result<Option<Value>, String> {
    let event = decode(text, snr_db, slot);
    let heard = Heard {
        event: &event,
        at: slot.unwrap_or(EVEN),
        freq_hz: DIAL_HZ,
    };
    exchange.answer(&heard).map_err(|error| error.to_string())
}

fn reply(exchange: &mut FtxExchange, text: &str) -> Option<String> {
    picked(exchange, text, -7.4, Some(EVEN))
        .unwrap_or_else(|error| panic!("{text}: {error}"))
        .map(|message| message["text"].as_str().expect("text").to_owned())
}

fn refusal(exchange: &mut FtxExchange, text: &str) -> String {
    picked(exchange, text, -7.0, Some(EVEN)).expect_err(text)
}

fn hear(exchange: &mut FtxExchange, text: &str, at: &str) -> Option<RadioContact> {
    let event = decode(text, -5.0, Some(at));
    exchange.heard(&Heard {
        event: &event,
        at,
        freq_hz: DIAL_HZ,
    })
}

fn send(exchange: &mut FtxExchange, text: &str, at: &str) -> Option<RadioContact> {
    exchange.sent(&json!({ "text": text }), at)
}

#[test]
fn every_standard_message_gets_its_reply() {
    for (heard, answer) in [
        ("CQ W9XYZ EN37", Some("W9XYZ K1ABC FN42")),
        ("CQ DX W9XYZ EN37", Some("W9XYZ K1ABC FN42")),
        ("CQ W9XYZ", Some("W9XYZ K1ABC FN42")),
        ("QRZ W9XYZ EN37", Some("W9XYZ K1ABC FN42")),
        ("DE W9XYZ", Some("W9XYZ K1ABC FN42")),
        ("G4ABC W9XYZ -12", Some("W9XYZ K1ABC FN42")),
        ("G4ABC W9XYZ 73", Some("W9XYZ K1ABC FN42")),
        ("K1ABC W9XYZ EN37", Some("W9XYZ K1ABC -07")),
        ("K1ABC W9XYZ", Some("W9XYZ K1ABC -07")),
        ("K1ABC W9XYZ -12", Some("W9XYZ K1ABC R-07")),
        ("K1ABC W9XYZ R-12", Some("W9XYZ K1ABC RR73")),
        ("K1ABC W9XYZ RRR", Some("W9XYZ K1ABC 73")),
        ("K1ABC W9XYZ RR73", Some("W9XYZ K1ABC 73")),
        ("K1ABC W9XYZ 73", None),
        ("K1ABC <PJ4/W9XYZ> +03", Some("PJ4/W9XYZ K1ABC R-07")),
    ] {
        assert_eq!(reply(&mut k1abc(), heard).as_deref(), answer, "{heard}");
    }
}

#[test]
fn rr73_is_a_sign_off_and_never_a_grid() {
    let line = read("K1ABC W9XYZ RR73").expect("standard");
    assert_eq!(line.said, Said::Rr73);
    let line = read("CQ W9XYZ RR73");
    assert_eq!(line, None);
}

#[test]
fn a_report_is_the_rounded_snr_within_thirty() {
    for (snr_db, sent) in [
        (-41.0, "-30"),
        (-12.6, "-13"),
        (0.2, "+00"),
        (3.0, "+03"),
        (44.0, "+30"),
    ] {
        let message = picked(&mut k1abc(), "K1ABC W9XYZ EN37", snr_db, None)
            .expect("answers")
            .expect("a reply");
        assert_eq!(message["text"], format!("W9XYZ K1ABC {sent}"));
    }
}

#[test]
fn the_opening_call_sends_four_characters_of_the_grid_or_none() {
    for (my_call, my_grid, opening) in [
        ("k1abc ", "fn42ab", "W9XYZ K1ABC FN42"),
        ("K1ABC", "", "W9XYZ K1ABC"),
        ("PJ4/K1ABC", "FN42", "W9XYZ PJ4/K1ABC"),
    ] {
        let mut exchange = exchange(&FT8_TX, my_call, my_grid);
        assert_eq!(
            reply(&mut exchange, "CQ W9XYZ EN37").as_deref(),
            Some(opening)
        );
    }
    assert_eq!(
        reply(&mut k1abc(), "CQ PJ4/W9XYZ").as_deref(),
        Some("PJ4/W9XYZ K1ABC FN42")
    );
}

#[test]
fn a_reply_no_structured_message_holds_is_refused() {
    let mut long = exchange(&FT8_TX, "PJ4/K1ABC", "");
    assert!(refusal(&mut long, "CQ PJ4/W9XYZ").contains("both calls do not fit"));
    assert!(pack("R1/AB K1/CD").is_some_and(|bits| bits.trailing_zeros() >= 3));
    let mut short = exchange(&FT8_TX, "K1/CD", "");
    assert!(refusal(&mut short, "CQ R1/AB").contains("both calls do not fit"));
}

#[test]
fn the_reply_waits_for_the_opposite_period() {
    for (mode, slot, waits) in [
        (&FT8_TX, Some(EVEN), "odd"),
        (&FT8_TX, Some(ODD), "even"),
        (&FT4_TX, Some(EVEN), "odd"),
        (&FT4_TX, Some("2026-11-07T15:00:07.5Z"), "even"),
        (&FT4_TX, Some(ODD), "odd"),
        (&FT8_TX, None, "next"),
        (&FT8_TX, Some("noon"), "next"),
    ] {
        let mut exchange = exchange(mode, "K1ABC", "FN42");
        let event = decode("CQ W9XYZ EN37", -5.0, slot);
        let heard = Heard {
            event: &event,
            at: EVEN,
            freq_hz: DIAL_HZ,
        };
        let message = exchange.answer(&heard).expect("answers").expect("a reply");
        assert_eq!(message["slot"], waits, "{slot:?}");
    }
}

#[test]
fn what_has_no_standard_reply_is_refused() {
    for text in [
        "K1ABC <...> -12",
        "<...> W9XYZ -12",
        "K1ABC W9XYZ R EN37",
        "K1ABC RR73; W9XYZ <KH1X> -12",
        "K1ABC W9XYZ 3A WI",
        "TU; K1ABC W9XYZ R 579 MA",
        "TNX BOB 73 GL",
        "CQ DX",
        "CQ",
        "",
    ] {
        let error = refusal(&mut k1abc(), text);
        assert!(error.contains("no standard reply"), "{text}: {error}");
    }
    assert!(refusal(&mut k1abc(), "CQ K1ABC FN42").contains("your own call"));
    let mut unnamed = exchange(&FT8_TX, " ", "FN42");
    assert!(refusal(&mut unnamed, "CQ W9XYZ EN37").contains("set My call"));
    let mut lost = exchange(&FT8_TX, "K1ABC", "ZZ99");
    assert!(refusal(&mut lost, "CQ W9XYZ EN37").contains("`ZZ99` is not a grid"));
}

#[test]
fn answering_a_cq_logs_the_contact_once_with_its_grid() {
    let mut exchange = k1abc();
    reply(&mut exchange, "CQ W9XYZ EN37");
    assert_eq!(send(&mut exchange, "w9xyz  k1abc fn42", ODD), None);
    assert_eq!(hear(&mut exchange, "K1ABC W9XYZ -12", EVEN), None);
    assert_eq!(send(&mut exchange, "W9XYZ K1ABC R-05", ODD), None);
    let ended = "2026-11-07T15:01:00Z";
    let contact = hear(&mut exchange, "K1ABC W9XYZ RR73", ended).expect("a contact");
    assert_eq!(
        contact,
        RadioContact {
            callsign: "W9XYZ".to_owned(),
            grid: Some("EN37".to_owned()),
            mode: "FT8".to_owned(),
            submode: None,
            freq_hz: DIAL_HZ,
            started_at: EVEN.to_owned(),
            ended_at: ended.to_owned(),
            report_sent: Some("-05".to_owned()),
            report_received: Some("-12".to_owned()),
            my_callsign: "K1ABC".to_owned(),
            my_grid: Some("FN42".to_owned()),
        }
    );
    assert_eq!(send(&mut exchange, "W9XYZ K1ABC 73", ODD), None);
    assert_eq!(hear(&mut exchange, "K1ABC W9XYZ RR73", EVEN), None);
}

#[test]
fn a_called_station_logs_the_contact_on_its_own_sign_off() {
    let mut exchange = exchange(&FT4_TX, "K1ABC", "FN42AB");
    assert_eq!(hear(&mut exchange, "K1ABC W9XYZ EN37", EVEN), None);
    assert_eq!(send(&mut exchange, "W9XYZ K1ABC +03", ODD), None);
    assert_eq!(hear(&mut exchange, "K1ABC W9XYZ R-09", EVEN), None);
    let contact = send(&mut exchange, "W9XYZ K1ABC RR73", ODD).expect("a contact");
    assert_eq!(
        (contact.mode.as_str(), contact.submode.as_deref()),
        ("MFSK", Some("FT4"))
    );
    assert_eq!(contact.grid.as_deref(), Some("EN37"));
    assert_eq!(contact.my_grid.as_deref(), Some("FN42AB"));
    assert_eq!(contact.report_sent.as_deref(), Some("+03"));
    assert_eq!(contact.report_received.as_deref(), Some("-09"));
    assert_eq!(
        (contact.started_at.as_str(), contact.ended_at.as_str()),
        (EVEN, ODD)
    );

    assert_eq!(hear(&mut exchange, "K1ABC W9XYZ R-09", EVEN), None);
    assert_eq!(send(&mut exchange, "W9XYZ K1ABC RR73", ODD), None);
    assert_eq!(hear(&mut exchange, "K1ABC W9XYZ 73", EVEN), None);
}

#[test]
fn an_own_echo_or_a_missing_report_logs_nothing() {
    let mut exchange = k1abc();
    hear(&mut exchange, "K1ABC W9XYZ -12", EVEN);
    assert_eq!(hear(&mut exchange, "W9XYZ K1ABC R-05", ODD), None);
    assert_eq!(hear(&mut exchange, "K1ABC W9XYZ RR73", EVEN), None);
    assert_eq!(send(&mut exchange, "W9XYZ K1ABC 73", ODD), None);
    assert_eq!(send(&mut exchange, "G4ABC K1ABC RR73", ODD), None);
}

#[test]
fn an_audio_edit_keeps_open_contacts_and_a_new_call_drops_them() {
    for (settings, kept) in [
        (
            json!({ "my_call": "k1abc", "my_grid": "FN42", "audio_hz": 900.0 }),
            true,
        ),
        (json!({ "my_call": "K1ABD", "my_grid": "FN42" }), false),
        (Value::Null, false),
    ] {
        let mut exchange = k1abc();
        hear(&mut exchange, "K1ABC W9XYZ -12", EVEN);
        send(&mut exchange, "W9XYZ K1ABC R-05", ODD);
        exchange.set(&settings).expect("valid settings");
        exchange
            .set(&json!({ "my_call": "K1ABC" }))
            .expect("valid settings");
        let contact = hear(&mut exchange, "K1ABC W9XYZ RR73", EVEN);
        assert_eq!(contact.is_some(), kept, "{settings}");
    }
    assert!(k1abc().set(&json!({ "audio_hz": "high" })).is_err());
}

#[test]
fn a_contact_left_alone_starts_afresh_and_keeps_its_grid() {
    let mut exchange = k1abc();
    hear(&mut exchange, "K1ABC W9XYZ EN37", EVEN);
    send(&mut exchange, "W9XYZ K1ABC -05", ODD);
    let later = "2026-11-07T15:20:00Z";
    hear(&mut exchange, "K1ABC W9XYZ -12", later);
    assert_eq!(hear(&mut exchange, "K1ABC W9XYZ RR73", later), None);
    send(&mut exchange, "W9XYZ K1ABC R-06", later);
    let contact = hear(&mut exchange, "K1ABC W9XYZ RR73", later).expect("a contact");
    assert_eq!(contact.started_at, later);
    assert_eq!(contact.grid.as_deref(), Some("EN37"));
}

#[test]
fn the_oldest_contact_makes_room() {
    let mut exchange = k1abc();
    for area in 0..=MAX_OPEN {
        let caller = format!(
            "W{}{}",
            area % 10,
            ["AA", "AB", "AC", "AD", "AE", "AF", "AG"][area / 10]
        );
        hear(&mut exchange, &format!("K1ABC {caller} EN37"), EVEN);
    }
    assert_eq!(exchange.open.len(), MAX_OPEN);
    assert!(exchange.entry("W0AA").is_none());
    assert!(exchange.entry("W1AA").is_some());
}
