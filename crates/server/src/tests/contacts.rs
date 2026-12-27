//! Two-way FT8 contacts over the API: a picked decode fills the reply, sending stays a press.

use std::time::{Duration, Instant};

use sdrmm_wire::{
    ChannelNode, EventKind, EventOrigin, NodeActed, NodeBody, RadioContact, WorkspaceSnapshot,
};
use serde_json::{Value, json};

use super::{
    transmit::{act, acted, arm, node, on_the_bench, send, station, transmitting, wire},
    *,
};

fn channel(channel_type: &str) -> NodeBody {
    NodeBody::Channel(ChannelNode {
        channel_type: channel_type.to_owned(),
        tuning_locked: false,
        audio: Default::default(),
    })
}

/// The bench with an FT8 and an FT4 channel on the FT8 encoder and its contacts on a log.
fn contacting(my_call: &str) -> WorkspaceSnapshot {
    let mut snapshot = station("ft8");
    snapshot.graph.nodes.extend([
        node("ear", channel("ft8")),
        node("ear4", channel("ft4")),
        node("deaf", channel("ft8")),
        node("contacts", NodeBody::DecoderLog(Default::default())),
    ]);
    snapshot.graph.edges.extend([
        wire(("device", "iq"), ("ear", "iq")),
        wire(("device", "iq"), ("ear4", "iq")),
        wire(("device", "iq"), ("deaf", "iq")),
        wire(("ear", "events"), ("mod", "events")),
        wire(("ear4", "events"), ("mod", "events")),
        wire(("mod", "events"), ("contacts", "events")),
    ]);
    called(&mut snapshot, my_call);
    snapshot
}

fn called(snapshot: &mut WorkspaceSnapshot, my_call: &str) {
    for held in &mut snapshot.graph.nodes {
        if let NodeBody::Encoder(body) = &mut held.body {
            body.settings = json!({ "my_call": my_call, "my_grid": "FN42" });
        }
    }
}

fn decode(ear: &str, kind: &'static str, text: &str) -> DecodedRecord {
    DecodedRecord {
        origin: Some(EventOrigin {
            node: ear.to_owned(),
            transmission: 0,
        }),
        device_set: 1,
        channel: 1,
        at: jiff::Timestamp::now().to_string(),
        freq_hz: 14_074_000.0,
        event: DecoderEvent::tagged(
            EventKind::named(kind),
            &json!({
                "text": text, "snr_db": -7.0, "audio_hz": 1_200.0, "time_offset_s": 0.1,
                "hard_errors": 0, "slot": "2026-11-07T15:00:00Z",
            }),
        ),
        sinks: Vec::new(),
        view: None,
        callsign: None,
    }
}

/// More messages than an FT8 encoder lets wait, one on the air included.
const ENOUGH_TO_OVERFLOW: usize = 7;

fn answer(record: &DecodedRecord) -> Value {
    json!({ "action": "answer", "with": record })
}

async fn reply(app: &Router, text: &str) -> Option<Value> {
    match acted(app, "mod", answer(&decode("ear", "ft8", text))).await {
        NodeActed::Answered { message } => message,
        other => panic!("an answer, got {other:?}"),
    }
}

#[tokio::test]
async fn a_picked_decode_fills_the_reply_and_sends_nothing() {
    let (app, state) = test_router_with_state();
    let mut snapshot = contacting("K1ABC");
    on_the_bench(&app, &snapshot).await;
    acted(&app, "tx", arm()).await;
    assert_eq!(
        reply(&app, "CQ W9XYZ EN37").await,
        Some(json!({ "text": "W9XYZ K1ABC FN42", "slot": "odd" }))
    );
    assert_eq!(reply(&app, "K1ABC W9XYZ 73").await, None);

    called(&mut snapshot, "K1ABD");
    put_active_workspace(&app, &snapshot).await;
    assert_eq!(
        reply(&app, "CQ W9XYZ EN37").await,
        Some(json!({ "text": "W9XYZ K1ABD FN42", "slot": "odd" }))
    );
    for _ in 0..ENOUGH_TO_OVERFLOW {
        reply(&app, "CQ W9XYZ EN37").await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(state.engine.encoder_fault("mod"), None, "a reply was sent");
    assert_eq!(transmitting(&app).await.expect("armed").bursts, 0);

    let mut refused = None;
    for _ in 0..ENOUGH_TO_OVERFLOW {
        let sent = send(&json!({ "text": "CQ K1ABC FN42" }));
        let (status, body) = act(&app, "mod", sent).await;
        if status != StatusCode::OK {
            refused = Some(body);
        }
    }
    let refused = refused.expect("a full queue refuses Send");
    assert!(refused.contains("already wait"), "{refused}");
    assert!(state.engine.encoder_fault("mod").is_some());
}

#[tokio::test]
async fn arming_drops_what_was_sent_before_it() {
    let (app, state) = test_router_with_state();
    on_the_bench(&app, &contacting("K1ABC")).await;
    exchanged(&app, &state, "W9XYZ").await;
    assert_eq!(state.engine.encoder_fault("mod"), None);
    acted(&app, "tx", arm()).await;
    let deadline = Instant::now() + Duration::from_secs(5);
    while state.engine.encoder_fault("mod").as_deref() != Some("Unsent messages dropped: 1") {
        assert!(Instant::now() < deadline, "the message still waits");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    exchanged(&app, &state, "G4ABC").await;
    assert_eq!(state.engine.encoder_fault("mod"), None);
    acted(&app, "tx", arm()).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        state.engine.encoder_fault("mod"),
        None,
        "arming again drops nothing sent while armed"
    );
}

#[tokio::test]
async fn a_decode_the_encoder_cannot_answer_is_refused() {
    let app = test_router();
    on_the_bench(&app, &contacting("K1ABC")).await;
    let cq = "CQ W9XYZ EN37";
    for (at, record, status, reason) in [
        ("mod", decode("deaf", "ft8", cq), 400, "No wire brings"),
        ("mod", decode("ear4", "ft4", cq), 400, "Answers only FT8"),
        (
            "mod",
            decode("ear", "ft8", "TNX BOB"),
            400,
            "no standard reply",
        ),
        ("mic", decode("ear", "ft8", cq), 400, "takes no such action"),
        ("nobody", decode("ear", "ft8", cq), 404, "No node nobody"),
    ] {
        let (got, body) = act(&app, at, answer(&record)).await;
        assert_eq!(got.as_u16(), status, "{body}");
        assert!(body.contains(reason), "{body}");
    }
    let mut unattributed = decode("ear", "ft8", cq);
    unattributed.origin = None;
    let (_, body) = act(&app, "mod", answer(&unattributed)).await;
    assert!(body.contains("No wire brings"), "{body}");

    on_the_bench(&app, &station("aprs")).await;
    let (status, body) = act(&app, "mod", answer(&decode("ear", "ft8", cq))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("takes no such action"), "{body}");
}

async fn logged(app: &Router) -> Vec<RadioContact> {
    let path = "/api/decoderlog?sink=contacts";
    let (status, body) = request(app.clone(), "GET", path, None).await;
    assert_eq!(status, StatusCode::OK);
    let listed: DecoderLogResponse = serde_json::from_slice(&body).expect("json");
    listed
        .entries
        .iter()
        .map(|entry| entry.event.read::<RadioContact>().expect("a contact"))
        .collect()
}

/// Sends a report to `caller` and lets it roger and sign off.
async fn exchanged(app: &Router, state: &AppState, caller: &str) {
    let text = format!("{caller} K1ABC -05");
    acted(app, "mod", send(&json!({ "text": text }))).await;
    for said in ["R-12", "RR73", "73"] {
        let text = format!("K1ABC {caller} {said}");
        state.engine.publish_decoded(decode("ear", "ft8", &text));
    }
}

#[tokio::test]
async fn a_contact_is_logged_once_and_only_while_armed() {
    let (app, state) = test_router_with_state();
    on_the_bench(&app, &contacting("K1ABC")).await;
    exchanged(&app, &state, "W9XYZ").await;
    acted(&app, "tx", arm()).await;
    exchanged(&app, &state, "G4ABC").await;

    let deadline = Instant::now() + Duration::from_secs(20);
    while logged(&app).await.is_empty() {
        assert!(Instant::now() < deadline, "the contact was never logged");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(700)).await;
    let contacts = logged(&app).await;
    assert_eq!(contacts.len(), 1, "{contacts:?}");
    let contact = &contacts[0];
    assert_eq!(contact.callsign, "G4ABC");
    assert_eq!(contact.report_sent.as_deref(), Some("-05"));
    assert_eq!(contact.report_received.as_deref(), Some("-12"));
    assert_eq!(contact.freq_hz, 14_074_000.0);

    let path = "/api/decoderlog/export/adif?sink=contacts";
    let (status, body) = request(app, "GET", path, None).await;
    assert_eq!(status, StatusCode::OK);
    let adif = String::from_utf8(body.to_vec()).expect("utf-8");
    assert!(adif.contains("<CALL:5>G4ABC"), "{adif}");
    assert!(adif.contains("<BAND:3>20m"), "{adif}");
}

#[tokio::test]
async fn open_contacts_stay_in_their_workspace() {
    let (app, state) = test_router_with_state();
    let snapshot = contacting("K1ABC");
    on_the_bench(&app, &snapshot).await;
    acted(&app, "tx", arm()).await;
    let first = workspaces(&app).await.active.expect("active");
    acted(&app, "mod", send(&json!({ "text": "W9XYZ K1ABC -05" }))).await;
    let other = store_workspace(&app, "other", &snapshot).await;
    for workspace in [other, first] {
        let path = format!("/api/workspaces/{workspace}/activate");
        let (status, body) = request(app.clone(), "POST", &path, Some("{}")).await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        reply(&app, "K1ABC W9XYZ 73").await;
    }
    for said in ["R-12", "RR73"] {
        let text = format!("K1ABC W9XYZ {said}");
        state.engine.publish_decoded(decode("ear", "ft8", &text));
    }
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert_eq!(logged(&app).await, []);
}

#[tokio::test]
async fn an_encoder_takes_no_wire_from_a_decoder_without_contacts() {
    let app = test_router();
    let workspace = put_active_workspace(&app, &contacting("K1ABC")).await;
    let revision = workspace_detail(&app, workspace).await.info.revision;
    for channel_type in ["wspr", "aprs"] {
        let mut snapshot = contacting("K1ABC");
        for held in &mut snapshot.graph.nodes {
            if held.id == "ear" {
                held.body = channel(channel_type);
            }
        }
        let body = json!({ "revision": revision, "snapshot": snapshot }).to_string();
        let path = format!("/api/workspaces/{workspace}");
        let (status, body) = request(app.clone(), "PUT", &path, Some(&body)).await;
        let body = String::from_utf8_lossy(&body);
        assert_eq!(status, StatusCode::BAD_REQUEST, "{channel_type}: {body}");
        assert!(body.contains("contact messages"), "{body}");
    }
}
