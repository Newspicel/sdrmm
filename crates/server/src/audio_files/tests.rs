use std::{path::Path, time::Duration};

use axum::{
    Router,
    body::{Body, Bytes},
    http::{Request, StatusCode},
};
use sdrmm_wire::{
    ApiError, AudioFileNode, AudioRecordingInfo, NodeBody, PatchGraph, PatchNode, PlaybackAction,
    PlaybackRequest, Position,
};
use tokio::time::Instant;
use tower::ServiceExt;

use super::*;
use crate::tests::{recording_app_without_reconcilers, request};

const NODE: &str = "player";
const BOUNDARY: &str = "sdrmmsoundboundary";

fn tone(name: &str) -> Vec<u8> {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../codec/src/file/fixtures");
    std::fs::read(fixtures.join(name)).expect("fixture")
}

async fn upload(app: &Router, name: &str, sound: &[u8]) -> (StatusCode, Bytes) {
    let mut body = format!(
        "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(sound);
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    let request = Request::builder()
        .method("POST")
        .uri("/api/audiorecordings")
        .header(
            "content-type",
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(Body::from(body))
        .expect("request");
    let response = app.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body");
    (status, bytes)
}

async fn uploaded(app: &Router, name: &str, sound: &[u8]) -> AudioRecordingInfo {
    let (status, body) = upload(app, name, sound).await;
    assert_eq!(status, StatusCode::CREATED, "{body:?}");
    serde_json::from_slice(&body).expect("json")
}

fn drawn(file: Option<&str>, looping: bool) -> PatchGraph {
    PatchGraph {
        nodes: vec![PatchNode {
            id: NODE.to_owned(),
            body: NodeBody::AudioFile(AudioFileNode {
                file: file.map(str::to_owned),
                looping,
                ..AudioFileNode::default()
            }),
            position: Position { x: 0.0, y: 0.0 },
            size: None,
            label: None,
        }],
        ..PatchGraph::default()
    }
}

fn asked(action: PlaybackAction, position_samples: Option<u64>) -> PlaybackRequest {
    PlaybackRequest {
        action,
        position_samples,
    }
}

fn play(state: &AppState) -> Result<PlaybackStatus, String> {
    let request = asked(PlaybackAction::Play, None);
    state.audio_files.act(state, NODE, &request)
}

fn status(state: &AppState) -> AudioFileStatus {
    state.audio_files.status(NODE).expect("a drawn player")
}

async fn until(state: &AppState, what: &str, done: impl Fn(&AudioFileStatus) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done(&status(state)) {
        assert!(
            Instant::now() < deadline,
            "never {what}: {:?}",
            status(state)
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn an_uploaded_sound_becomes_a_wav_of_the_library() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let (app, _) = recording_app_without_reconcilers(dir.path());
    for (name, sample_rate, channels) in [
        ("My tone.mp3", 44_100, 2),
        ("tone.flac", 22_050, 1),
        ("tone.wav", 8_000, 1),
    ] {
        let kind = name.rsplit('.').next().expect("a suffix");
        let info = uploaded(&app, name, &tone(&format!("tone.{kind}"))).await;
        assert_eq!((info.sample_rate, info.channels), (sample_rate, channels));
        assert!((info.duration_s - 0.5).abs() < 0.06, "{info:?}");
        assert!(dir.path().join("audio").join(&info.file).is_file());
    }
    let (status, body) = request(app, "GET", "/api/audiorecordings", None).await;
    assert_eq!(status, StatusCode::OK);
    let listed: sdrmm_wire::AudioRecordingsResponse = serde_json::from_slice(&body).expect("json");
    let mut files: Vec<&str> = listed.recordings.iter().map(|r| r.file.as_str()).collect();
    files.sort_unstable();
    assert_eq!(files, ["My_tone.wav", "tone-2.wav", "tone.wav"]);
}

#[tokio::test]
async fn an_upload_that_is_no_sound_is_refused_and_leaves_nothing() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let (app, _) = recording_app_without_reconcilers(dir.path());
    let (status, body) = upload(&app, "notes.mp3", b"only words").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let refused: ApiError = serde_json::from_slice(&body).expect("json");
    assert!(refused.error.contains("WAV, MP3 or FLAC"), "{refused:?}");
    let library = dir.path().join("audio");
    let left = std::fs::read_dir(library).map_or(0, Iterator::count);
    assert_eq!(left, 0);
}

#[tokio::test]
async fn a_player_plays_its_file_to_the_end_and_waits_at_the_start() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let (app, state) = recording_app_without_reconcilers(dir.path());
    let info = uploaded(&app, "tone.wav", &tone("tone.wav")).await;
    let changed = state
        .audio_files
        .apply(&state.engine, &drawn(Some(&info.file), false));
    assert_eq!(changed, [NODE]);
    let loaded = status(&state).playback.expect("a loaded file");
    assert!(loaded.paused);
    assert_eq!(loaded.total_samples, info.frames);

    let begun = Instant::now();
    assert!(!play(&state).expect("plays").paused);
    until(&state, "moved", |status| {
        status.playback.is_some_and(|at| at.position_samples > 0)
    })
    .await;
    until(&state, "ended", |status| {
        status.playback.is_some_and(|at| at.paused)
    })
    .await;
    assert!(
        begun.elapsed() >= Duration::from_millis(350),
        "half a second went by in {:?}",
        begun.elapsed()
    );
    assert_eq!(status(&state).playback.expect("a file").position_samples, 0);
}

#[tokio::test]
async fn a_player_loops_until_the_loop_is_let_go() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let (app, state) = recording_app_without_reconcilers(dir.path());
    let info = uploaded(&app, "tone.wav", &tone("tone.wav")).await;
    state
        .audio_files
        .apply(&state.engine, &drawn(Some(&info.file), true));
    play(&state).expect("plays");
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert!(!status(&state).playback.expect("a file").paused);
    let changed = state
        .audio_files
        .apply(&state.engine, &drawn(Some(&info.file), false));
    assert!(changed.is_empty(), "loop does not reload the file");
    until(&state, "ended", |status| {
        status.playback.is_some_and(|at| at.paused)
    })
    .await;
}

#[tokio::test]
async fn a_missing_file_is_said_and_one_that_comes_back_plays() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let (app, state) = recording_app_without_reconcilers(dir.path());
    let gone = drawn(Some("tone.wav"), false);
    state.audio_files.apply(&state.engine, &gone);
    assert!(status(&state).error.is_some());
    assert!(play(&state).is_err());

    uploaded(&app, "tone.wav", &tone("tone.wav")).await;
    play(&state).expect("plays now");
    assert_eq!(status(&state).error, None);
    let stop = asked(PlaybackAction::Stop, None);
    let stopped = state.audio_files.act(&state, NODE, &stop).expect("stops");
    assert!(stopped.paused);
    assert_eq!(stopped.position_samples, 0);
    let seek = asked(PlaybackAction::Seek, Some(2_000));
    let sought = state.audio_files.act(&state, NODE, &seek).expect("seeks");
    assert_eq!(sought.position_samples, 2_000);
}

#[tokio::test]
async fn an_empty_player_has_no_fault_but_nothing_to_play() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let (_, state) = recording_app_without_reconcilers(dir.path());
    state.audio_files.apply(&state.engine, &drawn(None, false));
    let empty = status(&state);
    assert_eq!((empty.playback, empty.error), (None, None));
    assert_eq!(play(&state), Err(NO_FILE.to_owned()));
}
