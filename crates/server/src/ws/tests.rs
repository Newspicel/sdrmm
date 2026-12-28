use std::{
    future::IntoFuture,
    time::{Duration, Instant},
};

use sdrmm_wire::{ChannelParams, ChannelSettings, DeviceBackend};

use sdrmm_channels::NfmParams;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite;

use super::*;

mod phone;
mod ports;
mod presence;
mod stress;
mod webtransport;

const WAIT: Duration = Duration::from_secs(5);

fn test_engine() -> Arc<Engine> {
    let mut registry = sdrmm_device::DeviceRegistry::new();
    registry.register(1, Box::new(sdrmm_device_virtual::VirtualDriver::new()));
    Engine::with_registry(registry, None)
}

type WsClient =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn connect(engine: Arc<Engine>) -> WsClient {
    let (addr, _state) = serve_ws(engine).await;
    dial(addr).await
}

async fn serve_ws(engine: Arc<Engine>) -> (std::net::SocketAddr, AppState) {
    let store = Arc::new(crate::Store::open(None).expect("in-memory store"));
    let state = AppState::new(engine, store);
    let (app, background) =
        crate::router_with_state(state.clone(), &crate::ServerOptions::default());
    background.detach();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(axum::serve(listener, app).into_future());
    (addr, state)
}

async fn dial(addr: std::net::SocketAddr) -> WsClient {
    let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/api/ws"))
        .await
        .expect("connect");
    ws
}

async fn send(ws: &mut WsClient, cmd: &ClientCommand) {
    let json = serde_json::to_string(cmd).expect("serialize");
    ws.send(tungstenite::Message::text(json))
        .await
        .expect("send");
}

async fn next_message(ws: &mut WsClient, deadline: Instant, waited: &str) -> tungstenite::Message {
    let left = deadline.saturating_duration_since(Instant::now());
    timeout(left, ws.next())
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {waited}"))
        .expect("socket ended")
        .expect("socket error")
}

async fn next_event_by(ws: &mut WsClient, deadline: Instant) -> ServerEvent {
    loop {
        if let tungstenite::Message::Text(text) = next_message(ws, deadline, "an event").await {
            return serde_json::from_str(text.as_str()).expect("event json");
        }
    }
}

async fn next_error(ws: &mut WsClient) -> String {
    let deadline = Instant::now() + WAIT;
    loop {
        if let ServerEvent::Error { message } = next_event_by(ws, deadline).await {
            return message;
        }
    }
}

async fn next_event(ws: &mut WsClient) -> ServerEvent {
    next_event_by(ws, Instant::now() + WAIT).await
}

async fn next_frame_header(ws: &mut WsClient) -> (u8, u16) {
    let deadline = Instant::now() + WAIT;
    loop {
        if let tungstenite::Message::Binary(buf) = next_message(ws, deadline, "a frame").await {
            let id = u16::from_le_bytes([buf[2], buf[3]]);
            return (buf[1], id);
        }
    }
}

fn nfm_channel(offset_hz: f64) -> ChannelSettings {
    ChannelSettings {
        frequency_hz: 100_000_000.0 + offset_hz,
        squelch: sdrmm_wire::Squelch::Off,
        params: ChannelParams::new("nfm", &NfmParams::default()).expect("nfm settings"),
        blanker: Default::default(),
        if_filter: Default::default(),
    }
}

fn node(id: &str, body: sdrmm_wire::NodeBody) -> sdrmm_wire::PatchNode {
    sdrmm_wire::PatchNode {
        id: id.to_owned(),
        body,
        position: sdrmm_wire::Position { x: 0.0, y: 0.0 },
        size: None,
        label: None,
    }
}

fn of(id: &str, kind: sdrmm_wire::NodeKind) -> sdrmm_wire::PatchNode {
    node(id, sdrmm_wire::NodeBody::default_for(kind))
}

fn wire(from: (&str, &str), to: (&str, &str)) -> sdrmm_wire::PatchEdge {
    sdrmm_wire::PatchEdge {
        from: sdrmm_wire::PortRef {
            node: from.0.to_owned(),
            port: from.1.to_owned(),
        },
        to: sdrmm_wire::PortRef {
            node: to.0.to_owned(),
            port: to.1.to_owned(),
        },
    }
}

fn radio_of(backend: DeviceBackend, key: &str) -> sdrmm_wire::PatchNode {
    node(
        "radio",
        sdrmm_wire::NodeBody::Device(sdrmm_wire::DeviceNode {
            device: Some(sdrmm_wire::DeviceRef {
                backend,
                serial: None,
                key: Some(key.to_owned()),
            }),
            ..sdrmm_wire::DeviceNode::default()
        }),
    )
}

fn radio(key: &str) -> sdrmm_wire::PatchNode {
    radio_of(DeviceBackend::VIRTUAL, key)
}

fn channel(id: &str, channel_type: &str) -> sdrmm_wire::PatchNode {
    node(
        id,
        sdrmm_wire::NodeBody::Channel(sdrmm_wire::ChannelNode {
            channel_type: channel_type.to_owned(),
            tuning_locked: false,
            audio: Default::default(),
        }),
    )
}

fn graph(
    nodes: Vec<sdrmm_wire::PatchNode>,
    edges: Vec<sdrmm_wire::PatchEdge>,
) -> sdrmm_wire::PatchGraph {
    sdrmm_wire::PatchGraph { nodes, edges }
}

async fn apply(state: &AppState, id: i64) {
    let state = state.clone();
    tokio::task::spawn_blocking(move || {
        crate::apply::bring_up_active(&state, id).expect("applies");
        state.resolve_now();
    })
    .await
    .expect("apply task");
}

async fn workspace_on(state: &AppState, graph: sdrmm_wire::PatchGraph) -> i64 {
    let snapshot = sdrmm_wire::WorkspaceSnapshot::new(graph, sdrmm_wire::RackLayout::default());
    let id = state
        .store
        .create_workspace("ports", &snapshot)
        .expect("workspace");
    state.store.activate_workspace(id).expect("activate");
    apply(state, id).await;
    id
}

async fn bench_with(
    engine: Arc<Engine>,
    graph: sdrmm_wire::PatchGraph,
) -> (WsClient, AppState, i64) {
    let (addr, state) = serve_ws(engine).await;
    let id = workspace_on(&state, graph).await;
    (dial(addr).await, state, id)
}

async fn bench(graph: sdrmm_wire::PatchGraph) -> (WsClient, AppState, i64) {
    bench_with(test_engine(), graph).await
}

async fn subscribe_with(
    ws: &mut WsClient,
    node: &str,
    port: &str,
    params: sdrmm_wire::StreamParams,
) {
    send(
        ws,
        &ClientCommand::SubscribePort {
            node: node.to_owned(),
            port: port.to_owned(),
            params,
        },
    )
    .await;
}

async fn subscribe_port(ws: &mut WsClient, node: &str, port: &str) {
    subscribe_with(ws, node, port, sdrmm_wire::StreamParams::default()).await;
}

async fn unsubscribe_port(ws: &mut WsClient, node: &str, port: &str) {
    send(
        ws,
        &ClientCommand::UnsubscribePort {
            node: node.to_owned(),
            port: port.to_owned(),
        },
    )
    .await;
}

async fn next_port_event(ws: &mut WsClient) -> ServerEvent {
    let deadline = Instant::now() + WAIT;
    loop {
        let event = next_event_by(ws, deadline).await;
        if matches!(
            event,
            ServerEvent::PortStream { .. }
                | ServerEvent::PortRefused { .. }
                | ServerEvent::StreamStopped { .. }
        ) {
            return event;
        }
    }
}

async fn port_stream(ws: &mut WsClient) -> (u16, StreamKind, String) {
    match next_port_event(ws).await {
        ServerEvent::PortStream {
            stream_id,
            kind,
            source,
            ..
        } => (stream_id, kind, source),
        other => panic!("expected PortStream, got {other:?}"),
    }
}

async fn stopped(ws: &mut WsClient) -> (u16, StreamKind) {
    match next_port_event(ws).await {
        ServerEvent::StreamStopped { stream_id, kind } => (stream_id, kind),
        other => panic!("expected StreamStopped, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_baseband_port_streams_iq_and_symbols_in_the_media_id_space() {
    let (mut ws, _, _) = bench(graph(
        vec![
            radio("band"),
            channel("voice", "nfm"),
            of("spk", sdrmm_wire::NodeKind::Speaker),
        ],
        vec![
            wire(("radio", "iq"), ("voice", "iq")),
            wire(("voice", "audio"), ("spk", "audio")),
        ],
    ))
    .await;
    subscribe_port(&mut ws, "spk", "audio").await;
    let (audio_id, _, _) = port_stream(&mut ws).await;
    subscribe_port(&mut ws, "voice", "baseband").await;
    let mut ids = std::collections::HashMap::new();
    for _ in 0..2 {
        let (stream_id, kind, source) = port_stream(&mut ws).await;
        assert_eq!(source, "voice");
        assert!(
            stream_id >= MEDIA_ID_BASE,
            "{kind:?} id {stream_id:#x} collides with the spectrum range"
        );
        ids.insert(kind, stream_id);
    }
    let iq_id = ids[&StreamKind::Iq];
    let symbols_id = ids[&StreamKind::Symbols];
    assert!(iq_id != audio_id && symbols_id != audio_id && iq_id != symbols_id);

    loop {
        let (kind, stream_id) = next_frame_header(&mut ws).await;
        if kind == sdrmm_wire::FrameKind::IqI16 as u8 {
            assert_eq!(stream_id, iq_id);
            break;
        }
    }

    unsubscribe_port(&mut ws, "voice", "baseband").await;
    let gone = [stopped(&mut ws).await, stopped(&mut ws).await];
    assert!(gone.contains(&(iq_id, StreamKind::Iq)));
    assert!(gone.contains(&(symbols_id, StreamKind::Symbols)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_port_derives_a_spectrum_from_its_own_signal_only_when_asked() {
    let (mut ws, _, _) = bench(graph(
        vec![
            radio("band"),
            channel("voice", "nfm"),
            of("spk", sdrmm_wire::NodeKind::Speaker),
        ],
        vec![
            wire(("radio", "iq"), ("voice", "iq")),
            wire(("voice", "audio"), ("spk", "audio")),
        ],
    ))
    .await;
    subscribe_port(&mut ws, "spk", "audio").await;
    let (audio_id, kind, _) = port_stream(&mut ws).await;
    assert_eq!(kind, StreamKind::Audio);

    subscribe_with(
        &mut ws,
        "spk",
        "audio",
        sdrmm_wire::StreamParams {
            fps: 30,
            bins: 512,
            spectrum: true,
            ..Default::default()
        },
    )
    .await;
    let (spectrum_id, kind, source) = port_stream(&mut ws).await;
    assert_eq!((kind, source.as_str()), (StreamKind::Spectrum, "voice"));
    assert!(
        spectrum_id < MEDIA_ID_BASE,
        "a derived spectrum takes a spectrum id, got {spectrum_id:#x}"
    );

    loop {
        let (kind, stream_id) = next_frame_header(&mut ws).await;
        if kind == sdrmm_wire::FrameKind::Spectrum as u8 {
            assert_eq!(stream_id, spectrum_id);
            break;
        }
    }

    subscribe_with(
        &mut ws,
        "spk",
        "audio",
        sdrmm_wire::StreamParams {
            fps: 30,
            bins: 512,
            spectrum: false,
            ..Default::default()
        },
    )
    .await;
    assert_eq!(
        stopped(&mut ws).await,
        (spectrum_id, StreamKind::Spectrum),
        "dropping the ask stops the derived stream and leaves the audio running"
    );
    unsubscribe_port(&mut ws, "spk", "audio").await;
    assert_eq!(stopped(&mut ws).await, (audio_id, StreamKind::Audio));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_video_port_streams_only_pictures_in_the_media_id_space() {
    let (mut ws, _, _) = bench(graph(
        vec![
            radio("band"),
            channel("picture", "atv"),
            of("screen", sdrmm_wire::NodeKind::Video),
        ],
        vec![
            wire(("radio", "iq"), ("picture", "iq")),
            wire(("picture", "video"), ("screen", "video")),
        ],
    ))
    .await;
    subscribe_port(&mut ws, "screen", "video").await;
    let (video_id, video, from) = port_stream(&mut ws).await;
    assert_eq!((video, from.as_str()), (StreamKind::Video, "picture"));
    assert!(video_id >= MEDIA_ID_BASE);
    unsubscribe_port(&mut ws, "screen", "video").await;
    assert_eq!(stopped(&mut ws).await, (video_id, StreamKind::Video));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_browser_hello_names_the_protocol_and_no_phone() {
    let mut ws = connect(test_engine()).await;
    match next_event(&mut ws).await {
        ServerEvent::Hello {
            protocol, phone, ..
        } => {
            assert_eq!(protocol, API_PROTOCOL);
            assert_eq!(phone, None);
        }
        other => panic!("expected Hello, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pose_from_a_browser_socket_is_refused() {
    let mut ws = connect(test_engine()).await;
    assert!(matches!(
        next_event(&mut ws).await,
        ServerEvent::Hello { .. }
    ));
    send(
        &mut ws,
        &ClientCommand::PublishPose {
            fix: None,
            error: Some("No GPS".to_owned()),
        },
    )
    .await;
    match next_event(&mut ws).await {
        ServerEvent::Error { message } => assert_eq!(message, POSE_NEEDS_PHONE),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn two_lanes_of_one_radio_stream_independently() {
    let (mut ws, _, _) = bench(graph(
        vec![
            radio("array4"),
            of("first", sdrmm_wire::NodeKind::Scope),
            of("third", sdrmm_wire::NodeKind::Scope),
        ],
        vec![
            wire(("radio", "iq"), ("first", "iq")),
            wire(("radio", "iq3"), ("third", "iq")),
        ],
    ))
    .await;
    let params = sdrmm_wire::StreamParams {
        fps: 30,
        bins: 64,
        spectrum: false,
        ..Default::default()
    };
    subscribe_with(&mut ws, "first", "iq", params).await;
    let (lane0, _, _) = port_stream(&mut ws).await;
    subscribe_with(&mut ws, "third", "iq", params).await;
    let (lane2, _, _) = port_stream(&mut ws).await;
    assert_ne!(lane0, lane2, "each lane needs an id of its own to demux on");

    let mut seen = std::collections::HashSet::new();
    while seen.len() < 2 {
        let (kind, stream_id) = next_frame_header(&mut ws).await;
        assert_eq!(kind, sdrmm_wire::FrameKind::Spectrum as u8);
        assert!(stream_id == lane0 || stream_id == lane2, "{stream_id}");
        seen.insert(stream_id);
    }

    unsubscribe_port(&mut ws, "first", "iq").await;
    assert_eq!(stopped(&mut ws).await, (lane0, StreamKind::Spectrum));
    for _ in 0..8 {
        let (_, stream_id) = next_frame_header(&mut ws).await;
        if stream_id == lane2 {
            return;
        }
    }
    panic!("the other lane stopped when its neighbour unsubscribed");
}

#[tokio::test(flavor = "multi_thread")]
async fn spectrum_lifecycle_reports_kind_and_streams_frames() {
    let (mut ws, _, _) = bench(graph(
        vec![radio("band"), of("scope", sdrmm_wire::NodeKind::Scope)],
        vec![wire(("radio", "iq"), ("scope", "iq"))],
    ))
    .await;
    subscribe_with(
        &mut ws,
        "scope",
        "iq",
        sdrmm_wire::StreamParams {
            fps: 30,
            bins: 64,
            spectrum: false,
            ..Default::default()
        },
    )
    .await;
    let (allocated, kind, source) = port_stream(&mut ws).await;
    assert_eq!((kind, source.as_str()), (StreamKind::Spectrum, "radio"));
    assert!(allocated < MEDIA_ID_BASE);
    let (frame, stream_id) = next_frame_header(&mut ws).await;
    assert_eq!(frame, sdrmm_wire::FrameKind::Spectrum as u8);
    assert_eq!(stream_id, allocated);

    unsubscribe_port(&mut ws, "scope", "iq").await;
    assert_eq!(stopped(&mut ws).await, (allocated, StreamKind::Spectrum));

    subscribe_port(&mut ws, "radio", "iq8").await;
    assert_eq!(
        next_port_event(&mut ws).await,
        ServerEvent::PortRefused {
            node: "radio".to_owned(),
            port: "iq8".to_owned(),
            reason: "No such port".to_owned(),
        }
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn audio_ids_disjoint_from_spectrum_and_a_repeat_subscribe_answers_with_the_live_stream() {
    let (mut ws, _, _) = bench(graph(
        vec![
            radio("band"),
            channel("voice", "nfm"),
            of("spk", sdrmm_wire::NodeKind::Speaker),
        ],
        vec![
            wire(("radio", "iq"), ("voice", "iq")),
            wire(("voice", "audio"), ("spk", "audio")),
        ],
    ))
    .await;
    subscribe_port(&mut ws, "spk", "audio").await;
    let (first_id, kind, _) = port_stream(&mut ws).await;
    assert_eq!(kind, StreamKind::Audio);
    assert!(first_id >= MEDIA_ID_BASE);

    subscribe_port(&mut ws, "spk", "audio").await;
    let (again, kind, _) = port_stream(&mut ws).await;
    assert_eq!((again, kind), (first_id, StreamKind::Audio));

    unsubscribe_port(&mut ws, "spk", "audio").await;
    assert_eq!(stopped(&mut ws).await, (first_id, StreamKind::Audio));
}

#[test]
fn audio_id_allocator_wraps_within_range_and_skips_live_ids() {
    let mut next = MEDIA_ID_BASE;
    let live = [MEDIA_ID_BASE, MEDIA_ID_BASE + 1];
    assert_eq!(
        alloc_stream_id(&mut next, MEDIA_ID_BASE..=u16::MAX, |id| live.contains(&id)),
        Some(MEDIA_ID_BASE + 2)
    );

    let mut next = u16::MAX;
    assert_eq!(
        alloc_stream_id(&mut next, MEDIA_ID_BASE..=u16::MAX, |_| false),
        Some(u16::MAX)
    );
    assert_eq!(
        next, MEDIA_ID_BASE,
        "must wrap into the audio range, not to 0"
    );

    let mut next = MEDIA_ID_BASE;
    assert_eq!(
        alloc_stream_id(&mut next, MEDIA_ID_BASE..=u16::MAX, |_| true),
        None
    );
}

#[test]
fn throttle_paces_on_the_sample_clock_not_on_arrival() {
    const RATE: f32 = 2_000_000.0;
    let hop = (RATE / 30.0) as u64;
    for (fps, expected) in [(30u16, 300i64), (20, 200), (10, 100), (60, 300)] {
        let mut throttle = FrameThrottle::new(fps);
        let mut admitted: i64 = 0;
        for i in 0..300 {
            if throttle.admit(i * hop, RATE) {
                admitted += 1;
            }
        }
        assert!(
            (admitted - expected).abs() <= 3,
            "fps {fps}: delivered {admitted}, wanted ~{expected}"
        );
    }
}

#[test]
fn throttle_admits_a_whole_burst_of_frames() {
    const RATE: f32 = 2_000_000.0;
    let hop = (RATE / 30.0) as u64;
    let mut throttle = FrameThrottle::new(30);
    let mut admitted = 0;
    for i in 0..80u64 {
        if throttle.admit(i * hop, RATE) {
            admitted += 1;
        }
    }
    assert_eq!(admitted, 80, "a burst must not be collapsed to one frame");
}

#[test]
fn throttle_reanchors_when_the_capture_restarts() {
    const RATE: f32 = 2_000_000.0;
    let hop = (RATE / 30.0) as u64;
    let mut throttle = FrameThrottle::new(30);
    for i in 0..100u64 {
        throttle.admit(i * hop, RATE);
    }
    assert!(throttle.admit(0, RATE), "the restarted stream must resume");
    assert!(throttle.admit(hop, RATE));
}

#[tokio::test(flavor = "multi_thread")]
async fn audio_forwarder_sheds_oldest_and_delivers_newest() {
    let (tx, rx) = broadcast::channel::<AudioPacket>(4);
    let (out_tx, mut out_rx) = outbox::channel();
    let task = spawn_audio(MEDIA_ID_BASE, rx, out_tx);

    let last_seq = 20u32;
    for seq in 0..=last_seq {
        tx.send(AudioPacket {
            created_at: Instant::now(),
            seq,
            timestamp: u64::from(seq) * 960,
            channels: 1,
            opus: Arc::from(&[0u8; 4][..]),
        })
        .expect("send");
    }
    drop(tx);

    let mut seqs = Vec::new();
    let mut stopped = false;
    loop {
        let Ok(msg) = timeout(WAIT, out_rx.recv()).await else {
            panic!("timed out draining forwarder");
        };
        let Some(msg) = msg else { break };
        match msg {
            Message::Binary(buf) => {
                seqs.push(u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]));
            }
            Message::Text(text) => {
                let ev: ServerEvent = serde_json::from_str(&text).expect("event json");
                assert!(
                    matches!(
                        ev,
                        ServerEvent::StreamStopped {
                            kind: StreamKind::Audio,
                            ..
                        }
                    ),
                    "unexpected event {ev:?}"
                );
                stopped = true;
            }
            other => panic!("unexpected message {other:?}"),
        }
    }
    task.await.expect("forwarder task");

    assert!(stopped, "closed stream must end with StreamStopped");
    assert!(
        seqs.windows(2).all(|w| w[0] < w[1]),
        "out of order: {seqs:?}"
    );
    assert_eq!(
        seqs.last(),
        Some(&last_seq),
        "newest frame was shed: {seqs:?}"
    );
    assert!(
        seqs.len() < last_seq as usize + 1,
        "stale backlog was not shed: {seqs:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn audio_frames_carry_each_packets_channel_layout() {
    let (tx, rx) = broadcast::channel::<AudioPacket>(4);
    let (out_tx, mut out_rx) = outbox::channel();
    let task = spawn_audio(MEDIA_ID_BASE, rx, out_tx);

    for (seq, channels) in [(0u32, 1u8), (1, 2)] {
        tx.send(AudioPacket {
            created_at: Instant::now(),
            seq,
            timestamp: u64::from(seq) * 960,
            channels,
            opus: Arc::from(&[0u8; 4][..]),
        })
        .expect("send");
        let Ok(Some(Message::Binary(buf))) = timeout(WAIT, out_rx.recv()).await else {
            panic!("no audio frame for seq {seq}");
        };
        assert_eq!(buf[16], channels, "layout of packet {seq}");
    }

    drop(tx);
    let _ = timeout(WAIT, out_rx.recv()).await;
    task.await.expect("forwarder task");
}

#[tokio::test]
async fn client_count_tracks_connections_and_invalidates() {
    let engine = test_engine();
    let mut events = engine.subscribe_events();
    let (addr, state) = serve_ws(engine).await;
    let count = || state.clients.load(atomic::Ordering::Relaxed);

    let first = dial(addr).await;
    wait_for(&mut events, StateScope::Clients).await;
    assert_eq!(count(), 1);

    let second = dial(addr).await;
    wait_for(&mut events, StateScope::Clients).await;
    assert_eq!(count(), 2);

    drop(second);
    wait_for(&mut events, StateScope::Clients).await;
    assert_eq!(count(), 1);
    drop(first);
    wait_for(&mut events, StateScope::Clients).await;
    assert_eq!(count(), 0);
}

async fn wait_for(events: &mut broadcast::Receiver<ServerEvent>, scope: StateScope) {
    let deadline = Instant::now() + WAIT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let ev = timeout(remaining, events.recv())
            .await
            .expect("scope within timeout")
            .expect("event");
        if matches!(ev, ServerEvent::StateChanged { scope: got } if got == scope) {
            return;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn spectrum_resumes_after_a_reconnect_without_a_resubscribe() {
    let die = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut registry = sdrmm_device::DeviceRegistry::new();
    registry.register(1, Box::new(FaultingDriver { die: die.clone() }));
    let engine = Engine::with_registry(registry, None);
    let (mut ws, state, _) = bench_with(
        engine,
        graph(
            vec![
                radio_of(DeviceBackend::RTLSDR, "faulting"),
                of("scope", sdrmm_wire::NodeKind::Scope),
            ],
            vec![wire(("radio", "iq"), ("scope", "iq"))],
        ),
    )
    .await;
    subscribe_with(
        &mut ws,
        "scope",
        "iq",
        sdrmm_wire::StreamParams {
            fps: 30,
            bins: 64,
            spectrum: false,
            ..Default::default()
        },
    )
    .await;
    let (first, _, _) = port_stream(&mut ws).await;
    assert_eq!(next_frame_header(&mut ws).await.1, first);

    die.store(true, std::sync::atomic::Ordering::SeqCst);
    let deadline = Instant::now() + WAIT;
    while state.engine.snapshot().device_sets[0].status != sdrmm_wire::DeviceSetStatus::Error {
        assert!(Instant::now() < deadline, "the device never faulted");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    die.store(false, std::sync::atomic::Ordering::SeqCst);
    state
        .engine
        .hotplug_tick_for_test(&mut None, &mut std::collections::HashSet::new());
    assert_eq!(
        state.engine.snapshot().device_sets[0].status,
        sdrmm_wire::DeviceSetStatus::Running
    );

    let mut live = first;
    let deadline = Instant::now() + WAIT;
    loop {
        let msg = timeout(WAIT, ws.next())
            .await
            .expect("message within timeout")
            .expect("stream open")
            .expect("message");
        match msg {
            tungstenite::Message::Binary(bytes) => {
                if bytes.first() == Some(&sdrmm_wire::PROTOCOL_VERSION)
                    && u16::from_le_bytes([bytes[2], bytes[3]]) == live
                {
                    break;
                }
            }
            tungstenite::Message::Text(text) => {
                if let ServerEvent::PortStream { stream_id, .. } =
                    serde_json::from_str(&text).expect("event")
                {
                    live = stream_id;
                }
            }
            _ => {}
        }
        assert!(Instant::now() < deadline, "no spectrum after the reconnect");
    }
}

struct FaultingDriver {
    die: Arc<std::sync::atomic::AtomicBool>,
}

impl sdrmm_device::DeviceDriver for FaultingDriver {
    fn id(&self) -> DeviceBackend {
        DeviceBackend::RTLSDR
    }

    fn probe(&self) -> Vec<sdrmm_wire::DeviceInfo> {
        vec![sdrmm_wire::DeviceInfo {
            driver: DeviceBackend::RTLSDR,
            key: "faulting".to_string(),
            label: "Faulting mock".to_string(),
            serial: None,
            profile: None,
        }]
    }

    fn open(
        &self,
        _info: &sdrmm_wire::DeviceInfo,
    ) -> Result<Box<dyn sdrmm_device::SdrDevice>, sdrmm_device::DeviceError> {
        Ok(Box::new(FaultingDevice {
            capabilities: sdrmm_wire::Capabilities {
                freq_ranges: Vec::new(),
                sample_rates: Vec::new(),
                sample_rate_ranges: Vec::new(),
                gains: Vec::new(),
                antennas: Vec::new(),
                bandwidths: Vec::new(),
                bandwidth_ranges: Vec::new(),
                bandwidth_auto: false,
                bias_tee: false,
                agc: sdrmm_wire::Agc::None,
                extra: Vec::new(),
                ppm: false,
                duplex: sdrmm_wire::Duplex::RxOnly,
                rx_streams: 1,
                tx_streams: 0,
                per_stream: sdrmm_wire::StreamScope::default(),
                directional: None,
                dc_artifact: sdrmm_wire::DcArtifact::Operator,
                hardware_sweep: false,
                coherence: sdrmm_wire::Coherence::None,
                noise_source: sdrmm_wire::NoiseSource::None,
                retune_keeps_phase: false,
                rx_inputs: Vec::new(),
                clean_fraction: None,
                bank: None,
            },
            settings: sdrmm_wire::DeviceSettings {
                sample_rate: Some(2_048_000.0),
                ..sdrmm_wire::DeviceSettings::default()
            },
            die: self.die.clone(),
            stop: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            worker: None,
        }))
    }
}

struct FaultingDevice {
    capabilities: sdrmm_wire::Capabilities,
    settings: sdrmm_wire::DeviceSettings,
    die: Arc<std::sync::atomic::AtomicBool>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl sdrmm_device::SdrDevice for FaultingDevice {
    fn capabilities(&self) -> &sdrmm_wire::Capabilities {
        &self.capabilities
    }

    fn settings(&self) -> &sdrmm_wire::DeviceSettings {
        &self.settings
    }

    fn apply(
        &mut self,
        settings: &sdrmm_wire::DeviceSettings,
    ) -> Result<(), sdrmm_device::DeviceError> {
        self.settings.merge_from(settings);
        Ok(())
    }

    fn rx_start(
        &mut self,
        sinks: Vec<sdrmm_device::RxSink>,
    ) -> Result<(), sdrmm_device::DeviceError> {
        let mut sink = sdrmm_device::single_rx_sink(sinks)?;
        let die = self.die.clone();
        let stop = self.stop.clone();
        self.worker = Some(std::thread::spawn(move || {
            let block = vec![num_complex::Complex::new(0.1f32, 0.0); 4_096];
            while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                if die.load(std::sync::atomic::Ordering::SeqCst) {
                    sink.fail(sdrmm_device::DeviceError::Io("mock died".to_string()));
                    return;
                }
                sink.push(&block);
                std::thread::sleep(Duration::from_millis(2));
            }
        }));
        Ok(())
    }

    fn rx_stop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn map_workspace(state: &AppState) {
    let mut snapshot = sdrmm_wire::WorkspaceSnapshot::empty();
    for (id, body) in [
        (
            "adsb",
            sdrmm_wire::NodeBody::Channel(sdrmm_wire::ChannelNode {
                channel_type: "adsb".to_owned(),
                tuning_locked: false,
                audio: Default::default(),
            }),
        ),
        ("map", sdrmm_wire::NodeBody::Map),
    ] {
        snapshot.graph.nodes.push(sdrmm_wire::PatchNode {
            id: id.to_owned(),
            body,
            position: sdrmm_wire::Position { x: 0.0, y: 0.0 },
            size: None,
            label: None,
        });
    }
    snapshot.graph.edges.push(sdrmm_wire::PatchEdge {
        from: sdrmm_wire::PortRef {
            node: "adsb".to_owned(),
            port: "events".to_owned(),
        },
        to: sdrmm_wire::PortRef {
            node: "map".to_owned(),
            port: "events".to_owned(),
        },
    });
    let id = state
        .store
        .create_workspace("map", &snapshot)
        .expect("workspace");
    state.store.activate_workspace(id).expect("activate");
    state.resolve_now();
}

fn aircraft(icao: &str) -> sdrmm_wire::DecodedRecord {
    sdrmm_wire::DecodedRecord {
        origin: Some(sdrmm_wire::EventOrigin {
            node: "adsb".to_owned(),
            transmission: 0,
        }),
        sinks: Vec::new(),
        callsign: None,
        device_set: 1,
        channel: 2,
        at: "2026-08-09T12:00:00.000000000Z".to_string(),
        freq_hz: 1_090_000_000.0,
        event: sdrmm_wire::DecoderEvent::of(&sdrmm_channels::AdsbMessage {
            icao: icao.to_string(),
            df: Some(17),
            lat: Some(52.5),
            lon: Some(13.4),
            raw: "8D3C6444".to_string(),
            ..sdrmm_channels::AdsbMessage::default()
        }),
        view: None,
    }
}

fn deliver(state: &AppState, record: sdrmm_wire::DecodedRecord) {
    let mut record = record;
    let resolved = state.resolved.current();
    resolved
        .events
        .route(&mut record, &mut crate::events::Stations::default());
    assert_eq!(
        record.sinks,
        ["map"],
        "the test graph wires adsb into the map"
    );
    let routed = crate::events::Routed {
        source: Some("adsb".to_owned()),
        record,
        workspace: resolved.events.workspace,
        history: false,
    };
    state
        .decoded
        .send(crate::decoded::Decoded::Record(Arc::new(routed)))
        .expect("the sink task listens");
}

async fn snapshot_of(ws: &mut WsClient, node: &str) -> sdrmm_wire::SinkFeed {
    send(
        ws,
        &ClientCommand::SubscribeSink {
            node: node.to_owned(),
        },
    )
    .await;
    loop {
        if let ServerEvent::SinkSnapshot { node: got, feed } = next_event(ws).await {
            assert_eq!(got, node);
            return *feed;
        }
    }
}

async fn wait_for_sink(state: &AppState, node: &str) {
    timeout(WAIT, async {
        while state.sinks.snapshot(node).is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the sink feed appears once the patch resolves");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sink_update_reaches_only_the_sessions_watching_that_sink() {
    let (addr, state) = serve_ws(test_engine()).await;
    map_workspace(&state);
    wait_for_sink(&state, "map").await;
    let mut a = dial(addr).await;
    let mut b = dial(addr).await;
    let mut idle = dial(addr).await;
    assert!(snapshot_of(&mut a, "map").await.entities.is_empty());
    assert!(snapshot_of(&mut b, "map").await.entities.is_empty());
    assert!(matches!(
        next_event(&mut idle).await,
        ServerEvent::Hello { .. }
    ));

    deliver(&state, aircraft("3c6444"));

    for ws in [&mut a, &mut b] {
        loop {
            if let ServerEvent::SinkUpdate { node, update } = next_event(ws).await {
                assert_eq!(node, "map");
                assert_eq!(update.upserts[0].key.id, "3C6444");
                break;
            }
        }
    }
    let quiet = timeout(Duration::from_secs(1), async {
        loop {
            if let ServerEvent::SinkUpdate { .. } = next_event(&mut idle).await {
                return;
            }
        }
    })
    .await;
    assert!(
        quiet.is_err(),
        "a session that watches no sink gets no records"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_late_watcher_gets_what_the_sink_holds() {
    let (addr, state) = serve_ws(test_engine()).await;
    map_workspace(&state);
    wait_for_sink(&state, "map").await;
    deliver(&state, aircraft("3c6444"));
    timeout(WAIT, async {
        while state
            .sinks
            .snapshot("map")
            .is_none_or(|text| !text.as_str().contains("3C6444"))
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the sink took the record");

    let mut ws = dial(addr).await;
    let feed = snapshot_of(&mut ws, "map").await;

    assert_eq!(feed.entities.len(), 1);
    assert!(feed.records.is_empty(), "a map lists no records");
}

#[tokio::test(flavor = "multi_thread")]
async fn watching_a_sink_before_the_patch_holds_it_waits_for_it() {
    let (addr, state) = serve_ws(test_engine()).await;
    let mut ws = dial(addr).await;
    send(
        &mut ws,
        &ClientCommand::SubscribeSink {
            node: "map".to_owned(),
        },
    )
    .await;

    map_workspace(&state);

    loop {
        match next_event(&mut ws).await {
            ServerEvent::SinkSnapshot { node, .. } => {
                assert_eq!(node, "map");
                break;
            }
            ServerEvent::Error { message } => panic!("refused: {message}"),
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn watching_a_node_that_is_no_sink_is_refused() {
    let (addr, state) = serve_ws(test_engine()).await;
    map_workspace(&state);
    wait_for_sink(&state, "map").await;
    let mut ws = dial(addr).await;
    send(
        &mut ws,
        &ClientCommand::SubscribeSink {
            node: "adsb".to_owned(),
        },
    )
    .await;
    loop {
        if let ServerEvent::Error { message } = next_event(&mut ws).await {
            assert_eq!(message, "Not a sink");
            break;
        }
    }
}

#[test]
fn draining_to_the_newest_counts_what_the_channel_lost() {
    let (tx, mut rx) = broadcast::channel::<u8>(2);
    for value in 1..=5u8 {
        tx.send(value).expect("send");
    }
    let mut held = 0u8;
    assert_eq!(newest(&mut rx, &mut held), 5);
    assert_eq!(held, 5);
    assert_eq!(newest(&mut rx, &mut held), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn one_client_too_many_is_turned_away() {
    let (addr, state) = serve_ws(test_engine()).await;
    state.clients.store(MAX_SOCKETS, atomic::Ordering::Relaxed);
    let refused = tokio_tungstenite::connect_async(format!("ws://{addr}/api/ws"))
        .await
        .expect_err("the upgrade is refused");
    assert!(format!("{refused}").contains("503"), "{refused}");
    state.clients.store(0, atomic::Ordering::Relaxed);
    let mut ws = dial(addr).await;
    assert!(matches!(
        next_event(&mut ws).await,
        ServerEvent::Hello { .. }
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_oversized_message_closes_the_socket() {
    let mut ws = connect(test_engine()).await;
    assert!(matches!(
        next_event(&mut ws).await,
        ServerEvent::Hello { .. }
    ));
    let huge = "x".repeat(2 * 1024 * 1024);
    let ended = timeout(WAIT, async {
        if ws.send(tungstenite::Message::text(huge)).await.is_err() {
            return;
        }
        while let Some(Ok(message)) = ws.next().await {
            if matches!(message, tungstenite::Message::Close(_)) {
                return;
            }
        }
    })
    .await;
    assert!(ended.is_ok(), "the socket took a 2 MiB message");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_watches_only_so_many_sinks_and_reaps_the_finished_ones() {
    let (addr, state) = serve_ws(test_engine()).await;
    map_workspace(&state);
    wait_for_sink(&state, "map").await;
    let mut ws = dial(addr).await;
    send(
        &mut ws,
        &ClientCommand::SubscribeSink {
            node: "adsb".to_owned(),
        },
    )
    .await;
    assert_eq!(next_error(&mut ws).await, "Not a sink");

    for pending in 0..sinks::MAX_WATCHED {
        send(
            &mut ws,
            &ClientCommand::SubscribeSink {
                node: format!("waiting{pending}"),
            },
        )
        .await;
    }
    send(
        &mut ws,
        &ClientCommand::SubscribeSink {
            node: "one too many".to_owned(),
        },
    )
    .await;
    assert_eq!(next_error(&mut ws).await, "Too many sinks watched");
}

#[tokio::test(flavor = "multi_thread")]
async fn event_forwarder_lag_synthesizes_full_invalidation() {
    let (tx, rx) = broadcast::channel::<ServerEvent>(2);
    for i in 0..5 {
        tx.send(ServerEvent::StateChanged {
            scope: StateScope::DeviceSet(i),
        })
        .expect("send");
    }
    let (out_tx, mut out_rx) = outbox::channel();
    let task = spawn_events(rx, out_tx, false);

    let first = timeout(WAIT, out_rx.recv())
        .await
        .expect("timed out")
        .expect("closed");
    let Message::Text(text) = first else {
        panic!("expected text event");
    };
    let ev: ServerEvent = serde_json::from_str(&text).expect("event json");
    assert_eq!(
        ev,
        ServerEvent::StateChanged {
            scope: StateScope::All
        }
    );

    let mut followed = Vec::new();
    drop(tx);
    while let Some(Message::Text(text)) = out_rx.recv().await {
        followed.push(serde_json::from_str::<ServerEvent>(&text).expect("event json"));
    }
    task.await.expect("events task");
    assert_eq!(
        followed,
        vec![
            ServerEvent::StateChanged {
                scope: StateScope::DeviceSet(3)
            },
            ServerEvent::StateChanged {
                scope: StateScope::DeviceSet(4)
            },
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn diagnostics_report_capture_and_connection_queues_only_when_subscribed() {
    let engine = test_engine();
    let ds = engine.create_device_set("virtual:band").expect("radio");
    let mut socket = connect(engine.clone()).await;
    send(
        &mut socket,
        &ClientCommand::SubscribeDiagnostics { enabled: true },
    )
    .await;
    let event = timeout(WAIT, async {
        loop {
            let event = next_event(&mut socket).await;
            if matches!(event, ServerEvent::PipelineHealth { .. }) {
                break event;
            }
        }
    })
    .await
    .expect("diagnostics");
    let ServerEvent::PipelineHealth {
        queues, websocket, ..
    } = event
    else {
        panic!("health");
    };
    assert!(queues.iter().any(|queue| queue.device_set == ds
        && queue.stage == sdrmm_wire::PipelineStage::Capture
        && queue.health.capacity > 0));
    assert!(websocket.queued <= websocket.capacity);
    send(
        &mut socket,
        &ClientCommand::SubscribeDiagnostics { enabled: false },
    )
    .await;
    socket.close(None).await.expect("close");
    engine.remove_device_set(ds).expect("remove");
}

#[tokio::test]
async fn audio_forwarder_discards_packets_older_than_the_live_budget() {
    let (tx, rx) = broadcast::channel(8);
    let (out, mut output) = outbox::channel();
    let observed = out.clone();
    let task = spawn_audio(MEDIA_ID_BASE, rx, out);
    tx.send(AudioPacket {
        created_at: Instant::now().checked_sub(Duration::from_secs(1)).unwrap(),
        seq: 0,
        timestamp: 0,
        channels: 1,
        opus: Arc::from([0u8; 4]),
    })
    .expect("stale");
    tx.send(AudioPacket {
        created_at: Instant::now(),
        seq: 1,
        timestamp: 960,
        channels: 1,
        opus: Arc::from([1u8; 4]),
    })
    .expect("live");
    let Some(Message::Binary(bytes)) = timeout(WAIT, output.recv()).await.expect("frame") else {
        panic!("binary audio");
    };
    assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().expect("seq")), 1);
    assert_eq!(observed.health().dropped, 1);
    drop(tx);
    task.await.expect("forwarder");
}

#[tokio::test(start_paused = true)]
async fn a_briefly_stalled_socket_writer_keeps_the_connection() {
    let (out, output) = outbox::channel();
    out.send(Message::Text("first".into())).expect("queued");
    let (delivered, mut received) = tokio::sync::mpsc::unbounded_channel();
    let sink = Box::pin(futures::sink::unfold(
        delivered,
        |delivered, message: Message| async move {
            tokio::time::sleep(Duration::from_secs(2)).await;
            delivered.send(message).map_err(|_| ())?;
            Ok::<_, ()>(delivered)
        },
    ));
    let writer = tokio::spawn(async move {
        write_output(sink, output).await;
    });
    assert_eq!(received.recv().await, Some(Message::Text("first".into())));
    out.send(Message::Text("second".into()))
        .expect("a two second stall must not close the connection");
    assert_eq!(received.recv().await, Some(Message::Text("second".into())));
    drop(out);
    writer.await.expect("writer");
}

#[tokio::test(start_paused = true)]
async fn a_stalled_socket_writer_expires_and_closes_its_output_queue() {
    let (out, output) = outbox::channel();
    out.send(Message::Text("queued".into())).expect("queued");
    let sink = Box::pin(futures::sink::unfold((), |(), _: Message| {
        futures::future::pending::<Result<(), ()>>()
    }));
    timeout(outbox::WRITE_TIMEOUT * 4, write_output(sink, output))
        .await
        .expect("writer must stop");
    assert!(out.send(Message::Text("after close".into())).is_err());
}

#[test]
fn link_loss_is_the_share_of_packets_lost_since_the_last_report() {
    let sample = |sent_packets, lost_packets| PathSample {
        rtt: Duration::from_millis(40),
        sent_packets,
        lost_packets,
    };
    let health = link_health(sample(1000, 10), sample(1200, 15));
    assert_eq!(health.rtt_ms, 40.0);
    assert_eq!(health.loss, 0.025);
    assert_eq!(link_health(sample(1200, 15), sample(1200, 15)).loss, 0.0);
    assert_eq!(link_health(sample(10, 0), sample(11, 9)).loss, 1.0);
}

#[test]
fn iq_keeps_its_level_through_sixteen_bits() {
    use num_complex::Complex;

    let block = [Complex::new(0.5, -0.25), Complex::new(-0.125, 0.0)];
    let mut out = Vec::new();
    assert_eq!(quantize_iq(&block, &mut out), 0.5);
    assert_eq!(out, [32767, -16384, -8192, 0]);

    assert_eq!(quantize_iq(&[Complex::new(0.0, 0.0)], &mut out), 1.0);
    assert_eq!(out, [0, 0]);
    assert_eq!(quantize_iq(&[Complex::new(f32::NAN, 2.0)], &mut out), 2.0);
    assert_eq!(out, [0, 32767]);
}

async fn scope_bench() -> (std::net::SocketAddr, AppState) {
    let (addr, state) = serve_ws(test_engine()).await;
    workspace_on(
        &state,
        graph(
            vec![radio("band"), of("scope", sdrmm_wire::NodeKind::Scope)],
            vec![wire(("radio", "iq"), ("scope", "iq"))],
        ),
    )
    .await;
    (addr, state)
}

async fn watch_scope(addr: std::net::SocketAddr, bins: u16) -> WsClient {
    let mut ws = dial(addr).await;
    let params = sdrmm_wire::StreamParams {
        fps: 30,
        bins,
        spectrum: false,
        ..Default::default()
    };
    subscribe_with(&mut ws, "scope", "iq", params).await;
    port_stream(&mut ws).await;
    next_frame_header(&mut ws).await;
    ws
}

#[tokio::test(flavor = "multi_thread")]
async fn clients_asking_for_the_same_spectrum_share_one_reduction() {
    let (addr, state) = scope_bench().await;
    let mut first = watch_scope(addr, 64).await;
    let mut second = watch_scope(addr, 64).await;
    assert_eq!(state.spectra.reductions(), 1);
    next_frame_header(&mut first).await;
    next_frame_header(&mut second).await;

    let _other_size = watch_scope(addr, 128).await;
    assert_eq!(state.spectra.reductions(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reduction_ends_with_its_last_client_and_starts_again_for_the_next() {
    let (addr, state) = scope_bench().await;
    let first = watch_scope(addr, 64).await;
    let second = watch_scope(addr, 64).await;
    drop(first);
    drop(second);
    let deadline = Instant::now() + WAIT;
    while state.spectra.reductions() != 0 {
        assert!(
            Instant::now() < deadline,
            "the reduction outlived its clients"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let _again = watch_scope(addr, 64).await;
    assert_eq!(state.spectra.reductions(), 1);
}

async fn watch_baseband(addr: std::net::SocketAddr, bins: u16) -> WsClient {
    let mut ws = dial(addr).await;
    let params = sdrmm_wire::StreamParams {
        fps: 30,
        bins,
        spectrum: true,
        ..Default::default()
    };
    subscribe_with(&mut ws, "voice", "baseband", params).await;
    while next_frame_header(&mut ws).await.0 != sdrmm_wire::FrameKind::Spectrum as u8 {}
    ws
}

async fn baseband_bench() -> (std::net::SocketAddr, AppState) {
    let (addr, state) = serve_ws(test_engine()).await;
    workspace_on(
        &state,
        graph(
            vec![radio("band"), channel("voice", "nfm")],
            vec![wire(("radio", "iq"), ("voice", "iq"))],
        ),
    )
    .await;
    (addr, state)
}

#[tokio::test(flavor = "multi_thread")]
async fn clients_asking_for_the_same_derived_spectrum_share_one_reduction() {
    let (addr, state) = baseband_bench().await;
    let _first = watch_baseband(addr, 64).await;
    let _second = watch_baseband(addr, 64).await;
    assert_eq!(state.spectra.reductions(), 1);
    let _other_size = watch_baseband(addr, 128).await;
    assert_eq!(state.spectra.reductions(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_derived_reduction_ends_with_its_last_client_and_starts_again_for_the_next() {
    let (addr, state) = baseband_bench().await;
    let first = watch_baseband(addr, 64).await;
    let second = watch_baseband(addr, 64).await;
    drop(first);
    drop(second);
    let deadline = Instant::now() + WAIT;
    while state.spectra.reductions() != 0 {
        assert!(
            Instant::now() < deadline,
            "the reduction outlived its clients"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let _again = watch_baseband(addr, 64).await;
    assert_eq!(state.spectra.reductions(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_socket_that_goes_silent_is_pinged_then_let_go() {
    let (out, mut output) = outbox::channel();
    let socket = futures::stream::iter([Ok(Message::Text("hello".into()))])
        .chain(futures::stream::pending::<Result<Message, axum::Error>>());
    let mut commands = Box::pin(socket_commands(socket, out));
    assert_eq!(commands.next().await.as_deref(), Some("hello"));
    let quiet_since = tokio::time::Instant::now();
    assert_eq!(
        commands.next().await,
        None,
        "a silent client must be let go"
    );
    assert!(quiet_since.elapsed() >= SILENT_LIMIT);
    assert!(matches!(output.try_recv(), Ok(Message::Ping(_))));
}

#[tokio::test(start_paused = true)]
async fn a_socket_that_answers_its_pings_stays_open() {
    let (out, _output) = outbox::channel();
    let (frames, received) = tokio::sync::mpsc::unbounded_channel::<Result<Message, axum::Error>>();
    let socket = futures::stream::unfold(received, |mut received| async move {
        received.recv().await.map(|frame| (frame, received))
    });
    let mut commands = Box::pin(socket_commands(socket, out));
    let client = tokio::spawn(async move {
        for _ in 0..6 {
            tokio::time::sleep(PING_EVERY).await;
            frames
                .send(Ok(Message::Pong(axum::body::Bytes::new())))
                .expect("pong");
        }
        frames
            .send(Ok(Message::Text("still here".into())))
            .expect("command");
        frames
    });
    assert_eq!(commands.next().await.as_deref(), Some("still here"));
    drop(client.await.expect("client"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_slot_is_taken_up_front_and_given_back_on_drop() {
    let (_, state) = serve_ws(test_engine()).await;
    let count = || state.clients.load(atomic::Ordering::Relaxed);
    state
        .clients
        .store(MAX_SOCKETS - 1, atomic::Ordering::Relaxed);
    let last = ClientSlot::reserve(&state).expect("the last place");
    assert_eq!(count(), MAX_SOCKETS);
    assert!(ClientSlot::reserve(&state).is_none());
    drop(last);
    assert_eq!(count(), MAX_SOCKETS - 1);
}

async fn answer_as(role: sdrmm_wire::UserRole, command: &ClientCommand) -> Option<String> {
    let store = Arc::new(crate::Store::open(None).expect("in-memory store"));
    let state = AppState::new(test_engine(), store);
    let (out, mut output) = outbox::channel();
    let user = crate::auth::User {
        subject: "ada".to_owned(),
        name: "Ada".to_owned(),
        email: None,
        role,
    };
    let mut session = Session::new(
        state.engine.clone(),
        state.clone(),
        out,
        Identity::User(Arc::new(user)),
        PeerLink::new(state.presence.clone(), String::new()),
    );
    session
        .dispatch(&serde_json::to_string(command).expect("command json"))
        .await;
    drop(session);
    let text = match output.try_recv().ok()? {
        Message::Text(text) => text,
        other => panic!("a text event, got {other:?}"),
    };
    match serde_json::from_str::<ServerEvent>(text.as_str()).expect("event json") {
        ServerEvent::Error { message } => Some(message),
        other => panic!("an error or nothing, got {other:?}"),
    }
}

fn speak(pcm: &str) -> ClientCommand {
    ClientCommand::Speak {
        node: "mic".to_owned(),
        pcm: pcm.to_owned(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_operator_speaks_on_the_socket() {
    use sdrmm_wire::UserRole;

    let frame = sdrmm_wire::encode_microphone_pcm(&[0.25; 960]);
    let malformed = "AA==";
    for pcm in [frame.as_str(), malformed] {
        assert_eq!(
            answer_as(UserRole::Viewer, &speak(pcm)).await.as_deref(),
            Some("Needs the operator role")
        );
    }
    assert_eq!(
        answer_as(UserRole::Operator, &speak(malformed))
            .await
            .as_deref(),
        Some("invalid microphone frame")
    );
    assert_eq!(
        answer_as(UserRole::Operator, &speak(&frame))
            .await
            .as_deref(),
        Some("No microphone mic")
    );
}

async fn errors_after(state: &AppState, commands: &[ClientCommand]) -> Vec<String> {
    let (out, mut output) = outbox::channel();
    let mut session = Session::new(
        state.engine.clone(),
        state.clone(),
        out,
        Identity::Open,
        PeerLink::new(state.presence.clone(), String::new()),
    );
    for command in commands {
        session
            .dispatch(&serde_json::to_string(command).expect("command json"))
            .await;
    }
    drop(session);
    let mut errors = Vec::new();
    while let Ok(Message::Text(text)) = output.try_recv() {
        if let Ok(ServerEvent::Error { message }) = serde_json::from_str(text.as_str()) {
            errors.push(message);
        }
    }
    errors
}

#[tokio::test(flavor = "multi_thread")]
async fn speaking_into_a_missing_microphone_is_said_once_a_second() {
    let store = Arc::new(crate::Store::open(None).expect("in-memory store"));
    let state = AppState::new(test_engine(), store);
    let frame = sdrmm_wire::encode_microphone_pcm(&[0.25; 960]);
    assert_eq!(
        errors_after(&state, &[speak(&frame), speak(&frame)]).await,
        ["No microphone mic"]
    );
    workspace_on(
        &state,
        graph(vec![of("mic", sdrmm_wire::NodeKind::Microphone)], vec![]),
    )
    .await;
    assert!(errors_after(&state, &[speak(&frame)]).await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn signing_out_closes_the_users_sockets() {
    let store = Arc::new(crate::Store::open(None).expect("in-memory store"));
    let state = AppState::new(test_engine(), store);
    let user = crate::auth::User {
        subject: "ada".to_owned(),
        name: "Ada".to_owned(),
        email: None,
        role: sdrmm_wire::UserRole::Operator,
    };
    let cookie = state.auth.sessions.open(user, None).expect("session");
    let user = state.auth.sessions.find(&cookie).expect("signed in");
    let (out, output) = outbox::channel();
    let (delivered, mut received) = tokio::sync::mpsc::unbounded_channel();
    let sink = Box::pin(futures::sink::unfold(
        delivered,
        |delivered, message: Message| async move {
            delivered.send(message).map_err(|_| ())?;
            Ok::<_, ()>(delivered)
        },
    ));
    let link = Link {
        out,
        writer: crate::supervise::spawn("client writer", write_output(sink, output)),
        commands: Box::pin(futures::stream::pending::<String>()),
        path: None,
        slot: ClientSlot::reserve(&state).expect("a place"),
    };
    let session = tokio::spawn(serve_session(
        link,
        state.clone(),
        Identity::User(user),
        String::new(),
    ));
    timeout(WAIT, received.recv())
        .await
        .expect("hello in time")
        .expect("hello");
    state.auth.sessions.close(&cookie).expect("sign out");
    let code = loop {
        match timeout(WAIT, received.recv())
            .await
            .expect("closed in time")
        {
            Some(Message::Close(Some(frame))) => break frame.code,
            Some(_) => {}
            None => panic!("the socket ended without a close frame"),
        }
    };
    assert_eq!(code, WS_CLOSE_REVOKED);
    timeout(WAIT, session)
        .await
        .expect("session ends")
        .expect("session task");
}
