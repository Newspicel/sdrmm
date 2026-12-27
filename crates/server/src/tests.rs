use std::{net::UdpSocket, path::Path, time::Instant};

use axum::{
    body::{Body, Bytes},
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use sdrmm_channels::AdsbMessage;
use sdrmm_channels::AprsPacket;
use sdrmm_channels::NfmParams;
use sdrmm_wire::{
    ApiError, Bookmark, CapturedImagesResponse, ChannelParams, ChannelSettings,
    ChannelTypesResponse, CreatedRowId, DecodedRecord, DecoderEvent, DecoderLogEntry,
    DecoderLogResponse, DeletedCount, DeviceBackend, DeviceSettings, DevicesResponse,
    NetworkExportStatus, PreRollStatus, PresetInfo, PresetSnapshot, RecordingStatus,
    RecordingsResponse, SavedRadio, SerialDevicesResponse, StateSnapshot,
};
use tower::ServiceExt;

use super::*;

mod accounts;
mod array;
mod auth_mcp;
mod calls;
mod catalog;
mod channel_capture;
mod contacts;
mod contracts;
mod cps;
mod decoderlog;
mod devices;
mod diagnostics;
mod examples;
mod fusion;
mod lessons;
mod mcp_canvas;
mod nanovna;
mod node_actions;
mod openapi;
mod phones;
mod presets;
mod rebind;
mod recordings;
mod scanning;
mod stopping;
mod supervisor;
mod templates;
mod tls;
mod transmit;
mod workspaces;

struct NanoVnaStub;

impl sdrmm_tools::Tool for NanoVnaStub {
    fn descriptor(&self) -> sdrmm_wire::ToolDescriptor {
        sdrmm_wire::ToolDescriptor {
            id: sdrmm_wire::NANOVNA_TOOL_ID.to_owned(),
            name: "NanoVNA".to_owned(),
            summary: "Sweep S11 and S21 from a NanoVNA over USB serial".to_owned(),
            category: sdrmm_wire::ToolCategory::Instrument,
            needs_hardware: true,
        }
    }

    fn run(
        &self,
        request: sdrmm_wire::ToolRequest,
    ) -> Result<sdrmm_wire::ToolResponse, sdrmm_tools::ToolError> {
        match request {
            sdrmm_wire::ToolRequest::NanoVna(sdrmm_wire::NanoVnaRequest::ListDevices) => Ok(
                sdrmm_wire::ToolResponse::NanoVna(Box::new(sdrmm_wire::NanoVnaResult::Devices {
                    devices: vec![sdrmm_wire::NanoVnaDevice {
                        port: "fixture-port".to_owned(),
                        label: "Fixture NanoVNA".to_owned(),
                        match_kind: sdrmm_wire::NanoVnaMatch::Confirmed,
                        model: Some("NanoVNA-H4".to_owned()),
                        manufacturer: Some("nanovna.com".to_owned()),
                        product: Some("NanoVNA_H4".to_owned()),
                        serial_number: Some("fixture-serial".to_owned()),
                        usb_vid: Some(0x0483),
                        usb_pid: Some(0x5740),
                    }],
                    ignored_ports: vec!["fixture-gnss".to_owned()],
                })),
            ),
            request => Err(sdrmm_tools::ToolError::WrongTool {
                tool: sdrmm_wire::NANOVNA_TOOL_ID,
                got: request.tool_id().to_owned(),
            }),
        }
    }
}

fn test_router() -> Router {
    test_router_with_store().0
}

fn test_router_with_store() -> (Router, Arc<Store>) {
    let (router, state) = test_router_with_state();
    (router, state.store)
}

pub(crate) fn test_router_with_state() -> (Router, AppState) {
    let store = Arc::new(Store::open(None).expect("in-memory store"));
    let state = state_over(store);
    let (router, background) = router_with_state(state.clone(), &ServerOptions::default());
    background.detach();
    (router, state)
}

fn test_router_with_options(options: &ServerOptions) -> Router {
    let mut registry = sdrmm_device::DeviceRegistry::new();
    registry.register(1, Box::new(sdrmm_device_virtual::VirtualDriver::new()));
    let state = AppState::new(
        Engine::with_registry(registry, None),
        Arc::new(Store::open(None).expect("in-memory store")),
    );
    let (router, background) = router_with_state(state, options);
    background.detach();
    router
}

fn tls_router_with_state() -> (Router, AppState) {
    let store = Arc::new(Store::open(None).expect("in-memory store"));
    let state = state_over(store);
    let (router, background) = main_router(state.clone(), &ServerOptions::default(), true);
    background.detach();
    (router, state)
}

pub(crate) fn state_over(store: Arc<Store>) -> AppState {
    let mut registry = sdrmm_device::DeviceRegistry::new();
    registry.register(
        1,
        Box::new(
            sdrmm_device_virtual::VirtualDriver::new()
                .with_signals(sdrmm_decoder::signal_catalog()),
        ),
    );
    let mut state = AppState::new(Engine::with_registry(registry, None), store);
    let mut tools = sdrmm_tools::ToolRegistry::default();
    tools
        .register(Box::new(sdrmm_tools::AntennaTool))
        .expect("register antenna fixture");
    tools
        .register(Box::new(NanoVnaStub))
        .expect("register NanoVNA fixture");
    state.tools = Arc::new(tools);
    state
}

#[derive(Debug, Default)]
struct FakeShell {
    shown: std::sync::Mutex<Vec<PathBuf>>,
}

impl FakeShell {
    fn shown(&self) -> Vec<PathBuf> {
        self.shown
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl NativeShell for FakeShell {
    fn reveal(&self, path: &Path) -> std::io::Result<()> {
        self.shown
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(path.to_path_buf());
        Ok(())
    }
    fn notify(&self, _: &str, _: &str) -> std::io::Result<()> {
        Ok(())
    }
}

fn recording_router_with_shell(dir: &Path) -> (Router, Arc<FakeShell>) {
    let shell = Arc::new(FakeShell::default());
    let state = recording_state(dir);
    let (router, background) = router_with_state(
        state,
        &ServerOptions {
            shell: Some(shell.clone()),
            ..ServerOptions::default()
        },
    );
    background.detach();
    (router, shell)
}

/// Serves the API without the background runtime: no recorder reconciler may stop a recording the
/// test started by hand.
fn recording_router_without_reconcilers(dir: &Path) -> (Router, Arc<Engine>) {
    let (router, state) = recording_app_without_reconcilers(dir);
    (router, state.engine)
}

pub(crate) fn recording_app_without_reconcilers(dir: &Path) -> (Router, AppState) {
    let mut state = recording_state(dir);
    configure(&mut state, &ServerOptions::default()).expect("configure");
    (app(&state, auth::ListenerRole::Main, false), state)
}

pub(crate) fn recording_router_with_state(dir: &Path) -> (Router, AppState) {
    let state = recording_state(dir);
    let (router, background) = router_with_state(state.clone(), &ServerOptions::default());
    background.detach();
    (router, state)
}

fn recording_router(dir: &Path) -> Router {
    let (router, background) = router_with_state(recording_state(dir), &ServerOptions::default());
    background.detach();
    router
}

fn recording_state(dir: &Path) -> AppState {
    let mut registry = sdrmm_device::DeviceRegistry::new();
    registry.register(
        1,
        Box::new(
            sdrmm_device_virtual::VirtualDriver::new()
                .with_signals(sdrmm_decoder::signal_catalog()),
        ),
    );
    registry.register(
        1,
        Box::new(sdrmm_device_recording::RecordingDriver::new(Some(
            dir.to_path_buf(),
        ))),
    );
    AppState::new(
        Engine::with_registry(registry, Some(dir.to_path_buf())),
        Arc::new(Store::open(None).expect("in-memory store")),
    )
}

const TEST_AUTHOR: &str = "test";

pub(crate) async fn request(
    app: Router,
    method: &str,
    uri: &str,
    body: Option<&str>,
) -> (StatusCode, Bytes) {
    let (status, _, bytes) = request_parts(
        app,
        method,
        uri,
        body,
        &[(sdrmm_wire::AUTHOR_HEADER, TEST_AUTHOR)],
    )
    .await;
    (status, bytes)
}

async fn request_parts(
    app: Router,
    method: &str,
    uri: &str,
    body: Option<&str>,
    headers: &[(&str, &str)],
) -> (StatusCode, axum::http::HeaderMap, Bytes) {
    let mut builder = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let body = match body {
        Some(json) => {
            builder = builder.header("content-type", "application/json");
            Body::from(json.to_owned())
        }
        None => Body::empty(),
    };
    let response = app
        .oneshot(builder.body(body).expect("request"))
        .await
        .expect("response");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    (status, headers, bytes)
}

fn radio_node(device_id: &str) -> String {
    let key = device_id.split_once(':').map_or(device_id, |(_, key)| key);
    format!("radio:{key}")
}

async fn open_radio(app: &Router, device_id: &str) -> u32 {
    let (driver, key) = device_id
        .split_once(':')
        .expect("a device id is driver:key");
    let backend = DeviceBackend::parse(driver).expect("a known backend");
    let node = radio_node(device_id);
    let workspace = workspaces(app).await.active.expect("seeded workspace");
    let mut snapshot = workspace_detail(app, workspace).await.snapshot;
    if snapshot.graph.node(&node).is_none() {
        let body = sdrmm_wire::NodeBody::Device(sdrmm_wire::DeviceNode {
            device: Some(sdrmm_wire::DeviceRef {
                backend,
                serial: None,
                key: Some(key.to_owned()),
            }),
            ..sdrmm_wire::DeviceNode::default()
        });
        snapshot.graph.nodes.push(sdrmm_wire::PatchNode {
            id: node,
            body,
            position: sdrmm_wire::Position { x: 0.0, y: 900.0 },
            size: None,
            label: None,
        });
        put_workspace(app, &snapshot).await;
    }
    let report = apply(app, workspace).await;
    get_state(app)
        .await
        .device_sets
        .iter()
        .find(|set| set.device.id() == device_id)
        .map_or_else(
            || panic!("{device_id} did not open: {report:?}"),
            |set| set.id,
        )
}

async fn open_virtual_radio(app: &Router) -> u32 {
    open_radio(app, "virtual:band").await
}

async fn open_channel(app: &Router, ds: u32, node: &str, settings: serde_json::Value) -> u32 {
    let channel_type = settings["params"]["type"]
        .as_str()
        .expect("a channel type")
        .to_owned();
    draw_channel_node(app, ds, node, &channel_type).await;
    let (status, body) =
        patch_node_channel(app, node, serde_json::json!({ "settings": settings })).await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "{}",
        String::from_utf8_lossy(&body)
    );
    let workspace = workspaces(app).await.active.expect("seeded workspace");
    let report = apply(app, workspace).await;
    get_state(app)
        .await
        .device_sets
        .iter()
        .find(|set| set.id == ds)
        .and_then(|set| {
            set.channels
                .iter()
                .find(|channel| channel.node.as_deref() == Some(node))
        })
        .map_or_else(
            || panic!("{node} did not open: {report:?}"),
            |channel| channel.id,
        )
}

async fn draw(app: &Router, id: &str, body: sdrmm_wire::NodeBody, wires: &[[&str; 4]]) {
    let workspace = workspaces(app).await.active.expect("seeded workspace");
    let mut snapshot = workspace_detail(app, workspace).await.snapshot;
    snapshot.graph.nodes.push(sdrmm_wire::PatchNode {
        id: id.to_owned(),
        body,
        position: sdrmm_wire::Position { x: 800.0, y: 600.0 },
        size: None,
        label: None,
    });
    for [from, out, to, input] in wires {
        snapshot.graph.edges.push(sdrmm_wire::PatchEdge {
            from: sdrmm_wire::PortRef {
                node: (*from).to_owned(),
                port: (*out).to_owned(),
            },
            to: sdrmm_wire::PortRef {
                node: (*to).to_owned(),
                port: (*input).to_owned(),
            },
        });
    }
    put_workspace(app, &snapshot).await;
}

async fn radio_at(app: &Router, ds: u32) -> String {
    let (status, body) = request(app.clone(), "GET", "/api/workspaces/active/resolved", None).await;
    assert_eq!(status, StatusCode::OK);
    let resolved: sdrmm_wire::ResolvedState = serde_json::from_slice(&body).expect("json");
    resolved
        .patch
        .radios()
        .into_iter()
        .find(|(_, set)| *set == ds)
        .map_or_else(|| panic!("no node runs device set {ds}"), |(node, _)| node)
}

async fn channel_at(app: &Router, ds: u32, ch: u32) -> String {
    get_state(app)
        .await
        .device_sets
        .into_iter()
        .find(|set| set.id == ds)
        .and_then(|set| set.channels.into_iter().find(|channel| channel.id == ch))
        .and_then(|channel| channel.node)
        .unwrap_or_else(|| panic!("no node owns channel {ch} on device set {ds}"))
}

async fn patch_node_channel(
    app: &Router,
    node: &str,
    body: serde_json::Value,
) -> (StatusCode, Bytes) {
    request(
        app.clone(),
        "PATCH",
        &format!("/api/workspaces/active/nodes/{node}/channel"),
        Some(&body.to_string()),
    )
    .await
}

async fn patch_node_device(app: &Router, node: &str, body: &str) -> (StatusCode, Bytes) {
    request(
        app.clone(),
        "PATCH",
        &format!("/api/workspaces/active/nodes/{node}/device"),
        Some(body),
    )
    .await
}

async fn act_on(app: &Router, node: &str, action: serde_json::Value) -> (StatusCode, Bytes) {
    request(
        app.clone(),
        "POST",
        &format!("/api/workspaces/active/nodes/{node}/actions"),
        Some(&action.to_string()),
    )
    .await
}

async fn get_state(app: &Router) -> StateSnapshot {
    let (status, body) = request(app.clone(), "GET", "/api/state", None).await;
    assert_eq!(status, StatusCode::OK);
    serde_json::from_slice(&body).expect("json")
}

fn preset_250k(channels: Vec<ChannelSettings>) -> PresetSnapshot {
    PresetSnapshot {
        version: sdrmm_wire::PRESET_SNAPSHOT_VERSION,
        devices: vec![sdrmm_wire::PresetDevice {
            node: "device".to_string(),
            device_id: "virtual:band".to_string(),
            settings: DeviceSettings {
                center_hz: Some(100_000_000.0),
                sample_rate: Some(250_000.0),
                ..DeviceSettings::default()
            },
            channels,
        }],
    }
}

fn nfm_with_inversion_at(frequency_hz: f64, inversion_hz: f64) -> ChannelSettings {
    ChannelSettings {
        frequency_hz,
        squelch: sdrmm_wire::Squelch::Off,
        params: ChannelParams::new(
            "nfm",
            &NfmParams {
                inversion_hz: Some(inversion_hz),
                ..NfmParams::default()
            },
        )
        .expect("nfm settings"),
        blanker: Default::default(),
        if_filter: Default::default(),
    }
}

fn nfm_at(offset_hz: f64) -> ChannelSettings {
    ChannelSettings {
        frequency_hz: 100_000_000.0 + offset_hz,
        squelch: sdrmm_wire::Squelch::Off,
        params: ChannelParams::new("nfm", &NfmParams::default()).expect("nfm settings"),
        blanker: Default::default(),
        if_filter: Default::default(),
    }
}

async fn record(app: &Router, ds: u32, on: bool) -> Option<sdrmm_wire::RecordingStatus> {
    let state = get_state(app).await;
    let set = state
        .device_sets
        .iter()
        .find(|set| set.id == ds)
        .expect("set listed");
    let finishing = set.recording.as_ref().map(|status| status.file.clone());
    let device = sdrmm_wire::DeviceRef::from_info(&set.device);
    let workspace = workspaces(app).await.active.expect("seeded workspace");
    let (status, body) = request(
        app.clone(),
        "GET",
        &format!("/api/workspaces/{workspace}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let detail: sdrmm_wire::WorkspaceDetail = serde_json::from_slice(&body).expect("json");
    let mut snapshot = detail.snapshot;
    let recorder = format!("iq:{ds}");
    let named = snapshot.graph.device_nodes().find_map(|node| {
        node.body
            .device_ref(&node.id)
            .filter(|reference| reference.matches(&set.device))
            .map(|_| node.id.clone())
    });
    let radio = named.clone().unwrap_or_else(|| format!("radio:{ds}"));
    snapshot.graph.nodes.retain(|node| node.id != recorder);
    snapshot.graph.edges.retain(|edge| edge.to.node != recorder);
    let at = |id: &str, body| sdrmm_wire::PatchNode {
        id: id.to_owned(),
        body,
        position: sdrmm_wire::Position { x: 0.0, y: 0.0 },
        size: None,
        label: None,
    };
    if named.is_none() {
        snapshot.graph.nodes.push(at(
            &radio,
            sdrmm_wire::NodeBody::Device(sdrmm_wire::DeviceNode {
                device: Some(device),
                ..sdrmm_wire::DeviceNode::default()
            }),
        ));
    }
    snapshot.graph.nodes.push(at(
        &recorder,
        sdrmm_wire::NodeBody::Recorder(sdrmm_wire::RecorderNode {
            recording: on,
            pre_roll_s: 0,
        }),
    ));
    snapshot.graph.edges.push(sdrmm_wire::PatchEdge {
        from: sdrmm_wire::PortRef {
            node: radio,
            port: "iq".to_owned(),
        },
        to: sdrmm_wire::PortRef {
            node: recorder,
            port: "iq".to_owned(),
        },
    });
    put_workspace(app, &snapshot).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let live = get_state(app)
            .await
            .device_sets
            .into_iter()
            .find(|set| set.id == ds)
            .and_then(|set| set.recording);
        let settled = on
            || match &finishing {
                Some(file) => list_recordings(app)
                    .await
                    .iter()
                    .any(|listed| &listed.file == file),
                None => true,
            };
        if live.is_some() == on && settled {
            return live;
        }
        if Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn list_recordings(app: &Router) -> Vec<sdrmm_wire::RecordingInfo> {
    let (status, body) = request(app.clone(), "GET", "/api/recordings", None).await;
    assert_eq!(status, StatusCode::OK);
    serde_json::from_slice::<RecordingsResponse>(&body)
        .expect("json")
        .recordings
}

async fn annotate(app: &Router, id: i64, body: &str) -> (StatusCode, Bytes) {
    request(
        app.clone(),
        "PUT",
        &format!("/api/recordings/{id}/annotation"),
        Some(body),
    )
    .await
}

async fn wait_for_recorded_samples(app: &Router, ds: u32, min: u64) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let snap = get_state(app).await;
        let recording = snap
            .device_sets
            .iter()
            .find(|s| s.id == ds)
            .expect("set listed")
            .recording
            .clone();
        if recording.is_some_and(|r| r.samples >= min) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "recording never reached {min} samples"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn playback_set(app: &Router, rec: &sdrmm_wire::RecordingInfo) -> u32 {
    open_radio(app, &rec.device_id).await
}

async fn playback(app: &Router, node: &str, body: &str) -> (StatusCode, Bytes) {
    let request: serde_json::Value = serde_json::from_str(body).expect("json");
    act_on(
        app,
        node,
        serde_json::json!({"action": "playback", "with": request}),
    )
    .await
}

async fn recorded(app: &Router) -> sdrmm_wire::RecordingInfo {
    let ds = open_virtual_radio(app).await;
    record(app, ds, true).await.expect("recording started");
    wait_for_recorded_samples(app, ds, 1_024).await;
    record(app, ds, false).await;
    list_recordings(app).await.remove(0)
}

fn header_value(headers: &axum::http::HeaderMap, name: &str) -> String {
    headers
        .get(name)
        .map_or_default(|value| value.to_str().expect("ascii header").to_string())
}

async fn list_audio_recordings(app: &Router) -> Vec<sdrmm_wire::AudioRecordingInfo> {
    let (status, body) = request(app.clone(), "GET", "/api/audiorecordings", None).await;
    assert_eq!(status, StatusCode::OK);
    serde_json::from_slice::<sdrmm_wire::AudioRecordingsResponse>(&body)
        .expect("json")
        .recordings
}

async fn wait_for_recorded_frames(app: &Router, ds: u32, ch: u32, min: u64) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let recording = get_state(app)
            .await
            .device_sets
            .iter()
            .find(|s| s.id == ds)
            .expect("set listed")
            .channels
            .iter()
            .find(|c| c.id == ch)
            .expect("channel listed")
            .audio_recordings
            .first()
            .cloned();
        if recording.is_some_and(|r| r.frames >= min) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the audio recording never reached {min} frames"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn draw_channel_node(app: &Router, ds: u32, id: &str, channel_type: &str) {
    let radio = get_state(app)
        .await
        .device_sets
        .into_iter()
        .find(|set| set.id == ds)
        .expect("the radio is open")
        .device;
    let workspace = workspaces(app).await.active.expect("seeded workspace");
    let mut snapshot = workspace_detail(app, workspace).await.snapshot;
    if snapshot.graph.node(id).is_some() {
        return;
    }
    let named = snapshot.graph.device_nodes().find_map(|node| {
        node.body
            .device_ref(&node.id)
            .is_some_and(|reference| reference.matches(&radio))
            .then(|| node.id.clone())
    });
    let device = named.unwrap_or_else(|| {
        snapshot.graph.nodes.push(sdrmm_wire::PatchNode {
            id: "tap-device".to_string(),
            body: sdrmm_wire::NodeBody::Device(sdrmm_wire::DeviceNode {
                device: Some(sdrmm_wire::DeviceRef::from_info(&radio)),
                ..sdrmm_wire::DeviceNode::default()
            }),
            position: sdrmm_wire::Position { x: 0.0, y: 600.0 },
            size: None,
            label: None,
        });
        "tap-device".to_string()
    });
    snapshot.graph.nodes.push(sdrmm_wire::PatchNode {
        id: id.to_string(),
        body: sdrmm_wire::NodeBody::Channel(sdrmm_wire::ChannelNode {
            channel_type: channel_type.to_string(),
            tuning_locked: false,
            audio: Default::default(),
        }),
        position: sdrmm_wire::Position { x: 400.0, y: 600.0 },
        size: None,
        label: None,
    });
    snapshot.graph.edges.push(sdrmm_wire::PatchEdge {
        from: sdrmm_wire::PortRef {
            node: device,
            port: "iq".to_string(),
        },
        to: sdrmm_wire::PortRef {
            node: id.to_string(),
            port: "iq".to_string(),
        },
    });
    put_workspace(app, &snapshot).await;
}

async fn create_nfm_channel(app: &Router, ds: u32) -> u32 {
    open_channel(
        app,
        ds,
        "tap-nfm",
        serde_json::json!({"params": {"type": "nfm", "settings": {}}}),
    )
    .await
}

async fn wait_for_baseband_samples(app: &Router, ds: u32, ch: u32, min: u64) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let recording = get_state(app)
            .await
            .device_sets
            .iter()
            .find(|s| s.id == ds)
            .expect("set listed")
            .channels
            .iter()
            .find(|c| c.id == ch)
            .expect("channel listed")
            .baseband_recording
            .clone();
        if recording.is_some_and(|r| r.samples >= min) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the baseband recording never reached {min} samples"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn pre_roll_node(pre_roll_s: u32, recording: bool) -> sdrmm_wire::NodeBody {
    sdrmm_wire::NodeBody::Recorder(sdrmm_wire::RecorderNode {
        recording,
        pre_roll_s,
    })
}

async fn edit_node(app: &Router, id: &str, body: sdrmm_wire::NodeBody) {
    let workspace = workspaces(app).await.active.expect("seeded workspace");
    let mut snapshot = workspace_detail(app, workspace).await.snapshot;
    let node = snapshot
        .graph
        .nodes
        .iter_mut()
        .find(|node| node.id == id)
        .expect("the node is drawn");
    node.body = body;
    put_workspace(app, &snapshot).await;
}

async fn history_of(app: &Router, ds: u32) -> Option<PreRollStatus> {
    get_state(app)
        .await
        .device_sets
        .iter()
        .find(|set| set.id == ds)
        .and_then(|set| set.pre_roll.clone())
}

async fn wait_for_history(app: &Router, ds: u32) -> PreRollStatus {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(history) = history_of(app, ds).await {
            return history;
        }
        assert!(Instant::now() < deadline, "the patch never held a pre-roll");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn wait_for_no_history(app: &Router, ds: u32) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while history_of(app, ds).await.is_some() {
        assert!(
            Instant::now() < deadline,
            "the recorder never let go of the radio"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn adsb_record(at: &str, device_set: u32, icao: &str, callsign: &str) -> DecodedRecord {
    DecodedRecord {
        origin: None,
        sinks: Vec::new(),
        callsign: None,
        device_set,
        channel: 0,
        at: at.to_string(),
        freq_hz: 1_090_000_000.0,
        event: DecoderEvent::of(&AdsbMessage {
            icao: icao.to_string(),
            df: Some(17),
            callsign: Some(callsign.to_string()),
            raw: "8D3C6444".to_string(),
            ..AdsbMessage::default()
        }),
        view: None,
    }
}

fn awkward_record(at: &str) -> DecodedRecord {
    DecodedRecord {
        origin: None,
        sinks: Vec::new(),
        callsign: None,
        device_set: 1,
        channel: 2,
        at: at.to_string(),
        freq_hz: 144_800_000.0,
        event: DecoderEvent::of(&AprsPacket {
            source: "DL1ABC-9".to_string(),
            destination: "APRS".to_string(),
            tnc2: "DL1ABC-9>APRS:hello, \"world\"".to_string(),
            ..AprsPacket::default()
        }),
        view: None,
    }
}

fn formula_record(at: &str) -> DecodedRecord {
    DecodedRecord {
        event: DecoderEvent::of(&AprsPacket {
            source: "=1+1".to_string(),
            destination: "APRS".to_string(),
            tnc2: "=1+1>APRS:hi".to_string(),
            ..AprsPacket::default()
        }),
        ..awkward_record(at)
    }
}

fn recent(seconds_ago: i64) -> String {
    (jiff::Timestamp::now() - jiff::SignedDuration::from_secs(seconds_ago)).to_string()
}

fn seed_decoder_log(store: &Store) {
    store
        .insert_decoder_events(
            &[
                adsb_record(&recent(180), 0, "3C6444", "DLH123"),
                awkward_record(&recent(120)),
                adsb_record(&recent(60), 0, "4CA2D4", "RYR9AB"),
            ]
            .map(crate::events::Routed::unattributed),
        )
        .expect("insert");
}

async fn mcp_call(app: &Router, name: &str, arguments: serde_json::Value) -> serde_json::Value {
    let call = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments },
    });
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .header("accept", "application/json, text/event-stream")
                .header("host", "192.168.1.20:8080")
                .body(Body::from(call.to_string()))
                .expect("request"),
        )
        .await
        .expect("response");
    let status = response.status();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    serde_json::from_slice(&bytes).expect("json-rpc body")
}

async fn workspace_detail(app: &Router, id: i64) -> sdrmm_wire::WorkspaceDetail {
    let (status, body) = request(app.clone(), "GET", &format!("/api/workspaces/{id}"), None).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    serde_json::from_slice(&body).expect("json")
}

async fn step(app: &Router, id: i64, step: &str) -> sdrmm_wire::WorkspaceDetail {
    let (status, body) = request(
        app.clone(),
        "POST",
        &format!("/api/workspaces/{id}/{step}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    serde_json::from_slice(&body).expect("json")
}

async fn channel_types(app: &Router) -> Vec<String> {
    get_state(app)
        .await
        .device_sets
        .iter()
        .flat_map(|set| &set.channels)
        .map(|channel| channel.settings.params.type_id().to_string())
        .collect()
}

async fn workspaces(app: &Router) -> sdrmm_wire::WorkspacesResponse {
    let (status, body) = request(app.clone(), "GET", "/api/workspaces", None).await;
    assert_eq!(status, StatusCode::OK);
    serde_json::from_slice(&body).expect("json")
}

fn virtual_snapshot(key: &str, taps: &[(&str, &str, &str)]) -> sdrmm_wire::WorkspaceSnapshot {
    let mut snapshot = sdrmm_wire::WorkspaceSnapshot::starter();
    let sdrmm_wire::NodeBody::Device(node) = &mut snapshot.graph.nodes[0].body else {
        panic!("the default workspace opens with a receiver")
    };
    node.device = Some(sdrmm_wire::DeviceRef {
        backend: DeviceBackend::VIRTUAL,
        serial: None,
        key: Some(key.to_string()),
    });
    for (id, channel_type, port) in taps {
        snapshot.graph.nodes.push(sdrmm_wire::PatchNode {
            id: (*id).to_string(),
            body: sdrmm_wire::NodeBody::Channel(sdrmm_wire::ChannelNode {
                channel_type: (*channel_type).to_string(),
                tuning_locked: false,
                audio: Default::default(),
            }),
            position: sdrmm_wire::Position { x: 400.0, y: 300.0 },
            size: None,
            label: None,
        });
        snapshot.graph.edges.push(sdrmm_wire::PatchEdge {
            from: sdrmm_wire::PortRef {
                node: "device".to_string(),
                port: (*port).to_string(),
            },
            to: sdrmm_wire::PortRef {
                node: (*id).to_string(),
                port: "iq".to_string(),
            },
        });
    }
    snapshot
}

async fn put_active_workspace(app: &Router, snapshot: &sdrmm_wire::WorkspaceSnapshot) -> i64 {
    put_workspace(app, snapshot).await
}

async fn put_workspace(app: &Router, snapshot: &sdrmm_wire::WorkspaceSnapshot) -> i64 {
    let workspace = workspaces(app).await.active.expect("seeded workspace");
    let revision = workspace_detail(app, workspace).await.info.revision;
    let (status, body) = request(
        app.clone(),
        "PUT",
        &format!("/api/workspaces/{workspace}"),
        Some(&format!(
            r#"{{"revision":{revision},"snapshot":{}}}"#,
            serde_json::to_string(snapshot).unwrap()
        )),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    workspace
}

async fn store_band_workspace(app: &Router) -> i64 {
    put_active_workspace(app, &virtual_snapshot("band", &[("voice", "nfm", "iq")])).await
}

async fn apply(app: &Router, workspace: i64) -> sdrmm_wire::PatchApplyReport {
    let (status, body) = request(
        app.clone(),
        "POST",
        &format!("/api/workspaces/{workspace}/apply"),
        Some("{}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    serde_json::from_slice(&body).expect("json")
}

async fn store_second_workspace(app: &Router, name: &str, channel_type: &str) -> i64 {
    let snapshot = virtual_snapshot("band", &[("other", channel_type, "iq")]);
    store_workspace(app, name, &snapshot).await
}

async fn store_workspace(
    app: &Router,
    name: &str,
    snapshot: &sdrmm_wire::WorkspaceSnapshot,
) -> i64 {
    let (status, body) = request(
        app.clone(),
        "POST",
        "/api/workspaces",
        Some(&format!(
            r#"{{"name":"{name}","snapshot":{}}}"#,
            serde_json::to_string(snapshot).unwrap()
        )),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let created: sdrmm_wire::CreatedRowId = serde_json::from_slice(&body).expect("json");
    created.id
}

async fn activate(app: &Router, workspace: i64) {
    let (status, body) = request(
        app.clone(),
        "POST",
        &format!("/api/workspaces/{workspace}/activate"),
        Some("{}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
}

/// A node running the processor `S` describes, on `settings`.
pub(crate) fn processor_node<S: sdrmm_array::Settings>(settings: &S) -> sdrmm_wire::NodeBody {
    sdrmm_wire::NodeBody::Processor(sdrmm_wire::ProcessorNode {
        processor_type: S::TYPE_ID.to_owned(),
        settings: serde_json::to_value(settings).expect("settings serialize"),
    })
}

/// A radar reading as the engine hands it on.
pub(crate) fn radar_reading(update: sdrmm_wire::RadarUpdate) -> sdrmm_array::Reading {
    sdrmm_array::Reading::new("passive_radar", update)
}
