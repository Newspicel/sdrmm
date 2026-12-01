use std::{collections::BTreeSet, sync::Arc};

use sdrmm_wire::{NodeBody, NodeKind, PatchGraph, PatchNode, Position, ProblemSource, ServerEvent};

use super::*;
use crate::{
    Store,
    apply::APPLY,
    audio_fx::AUDIO_FX,
    encoders::ENCODERS,
    gps::POSITIONS,
    placement::PLACEMENT,
    resolved::{Part, Resolved, beat},
};

/// Sources a watcher or the resolver writes outside any part.
const OUTSIDE: [ProblemSource; 3] = [
    ProblemSource::Bind,
    ProblemSource::Monitor,
    ProblemSource::Calls,
];

#[test]
fn every_part_lands_its_refusals_under_a_source_of_its_own() {
    let parts: Vec<Part> = FOLLOWERS
        .iter()
        .map(|follower| follower.part)
        .chain([ENCODERS, AUDIO_FX, PLACEMENT, APPLY, POSITIONS])
        .collect();
    let sources: BTreeSet<ProblemSource> = parts.iter().map(|part| part.source).collect();
    assert_eq!(
        sources.len(),
        parts.len(),
        "two parts share a source: {parts:?}"
    );
    for part in &parts {
        assert!(
            !OUTSIDE.contains(&part.source),
            "{} shares a source written outside any part",
            part.name
        );
    }
}

/// One node of every kind, as a new node of that kind comes, and no wires: no radio, card or
/// recordings folder is touched.
fn every_kind() -> PatchGraph {
    PatchGraph {
        nodes: NodeKind::ALL
            .iter()
            .map(|kind| PatchNode {
                id: format!("{kind:?}"),
                body: NodeBody::default_for(*kind),
                position: Position { x: 0.0, y: 0.0 },
                size: None,
                label: None,
            })
            .collect(),
        edges: Vec::new(),
    }
}

fn node_problems_told(events: &mut tokio::sync::broadcast::Receiver<ServerEvent>) -> usize {
    std::iter::from_fn(|| events.try_recv().ok())
        .filter(|event| matches!(event, ServerEvent::NodeProblems { .. }))
        .count()
}

#[tokio::test(flavor = "multi_thread")]
async fn every_follower_puts_what_it_declines_on_the_node_and_repeats_nothing() {
    let state = crate::tests::state_over(Arc::new(Store::open(None).expect("store")));
    let graph = every_kind();
    let nodes: BTreeSet<String> = graph.nodes.iter().map(|node| node.id.clone()).collect();
    state
        .resolved
        .show(Resolved::of(graph, &state.engine.snapshot()));
    for follower in FOLLOWERS {
        let part = follower.part;
        let step = (follower.start)(&state).unwrap_or_else(|| panic!("{} cannot start", part.name));
        let refused = part.pass(&state, |refusals| {
            step(&state, refusals);
            refusals.clone()
        });
        let made: Vec<(String, String)> = refused
            .iter()
            .map(|(node, text)| (node.to_owned(), text.to_owned()))
            .collect();
        for (node, text) in &made {
            assert!(
                nodes.contains(node),
                "{} refused {node} ({text}), not in the patch",
                part.name
            );
        }
        assert_eq!(
            state.problems.from(part.source),
            made,
            "{} declined a node without saying so on it",
            part.name
        );
        let mut events = state.engine.subscribe_events();
        beat(&state, part, &step);
        assert_eq!(
            node_problems_told(&mut events),
            0,
            "{} announced a pass that changed nothing",
            part.name
        );
    }
}
