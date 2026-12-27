use std::time::{Duration, Instant};

use futures::SinkExt;
use sdrmm_wire::{
    AudioProcessing, EncoderNode, MicrophoneNode, NodeActed, NodeBody, PatchEdge, PatchNode,
    PortRef, Position, RadioActivity, RadioUse, TransmitNode, TransmitPhase, TransmitSettings,
    TransmitStatus, WorkspaceSnapshot,
};

use super::*;

pub(super) fn node(id: &str, body: NodeBody) -> PatchNode {
    PatchNode {
        id: id.to_owned(),
        body,
        position: Position { x: 600.0, y: 300.0 },
        size: None,
        label: None,
    }
}

pub(super) fn wire(from: (&str, &str), to: (&str, &str)) -> PatchEdge {
    let end = |(node, port): (&str, &str)| PortRef {
        node: node.to_owned(),
        port: port.to_owned(),
    };
    PatchEdge {
        from: end(from),
        to: end(to),
    }
}

fn encoder(encoder_type: &str) -> NodeBody {
    NodeBody::Encoder(EncoderNode {
        encoder_type: encoder_type.to_owned(),
        settings: serde_json::Value::Null,
        audio: Default::default(),
    })
}

/// Sets the bench radio to `radio_use`, as its Device node's use setting does.
fn used_for(snapshot: &mut WorkspaceSnapshot, radio_use: RadioUse) {
    for held in &mut snapshot.graph.nodes {
        if let NodeBody::Device(device) = &mut held.body {
            device.radio_use = radio_use;
        }
    }
}

pub(super) fn station(encoder_type: &str) -> WorkspaceSnapshot {
    let mut snapshot = virtual_snapshot("transceiver", &[]);
    used_for(&mut snapshot, RadioUse::Both);
    snapshot.graph.nodes.extend([
        node("mic", NodeBody::Microphone(MicrophoneNode::default())),
        node("mod", encoder(encoder_type)),
        node("tx", NodeBody::Transmit(TransmitNode::default())),
    ]);
    snapshot.graph.edges.extend([
        wire(("mic", "audio"), ("mod", "audio")),
        wire(("mod", "baseband"), ("tx", "baseband")),
        wire(("tx", "transmit"), ("device", "transmit")),
    ]);
    snapshot
}

pub(super) async fn on_the_bench(app: &Router, snapshot: &WorkspaceSnapshot) {
    let workspace = put_active_workspace(app, snapshot).await;
    apply(app, workspace).await;
}

pub(super) async fn act(
    app: &Router,
    node: &str,
    action: serde_json::Value,
) -> (StatusCode, String) {
    let path = format!("/api/workspaces/active/nodes/{node}/actions");
    let (status, body) = request(app.clone(), "POST", &path, Some(&action.to_string())).await;
    (status, String::from_utf8_lossy(&body).into_owned())
}

pub(super) async fn acted(app: &Router, node: &str, action: serde_json::Value) -> NodeActed {
    let (status, body) = act(app, node, action).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    serde_json::from_str(&body).expect("json")
}

pub(super) fn arm() -> serde_json::Value {
    serde_json::json!({"action": "transmit", "with": {"do": "arm"}})
}

fn disarm() -> serde_json::Value {
    serde_json::json!({"action": "transmit", "with": {"do": "disarm"}})
}

pub(super) fn send(message: &serde_json::Value) -> serde_json::Value {
    serde_json::json!({"action": "send", "with": {"message": message}})
}

pub(super) async fn transmitting(app: &Router) -> Option<TransmitStatus> {
    get_state(app)
        .await
        .device_sets
        .into_iter()
        .find_map(|set| set.transmit)
}

async fn until(app: &Router, what: &str, done: impl Fn(&TransmitStatus) -> bool) -> TransmitStatus {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(status) = transmitting(app).await
            && done(&status)
        {
            return status;
        }
        assert!(Instant::now() < deadline, "never {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn an_audio_file_goes_on_the_air_through_an_encoder() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let library = dir.path().join("audio");
    std::fs::create_dir_all(&library).expect("library");
    let tone: Vec<f32> = (0..24_000).map(|n| (n as f32 * 0.13).sin() * 0.5).collect();
    let mut writer =
        sdrmm_recorder::AudioWriter::create(&library.join("tone.wav"), 48_000, 1).expect("create");
    writer.write_frames(&tone).expect("write");
    writer.finalize().expect("finalize");
    let app = recording_router(dir.path());
    let mut snapshot = station("nfm");
    for held in &mut snapshot.graph.nodes {
        if held.id == "mic" {
            held.body = NodeBody::AudioFile(sdrmm_wire::AudioFileNode {
                file: Some("tone.wav".to_owned()),
                ..Default::default()
            });
        }
    }
    on_the_bench(&app, &snapshot).await;
    acted(&app, "tx", arm()).await;
    let play = serde_json::json!({"action": "playback", "with": {"action": "play"}});
    let NodeActed::Playback(playing) = acted(&app, "mic", play).await else {
        panic!("play answers with the playback");
    };
    assert!(!playing.paused);
    let sent = until(&app, "sent the file", |status| {
        status.bursts == 1 && status.phase == TransmitPhase::Idle
    })
    .await;
    let seconds = sent.samples as f64 / sent.sample_rate;
    assert!((0.45..1.5).contains(&seconds), "{seconds} s on the air");
}

#[tokio::test]
async fn an_armed_transmitter_sends_the_message_its_encoder_is_handed() {
    let app = test_router();
    on_the_bench(&app, &station("aprs")).await;
    assert_eq!(transmitting(&app).await, None, "nothing transmits unasked");

    let hello = send(&serde_json::json!({"source": "N0CALL-7", "text": ">hello"}));
    assert_eq!(acted(&app, "mod", hello.clone()).await, NodeActed::Sent);
    assert_eq!(
        transmitting(&app).await,
        None,
        "an unarmed transmitter stays quiet"
    );

    let NodeActed::Armed(armed) = acted(&app, "tx", arm()).await else {
        panic!("arming answers with the status");
    };
    assert_eq!(armed.node, "tx");
    assert_eq!(armed.phase, TransmitPhase::Idle);
    assert_eq!(acted(&app, "mod", hello).await, NodeActed::Sent);
    let sent = until(&app, "sent the burst", |status| {
        status.bursts == 1 && status.phase == TransmitPhase::Idle
    })
    .await;
    assert!(sent.samples > 0);
    assert_eq!(sent.error, None);

    let (status, body) = act(&app, "mod", send(&serde_json::json!({"text": "x"}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("source"), "{body}");

    assert_eq!(acted(&app, "tx", disarm()).await, NodeActed::Disarmed);
    assert_eq!(transmitting(&app).await, None);
    let (status, body) = act(&app, "tx", disarm()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("Not armed"), "{body}");
}

#[tokio::test]
async fn a_message_the_encoder_refuses_shows_on_its_node() {
    let (app, state) = test_router_with_state();
    on_the_bench(&app, &station("ft8")).await;
    let cq = send(&serde_json::json!({"text": "CQ K1ABC FN42"}));
    let mut refused = Vec::new();
    for _ in 0..7 {
        let (status, body) = act(&app, "mod", cq.clone()).await;
        if status != StatusCode::OK {
            assert_eq!(status, StatusCode::BAD_REQUEST);
            refused.push(body);
        }
    }
    assert!(
        refused
            .first()
            .is_some_and(|body| body.contains("already wait")),
        "{refused:?}"
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    while state.problems.of("mod").is_empty() {
        assert!(Instant::now() < deadline, "the refusal went unsaid");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let told = state.problems.of("mod");
    assert!(told[0].contains("already wait"), "{told:?}");
}

#[tokio::test]
async fn a_transmitter_is_refused_until_its_wiring_can_carry_a_signal() {
    let app = test_router();
    let mut loose = station("nfm");
    loose
        .graph
        .edges
        .retain(|edge| edge.to.port != "transmit" && edge.to.port != "baseband");
    on_the_bench(&app, &loose).await;
    let (status, body) = act(&app, "tx", arm()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("radio's transmit input"), "{body}");

    loose
        .graph
        .edges
        .push(wire(("tx", "transmit"), ("device", "transmit")));
    on_the_bench(&app, &loose).await;
    let (_, body) = act(&app, "tx", arm()).await;
    assert!(
        body.contains("Wire an encoder, a channel or a lane"),
        "{body}"
    );

    on_the_bench(&app, &station("")).await;
    let (_, body) = act(&app, "tx", arm()).await;
    assert!(body.contains("Pick the encoder's mode"), "{body}");

    let (status, body) = act(&app, "mod", arm()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("not a transmitter"), "{body}");
    let (status, _) = act(&app, "nobody", arm()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let mut deaf = virtual_snapshot("quad", &[]);
    deaf.graph.nodes.extend([
        node("mod", encoder("nfm")),
        node("tx", NodeBody::Transmit(TransmitNode::default())),
    ]);
    deaf.graph.edges.extend([
        wire(("mod", "baseband"), ("tx", "baseband")),
        wire(("tx", "transmit"), ("device", "transmit")),
    ]);
    on_the_bench(&app, &deaf).await;
    let (status, body) = act(&app, "tx", arm()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("does not transmit"), "{body}");
}

#[tokio::test]
async fn an_armed_transmitter_follows_the_patch() {
    let (app, state) = test_router_with_state();
    let mut snapshot = station("nfm");
    on_the_bench(&app, &snapshot).await;
    acted(&app, "tx", arm()).await;
    let spoken = crate::encoders::speak(&state, "mic", &vec![0.1; 4_800]);
    assert_eq!(spoken, 1, "the microphone reaches its transmitter");
    until(&app, "keyed on voice", |status| status.bursts == 1).await;

    let quieter = TransmitSettings {
        level_db: -12.0,
        ..TransmitSettings::default()
    };
    for held in &mut snapshot.graph.nodes {
        if let NodeBody::Transmit(body) = &mut held.body {
            body.settings = quieter.clone();
        }
    }
    put_active_workspace(&app, &snapshot).await;
    let followed = until(&app, "followed the saved level", |status| {
        status.settings == quieter
    })
    .await;
    assert_eq!(followed.bursts, 1, "a level change keeps it armed");

    snapshot
        .graph
        .edges
        .retain(|edge| edge.to.port != "transmit");
    put_active_workspace(&app, &snapshot).await;
    let deadline = Instant::now() + Duration::from_secs(20);
    while transmitting(&app).await.is_some() {
        assert!(
            Instant::now() < deadline,
            "an unwired transmitter stayed armed"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        crate::encoders::speak(&state, "mic", &[0.0; 480]),
        1,
        "the encoder still feeds the transmitter wired to it"
    );
    snapshot
        .graph
        .edges
        .retain(|edge| edge.to.port != "baseband");
    put_active_workspace(&app, &snapshot).await;
    let deadline = Instant::now() + Duration::from_secs(20);
    while state.engine.runs_encoder("mod") {
        assert!(Instant::now() < deadline, "an unwired encoder kept running");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(crate::encoders::speak(&state, "mic", &[0.0; 480]), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn speech_on_the_socket_keys_the_transmitter_its_microphone_feeds() {
    let (app, _state) = test_router_with_state();
    on_the_bench(&app, &station("nfm")).await;
    acted(&app, "tx", arm()).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let served = app.clone();
    tokio::spawn(async move { axum::serve(listener, served).await });
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/api/ws"))
        .await
        .expect("connect");
    let speak = sdrmm_wire::ClientCommand::Speak {
        node: "mic".to_owned(),
        pcm: sdrmm_wire::encode_microphone_pcm(&vec![0.1; 4_800]),
    };
    ws.send(tokio_tungstenite::tungstenite::Message::text(
        serde_json::to_string(&speak).expect("command json"),
    ))
    .await
    .expect("speak");
    let keyed = until(&app, "keyed from the socket", |status| status.bursts == 1).await;
    assert_eq!(keyed.error, None);
}

#[tokio::test]
async fn an_encoders_audio_settings_follow_into_the_running_encoder() {
    let (app, state) = test_router_with_state();
    let mut snapshot = station("nfm");
    on_the_bench(&app, &snapshot).await;
    acted(&app, "tx", arm()).await;
    let notched = AudioProcessing {
        auto_notch: true,
        ..AudioProcessing::default()
    };
    for held in &mut snapshot.graph.nodes {
        if let NodeBody::Encoder(body) = &mut held.body {
            body.audio = notched.clone();
        }
    }
    put_active_workspace(&app, &snapshot).await;
    let deadline = Instant::now() + Duration::from_secs(20);
    while state
        .engine
        .encoder_spec("mod")
        .is_none_or(|spec| spec.audio != notched)
    {
        assert!(
            Instant::now() < deadline,
            "the audio settings never arrived"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(crate::encoders::speak(&state, "mic", &vec![0.1; 4_800]), 1);
    let keyed = until(&app, "keyed through the chain", |status| status.bursts == 1).await;
    assert_eq!(keyed.error, None);
}

#[tokio::test]
async fn a_radio_set_to_receive_keeps_its_transmitter_off_the_air() {
    let app = test_router();
    let mut snapshot = station("nfm");
    used_for(&mut snapshot, RadioUse::Receive);
    on_the_bench(&app, &snapshot).await;
    let (status, body) = act(&app, "tx", arm()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains(sdrmm_engine::SET_TO_RECEIVE), "{body}");

    used_for(&mut snapshot, RadioUse::Both);
    put_active_workspace(&app, &snapshot).await;
    acted(&app, "tx", arm()).await;

    used_for(&mut snapshot, RadioUse::Send);
    put_active_workspace(&app, &snapshot).await;
    let radio = get_state(&app).await.device_sets.remove(0);
    assert_eq!(radio.radio_use, RadioUse::Send);
    assert_eq!(
        radio.activity,
        RadioActivity::Idle,
        "armed, not keyed, not listening"
    );

    used_for(&mut snapshot, RadioUse::Receive);
    put_active_workspace(&app, &snapshot).await;
    assert_eq!(
        transmitting(&app).await,
        None,
        "receive takes it off the air"
    );
}

#[tokio::test]
async fn a_channels_audio_keys_the_transmitter_it_is_wired_to() {
    channel_keys(AudioProcessing::default()).await;
}

#[tokio::test]
async fn a_channels_processed_audio_keys_the_transmitter_it_is_wired_to() {
    channel_keys(AudioProcessing {
        auto_notch: true,
        ..AudioProcessing::default()
    })
    .await;
}

async fn channel_keys(audio: AudioProcessing) {
    let app = test_router();
    let mut snapshot = virtual_snapshot("transceiver", &[("ear", "nfm", "iq")]);
    used_for(&mut snapshot, RadioUse::Both);
    for held in &mut snapshot.graph.nodes {
        if let NodeBody::Channel(channel) = &mut held.body {
            channel.audio = audio.clone();
        }
    }
    snapshot.graph.nodes.extend([
        node("mod", encoder("nfm")),
        node("tx", NodeBody::Transmit(TransmitNode::default())),
    ]);
    snapshot.graph.edges.extend([
        wire(("ear", "audio"), ("mod", "audio")),
        wire(("mod", "baseband"), ("tx", "baseband")),
        wire(("tx", "transmit"), ("device", "transmit")),
    ]);
    on_the_bench(&app, &snapshot).await;
    acted(&app, "tx", arm()).await;
    let keyed = until(&app, "keyed by the channel", |status| status.bursts >= 1).await;
    assert_eq!(keyed.error, None);
    assert_eq!(acted(&app, "tx", disarm()).await, NodeActed::Disarmed);
}

#[tokio::test]
async fn a_channels_baseband_wired_to_a_transmitter_is_what_it_sends() {
    let app = test_router();
    let mut snapshot = virtual_snapshot("transceiver", &[("ear", "nfm", "iq")]);
    used_for(&mut snapshot, RadioUse::Both);
    snapshot
        .graph
        .nodes
        .push(node("tx", NodeBody::Transmit(TransmitNode::default())));
    snapshot.graph.edges.extend([
        wire(("ear", "baseband"), ("tx", "baseband")),
        wire(("tx", "transmit"), ("device", "transmit")),
    ]);
    on_the_bench(&app, &snapshot).await;
    acted(&app, "tx", arm()).await;
    let sending = until(&app, "sent the channel", |status| {
        status.phase == TransmitPhase::OnAir
    })
    .await;
    assert_eq!(sending.error, None);
    assert_eq!(acted(&app, "tx", disarm()).await, NodeActed::Disarmed);
}

fn microphone_send(snapshot: &mut WorkspaceSnapshot, send: sdrmm_wire::SendMode) {
    for held in &mut snapshot.graph.nodes {
        if let NodeBody::Microphone(body) = &mut held.body {
            body.send = send;
        }
    }
}

#[tokio::test]
async fn voice_activity_microphone_drops_quiet_frames() {
    let (app, state) = test_router_with_state();
    let mut snapshot = station("nfm");
    microphone_send(&mut snapshot, sdrmm_wire::SendMode::VoiceActivity);
    on_the_bench(&app, &snapshot).await;
    acted(&app, "tx", arm()).await;
    assert_eq!(
        crate::encoders::speak(&state, "mic", &vec![0.0005; 4_800]),
        0
    );
}

/// A loud vowel-like buzz: a 120 Hz pulse train through two formants, as speech scores.
fn voiced(samples: usize) -> Vec<f32> {
    let rate = 48_000.0_f32;
    let formant = |hz: f32| std::f32::consts::TAU * hz / rate;
    let (w1, w2) = (formant(730.0), formant(1_090.0));
    let (mut a, mut av, mut b, mut bv, mut phase) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
    let raw: Vec<f32> = (0..samples)
        .map(|i| {
            let last = phase;
            phase = (phase + (120.0 + 30.0 * (i as f32 / rate * 1.3).sin()) / rate).fract();
            let pulse = f32::from(phase < last);
            av = av * 0.993 - w1 * a + pulse;
            a += w1 * av;
            bv = bv * 0.993 - w2 * b + pulse;
            b += w2 * bv;
            a + 0.5 * b
        })
        .collect();
    let peak = raw
        .iter()
        .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
    raw.iter().map(|sample| sample * 0.5 / peak).collect()
}

#[tokio::test]
async fn voice_activity_microphone_opens_on_a_loud_voice() {
    let (app, state) = test_router_with_state();
    let mut snapshot = station("nfm");
    microphone_send(&mut snapshot, sdrmm_wire::SendMode::VoiceActivity);
    on_the_bench(&app, &snapshot).await;
    acted(&app, "tx", arm()).await;
    let taken: usize = voiced(100 * 960)
        .chunks(960)
        .map(|frame| crate::encoders::speak(&state, "mic", frame))
        .sum();
    assert!(taken > 0, "a loud voice never opened the microphone");
}

#[tokio::test]
async fn continuous_microphone_passes_quiet_frames() {
    let (app, state) = test_router_with_state();
    let mut snapshot = station("nfm");
    microphone_send(&mut snapshot, sdrmm_wire::SendMode::Continuous);
    on_the_bench(&app, &snapshot).await;
    acted(&app, "tx", arm()).await;
    assert_eq!(
        crate::encoders::speak(&state, "mic", &vec![0.0005; 4_800]),
        1
    );
}

#[tokio::test]
async fn a_source_feeds_an_encoder_while_the_encoder_is_wired() {
    let (app, state) = test_router_with_state();
    let mut snapshot = station("nfm");
    on_the_bench(&app, &snapshot).await;
    let feeds = || crate::encoders::feeds_encoder(&state.engine, &state.resolved.current(), "mic");
    assert!(feeds(), "a wired encoder runs armed or not");
    assert!(!crate::encoders::feeds_encoder(
        &state.engine,
        &state.resolved.current(),
        "mod"
    ));
    let mut changes = state.encoders.subscribe_changes();
    changes.mark_unchanged();
    snapshot
        .graph
        .edges
        .retain(|edge| edge.to.port != "baseband");
    put_active_workspace(&app, &snapshot).await;
    let deadline = Instant::now() + Duration::from_secs(20);
    while feeds() {
        assert!(
            Instant::now() < deadline,
            "the unwired encoder kept running"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::timeout(Duration::from_secs(5), changes.changed())
        .await
        .expect("an encoder stopping wakes who feeds it")
        .expect("hub");
}

/// An encoder wired only to a recorder, its microphone wired only to another.
fn studio() -> WorkspaceSnapshot {
    let mut snapshot = virtual_snapshot("transceiver", &[]);
    snapshot.graph.nodes.extend([
        node("mic", NodeBody::Microphone(MicrophoneNode::default())),
        node("mod", encoder("nfm")),
        node(
            "base",
            NodeBody::Recorder(sdrmm_wire::RecorderNode {
                recording: true,
                pre_roll_s: 0,
            }),
        ),
        node(
            "takes",
            NodeBody::AudioRecorder(sdrmm_wire::AudioRecorderNode {
                recording: true,
                ..Default::default()
            }),
        ),
    ]);
    snapshot.graph.edges.extend([
        wire(("mic", "audio"), ("mod", "audio")),
        wire(("mic", "audio"), ("takes", "audio")),
        wire(("mod", "baseband"), ("base", "baseband")),
    ]);
    snapshot
}

#[tokio::test]
async fn an_encoder_and_a_microphone_record_with_no_radio_in_the_way() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let (app, state) = recording_router_with_state(dir.path());
    on_the_bench(&app, &studio()).await;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let streams = get_state(&app).await.node_streams;
        let encoded = streams
            .iter()
            .any(|stream| stream.node == "mod" && stream.baseband_recording.is_some());
        let voiced = streams
            .iter()
            .any(|stream| stream.node == "mic" && !stream.audio_recordings.is_empty());
        if encoded && voiced {
            break;
        }
        assert!(Instant::now() < deadline, "never recorded: {streams:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(crate::encoders::speak(&state, "mic", &vec![0.1; 4_800]), 1);
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let streams = get_state(&app).await.node_streams;
        let frames = streams
            .iter()
            .flat_map(|stream| &stream.audio_recordings)
            .map(|take| take.frames)
            .sum::<u64>();
        if frames >= 4_800 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the voice never reached its take"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The bench transceiver with one transmitter spread over both of its lanes, the second
/// receive lane hearing them.
fn beamed(array: sdrmm_wire::TransmitArrayParams) -> WorkspaceSnapshot {
    let mut snapshot = station("aprs");
    snapshot.graph.edges.retain(|edge| edge.from.node != "tx");
    snapshot.graph.nodes.push(node(
        "beam",
        NodeBody::TransmitArray(sdrmm_wire::TransmitArrayNode { settings: array }),
    ));
    snapshot.graph.edges.extend([
        wire(("tx", "transmit"), ("beam", "transmit")),
        wire(("beam", "transmit"), ("device", "transmit")),
        wire(("beam", "transmit2"), ("device", "transmit2")),
        wire(("device", "iq2"), ("beam", "probe")),
    ]);
    snapshot
}

fn calibrate() -> serde_json::Value {
    serde_json::json!({"action": "transmit_array", "with": {"do": "calibrate"}})
}

async fn until_array(
    app: &Router,
    what: &str,
    done: impl Fn(&sdrmm_wire::TransmitArrayStatus) -> bool,
) -> sdrmm_wire::TransmitArrayStatus {
    until(app, what, |status| status.array.as_ref().is_some_and(&done))
        .await
        .array
        .expect("an array")
}

/// Moves the bench radio off the frequency every other test sends on. The virtual radios share
/// one ether, and a calibration must not hear another test's transmitter.
async fn on_its_own_frequency(app: &Router, state: &AppState, center_hz: f64) {
    let radio = get_state(app).await.device_sets[0].id;
    state
        .engine
        .patch_device(
            radio,
            sdrmm_wire::DeviceSettings {
                center_hz: Some(center_hz),
                tuning: Some(sdrmm_wire::Tuning::Manual),
                ..sdrmm_wire::DeviceSettings::default()
            },
        )
        .expect("retuned");
}

#[tokio::test]
async fn a_transmit_array_spreads_its_transmitter_over_the_lanes_it_is_wired_to() {
    let (app, state) = test_router_with_state();
    let (status, body) = act(&app, "beam", calibrate()).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    on_the_bench(&app, &beamed(sdrmm_wire::TransmitArrayParams::default())).await;
    on_its_own_frequency(&app, &state, 437_300_000.0).await;
    let (status, body) = act(&app, "beam", calibrate()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("Not armed"), "{body}");

    let NodeActed::Armed(armed) = acted(&app, "tx", arm()).await else {
        panic!("arming answers with the status");
    };
    assert_eq!(armed.node, "tx");
    let pointed = until_array(&app, "pointed", |array| array.beam.steer_deg.is_some()).await;
    assert_eq!(pointed.node, "beam");
    assert_eq!(pointed.beam.steer_deg, Some(0.0));
    assert_eq!(pointed.lanes, [0, 1]);

    let turned = sdrmm_wire::TransmitArrayParams {
        azimuth_deg: 90.0,
        ..sdrmm_wire::TransmitArrayParams::default()
    };
    on_the_bench(&app, &beamed(turned)).await;
    until_array(&app, "turned with the patch", |array| {
        array.beam.steer_deg == Some(90.0)
    })
    .await;

    assert_eq!(
        acted(&app, "beam", calibrate()).await,
        NodeActed::Calibrating
    );
    until_array(&app, "started calibrating", |beam| {
        beam.calibrating.is_some()
    })
    .await;
    let done = until_array(&app, "calibrated", |beam| beam.calibrating.is_none()).await;
    assert_eq!(done.error, None);
    assert!(done.calibrated);

    let mut one_lane = beamed(sdrmm_wire::TransmitArrayParams::default());
    one_lane
        .graph
        .edges
        .retain(|edge| edge.to.port != "transmit2");
    on_the_bench(&app, &one_lane).await;
    assert_eq!(
        transmitting(&app).await,
        None,
        "an array left with one lane comes off the air"
    );
}

#[tokio::test]
async fn a_transmitter_wired_to_a_radios_second_lane_sends_on_it() {
    let (app, state) = test_router_with_state();
    let mut snapshot = station("aprs");
    for edge in &mut snapshot.graph.edges {
        if edge.from.node == "tx" {
            edge.to.port = "transmit2".to_owned();
        }
    }
    on_the_bench(&app, &snapshot).await;
    let wired = crate::transmit::wired(&state.resolved.current(), "tx").expect("wired");
    assert_eq!(wired.request.lanes, [1]);
    assert_eq!(wired.request.array, None);
    let NodeActed::Armed(armed) = acted(&app, "tx", arm()).await else {
        panic!("arming answers with the status");
    };
    assert_eq!(armed.error, None);
}

/// The bench transceiver sending a MIMO link from both transmit lanes and taking it apart
/// over both receive lanes.
fn linked() -> WorkspaceSnapshot {
    let mut snapshot = beamed(sdrmm_wire::TransmitArrayParams::default());
    for held in &mut snapshot.graph.nodes {
        if held.id == "mod" {
            held.body = encoder("mimo_link");
        }
    }
    snapshot
        .graph
        .edges
        .retain(|edge| edge.to.port != "probe" && edge.from.node != "mic");
    snapshot.graph.nodes.retain(|held| held.id != "mic");
    snapshot.graph.nodes.extend([
        node("ears", NodeBody::Array(sdrmm_wire::ArrayNode::default())),
        node(
            "link",
            processor_node(&sdrmm_array::mimo_link::MimoLinkParams::default()),
        ),
    ]);
    snapshot.graph.edges.extend([
        wire(("device", "iq"), ("ears", "lane")),
        wire(("device", "iq2"), ("ears", "lane2")),
        wire(("ears", "array"), ("link", "array")),
    ]);
    snapshot
}

#[tokio::test(flavor = "multi_thread")]
async fn two_streams_sent_over_two_lanes_come_back_as_the_text_that_went_in() {
    const TEXT: &str = "two streams, two antennas";
    let (app, state) = test_router_with_state();
    on_the_bench(&app, &linked()).await;
    let (tuned, body) = request(
        app.clone(),
        "PATCH",
        "/api/arrays/ears/tune",
        Some(r#"{"center_hz":441700000}"#),
    )
    .await;
    assert_eq!(
        tuned,
        StatusCode::NO_CONTENT,
        "{}",
        String::from_utf8_lossy(&body)
    );
    let mut decoded = state.engine.subscribe_decoded();
    let NodeActed::Armed(armed) = acted(&app, "tx", arm()).await else {
        panic!("arming answers with the status");
    };
    assert_eq!(armed.error, None);
    let hello = send(&serde_json::json!({"text": TEXT}));
    let deadline = Instant::now() + Duration::from_secs(30);
    let burst = 'heard: loop {
        if Instant::now() >= deadline {
            let (_, arrays) = request(app.clone(), "GET", "/api/arrays", None).await;
            panic!(
                "the link never carried the text: {:?} {}",
                transmitting(&app).await,
                String::from_utf8_lossy(&arrays)
            );
        }
        assert_eq!(acted(&app, "mod", hello.clone()).await, NodeActed::Sent);
        let listen_until = tokio::time::Instant::now() + Duration::from_secs(2);
        while let Ok(Ok(record)) = tokio::time::timeout_at(listen_until, decoded.recv()).await {
            let from_link = record.origin.is_some_and(|origin| origin.node == "link");
            if let Some(data) = record.event.read::<sdrmm_wire::BroadcastData>()
                && from_link
            {
                break 'heard data;
            }
        }
    };
    assert_eq!(burst.bytes, TEXT.as_bytes());
    assert_eq!(burst.media_type, "text/plain");
    let status = transmitting(&app).await.expect("on the air");
    assert_eq!(status.error, None);
    assert_eq!(status.array.expect("an array").lanes, [0, 1]);
}

/// The bench with a channel, rather than the microphone, on the encoder.
fn relay(encoder_type: &str, audio: &AudioProcessing) -> WorkspaceSnapshot {
    let mut snapshot = station(encoder_type);
    snapshot.graph.edges.retain(|edge| edge.from.node != "mic");
    let voice = NodeBody::Channel(sdrmm_wire::ChannelNode {
        channel_type: "nfm".to_owned(),
        tuning_locked: false,
        audio: audio.clone(),
    });
    snapshot.graph.nodes.push(node("voice", voice));
    snapshot.graph.edges.extend([
        wire(("device", "iq"), ("voice", "iq")),
        wire(("voice", "audio"), ("mod", "audio")),
    ]);
    snapshot
}

/// Settles the encoders on `snapshot` once and tells how many channels feed one.
async fn relayed(app: &Router, state: &AppState, snapshot: &WorkspaceSnapshot) -> usize {
    on_the_bench(app, snapshot).await;
    state.resolve_now();
    crate::encoders::settle(state);
    assert_eq!(state.problems.of("mod"), Vec::<String>::new());
    state.encoders.carrying()
}

#[tokio::test]
async fn an_encoder_back_in_a_voice_mode_hears_its_channel_again() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let (app, state) = recording_app_without_reconcilers(dir.path());
    let plain = AudioProcessing::default();
    for (mode, feeds) in [("nfm", 1), ("aprs", 0), ("nfm", 1)] {
        let snapshot = relay(mode, &plain);
        assert_eq!(relayed(&app, &state, &snapshot).await, feeds, "{mode}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[tokio::test]
async fn audio_fx_turned_on_for_a_channel_keeps_it_on_its_encoder() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let (app, state) = recording_app_without_reconcilers(dir.path());
    let plain = relay("nfm", &AudioProcessing::default());
    assert_eq!(relayed(&app, &state, &plain).await, 1);
    let through_fx = AudioProcessing {
        auto_notch: true,
        ..AudioProcessing::default()
    };
    let shaped = relay("nfm", &through_fx);
    assert_eq!(relayed(&app, &state, &shaped).await, 1);
}
