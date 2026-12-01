use std::{sync::Arc, time::Duration};

use sdrmm_engine::{Engine, TrunkSystem, trunking::TrunkRadio};
use sdrmm_wire::{IQ_PORT, NodeBody, ResolvedPatch, ServerEvent, StateScope};
use tokio::sync::{
    broadcast::{self, error::RecvError},
    watch,
};

use crate::{Store, StoreError, resolved::Resolved};

const DEBOUNCE: Duration = Duration::from_millis(250);

const REFRESH: Duration = Duration::from_secs(30);

pub(crate) async fn watch_patch(
    engine: std::sync::Weak<Engine>,
    store: Arc<Store>,
    mut patch: watch::Receiver<Arc<Resolved>>,
) {
    let Some(strong) = engine.upgrade() else {
        return;
    };
    let mut events = strong.subscribe_events();
    drop(strong);
    let mut configured: Option<Vec<TrunkSystem>> = None;
    loop {
        let Some(strong) = engine.upgrade() else {
            return;
        };
        let store = store.clone();
        let current = patch.borrow_and_update().clone();
        let resolved = {
            let engine = strong.clone();
            tokio::task::spawn_blocking(move || resolve(&store, &engine, &current)).await
        };
        match resolved {
            Ok(Ok(systems)) => {
                if configured.as_ref() != Some(&systems) {
                    strong.configure_trunking(systems.clone());
                    configured = Some(systems);
                }
            }
            Ok(Err(error)) => tracing::warn!(%error, "could not read the learned trunk plans"),
            Err(error) => tracing::warn!(%error, "could not resolve the trunk systems"),
        }
        drop(strong);
        if !wait_for_change(&mut patch, &mut events, REFRESH).await {
            return;
        }
        tokio::time::sleep(DEBOUNCE).await;
    }
}

/// Waits for a new patch, a change to a radio or workspace, or the refresh that picks up a plan
/// learned since. The refresh is one deadline, so a stream of unrelated events cannot hold it
/// off. False once the patch or the events are gone.
async fn wait_for_change<T>(
    patch: &mut watch::Receiver<T>,
    events: &mut broadcast::Receiver<ServerEvent>,
    refresh: Duration,
) -> bool {
    let mut refresh = std::pin::pin!(tokio::time::sleep(refresh));
    loop {
        tokio::select! {
            changed = patch.changed() => return changed.is_ok(),
            () = refresh.as_mut() => return true,
            event = events.recv() => match event {
                Ok(event) if !touches_binding(&event) => {}
                Err(RecvError::Closed) => return false,
                Ok(_) | Err(RecvError::Lagged(_)) => return true,
            },
        }
    }
}

fn touches_binding(event: &ServerEvent) -> bool {
    matches!(
        event,
        ServerEvent::StateChanged {
            scope: StateScope::All | StateScope::DeviceSet(_) | StateScope::Workspaces
        }
    )
}

fn resolve(
    store: &Store,
    engine: &Engine,
    resolved: &Resolved,
) -> Result<Vec<TrunkSystem>, StoreError> {
    let Some(workspace) = resolved.patch.workspace else {
        return Ok(Vec::new());
    };
    let saved = store.workspace_state(workspace)?;
    let live_trunks = engine.trunk_systems();
    Ok(resolved
        .graph
        .nodes
        .iter()
        .filter_map(|node| match &node.body {
            NodeBody::Trunk(settings) => Some(TrunkSystem {
                node: node.id.clone(),
                decoder: settings.decoder.clone(),
                protocol: settings.protocol.clone(),
                discovery: settings.discovery.clone(),
                channel_map: settings.channel_map.clone(),
                band: settings.band,
                learned: learned_for(&saved, &node.id, &live_trunks),
                radio: own_radio(&resolved.patch, &node.id, settings),
                talkgroups: settings.talkgroups.clone(),
                keys: settings.keys.clone(),
                vocoder: settings.vocoder.clone(),
                hang: Duration::from_secs(settings.hang_s.into()),
            }),
            _ => None,
        })
        .collect())
}

/// What the search already worked out for the site this system is sitting on. Keyed by colour
/// code because neighbouring sites of one system reuse logical channel numbers on their own
/// frequencies, so the plan learned at one site would place calls on the wrong one at the next.
pub(crate) fn learned_for(
    saved: &sdrmm_wire::WorkspaceState,
    node: &str,
    systems: &[sdrmm_wire::TrunkSystemStatus],
) -> Vec<sdrmm_wire::TrunkChannelEntry> {
    let color_code = systems
        .iter()
        .find(|system| system.node == node)
        .and_then(|system| system.color_code);
    saved
        .trunk(node, color_code)
        .map_or_default(|trunk| trunk.channels.clone())
}

fn own_radio(
    patch: &ResolvedPatch,
    node: &str,
    settings: &sdrmm_wire::TrunkNode,
) -> Option<TrunkRadio> {
    let control_hz = settings.control_hz?;
    let (device_set, stream) = patch.first_feed(node, IQ_PORT)?.tap.as_ref()?.lane()?;
    Some(TrunkRadio {
        device_set,
        stream,
        control_hz,
        ignore_crc: settings.ignore_crc,
    })
}

#[cfg(test)]
mod tests {
    use sdrmm_wire::DeviceBackend;

    use sdrmm_device::DeviceRegistry;
    use sdrmm_wire::{
        DeviceRef, PatchEdge, PatchNode, PortRef, Position, TrunkNode, UpdateWorkspaceRequest,
        WorkspaceSnapshot,
    };

    use super::*;
    use crate::{problems::ProblemBoard, resolved::ResolvedHub};

    fn resolved(store: &Store, engine: &Engine) -> Vec<TrunkSystem> {
        let hub = ResolvedHub::default();
        hub.reload(store, engine, &ProblemBoard::default());
        resolve(store, engine, &hub.current()).expect("the stored workspace reads")
    }

    fn trunk_node() -> PatchNode {
        PatchNode {
            id: "trunk".to_owned(),
            body: NodeBody::Trunk(TrunkNode {
                protocol: "tier_three".to_owned(),
                ..TrunkNode::default()
            }),
            position: Position { x: 0.0, y: 0.0 },
            size: None,
            label: None,
        }
    }

    fn trunk_on_a_radio(store: &Store, engine: &Engine, control_hz: Option<u64>) {
        let _ = engine.create_device_set("virtual:band");
        let mut snapshot = WorkspaceSnapshot::starter();
        snapshot.graph.nodes.push(PatchNode {
            id: "trunk".to_owned(),
            body: NodeBody::Trunk(TrunkNode {
                protocol: "tier_three".to_owned(),
                control_hz,
                ..TrunkNode::default()
            }),
            position: Position { x: 0.0, y: 0.0 },
            size: None,
            label: None,
        });
        snapshot.graph.edges.push(PatchEdge {
            from: PortRef {
                node: "device".to_owned(),
                port: "iq".to_owned(),
            },
            to: PortRef {
                node: "trunk".to_owned(),
                port: "iq".to_owned(),
            },
        });
        let NodeBody::Device(device) = &mut snapshot
            .graph
            .nodes
            .iter_mut()
            .find(|node| node.id == "device")
            .expect("the starter draws a radio")
            .body
        else {
            panic!("the starter's radio is a device node");
        };
        device.device = Some(DeviceRef {
            backend: DeviceBackend::VIRTUAL,
            serial: None,
            key: Some("band".to_owned()),
        });
        let id = store.create_workspace("w", &snapshot).expect("workspace");
        store.activate_workspace(id).expect("activate");
    }

    #[test]
    fn a_system_wired_straight_to_a_radio_names_its_own_control_channel() {
        let store = Store::open(None).expect("in-memory store");
        let mut registry = DeviceRegistry::new();
        registry.register(1, Box::new(sdrmm_device_virtual::VirtualDriver::new()));
        let engine = Engine::with_registry(registry, None);
        trunk_on_a_radio(&store, &engine, Some(451_000_000));

        let systems = resolved(&store, &engine);

        assert_eq!(systems.len(), 1);
        let radio = systems[0].radio.expect("the radio was not resolved");
        assert_eq!(radio.control_hz, 451_000_000);
        assert_eq!(radio.stream, 0);
    }

    #[test]
    fn a_radio_can_be_wired_before_the_control_channel_is_named() {
        let store = Store::open(None).expect("in-memory store");
        let mut registry = DeviceRegistry::new();
        registry.register(1, Box::new(sdrmm_device_virtual::VirtualDriver::new()));
        let engine = Engine::with_registry(registry, None);
        trunk_on_a_radio(&store, &engine, None);

        let systems = resolved(&store, &engine);

        assert_eq!(systems.len(), 1);
        assert!(
            systems[0].radio.is_none(),
            "a system tuned a radio without knowing where the control channel sits"
        );
    }

    #[test]
    fn a_system_whose_radio_never_opened_waits_instead_of_guessing() {
        let store = Store::open(None).expect("in-memory store");
        let engine = Engine::with_registry(DeviceRegistry::new(), None);
        trunk_on_a_radio(&store, &engine, Some(451_000_000));

        let systems = resolved(&store, &engine);

        assert_eq!(systems.len(), 1);
        assert!(
            systems[0].radio.is_none(),
            "a system claimed a radio the engine never opened"
        );
    }

    #[test]
    fn a_trunk_node_with_no_live_carrier_still_reports_itself() {
        let store = Store::open(None).expect("in-memory store");
        let engine = Engine::with_registry(DeviceRegistry::new(), None);
        let id = store
            .create_workspace("w", &WorkspaceSnapshot::empty())
            .expect("workspace");
        store.activate_workspace(id).expect("activate");
        let mut detail = store.workspace(id).expect("detail");
        detail.snapshot.graph.nodes.push(trunk_node());
        store
            .update_workspace(
                id,
                &UpdateWorkspaceRequest {
                    revision: detail.info.revision,
                    name: None,
                    snapshot: Some(detail.snapshot),
                },
                None,
            )
            .expect("store the patch");

        assert_eq!(resolved(&store, &engine).len(), 1);
    }

    #[tokio::test]
    async fn a_stream_of_unrelated_events_does_not_hold_off_the_refresh() {
        let (_patch_tx, mut patch) = watch::channel(());
        let (events_tx, mut events) = broadcast::channel(16);
        let chatter = tokio::spawn(async move {
            loop {
                let _ = events_tx.send(ServerEvent::DecodedLost { count: 1 });
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });

        let woke = tokio::time::timeout(
            Duration::from_secs(5),
            wait_for_change(&mut patch, &mut events, Duration::from_millis(100)),
        )
        .await;
        chatter.abort();

        assert_eq!(woke, Ok(true), "the refresh never came");
    }
}
