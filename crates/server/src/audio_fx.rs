use std::{collections::HashSet, sync::Arc};

use sdrmm_engine::Engine;
use sdrmm_wire::{PatchGraph, PortType, ProblemSource, ResolvedPatch, Tap};

use crate::{
    AppState,
    problems::Refusals,
    recorders::{self, Hooks},
    resolved::{Follower, Part, Step},
};

/// The audio FX chains, applied by every part that routes audio through one first.
pub(crate) const AUDIO_FX: Part = Part {
    name: "audio FX",
    source: ProblemSource::AudioFx,
};

/// Runs the encoders and the audio FX chains, keeps the voices wires listen to, then the
/// recorders, which record them. Runs again for every take the engine ends itself.
pub(crate) const FOLLOWER: Follower = Follower::new(
    Part {
        name: "audio FX and recorders",
        source: ProblemSource::Recorder,
    },
    |state| Some(step(state)),
)
.taking(|state| state.engine.ended_waiting());

fn step(state: &AppState) -> Step {
    let hooks = Hooks {
        store: state.store.clone(),
        gate: state.recordings_gate.clone(),
        gps: state.gps.clone(),
        problems: state.problems.clone(),
    };
    Arc::new(move |state: &AppState, refusals: &mut Refusals| {
        crate::encoders::settle(state);
        sync(state);
        let current = state.resolved.current();
        state.engine.retain_voices(&voices(&current.patch));
        recorders::reconcile(&state.engine, &current, &hooks, refusals);
    })
}

/// The nodes whose voice some wire listens to.
fn voices(patch: &ResolvedPatch) -> HashSet<String> {
    patch
        .nodes
        .iter()
        .flat_map(|node| &node.ports)
        .flat_map(|port| &port.feeds)
        .filter_map(|feed| match &feed.tap {
            Some(Tap::Node { node, .. }) if feed.payload.port_type() == PortType::Audio => {
                Some(node.clone())
            }
            _ => None,
        })
        .collect()
}

/// Applies every audio FX chain the patch draws and drops the rest.
pub(crate) fn sync(state: &AppState) {
    let current = state.resolved.current();
    AUDIO_FX.pass(state, |refusals| {
        apply(&state.engine, &current.graph, refusals);
    });
}

fn apply(engine: &Engine, graph: &PatchGraph, refusals: &mut Refusals) {
    let mut present = HashSet::new();
    for node in &graph.nodes {
        let Some(chain) = node.body.audio_chain().filter(|chain| chain.is_active()) else {
            continue;
        };
        let set = engine.set_audio_fx(&node.id, chain.clone());
        if refusals.outcome([&node.id], set).is_some() {
            present.insert(node.id.clone());
        }
    }
    engine.retain_audio_fx(&present);
}

#[cfg(test)]
mod tests {
    use sdrmm_wire::{
        AudioProcessing, AudioRoute, ChannelNode, NodeBody, NodeKind, PatchNode, Position,
        TrunkNode,
    };

    use super::*;

    fn fx(id: &str) -> PatchNode {
        PatchNode {
            id: id.to_owned(),
            body: NodeBody::Channel(ChannelNode {
                channel_type: "nfm".to_owned(),
                tuning_locked: false,
                audio: AudioProcessing {
                    auto_notch: true,
                    ..AudioProcessing::default()
                },
            }),
            position: Position { x: 0.0, y: 0.0 },
            size: None,
            label: None,
        }
    }

    #[test]
    fn only_nodes_with_audio_fx_on_can_be_routed_through() {
        let engine = Engine::new(None);
        let trunk = PatchNode {
            body: NodeBody::Trunk(TrunkNode {
                audio: AudioProcessing {
                    auto_notch: true,
                    ..AudioProcessing::default()
                },
                ..TrunkNode::default()
            }),
            ..fx("trunk")
        };
        let idle = PatchNode {
            body: NodeBody::default_for(NodeKind::Microphone),
            ..fx("idle")
        };
        apply(
            &engine,
            &PatchGraph {
                nodes: vec![fx("kept"), trunk, idle],
                edges: Vec::new(),
            },
            &mut Refusals::default(),
        );
        let through = |node: &str| AudioRoute::channel(0, 0).through(Some(node.to_owned()));
        for off in ["gone", "idle"] {
            let refused = engine.subscribe_route_pcm(&through(off)).unwrap_err();
            assert!(
                refused.to_string().contains("not in the patch"),
                "{refused}"
            );
        }
        let trunk = engine.subscribe_route_pcm(&through("trunk")).unwrap_err();
        assert!(trunk.is_not_found(), "{trunk}");
        let unknown = engine.subscribe_route_pcm(&through("gone")).unwrap_err();
        assert!(
            unknown.to_string().contains("not in the patch"),
            "{unknown}"
        );
        let known = engine.subscribe_route_pcm(&through("kept")).unwrap_err();
        assert!(known.is_not_found(), "{known}");
    }

    #[test]
    fn a_chain_the_engine_refuses_says_why_on_its_node_until_it_is_fixed() {
        let engine = Engine::new(None);
        let board = crate::problems::ProblemBoard::default();
        let mut broken = fx("noisy");
        if let NodeBody::Channel(channel) = &mut broken.body {
            channel.audio.denoise.strength = 2.0;
        }
        let graph = |node: PatchNode| PatchGraph {
            nodes: vec![node],
            edges: Vec::new(),
        };
        board.pass(&engine, AUDIO_FX.source, |refusals| {
            apply(&engine, &graph(broken), refusals);
        });
        let told = board.of("noisy");
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains("noise reduction strength"), "{told:?}");

        board.pass(&engine, AUDIO_FX.source, |refusals| {
            apply(&engine, &graph(fx("noisy")), refusals);
        });
        assert!(board.of("noisy").is_empty(), "a fixed chain still refused");
    }

    #[tokio::test]
    async fn decoder_audio_saved_on_the_canvas_is_live_without_a_poll() {
        let (_app, state) = crate::tests::test_router_with_state();
        let workspace = state
            .store
            .active_workspace_id()
            .expect("store")
            .expect("seeded workspace");
        let detail = state.store.workspace(workspace).expect("workspace");
        let mut snapshot = detail.snapshot;
        snapshot.graph.nodes.push(fx("kept"));
        state
            .store
            .update_workspace(
                workspace,
                &sdrmm_wire::UpdateWorkspaceRequest {
                    revision: detail.info.revision,
                    name: None,
                    snapshot: Some(snapshot),
                },
                None,
            )
            .expect("save");
        state.resolve_now();
        let through = AudioRoute::channel(0, 0).through(Some("kept".to_owned()));
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let refused = state.engine.subscribe_route_pcm(&through).unwrap_err();
            if refused.is_not_found() {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the decoder's audio chain never went live: {refused}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_take_the_engine_cuts_wakes_the_recorders() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let mut registry = sdrmm_device::DeviceRegistry::new();
        registry.register(1, Box::new(sdrmm_device_virtual::VirtualDriver::new()));
        let engine = Engine::with_registry(registry, Some(dir.path().to_path_buf()));
        let store = Arc::new(crate::Store::open(None).expect("store"));
        let state = AppState::new(engine.clone(), store);
        crate::resolved::follow(&state, FOLLOWER);
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;

        let ds = engine.create_device_set("virtual:band").expect("radio");
        let settings = sdrmm_decoder::default_settings("nfm").expect("nfm");
        let ch = engine.add_channel(ds, 0, settings).expect("channel");
        engine
            .start_channel_baseband_recording(ds, ch)
            .expect("recording");
        engine.remove_channel(ds, ch).expect("removed");

        let waiting = engine.ended_waiting();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        while *waiting.borrow() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "nobody took the take the engine cut"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        engine.remove_device_set(ds).expect("close");
    }
}
