use std::{sync::Arc, time::Duration};

use sdrmm_wire::{
    DecoderEvent, EventContract, NO_CHANNEL, NodeKind, PatchEdge, PatchNode, PortRef, Position,
    VoiceCall, WorkspaceSnapshot,
};

use super::*;
use crate::{ServerOptions, Store, router_with_state, tests::state_over};

const GIVE_UP: Duration = Duration::from_secs(30);

fn call() -> VoiceCall {
    serde_json::from_value(serde_json::json!({
        "id": 7, "node": "trunk", "started_at": "2026-11-23T05:00:00Z",
        "ended_at": "2026-11-23T05:00:04Z", "duration_ms": 4000, "device_set": 0, "channel": 0,
        "freq_hz": 446_000_000.0, "mode": "dmr", "destination": 262, "group_call": true,
        "encrypted": false, "emergency": false,
    }))
    .unwrap()
}

fn record(from: &str) -> DecodedRecord {
    DecodedRecord {
        origin: Some(EventOrigin {
            node: from.to_owned(),
            transmission: 3,
        }),
        device_set: 0,
        channel: NO_CHANNEL,
        at: "2026-11-23T05:00:04Z".to_owned(),
        freq_hz: 446_000_000.0,
        event: DecoderEvent::of(&call()),
        sinks: vec!["tx".to_owned()],
        callsign: None,
        view: None,
    }
}

#[test]
fn a_transcript_rides_on_the_call_and_shows_as_its_text() {
    let mut record = record("trunk");
    with_transcript(&mut record, "Fahrzeug 3 am Einsatzort".to_owned());
    let call = record.event.read::<VoiceCall>().unwrap();
    assert_eq!(call.transcript.as_deref(), Some("Fahrzeug 3 am Einsatzort"));
    let view = record.event.present();
    assert_eq!(view.text.as_deref(), Some("Fahrzeug 3 am Einsatzort"));
    assert!(view.fields.iter().any(|field| field.key == "transcript"));
}

#[test]
fn nothing_heard_leaves_the_call_without_text() {
    let mut record = record("trunk");
    with_transcript(&mut record, String::new());
    assert_eq!(record.event.read::<VoiceCall>().unwrap().transcript, None);
}

#[test]
fn a_passed_event_comes_from_the_transcriber() {
    let passed = passed_on("tx", record("trunk"));
    let origin = passed.origin.unwrap();
    assert_eq!((origin.node.as_str(), origin.transmission), ("tx", 3));
    assert!(passed.sinks.is_empty());
    assert!(passed.view.is_none());
}

fn make_wav(
    rate: u32,
    channels: u16,
    samples: &[i16],
    extra_chunk: Option<(&[u8; 4], &[u8])>,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(b"WAVE");
    if let Some((id, payload)) = extra_chunk {
        body.extend_from_slice(id);
        body.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        body.extend_from_slice(payload);
        if payload.len() % 2 == 1 {
            body.push(0);
        }
    }
    body.extend_from_slice(b"fmt ");
    body.extend_from_slice(&16u32.to_le_bytes());
    body.extend_from_slice(&1u16.to_le_bytes());
    body.extend_from_slice(&channels.to_le_bytes());
    body.extend_from_slice(&rate.to_le_bytes());
    let byte_rate = rate * u32::from(channels) * 2;
    body.extend_from_slice(&byte_rate.to_le_bytes());
    body.extend_from_slice(&(channels * 2).to_le_bytes());
    body.extend_from_slice(&16u16.to_le_bytes());
    body.extend_from_slice(b"data");
    body.extend_from_slice(&((samples.len() * 2) as u32).to_le_bytes());
    for &sample in samples {
        body.extend_from_slice(&sample.to_le_bytes());
    }
    let mut wav = Vec::with_capacity(8 + body.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(body.len() as u32).to_le_bytes());
    wav.extend_from_slice(&body);
    wav
}

#[test]
fn a_stored_clip_reads_back_at_its_rate() {
    let wav = make_wav(8_000, 1, &[0i16, 16_384, -32_768], Some((b"JUNK", b"abc")));
    let (rate, pcm) = wav_pcm(&wav).unwrap();
    assert_eq!(rate, 8_000);
    assert_eq!(pcm, [0.0, 0.5, -1.0]);
    let stereo = make_wav(16_000, 2, &[16_384, 0, -16_384, 16_384], None);
    let (rate, pcm) = wav_pcm(&stereo).unwrap();
    assert_eq!(rate, 16_000);
    assert_eq!(pcm, [0.25, 0.0]);
    assert!(wav_pcm(&wav[..20]).is_err());
}

fn node(id: &str, kind: &str) -> PatchNode {
    PatchNode {
        id: id.to_owned(),
        body: NodeBody::default_for(NodeKind::parse(kind).expect("a known kind")),
        position: Position { x: 0.0, y: 0.0 },
        size: None,
        label: None,
    }
}

fn events(from: &str, to: &str) -> PatchEdge {
    let port = |node: &str| PortRef {
        node: node.to_owned(),
        port: "events".to_owned(),
    };
    PatchEdge {
        from: port(from),
        to: port(to),
    }
}

fn bench() -> AppState {
    let store = Arc::new(Store::open(None).expect("store"));
    let snapshot = WorkspaceSnapshot {
        graph: PatchGraph {
            nodes: vec![
                node("trunk", "trunk"),
                node("tx", "transcriber"),
                node("log", "decoder_log"),
            ],
            edges: vec![events("trunk", "tx"), events("tx", "log")],
        },
        ..WorkspaceSnapshot::empty()
    };
    let id = store.create_workspace("speech", &snapshot).expect("create");
    store.activate_workspace(id).expect("activate");
    let state = state_over(store);
    let (_, background) = router_with_state(state.clone(), &ServerOptions::default());
    background.detach();
    state
}

#[tokio::test]
async fn a_call_without_a_model_still_goes_on_from_the_transcriber() {
    let state = bench();
    let mut decoded = state.decoded.subscribe();
    let deadline = tokio::time::Instant::now() + GIVE_UP;
    loop {
        let mut sent = record("trunk");
        sent.sinks.clear();
        state.engine.publish_decoded(sent);
        let next = tokio::time::Instant::now() + Duration::from_millis(200);
        let passed = loop {
            match tokio::time::timeout_at(next.min(deadline), decoded.recv()).await {
                Ok(Ok(Decoded::Record(routed)))
                    if routed.record.event.kind == VoiceCall::KIND
                        && routed
                            .record
                            .origin
                            .as_ref()
                            .is_some_and(|o| o.node == "tx") =>
                {
                    break Some(routed);
                }
                Ok(Ok(_) | Err(broadcast::error::RecvError::Lagged(_))) => {}
                Ok(Err(broadcast::error::RecvError::Closed)) => panic!("feed closed"),
                Err(_) => break None,
            }
        };
        if let Some(routed) = passed {
            assert!(routed.record.sinks.contains(&"log".to_owned()));
            assert_eq!(
                routed.record.event.read::<VoiceCall>().unwrap().transcript,
                None
            );
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "nothing came out of the transcriber"
        );
    }
    let status = state.transcribers.snapshot();
    assert_eq!(status.len(), 1);
}

#[test]
fn a_missing_model_and_a_call_without_a_clip_both_show_on_the_face() {
    let state = state_over(Arc::new(Store::open(None).expect("store")));
    let graph = PatchGraph {
        nodes: vec![node("tx", "transcriber")],
        edges: Vec::new(),
    };
    state.transcribers.follow(&state.engine, &graph);
    let worker = Worker {
        engine: state.engine.clone(),
        hub: state.transcribers.clone(),
        models: Arc::new(SpeechModels::default()),
    };
    let (jobs, queue) = mpsc::sync_channel(2);
    for clip in [Some(Bytes::from(make_wav(16_000, 1, &[], None))), None] {
        let job = Job {
            node: "tx".to_owned(),
            settings: TranscriberParams {
                model: SpeechModel::ParakeetTdtV3,
                ..TranscriberParams::default()
            },
            record: record("trunk"),
            clip,
        };
        jobs.send(job).unwrap();
    }
    drop(jobs);
    worker.run(&queue);
    let statuses = locked(&state.transcribers.statuses);
    let status = &statuses["tx"];
    assert_eq!(
        status.error.as_deref(),
        Some("Parakeet v3 is not downloaded")
    );
    assert_eq!((status.done, status.dropped), (0, 1));
}

#[tokio::test]
async fn events_lost_upstream_are_not_counted_as_dropped_clips() {
    let state = state_over(Arc::new(Store::open(None).expect("store")));
    let graph = PatchGraph {
        nodes: vec![node("tx", "transcriber")],
        edges: Vec::new(),
    };
    let resolved = Resolved::of(graph, &state.engine.snapshot());
    let (_changes_tx, changes) = watch::channel(Arc::new(resolved));
    let (jobs, _queue) = mpsc::sync_channel(QUEUE);
    let feed = Feed {
        engine: state.engine.clone(),
        hub: state.transcribers.clone(),
        calls: state.calls.clone(),
        jobs,
        nodes: HashMap::new(),
        models: state.speech.clone(),
    };
    let (records_tx, records) = broadcast::channel(4);
    records_tx.send(Decoded::Lost(5)).unwrap();
    drop(records_tx);

    feed.run(records, changes).await;

    let statuses = locked(&state.transcribers.statuses);
    assert_eq!(
        statuses["tx"].dropped, 0,
        "an ADS-B burst showed as clips this transcriber dropped"
    );
}

#[test]
fn a_model_that_tells_the_language_itself_cannot_be_told_one() {
    let state = state_over(Arc::new(Store::open(None).expect("store")));
    let graph = PatchGraph {
        nodes: vec![node("tx", "transcriber")],
        edges: Vec::new(),
    };
    state.transcribers.follow(&state.engine, &graph);
    let worker = Worker {
        engine: state.engine.clone(),
        hub: state.transcribers.clone(),
        models: Arc::new(SpeechModels::default()),
    };
    let (jobs, queue) = mpsc::sync_channel(1);
    jobs.send(Job {
        node: "tx".to_owned(),
        settings: TranscriberParams {
            model: SpeechModel::ParakeetTdtV3,
            language: sdrmm_wire::SpeechLanguage::German,
        },
        record: record("trunk"),
        clip: Some(Bytes::from(make_wav(16_000, 1, &[], None))),
    })
    .expect("queued");
    drop(jobs);

    worker.run(&queue);

    let statuses = locked(&state.transcribers.statuses);
    assert_eq!(
        statuses["tx"].error.as_deref(),
        Some("Parakeet v3 is not downloaded"),
        "the missing model comes first, the language once it is there"
    );
}
