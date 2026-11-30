use std::time::Duration;

use sdrmm_engine::Engine;
use sdrmm_wire::{
    ChannelInfo, ChannelSettings, DeviceSet, DeviceSettings, Held, NodeBody, PatchGraph,
    ResolveCtx, ResolvedPatch, ServerEvent, StateScope, StateSnapshot, WorkspaceChannel,
    WorkspaceDevice, WorkspaceState, patch::resolve,
};
use tokio::{sync::broadcast::error::RecvError, time::Instant};

use crate::{
    AppState, array, calibration,
    store::{SettingsStep, Store, StoreError},
    supervise::Restart,
};

const AUTOSAVE_IDLE: Duration = Duration::from_secs(2);
const AUTOSAVE_MAX_WAIT: Duration = Duration::from_secs(15);

pub(crate) struct DeviceBinding {
    pub node: String,
    pub device_set: u32,
    pub channels: Vec<(String, u32)>,
}

pub(crate) fn adopt_named_devices(engine: &Engine, store: &Store) {
    let Ok(workspaces) = store.list_workspaces() else {
        return;
    };
    for info in &workspaces.workspaces {
        let Ok(detail) = store.workspace(info.id) else {
            continue;
        };
        for node in detail.snapshot.graph.device_nodes() {
            let Some(reference) = node.body.device_ref(&node.id) else {
                continue;
            };
            let Some(key) = &reference.key else { continue };
            if let Some(adopted) = engine.adopt_device(&format!("{}:{key}", reference.backend)) {
                tracing::info!(device = %adopted.id(), workspace = info.id, "adopted a named device");
            }
        }
    }
}

pub(crate) fn resolve(graph: &PatchGraph, state: &StateSnapshot) -> ResolvedPatch {
    let ctx = ResolveCtx {
        descriptors: Some(&sdrmm_decoder::descriptors()),
        live: Some(state),
    };
    let (mut patch, _) = resolve::compile_draft(graph, &ctx);
    resolve::bind(&mut patch, graph, state, &[]);
    patch
}

pub(crate) fn bind_devices(graph: &PatchGraph, state: &StateSnapshot) -> Vec<(String, u32)> {
    resolve::bound_devices(graph, state)
}

pub(crate) fn bindings(patch: &ResolvedPatch) -> Vec<DeviceBinding> {
    let channels = patch.channels();
    patch
        .radios()
        .into_iter()
        .map(|(node, device_set)| DeviceBinding {
            channels: channels
                .iter()
                .filter(|(_, addr)| addr.device_set == device_set)
                .map(|(id, addr)| (id.clone(), addr.channel))
                .collect(),
            node,
            device_set,
        })
        .collect()
}

pub(crate) fn bind(graph: &PatchGraph, state: &StateSnapshot) -> Vec<DeviceBinding> {
    bindings(&resolve(graph, state))
}

pub(crate) fn capture(
    graph: &PatchGraph,
    state: &StateSnapshot,
    unrestored: &[String],
    stored: &WorkspaceState,
) -> (Vec<WorkspaceDevice>, Vec<WorkspaceChannel>) {
    let mut devices = Vec::new();
    let mut channels = Vec::new();
    for binding in bind(graph, state) {
        let Some(set) = state
            .device_sets
            .iter()
            .find(|set| set.id == binding.device_set)
        else {
            continue;
        };
        for (node, id) in binding.channels {
            if unrestored.contains(&node) {
                continue;
            }
            let Some(channel) = set.channels.iter().find(|channel| channel.id == id) else {
                continue;
            };
            if scanned(set, id) {
                continue;
            }
            channels.push(WorkspaceChannel {
                node,
                settings: channel.settings.clone(),
            });
        }
        let follows_a_scan = set.scanners.iter().any(|scan| {
            set.channels
                .iter()
                .find(|channel| channel.id == scan.settings.channel)
                .is_some_and(|channel| {
                    set.settings
                        .for_stream(channel.stream, &set.capabilities.per_stream)
                        .tunes_itself()
                })
        });
        if !follows_a_scan && !unrestored.contains(&binding.node) {
            devices.push(WorkspaceDevice {
                settings: still_remembering(stored.device(&binding.node), set),
                node: binding.node,
            });
        }
    }
    (devices, channels)
}

/// What a radio saves: its live settings, with what its node remembered that this radio cannot
/// take put back. A different radio than the one these settings were left by may have no bias tee
/// or no such gain stage; the node goes on remembering it, so the radio that can take it gets it
/// back.
fn still_remembering(saved: Option<&WorkspaceDevice>, set: &DeviceSet) -> DeviceSettings {
    let mut kept = set.settings.clone();
    if let Some(saved) = saved {
        let taken = saved.settings.supported_by(&set.capabilities);
        kept.merge_from(&untaken(&saved.settings, &taken));
    }
    kept
}

fn untaken(saved: &DeviceSettings, taken: &DeviceSettings) -> DeviceSettings {
    DeviceSettings {
        center_hz: saved.center_hz.filter(|_| taken.center_hz.is_none()),
        sample_rate: saved.sample_rate.filter(|_| taken.sample_rate.is_none()),
        ppm: saved.ppm.filter(|_| taken.ppm.is_none()),
        offset_hz: saved.offset_hz.filter(|_| taken.offset_hz.is_none()),
        antenna: saved.antenna.clone().filter(|_| taken.antenna.is_none()),
        bandwidth: saved.bandwidth.filter(|_| taken.bandwidth.is_none()),
        dc_block: saved.dc_block.filter(|_| taken.dc_block.is_none()),
        bias_tee: saved.bias_tee.filter(|_| taken.bias_tee.is_none()),
        agc: saved.agc.clone().filter(|_| taken.agc.is_none()),
        gains: saved
            .gains
            .iter()
            .filter(|gain| !taken.gains.iter().any(|held| held.stage == gain.stage))
            .cloned()
            .collect(),
        extra: saved
            .extra
            .iter()
            .filter(|extra| !taken.extra.iter().any(|held| held.name == extra.name))
            .cloned()
            .collect(),
        streams: saved
            .streams
            .iter()
            .filter(|stream| {
                !taken
                    .streams
                    .iter()
                    .any(|held| held.stream == stream.stream)
            })
            .cloned()
            .collect(),
        rx_inputs: saved
            .rx_inputs
            .clone()
            .filter(|_| taken.rx_inputs.is_none()),
        ..DeviceSettings::default()
    }
}

pub(crate) fn save_active(state: &AppState) -> Result<(), StoreError> {
    let Some(active) = state.store.active_workspace()? else {
        return Ok(());
    };
    let graph = &active.snapshot.graph;
    let mut stored = live_state(state, active.info.id, graph)?;
    stored.merge_trunks(learned_trunks(&state.engine.trunk_systems()));
    let recoverable = state.store.history_nodes(active.info.id)?;
    stored.retain_nodes(|node| graph.node(node).is_some() || recoverable.contains(node));
    state.store.put_workspace_state(active.info.id, &stored)
}

fn live_state(
    state: &AppState,
    workspace: i64,
    graph: &PatchGraph,
) -> Result<WorkspaceState, StoreError> {
    let mut stored = state.store.workspace_state(workspace)?;
    let unrestored = state
        .unrestored
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let (devices, channels) = capture(graph, &state.engine.snapshot(), &unrestored, &stored);
    stored.merge(devices);
    stored.merge_channels(channels);
    for held in array::capture_tunes(state) {
        stored.put_array(&held.node, held.tune);
    }
    Ok(stored)
}

/// What a live settings change lands on, named the way the engine knows it.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Turned<'a> {
    Radio(u32),
    Channel { set: u32, channel: u32 },
    Array(&'a str),
}

/// Runs `change` as one step of the active workspace's history, attributed to `author`, so
/// their undo takes it back. The caller holds the apply gate. A change that fails records
/// nothing; one on a thing the canvas does not draw has no node whose history could hold it.
pub(crate) fn recorded<T, E>(
    state: &AppState,
    turned: Turned<'_>,
    author: Option<&str>,
    change: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    let edit = begin_edit(state, turned, author);
    let changed = change()?;
    if let Some(edit) = edit {
        finish_edit(state, &edit);
    }
    Ok(changed)
}

/// A settings change in flight: which node the operator is turning, and where the workspace stood
/// before the turn. Held across the engine patch so the history can record both sides of it.
struct SettingsEdit {
    workspace: i64,
    node: String,
    graph: PatchGraph,
    before: WorkspaceState,
    author: Option<String>,
    channel: bool,
}

fn begin_edit(state: &AppState, turned: Turned<'_>, author: Option<&str>) -> Option<SettingsEdit> {
    let active = unrecorded_on_error(state.store.active_workspace())??;
    let graph = active.snapshot.graph;
    let node = turned_node(state, &graph, turned)?;
    let before = unrecorded_on_error(live_state(state, active.info.id, &graph))?;
    Some(SettingsEdit {
        workspace: active.info.id,
        node,
        graph,
        before,
        author: author.map(str::to_owned),
        channel: matches!(turned, Turned::Channel { .. }),
    })
}

fn turned_node(state: &AppState, graph: &PatchGraph, turned: Turned<'_>) -> Option<String> {
    let (set, channel) = match turned {
        Turned::Array(node) => {
            let held = graph.node(node)?;
            return matches!(held.body, NodeBody::Array(_)).then(|| node.to_owned());
        }
        Turned::Radio(set) => (set, None),
        Turned::Channel { set, channel } => (set, Some(channel)),
    };
    let binding = bind(graph, &state.engine.snapshot())
        .into_iter()
        .find(|binding| binding.device_set == set)?;
    match channel {
        Some(channel) => binding
            .channels
            .into_iter()
            .find(|(_, bound)| *bound == channel)
            .map(|(node, _)| node),
        None => Some(binding.node),
    }
}

fn unrecorded_on_error<T>(read: Result<T, StoreError>) -> Option<T> {
    read.inspect_err(|err| {
        tracing::warn!(%err, "could not read the workspace: a settings change goes unrecorded");
    })
    .ok()
}

fn finish_edit(state: &AppState, edit: &SettingsEdit) {
    if edit.channel {
        release(state, &edit.node);
    }
    let after = match live_state(state, edit.workspace, &edit.graph) {
        Ok(after) => after,
        Err(err) => {
            tracing::warn!(%err, "could not read back a settings change for the history");
            return;
        }
    };
    let step = SettingsStep {
        node: &edit.node,
        before: &edit.before,
        after: &after,
    };
    match state
        .store
        .record_settings(edit.workspace, &step, edit.author.as_deref())
    {
        Ok(true) => state
            .engine
            .emit_scope(StateScope::Workspace(edit.workspace)),
        Ok(false) => {}
        Err(err) => tracing::warn!(%err, "could not record a settings change in the history"),
    }
}

/// Lets a channel whose restore failed be saved again: what the operator just set is what it holds
/// now. A radio stays held until its settings land, since one retune does not set them all.
fn release(state: &AppState, node: &str) {
    state
        .unrestored
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .retain(|held| held != node);
}

/// Puts every bound radio and channel back where the settings say, after undo or redo reached a
/// step that moved them.
pub(crate) fn restore_settings(state: &AppState, graph: &PatchGraph, saved: &WorkspaceState) {
    let engine = &state.engine;
    let live = engine.snapshot();
    let resolved = state.resolved.current();
    for binding in bind(graph, &live) {
        if let Some(device) = saved.device(&binding.node) {
            let calibration = device.settings.calibration();
            if calibration != DeviceSettings::default() {
                calibration::remember(engine, &state.store, binding.device_set, &calibration);
            }
        }
        if let Err(err) = step_device(
            engine,
            &state.store,
            binding.device_set,
            &binding.node,
            saved,
        ) {
            tracing::warn!(err, node = binding.node, "could not step a radio back");
        }
        for (node, channel) in binding.channels {
            let Some(stored) = saved.channel(&node) else {
                continue;
            };
            let mut settings = stored.settings.clone();
            let hand = matches!(resolved.patch.held(&node), Some(Held::Hand));
            if let Some((set, heard)) = live_channel(&live, binding.device_set, channel)
                && (hand || scanned(set, channel))
            {
                settings.frequency_hz = heard.settings.frequency_hz;
            }
            if let Err(err) = engine.patch_channel(binding.device_set, channel, settings) {
                tracing::warn!(%err, node, "could not step a channel back");
            }
        }
    }
    array::restore_tunes(state, graph, saved);
}

fn live_channel(
    live: &StateSnapshot,
    device_set: u32,
    channel: u32,
) -> Option<(&DeviceSet, &ChannelInfo)> {
    let set = live.device_sets.iter().find(|set| set.id == device_set)?;
    let heard = set.channels.iter().find(|held| held.id == channel)?;
    Some((set, heard))
}

fn scanned(set: &DeviceSet, channel: u32) -> bool {
    set.scanners
        .iter()
        .any(|scan| scan.settings.channel == channel)
}

/// The channel plans the trunk search confirmed for itself, so a restart does not start the hunt
/// over. Only what a call actually answered is kept: an announced frequency comes back on its own
/// and a guess from the band plan is not a measurement.
fn learned_trunks(systems: &[sdrmm_wire::TrunkSystemStatus]) -> Vec<sdrmm_wire::WorkspaceTrunk> {
    systems
        .iter()
        .map(|system| sdrmm_wire::WorkspaceTrunk {
            node: system.node.clone(),
            color_code: system.color_code,
            channels: system
                .channel_map
                .iter()
                .filter(|channel| channel.source == sdrmm_wire::TrunkChannelSource::Learned)
                .map(|channel| sdrmm_wire::TrunkChannelEntry {
                    lcn: channel.logical_channel,
                    freq_hz: channel.freq_hz,
                })
                .collect(),
        })
        .collect()
}

pub(crate) fn spawn_autosave(state: &AppState) {
    let kept = state.clone();
    state
        .supervisor
        .keep("settings autosave", Restart::OnPanic, move || {
            let mut events = kept.engine.subscribe_events();
            let state = kept.clone();
            async move {
                loop {
                    match events.recv().await {
                        Ok(event) if !touches_settings(&event) => continue,
                        Ok(_) | Err(RecvError::Lagged(_)) => {}
                        Err(RecvError::Closed) => break,
                    }
                    let hard = Instant::now() + AUTOSAVE_MAX_WAIT;
                    let mut idle = Instant::now() + AUTOSAVE_IDLE;
                    let mut open = true;
                    while open {
                        tokio::select! {
                            () = tokio::time::sleep_until(idle.min(hard)) => break,
                            received = events.recv() => match received {
                                Ok(event) => {
                                    if touches_settings(&event) {
                                        idle = Instant::now() + AUTOSAVE_IDLE;
                                    }
                                }
                                Err(RecvError::Lagged(_)) => idle = Instant::now() + AUTOSAVE_IDLE,
                                Err(RecvError::Closed) => open = false,
                            },
                        }
                    }
                    let saving = state.clone();
                    let step = move || {
                        let _serialized = saving
                            .apply_gate
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        save_active(&saving)
                    };
                    if let Some(Err(err)) = state.supervisor.step("settings autosave", step).await {
                        tracing::warn!(%err, "could not persist the workspace's settings");
                    }
                    if !open {
                        break;
                    }
                }
            }
        });
}

fn touches_settings(event: &ServerEvent) -> bool {
    matches!(
        event,
        ServerEvent::StateChanged {
            scope: StateScope::All | StateScope::DeviceSet(_) | StateScope::Arrays
        }
    )
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Reconciled {
    pub closed: u32,
    pub dropped_channels: u32,
    pub stopped_scans: u32,
    pub unrestored: Vec<String>,
}

pub(crate) fn reconcile(
    state: &AppState,
    incoming: &PatchGraph,
    saved: &WorkspaceState,
) -> Reconciled {
    let engine = &state.engine;
    let before = crate::resolved::Resolved::of(incoming.clone(), &engine.snapshot());
    array::release(state, &before);
    let snapshot = engine.snapshot();
    let bindings = bind(incoming, &snapshot);
    let mut report = Reconciled::default();
    state
        .unrestored
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();

    for set in &snapshot.device_sets {
        if bindings.iter().any(|bound| bound.device_set == set.id) {
            continue;
        }
        match engine.remove_device_set(set.id) {
            Ok(()) => report.closed += 1,
            Err(err) if err.is_not_found() => {}
            Err(err) => tracing::warn!(%err, set = set.id, "could not close a radio on switch"),
        }
    }

    for binding in &bindings {
        let Some(set) = snapshot
            .device_sets
            .iter()
            .find(|set| set.id == binding.device_set)
        else {
            continue;
        };
        for scanner in &set.scanners {
            match engine.stop_scan(set.id, scanner.settings.channel) {
                Ok(_) => report.stopped_scans += 1,
                Err(err) => tracing::warn!(%err, set = set.id, "could not stop a sweep on switch"),
            }
        }
        for hunt in &set.hunts {
            if let Err(err) = engine.stop_hunt(set.id, hunt.settings.channel) {
                tracing::warn!(%err, set = set.id, "could not stop a hunt on switch");
            }
        }
        if let Some(export) = set.network_export.as_ref()
            && let Err(err) = engine.stop_network_export(set.id, &export.node)
        {
            tracing::warn!(%err, set = set.id, "could not stop a network export on switch");
        }
        for channel in &set.channels {
            if binding.channels.iter().any(|(_, id)| *id == channel.id) {
                continue;
            }
            match engine.remove_channel(set.id, channel.id) {
                Ok(()) => report.dropped_channels += 1,
                Err(err) if err.is_not_found() => {}
                Err(err) => {
                    tracing::warn!(%err, set = set.id, channel = channel.id, "could not drop a channel on switch");
                }
            }
        }
        if let Err(err) = restore_device(engine, &state.store, set.id, &binding.node, saved) {
            tracing::warn!(err, set = set.id, "could not restore a radio on switch");
            report.unrestored.push(binding.node.clone());
        }
        for (node, channel) in &binding.channels {
            let Some(stored) = saved.channel(node) else {
                continue;
            };
            if let Err(err) = engine.patch_channel(set.id, *channel, stored.settings.clone()) {
                tracing::warn!(%err, set = set.id, channel, "could not restore a channel on switch");
                report.unrestored.push(node.clone());
            }
        }
    }
    state
        .unrestored
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone_from(&report.unrestored);
    report
}

pub(crate) fn restore_device(
    engine: &sdrmm_engine::Engine,
    store: &Store,
    device_set: u32,
    node: &str,
    saved: &WorkspaceState,
) -> Result<(), String> {
    put_device(
        engine,
        store,
        (device_set, node),
        saved,
        Engine::restore_device,
    )
}

fn step_device(
    engine: &sdrmm_engine::Engine,
    store: &Store,
    device_set: u32,
    node: &str,
    saved: &WorkspaceState,
) -> Result<(), String> {
    put_device(
        engine,
        store,
        (device_set, node),
        saved,
        Engine::step_device,
    )
}

type DevicePatch = fn(&Engine, u32, DeviceSettings) -> Result<(), sdrmm_engine::EngineError>;

fn put_device(
    engine: &sdrmm_engine::Engine,
    store: &Store,
    (device_set, node): (u32, &str),
    saved: &WorkspaceState,
    patch: DevicePatch,
) -> Result<(), String> {
    let remembered = saved
        .device(node)
        .map_or_default(|device| device.settings.clone())
        .calibrated(&calibration::of(engine, store, device_set));
    if remembered == DeviceSettings::default() {
        return Ok(());
    }
    let capabilities = engine
        .capabilities(device_set)
        .ok_or_else(|| format!("device set {device_set} is not open"))?;
    patch(engine, device_set, remembered.supported_by(&capabilities)).map_err(|err| err.to_string())
}

pub(crate) fn channel_settings(
    node: &str,
    channel_type: &str,
    saved: &WorkspaceState,
    center_hz: Option<f64>,
) -> Option<ChannelSettings> {
    saved
        .channel(node)
        .filter(|channel| channel.settings.params.type_id() == channel_type)
        .map(|channel| channel.settings.clone())
        .or_else(|| {
            let mut settings = sdrmm_decoder::default_settings(channel_type)?;
            if let Some(center_hz) = center_hz {
                settings.frequency_hz = center_hz;
            }
            Some(settings)
        })
}

#[cfg(test)]
pub(crate) mod tests {
    use sdrmm_wire::DeviceBackend;

    use sdrmm_device::{DeviceDriver, DeviceError, DeviceRegistry, SdrDevice};
    use sdrmm_wire::{
        DeviceInfo, DeviceNode, DeviceRef, NodeBody, PatchNode, Position, TrunkChannelSource,
        TrunkSystemStatus, WorkspaceSnapshot,
    };

    use super::*;

    #[derive(Default)]
    struct NamedOnly {
        adopted: std::sync::Mutex<Vec<String>>,
    }

    impl DeviceDriver for NamedOnly {
        fn id(&self) -> DeviceBackend {
            DeviceBackend::HACKRF
        }

        fn probe(&self) -> Vec<DeviceInfo> {
            self.adopted
                .lock()
                .expect("test lock")
                .iter()
                .map(|key| info(key))
                .collect()
        }

        fn open(&self, _info: &DeviceInfo) -> Result<Box<dyn SdrDevice>, DeviceError> {
            Err(DeviceError::Io("not in this test".to_string()))
        }

        fn resolve(&self, key: &str) -> Option<DeviceInfo> {
            let mut adopted = self.adopted.lock().expect("test lock");
            if !adopted.iter().any(|held| held == key) {
                adopted.push(key.to_string());
            }
            Some(info(key))
        }
    }

    fn info(key: &str) -> DeviceInfo {
        DeviceInfo {
            driver: DeviceBackend::HACKRF,
            key: key.to_string(),
            label: format!("named {key}"),
            serial: None,
            profile: None,
        }
    }

    struct HardwareOnly;

    impl DeviceDriver for HardwareOnly {
        fn id(&self) -> DeviceBackend {
            DeviceBackend::AIRSPY
        }

        fn probe(&self) -> Vec<DeviceInfo> {
            Vec::new()
        }

        fn open(&self, _info: &DeviceInfo) -> Result<Box<dyn SdrDevice>, DeviceError> {
            Err(DeviceError::NotFound("nothing attached".to_string()))
        }
    }

    fn workspace_naming(reference: DeviceRef) -> WorkspaceSnapshot {
        let mut snapshot = WorkspaceSnapshot::empty();
        snapshot.graph.nodes.push(PatchNode {
            id: "device".to_string(),
            body: NodeBody::Device(DeviceNode {
                device: Some(reference),
                ..DeviceNode::default()
            }),
            position: Position { x: 0.0, y: 0.0 },
            size: None,
            label: None,
        });
        snapshot
    }

    fn engine_with_named_driver() -> std::sync::Arc<Engine> {
        let mut registry = DeviceRegistry::new();
        registry.register(10, Box::new(NamedOnly::default()));
        registry.register(20, Box::new(HardwareOnly));
        Engine::with_registry(registry, None)
    }

    #[test]
    fn a_named_device_in_a_stored_workspace_is_back_in_the_probe_after_a_restart() {
        let store = Store::open(None).expect("in-memory store");
        store
            .create_workspace(
                "remote",
                &workspace_naming(DeviceRef {
                    backend: DeviceBackend::HACKRF,
                    serial: None,
                    key: Some("10.0.0.5:1234".to_string()),
                }),
            )
            .expect("stored");

        let engine = engine_with_named_driver();
        assert!(engine.probe_devices().is_empty(), "nothing is discovered");
        adopt_named_devices(&engine, &store);
        assert_eq!(
            engine
                .probe_devices()
                .iter()
                .map(DeviceInfo::id)
                .collect::<Vec<_>>(),
            vec!["hackrf:10.0.0.5:1234".to_string()]
        );
    }

    #[test]
    fn a_reference_to_absent_hardware_adopts_nothing() {
        let store = Store::open(None).expect("in-memory store");
        store
            .create_workspace(
                "bench",
                &workspace_naming(DeviceRef {
                    backend: DeviceBackend::AIRSPY,
                    serial: None,
                    key: Some("00000001".to_string()),
                }),
            )
            .expect("stored");
        store
            .create_workspace(
                "serial",
                &workspace_naming(DeviceRef {
                    backend: DeviceBackend::HACKRF,
                    serial: Some("00000001".to_string()),
                    key: None,
                }),
            )
            .expect("stored");

        let engine = engine_with_named_driver();
        adopt_named_devices(&engine, &store);
        assert!(engine.probe_devices().is_empty());
    }

    #[test]
    fn a_workspace_with_no_device_node_costs_nothing() {
        let store = Store::open(None).expect("in-memory store");
        store
            .create_workspace("empty", &WorkspaceSnapshot::empty())
            .expect("stored");
        let engine = engine_with_named_driver();
        adopt_named_devices(&engine, &store);
        assert!(engine.probe_devices().is_empty());
    }

    fn status(
        node: &str,
        color_code: Option<u16>,
        map: &[(u16, u64, TrunkChannelSource)],
    ) -> TrunkSystemStatus {
        TrunkSystemStatus {
            node: node.to_owned(),
            carriers: 1,
            channel_map: map
                .iter()
                .map(
                    |(logical_channel, freq_hz, source)| sdrmm_wire::TrunkChannel {
                        logical_channel: *logical_channel,
                        freq_hz: *freq_hz,
                        source: *source,
                        confidence: 100,
                    },
                )
                .collect(),
            color_code,
            ..TrunkSystemStatus::default()
        }
    }

    #[test]
    fn only_the_frequencies_the_search_confirmed_are_written_down() {
        let systems = vec![status(
            "sys",
            Some(10),
            &[
                (17, 451_012_500, TrunkChannelSource::Learned),
                (18, 451_025_000, TrunkChannelSource::Announced),
                (19, 451_037_500, TrunkChannelSource::Manual),
                (20, 451_050_000, TrunkChannelSource::Predicted),
            ],
        )];

        let saved = learned_trunks(&systems);

        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].color_code, Some(10));
        assert_eq!(
            saved[0].channels,
            vec![sdrmm_wire::TrunkChannelEntry {
                lcn: 17,
                freq_hz: 451_012_500,
            }],
            "a guess or an announcement was kept as though it had been measured"
        );
    }

    #[test]
    fn a_learned_plan_survives_a_restart_and_comes_back_to_the_same_site() {
        let mut state = sdrmm_wire::WorkspaceState::new();
        state.merge_trunks(learned_trunks(&[status(
            "sys",
            Some(10),
            &[(17, 451_012_500, TrunkChannelSource::Learned)],
        )]));

        let same_site =
            crate::trunking::learned_for(&state, "sys", &[status("sys", Some(10), &[])]);
        assert_eq!(same_site.len(), 1);
        assert_eq!(same_site[0].freq_hz, 451_012_500);

        let other_site =
            crate::trunking::learned_for(&state, "sys", &[status("sys", Some(3), &[])]);
        assert!(
            other_site.is_empty(),
            "a plan learned at one site was handed to another"
        );
    }

    #[test]
    fn a_site_that_has_not_named_itself_yet_reads_nothing_back() {
        let mut state = sdrmm_wire::WorkspaceState::new();
        state.merge_trunks(learned_trunks(&[status(
            "sys",
            Some(10),
            &[(17, 451_012_500, TrunkChannelSource::Learned)],
        )]));

        assert!(
            crate::trunking::learned_for(&state, "sys", &[status("sys", None, &[])]).is_empty()
        );
    }
}
