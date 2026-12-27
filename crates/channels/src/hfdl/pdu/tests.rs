use super::{
    build::{
        acars_block, acars_mpdu, lpdu_acars, lpdu_hfnpdu, lpdu_logon_confirm, mpdu_downlink,
        mpdu_uplink, spdu, with_fcs,
    },
    *,
};
use crate::hfdl::systable::{GroundStation, GsFrequency, build_gs_record, build_systable_hfnpdus};
use sdrmm_test_support::xng::{without_app_positions, without_fields_xng_drops};

fn parse(parser: &mut PduParser, payload: &[u8], bps: u32) -> Vec<HfdlEvent> {
    parse_counted(parser, payload, bps).0
}

fn parse_counted(parser: &mut PduParser, payload: &[u8], bps: u32) -> (Vec<HfdlEvent>, Tally) {
    let mut out = Vec::new();
    let mut losses = Tally::default();
    parser.parse(payload, bps, 0.0, &mut out, &mut losses);
    (out, losses)
}

#[test]
fn a_unit_whose_fcs_fails_is_booked_as_rejected() {
    let confirm = mpdu_uplink(4, 0xFF, &[lpdu_logon_confirm(0x040087, 0x42)]);
    let (heard, clean) = parse_counted(&mut PduParser::new(), &confirm, 300);
    assert_eq!((heard.len(), clean.rejected()), (1, 0));
    for at in [1, confirm.len() - 3] {
        let mut broken = confirm.clone();
        broken[at] ^= 0x10;
        let (heard, losses) = parse_counted(&mut PduParser::new(), &broken, 300);
        assert!(heard.is_empty(), "byte {at}: {heard:?}");
        assert_eq!(losses.rejected(), 1, "byte {at}");
    }
}

fn parse_fresh(payload: &[u8]) -> Vec<HfdlEvent> {
    parse(&mut PduParser::new(), payload, 300)
}

fn parse_hfnpdu_body(hfnpdu: &[u8]) -> Vec<HfdlEvent> {
    parse_fresh(&mpdu_downlink(4, 0xC7, &[lpdu_hfnpdu(hfnpdu)]))
}

fn find<'a>(events: &'a [HfdlEvent], kind: &str) -> &'a HfdlEvent {
    events
        .iter()
        .find(|e| e.kind == kind)
        .unwrap_or_else(|| panic!("no {kind}"))
}

fn raw_coord(deg: f64) -> u32 {
    ((deg * f64::from(1u32 << 19) / 180.0).round() as i32 as u32) & 0xFFFFF
}

fn put_fix(h: &mut [u8], lat_deg: f64, lon_deg: f64) {
    let (lat, lon) = (raw_coord(lat_deg), raw_coord(lon_deg));
    h[8] = (lat & 0xFF) as u8;
    h[9] = ((lat >> 8) & 0xFF) as u8;
    h[10] = ((lat >> 16) & 0x0F) as u8 | (((lon & 0x0F) as u8) << 4);
    h[11] = ((lon >> 4) & 0xFF) as u8;
    h[12] = ((lon >> 12) & 0xFF) as u8;
}

fn perf_with_fix(flight: [u8; 6], lat_deg: f64, lon_deg: f64, utc_raw: u16) -> Vec<u8> {
    let mut h = vec![0u8; 47];
    h[0] = 0xFF;
    h[1] = 0xD1;
    h[2..8].copy_from_slice(&flight);
    put_fix(&mut h, lat_deg, lon_deg);
    h[13..15].copy_from_slice(&utc_raw.to_le_bytes());
    h
}

fn full_performance_record() -> Vec<u8> {
    let mut h = perf_with_fix(*b"UA0042", 40.0, -73.0, 10_800);
    h[15] = 3;
    h[16] = 7;
    h[17] = 0x84;
    h[18] = 2;
    h[19..21].copy_from_slice(&11u16.to_le_bytes());
    h[21..23].copy_from_slice(&5u16.to_le_bytes());
    h[23..25].copy_from_slice(&300u16.to_le_bytes());
    h[25..27].copy_from_slice(&60u16.to_le_bytes());
    h[27..31].copy_from_slice(&[18, 12, 6, 3]);
    h[31..35].copy_from_slice(&[1, 2, 3, 4]);
    h[35..37].copy_from_slice(&1000u16.to_le_bytes());
    h[37] = 9;
    h[38..42].copy_from_slice(&[80, 70, 60, 50]);
    h[42..46].copy_from_slice(&[8, 7, 6, 5]);
    h[46] = 0x04;
    h
}

fn push_gs(h: &mut Vec<u8>, gs_id: u8, prop: u32, tuned: u32) {
    h.push(gs_id);
    h.push((prop & 0xFF) as u8);
    h.push(((prop >> 8) & 0xFF) as u8);
    h.push(((prop >> 16) & 0x0F) as u8 | (((tuned & 0x0F) as u8) << 4));
    h.push(((tuned >> 4) & 0xFF) as u8);
    h.push(((tuned >> 12) & 0xFF) as u8);
}

fn frequency_record() -> Vec<u8> {
    let mut h = vec![0xFF, 0xD5];
    h.extend_from_slice(b"DLH456");
    h.extend_from_slice(&[0u8; 7]);
    push_gs(&mut h, 0x84, 0b101, 0b011);
    push_gs(&mut h, 0x0A, 0xABCDE, 0x12345);
    h
}

fn riverhead() -> GroundStation {
    GroundStation {
        gs_id: 4,
        gs_name: None,
        utc_sync: true,
        lat: 40.88,
        lon: -72.64,
        spdu_version: 2,
        frequencies: vec![
            GsFrequency {
                freq_hz: 21_931_000,
                master_frame_slot: 2,
            },
            GsFrequency {
                freq_hz: 11_387_000,
                master_frame_slot: 5,
            },
        ],
    }
}

#[test]
fn spdu_roundtrip() {
    let events = parse_fresh(&spdu(7, 1234, 52));
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind, "squitter");
    assert_eq!(events[0].details["gs_id"], 7);
    assert_eq!(events[0].details["frame_index"], 1234);
    assert_eq!(events[0].details["systable_version"], 52);
}

#[test]
fn gs_name_roster_matches_published_list() {
    const ROSTER: &[(u8, &str)] = &[
        (1, "San Francisco, USA"),
        (2, "Molokai, Hawaii"),
        (3, "Reykjavik, Iceland"),
        (4, "Riverhead, New York"),
        (5, "Auckland, New Zealand"),
        (6, "Hat Yai, Thailand"),
        (7, "Shannon, Ireland"),
        (8, "Johannesburg, South Africa"),
        (9, "Barrow, Alaska"),
        (10, "Muan, South Korea"),
        (11, "Albrook, Panama"),
        (13, "Santa Cruz, Bolivia"),
        (14, "Krasnoyarsk, Russia"),
        (15, "Al Muharraq, Bahrain"),
        (16, "Agana, Guam"),
        (17, "Canarias, Spain"),
    ];
    for id in 0u8..=127 {
        let want = ROSTER.iter().find(|(r, _)| *r == id).map(|(_, n)| *n);
        assert_eq!(gs_name(id), want, "gs id {id}");
    }
}

#[test]
fn spdu_first_octet_flags() {
    let mut p = vec![0u8; 64];
    p[0] = 0b1110_1010;
    p[1] = 7 | 0x80;
    let events = parse_fresh(&with_fcs(p));
    let d = &events[0].details;
    assert_eq!(d["rls_in_use"], true);
    assert_eq!(d["spdu_version"], 2);
    assert_eq!(d["iso8208_supported"], true);
    assert_eq!(d["change_note"], 3);
    let mut p = vec![0u8; 64];
    p[1] = 4 | 0x80;
    let events = parse_fresh(&with_fcs(p));
    let d = &events[0].details;
    assert_eq!(d["rls_in_use"], false);
    assert_eq!(d["spdu_version"], 0);
    assert_eq!(d["iso8208_supported"], false);
    assert_eq!(d["change_note"], 0);
}

#[test]
fn spdu_slot_assignment_region_is_surfaced_raw() {
    let mut p = vec![0u8; 64];
    p[1] = 4 | 0x80;
    for (i, b) in p.iter_mut().enumerate().take(52).skip(4) {
        *b = (i as u8).wrapping_mul(3).wrapping_add(1);
    }
    p[52] = 0x0A;
    let events = parse_fresh(&with_fcs(p.clone()));
    let d = &events[0].details;
    assert_eq!(d["slot_assignment_hex"], hex(&p[4..52]));
    assert_eq!(d["slot_assignment_hex"].as_str().map(str::len), Some(96));
    assert_eq!(d["min_priority"], 0x0A);
}

#[test]
fn spdu_station_frequency_bitmaps_keep_their_own_alignment() {
    let mut p = vec![0u8; 64];
    p[1] = 4 | 0x80;
    p[54] = 0x30;
    p[55] = 0x12;
    p[56] = 0x09;
    p[57] = 0x89;
    p[58] = 0xC7;
    p[59] = 0xA3;
    p[60] = 0xB5;
    p[61] = 0x02;
    let events = parse_fresh(&with_fcs(p));
    let d = &events[0].details;
    assert_eq!(d["freqs_in_use"], 0x9123);
    let status = &d["gs_status"];
    assert_eq!(status[0]["freqs_bitmap"], 0x9123);
    assert_eq!(status[1]["gs_id"], 9);
    assert_eq!(status[1]["utc_sync"], true);
    assert_eq!(status[1]["freqs_bitmap"], 0x5_A3C7);
    assert_eq!(status[2]["gs_id"], 0x2B);
    assert_eq!(status[2]["utc_sync"], false);
}

fn rev(b: u8) -> u8 {
    b.reverse_bits()
}

fn logon_resume_with_frequency_data() -> Vec<u8> {
    let mut hfnpdu = vec![0xFF, 0xD5];
    hfnpdu.extend_from_slice(b"ETD75F");
    hfnpdu.extend_from_slice(&[0u8; 7]);
    push_gs(&mut hfnpdu, 3, 0b100, 0b101);
    let mut body = vec![0x4F, rev(0x89), rev(0x64), rev(0x06)];
    body.extend_from_slice(&hfnpdu);
    mpdu_downlink(3, 0xFF, &[with_fcs(body)])
}

fn bare_logon_request() -> Vec<u8> {
    mpdu_downlink(
        7,
        0xFF,
        &[with_fcs(vec![0xBF, rev(0x76), rev(0xCD), rev(0x43)])],
    )
}

fn three_station_squitter() -> Vec<u8> {
    let mut p = spdu(7, 1069, 52);
    p[1] &= 0x7F;
    p[54] = (p[54] & 0x0F) | (0b0100 << 4);
    p[55] = 0;
    p[56] = 0;
    p[57] = 0x80 | 0x11;
    p[58] = 0b101;
    p[59] = 0;
    p[60] = 1 << 4;
    p[61] = 0x08 | (0b0110 << 4);
    p[62] = 0;
    p[63] = 0;
    with_fcs(p[..64].to_vec())
}

#[test]
fn frequency_data_rides_inside_a_logon_resume() {
    let events = parse_fresh(&logon_resume_with_frequency_data());
    let logon = find(&events, "logon-resume");
    assert_eq!(logon.details["icao"], "896406");
    assert_eq!(logon.details["hfnpdu_follows"], true);
    let fd = &find(&events, "frequency-data").details;
    assert_eq!(fd["flight"], "ETD75F");
    assert_eq!(fd["who"]["icao"], "896406");
    assert_eq!(fd["who"]["lpdu_type"], 0x4F);
    let gs = &fd["freq_data"][0];
    assert_eq!(
        gs["listening_on_freqs"],
        json!([{ "id": 0, "freq": 17985.0 }, { "id": 2, "freq": 11184.0 }])
    );
    assert_eq!(gs["heard_on_freqs"], json!([{ "id": 2, "freq": 11184.0 }]));
}

#[test]
fn a_logon_without_a_trailing_hfnpdu_emits_only_the_logon() {
    let events = parse_fresh(&bare_logon_request());
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind, "logon-request");
    assert!(events[0].details.get("hfnpdu_follows").is_none());
}

#[test]
fn a_squitter_names_three_stations_and_their_frequencies() {
    let events = parse_fresh(&three_station_squitter());
    let status = find(&events, "squitter").details["gs_status"].clone();
    assert_eq!(status.as_array().map(Vec::len), Some(3));
    assert_eq!(status[0]["gs_id"], 7);
    assert_eq!(status[0]["utc_sync"], false);
    assert_eq!(status[0]["freqs"], json!([{ "id": 2, "freq": 8942.0 }]));
    assert_eq!(status[1]["gs_id"], 17);
    assert_eq!(
        status[1]["freqs"],
        json!([{ "id": 0, "freq": 21955.0 }, { "id": 2, "freq": 13303.0 }])
    );
    assert_eq!(status[2]["gs_id"], 1);
    assert_eq!(status[2]["utc_sync"], true);
    assert_eq!(
        status[2]["freqs"],
        json!([{ "id": 1, "freq": 17919.0 }, { "id": 2, "freq": 13276.0 }])
    );
}

#[test]
fn a_newer_table_heard_on_the_air_names_the_frequencies() {
    let mut parser = PduParser::new();
    for pdu in build_systable_hfnpdus(77, &build_gs_record(&riverhead()), 2) {
        parse(
            &mut parser,
            &mpdu_downlink(4, 0xC7, &[lpdu_hfnpdu(&pdu)]),
            300,
        );
    }
    assert_eq!(parser.system_table().version, 77);
    let events = parse(
        &mut parser,
        &mpdu_downlink(4, 0xC7, &[lpdu_hfnpdu(&frequency_record())]),
        300,
    );
    let gs = &find(&events, "frequency-data").details["freq_data"][0];
    assert_eq!(gs["heard_on_freqs"], json!([{ "id": 0, "freq": 21931.0 }]));
}

#[test]
fn an_uplink_lpdu_names_only_the_aircraft_it_is_addressed_to() {
    let first = lpdu_acars(&acars_block());
    let second = lpdu_acars(&acars_block());
    let mut header = vec![0b0001_0001, 7, 0x11, 1 << 4];
    header.push((first.len() - 1) as u8);
    header.extend_from_slice(&[0x22, 1 << 4]);
    header.push((second.len() - 1) as u8);
    let mut p = with_fcs(header);
    p.extend_from_slice(&first);
    p.extend_from_slice(&second);
    let events = parse(&mut PduParser::new(), &p, 1800);
    assert_eq!(events.len(), 2, "{events:?}");
    for (event, want) in events.iter().zip([0x11, 0x22]) {
        let aircraft = &event.details["who"]["aircraft"];
        assert_eq!(aircraft.as_array().map(Vec::len), Some(1), "{aircraft}");
        assert_eq!(aircraft[0]["aircraft_id"], want);
    }
}

#[test]
fn mpdu_with_acars_roundtrip() {
    let events = parse(&mut PduParser::new(), &acars_mpdu(), 1800);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind, "acars");
    let block = events[0].acars.as_ref().expect("acars");
    assert!(block.crc_ok);
    assert_eq!(block.core.label, "B6");
    assert_eq!(block.core.app.as_ref().expect("app")["app"], "adsc");
}

#[test]
fn an_acars_message_over_two_mpdus_is_joined() {
    const TEXT: &str =
        "/BOMASAI.ADS.VT-ANB072501A070A988CA73248F0E5DC10200000F5EE1ABC000102B885E0A19F5";
    let (head, tail) = TEXT.split_at(40);
    let mpdu = |block_id, msg_num, text, more| {
        let block = sdrmm_aviation::acars::block::build(
            '2',
            "N471XG",
            None,
            "B6",
            block_id,
            Some(msg_num),
            Some("UA0042"),
            text,
            more,
        );
        mpdu_downlink(3, 0xC7, &[lpdu_acars(&block)])
    };
    let mut parser = PduParser::new();
    parse(&mut parser, &mpdu('4', "M11A", head, true), 300);
    let events = parse(&mut parser, &mpdu('5', "M11B", tail, false), 300);
    let core = &events[0].acars.as_ref().expect("acars").core;
    assert_eq!(core.text, TEXT);
    assert!(core.reassembled);
    assert_eq!(core.app.as_ref().expect("app")["app"], "adsc");
}

#[test]
fn systable_reassembles_across_mpdus() {
    let body = build_gs_record(&riverhead());
    let pdus = build_systable_hfnpdus(77, &body, 2);
    let mut parser = PduParser::new();
    let first = parse(
        &mut parser,
        &mpdu_downlink(4, 0xC7, &[lpdu_hfnpdu(&pdus[0])]),
        300,
    );
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].kind, "systable-partial");
    let second = parse(
        &mut parser,
        &mpdu_downlink(4, 0xC7, &[lpdu_hfnpdu(&pdus[1])]),
        300,
    );
    assert_eq!(second.len(), 2);
    assert_eq!(second[1].kind, "systable-complete");
    let d = &second[1].details;
    assert_eq!(d["version"], 77);
    assert_eq!(d["stations"][0]["gs_id"], 4);
    assert_eq!(d["stations"][0]["gs_name"], "Riverhead, New York");
    assert_eq!(d["stations"][0]["frequencies"][0]["freq_hz"], 21_931_000);
}

#[test]
fn corrupted_mpdu_header_rejected() {
    let mut mpdu = mpdu_downlink(3, 0xC7, &[lpdu_acars(b"\x01dummy")]);
    mpdu[1] ^= 0x01;
    assert!(parse_fresh(&mpdu).is_empty());
}

#[test]
fn intact_agrees_with_the_parser() {
    let mut header_hit = acars_mpdu();
    header_hit[1] ^= 0x01;
    let mut lpdu_hit = acars_mpdu();
    if let Some(last) = lpdu_hit.last_mut() {
        *last ^= 0x01;
    }
    let mut spdu_hit = spdu(7, 1234, 52);
    spdu_hit[10] ^= 0x01;
    let broken = [header_hit, lpdu_hit, spdu_hit, Vec::new(), vec![0x01]];
    for payload in &broken {
        assert!(!intact(payload), "{payload:02X?}");
    }
    let echo = lpdu_hfnpdu(&[0xFF, 0xDE]);
    let first_fcs = 8 + 2 + echo.len() - 1;
    let mut one_of_two = mpdu_downlink(4, 0xC7, &[echo.clone(), echo]);
    one_of_two[first_fcs] ^= 0x01;
    assert!(intact(&one_of_two));
    let mut corpus = equivalence_corpus();
    corpus.extend(broken);
    corpus.push(one_of_two);
    for payload in &corpus {
        assert_eq!(
            intact(payload),
            !parse_fresh(payload).is_empty(),
            "{payload:02X?}"
        );
    }
}

#[test]
fn performance_data_full_record() {
    let events = parse_hfnpdu_body(&full_performance_record());
    let d = &find(&events, "performance-data").details;
    assert_eq!(d["flight"], "UA0042");
    assert_eq!(d["version"], 3);
    assert_eq!(d["flight_leg"], 7);
    assert_eq!(d["gs_id"], 4);
    assert_eq!(d["gs_name"], "Riverhead, New York");
    assert_eq!(d["freq_id"], 2);
    assert_eq!(d["utc"], json!({"hour": 6, "min": 0, "sec": 0}));
    assert_eq!(d["freq_search_cnt"], json!({"prev_leg": 11, "cur_leg": 5}));
    assert_eq!(
        d["hfdl_disabled_duration"],
        json!({"prev_leg": 300, "cur_leg": 60})
    );
    assert_eq!(d["mpdus_rx"]["1800bps"], 18);
    assert_eq!(d["mpdus_rx"]["300bps"], 3);
    assert_eq!(d["mpdus_rx_errs"]["300bps"], 4);
    assert_eq!(d["spdus_rx"], 1000);
    assert_eq!(d["spdus_rx_errs"], 9);
    assert_eq!(d["mpdus_tx"]["1800bps"], 80);
    assert_eq!(d["mpdus_delivered"]["300bps"], 5);
    assert_eq!(d["freq_change_cause"], "GS frequency change");
    assert!((d["lat"].as_f64().unwrap_or_default() - 40.0).abs() < 0.001);
    assert!((d["lon"].as_f64().unwrap_or_default() + 73.0).abs() < 0.001);
}

#[test]
fn performance_data_too_short_falls_through() {
    let mut h = vec![0u8; 46];
    h[0] = 0xFF;
    h[1] = 0xD1;
    assert!(
        parse_hfnpdu_body(&h)
            .iter()
            .all(|e| e.kind != "performance-data")
    );
}

#[test]
fn frequency_data_per_gs_arrays() {
    let events = parse_hfnpdu_body(&frequency_record());
    let e = find(&events, "frequency-data");
    let fd = e.details["freq_data"].as_array().expect("array");
    assert_eq!(fd.len(), 2);
    assert_eq!(fd[0]["gs_id"], 4);
    assert_eq!(fd[0]["prop_freqs"], 0b101);
    assert_eq!(fd[0]["tuned_freqs"], 0b011);
    assert_eq!(fd[1]["gs_name"], "Muan, South Korea");
    assert_eq!(fd[1]["prop_freqs"], 0xABCDE);
    assert_eq!(fd[1]["tuned_freqs"], 0x12345);
    assert_eq!(e.details["flight"], "DLH456");
}

#[test]
fn named_hfnpdus_and_lpdus() {
    let request = parse_hfnpdu_body(&[0xFF, 0xD2, 0x34, 0x12]);
    assert_eq!(
        find(&request, "systable-request").details["request_data"],
        0x1234
    );
    assert!(
        parse_hfnpdu_body(&[0xFF, 0xDE, 0x00])
            .iter()
            .any(|e| e.kind == "delayed-echo")
    );
    let denied = with_fcs(vec![
        0x2F,
        0x04u8.reverse_bits(),
        0x00u8.reverse_bits(),
        0x87u8.reverse_bits(),
        0x01,
    ]);
    let events = parse_fresh(&mpdu_downlink(4, 0xC7, &[denied]));
    let e = find(&events, "logon-denied");
    assert_eq!(e.details["icao"], "040087");
    assert_eq!(e.details["reason_text"], "Aircraft ID not available");
}

#[test]
fn cache_resolves_downlink_icao_after_logon_confirm() {
    let mut parser = PduParser::new();
    let confirm = mpdu_uplink(4, 0xFF, &[lpdu_logon_confirm(0x040087, 0x42)]);
    let events = parse(&mut parser, &confirm, 300);
    assert_eq!(find(&events, "logon-confirm").details["icao"], "040087");
    assert_eq!(parser.resolve_icao(4, 0x42), Some("040087"));
    let perf = perf_with_fix(*b"UAL042", 40.0, -73.0, 10_800);
    let events = parse(
        &mut parser,
        &mpdu_downlink(4, 0x42, &[lpdu_hfnpdu(&perf)]),
        300,
    );
    let d = &find(&events, "performance-data").details;
    assert_eq!(d["who"]["icao"], "040087");
    assert_eq!(d["position"]["aircraft_id"], 0x42);
    assert_eq!(d["position"]["icao"], "040087");
}

#[test]
fn cache_evicts_on_logoff() {
    let mut parser = PduParser::new();
    let confirm = mpdu_uplink(4, 0xFF, &[lpdu_logon_confirm(0x04C11B, 0x55)]);
    parse(&mut parser, &confirm, 300);
    assert_eq!(parser.resolve_icao(4, 0x55), Some("04C11B"));
    let logoff = with_fcs(vec![
        0x3F,
        0x04u8.reverse_bits(),
        0xC1u8.reverse_bits(),
        0x1Bu8.reverse_bits(),
        0x04,
    ]);
    let events = parse(&mut parser, &mpdu_downlink(4, 0x55, &[logoff]), 300);
    assert_eq!(
        find(&events, "logoff-request").details["reason_text"],
        "Invalid aircraft ID"
    );
    assert_eq!(parser.resolve_icao(4, 0x55), None);
}

#[test]
fn cache_ttl_expiry_drops_resolution() {
    let mut parser = PduParser::with_ac_cache_ttl(10.0);
    let confirm = mpdu_uplink(4, 0xFF, &[lpdu_logon_confirm(0x040087, 0x42)]);
    parse(&mut parser, &confirm, 300);
    assert_eq!(parser.resolve_icao(4, 0x42), Some("040087"));
    parser.parse(&[], 300, 10.5, &mut Vec::new(), &mut Tally::default());
    assert_eq!(parser.resolve_icao(4, 0x42), None);
}

#[test]
fn an_aircraft_id_resolves_only_at_the_station_that_assigned_it() {
    let mut parser = PduParser::new();
    let confirm = mpdu_uplink(4, 0xFF, &[lpdu_logon_confirm(0x040087, 0x42)]);
    parse(&mut parser, &confirm, 300);
    let perf = perf_with_fix(*b"UAL042", 40.0, -73.0, 10_800);
    let elsewhere = parse(
        &mut parser,
        &mpdu_downlink(7, 0x42, &[lpdu_hfnpdu(&perf)]),
        300,
    );
    let d = &find(&elsewhere, "performance-data").details;
    assert!(d["who"].get("icao").is_none(), "{d}");
    assert!(d["position"].get("icao").is_none());
    let other = mpdu_uplink(7, 0xFF, &[lpdu_logon_confirm(0x04C11B, 0x42)]);
    parse(&mut parser, &other, 300);
    assert_eq!(parser.resolve_icao(4, 0x42), Some("040087"));
    assert_eq!(parser.resolve_icao(7, 0x42), Some("04C11B"));
}

#[test]
fn position_suppressed_for_null_island_fix() {
    let events = parse_hfnpdu_body(&perf_with_fix(*b"AAL999", 0.0, 0.0, 0));
    let e = find(&events, "performance-data");
    assert!(e.details.get("position").is_none());
    assert_eq!(e.details["lat"], 0.0);
}

#[test]
fn an_unknown_fix_carries_no_coordinates() {
    let mut h = vec![0u8; 15];
    h[0] = 0xFF;
    h[1] = 0xD5;
    h[2..8].copy_from_slice(b"SU1326");
    h[8..13].copy_from_slice(&[0xFF, 0xFF, 0xF7, 0xFF, 0x7F]);
    let events = parse_hfnpdu_body(&h);
    let details = &find(&events, "frequency-data").details;
    assert!(details.get("position").is_none());
    assert!(details["lat"].is_null());
    assert!(details["lon"].is_null());
}

#[test]
fn position_object_extracted_from_frequency_data() {
    let mut h = vec![0u8; 15];
    h[0] = 0xFF;
    h[1] = 0xD5;
    h[2..8].copy_from_slice(b"DLH456");
    put_fix(&mut h, 51.5, -0.1);
    h[13] = 0x10;
    let events = parse_hfnpdu_body(&h);
    let position = &find(&events, "frequency-data").details["position"];
    assert!((position["lat"].as_f64().unwrap_or_default() - 51.5).abs() < 0.001);
    assert_eq!(position["utc_s"], 32);
    assert_eq!(position["flight"], "DLH456");
}

fn equivalence_corpus() -> Vec<Vec<u8>> {
    let systable = build_systable_hfnpdus(77, &build_gs_record(&riverhead()), 2);
    let mut corpus = vec![
        spdu(7, 1234, 52),
        acars_mpdu(),
        mpdu_uplink(4, 0xFF, &[lpdu_logon_confirm(0x040087, 0x42)]),
        mpdu_downlink(
            4,
            0x42,
            &[lpdu_hfnpdu(&perf_with_fix(*b"UAL042", 40.0, -73.0, 10_800))],
        ),
        mpdu_downlink(4, 0xC7, &[lpdu_hfnpdu(&full_performance_record())]),
        mpdu_downlink(4, 0xC7, &[lpdu_hfnpdu(&frequency_record())]),
        mpdu_downlink(4, 0xC7, &[lpdu_hfnpdu(&[0xFF, 0xD2, 0x34, 0x12])]),
        mpdu_downlink(4, 0xC7, &[lpdu_hfnpdu(&[0xFF, 0xDE])]),
        mpdu_downlink(4, 0xC7, &[lpdu_hfnpdu(&[0xFF, 0xAA, 1])]),
        mpdu_downlink(4, 0xC7, &[lpdu_hfnpdu(&[0x12, 0x34])]),
        mpdu_downlink(4, 0xC7, &[lpdu_acars(b"\x01broken")]),
        mpdu_downlink(4, 0xC7, &[with_fcs(vec![0x77, 1, 2])]),
        logon_resume_with_frequency_data(),
        bare_logon_request(),
        three_station_squitter(),
    ];
    corpus.extend(
        systable
            .iter()
            .map(|pdu| mpdu_downlink(4, 0xC7, &[lpdu_hfnpdu(pdu)])),
    );
    corpus.push(mpdu_downlink(4, 0xC7, &[lpdu_hfnpdu(&frequency_record())]));
    corpus
}

#[test]
fn parser_matches_xng() {
    let mut ours = PduParser::new();
    let mut theirs = xng_mode_hfdl::pdu::PduParser::new();
    for payload in equivalence_corpus() {
        let expected = theirs.parse(&payload, 600);
        let got = parse(&mut ours, &payload, 600);
        assert_eq!(got.len(), expected.len(), "{payload:02x?}");
        for (a, b) in got.iter().zip(&expected) {
            assert_eq!(a.kind, b.kind);
            assert_eq!(a.details, b.details);
            assert_eq!(a.raw, b.raw);
            let ours = serde_json::to_value(&a.acars)
                .ok()
                .map(without_fields_xng_drops);
            let theirs = serde_json::to_value(&b.acars).ok();
            let (ours, theirs) = match (ours, theirs) {
                (Some(ours), Some(theirs)) => {
                    let (ours, theirs) = without_app_positions(ours, theirs);
                    (Some(ours), Some(theirs))
                }
                pair => pair,
            };
            assert_eq!(ours, theirs);
        }
    }
}
