use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use sdrmm_wire::{DrawnFace, NodeBody, PatchGraph, PatchNode, Size};
use tokio::sync::watch;

const DIAL_H: f32 = 240.0;
/// A channel's dial with a few readouts under it; it opens as a dial alone.
const CHANNEL_H: f32 = 320.0;
const PLAIN_H: f32 = 440.0;
const WIRED_HEAD_H: f32 = 110.0;
const WIRE_ROW_H: f32 = 26.0;

#[derive(Default)]
struct Drawn {
    workspace: Option<i64>,
    sizes: HashMap<String, Size>,
    learned: HashMap<String, Size>,
}

/// How big the open browsers draw the nodes, so a node placed here clears its neighbours.
pub(crate) struct Faces {
    drawn: Mutex<Drawn>,
    reports: watch::Sender<u64>,
}

impl Default for Faces {
    fn default() -> Self {
        Self {
            drawn: Mutex::default(),
            reports: watch::channel(0).0,
        }
    }
}

impl Faces {
    pub(crate) fn report(&self, workspace: i64, graph: &PatchGraph, faces: Vec<DrawnFace>) {
        {
            let mut drawn = self.lock();
            if drawn.workspace != Some(workspace) {
                drawn.workspace = Some(workspace);
                drawn.sizes.clear();
            }
            for face in faces.into_iter().filter(DrawnFace::fits) {
                let Some(node) = graph.node(&face.node) else {
                    continue;
                };
                if node.size.is_none() {
                    let learned = drawn.learned.entry(family(&node.body)).or_insert(face.size);
                    learned.w = learned.w.max(face.size.w);
                    learned.h = learned.h.max(face.size.h);
                }
                drawn.sizes.insert(face.node, face.size);
            }
        }
        self.reports.send_modify(|count| *count += 1);
    }

    /// The size of every node in `graph`, in its order: as drawn, as set, or as expected.
    pub(crate) fn sizes(&self, workspace: i64, graph: &PatchGraph) -> Vec<Size> {
        let drawn = self.lock();
        let known = (drawn.workspace == Some(workspace)).then_some(&drawn.sizes);
        graph
            .nodes
            .iter()
            .map(|node| {
                node.size
                    .filter(|_| node.body.face().resizable())
                    .or_else(|| known?.get(&node.id).copied())
                    .unwrap_or_else(|| expected(&drawn.learned, graph, node))
            })
            .collect()
    }

    /// [`Self::sizes`], with the room each channel needs once its readouts fill.
    pub(crate) fn room(&self, workspace: i64, graph: &PatchGraph) -> Vec<Size> {
        let mut sizes = self.sizes(workspace, graph);
        let drawn = self.lock();
        for (node, size) in graph.nodes.iter().zip(&mut sizes) {
            if matches!(node.body, NodeBody::Channel(_)) {
                let tallest = drawn.learned.get(&family(&node.body));
                size.h = size
                    .h
                    .max(CHANNEL_H)
                    .max(tallest.map_or(0.0, |seen| seen.h));
            }
        }
        sizes
    }

    /// Waits until every one of `nodes` was drawn, and says whether that happened in time.
    pub(crate) async fn drawn(&self, workspace: i64, nodes: &[String], wait: Duration) -> bool {
        if self.lock().workspace != Some(workspace) {
            return false;
        }
        let mut reports = self.reports.subscribe();
        let all = reports.wait_for(|_| {
            let drawn = self.lock();
            nodes.iter().all(|node| drawn.sizes.contains_key(node))
        });
        matches!(tokio::time::timeout(wait, all).await, Ok(Ok(_)))
    }

    fn lock(&self) -> MutexGuard<'_, Drawn> {
        self.drawn.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn family(body: &NodeBody) -> String {
    let picked = match body {
        NodeBody::Channel(channel) => channel.channel_type.as_str(),
        NodeBody::Encoder(encoder) => encoder.encoder_type.as_str(),
        NodeBody::Processor(processor) => processor.processor_type.as_str(),
        _ => "",
    };
    format!("{}:{picked}", body.kind())
}

fn expected(learned: &HashMap<String, Size>, graph: &PatchGraph, node: &PatchNode) -> Size {
    let face = node.body.face();
    let base = learned
        .get(&family(&node.body))
        .copied()
        .unwrap_or_else(|| Size {
            w: f32::from(face.width),
            h: face.height.map_or_else(|| plain_height(node), f32::from),
        });
    if face.resizable() {
        return base;
    }
    let wires = graph
        .edges
        .iter()
        .filter(|edge| edge.to.node == node.id)
        .count();
    Size {
        h: base.h.max(WIRED_HEAD_H + WIRE_ROW_H * wires as f32),
        ..base
    }
}

fn plain_height(node: &PatchNode) -> f32 {
    match &node.body {
        NodeBody::Channel(_) => CHANNEL_H,
        body if body.face().dial => DIAL_H,
        _ => PLAIN_H,
    }
}

#[cfg(test)]
mod tests {
    use sdrmm_wire::WorkspaceSnapshot;

    use super::*;

    fn face(node: &str, w: f32, h: f32) -> DrawnFace {
        DrawnFace {
            node: node.to_owned(),
            size: Size { w, h },
        }
    }

    #[test]
    fn a_drawn_size_wins_and_teaches_the_kind() {
        let graph = WorkspaceSnapshot::starter().graph;
        let faces = Faces::default();
        let at = graph
            .nodes
            .iter()
            .position(|node| node.id == "device")
            .expect("a radio");
        let guessed = faces.sizes(1, &graph)[at];
        faces.report(1, &graph, vec![face("device", 333.0, 777.0)]);
        assert_eq!(faces.sizes(1, &graph)[at], Size { w: 333.0, h: 777.0 });
        assert_ne!(guessed, Size { w: 333.0, h: 777.0 });
        assert_eq!(faces.sizes(2, &graph)[at], Size { w: 333.0, h: 777.0 });
    }

    #[test]
    fn a_channel_keeps_room_for_its_readouts() {
        let mut graph = WorkspaceSnapshot::starter().graph;
        graph.nodes[0].body = NodeBody::default_for(sdrmm_wire::NodeKind::Channel);
        let id = graph.nodes[0].id.clone();
        let faces = Faces::default();
        faces.report(1, &graph, vec![face(&id, 320.0, 110.0)]);
        assert!((faces.sizes(1, &graph)[0].h - 110.0).abs() < f32::EPSILON);
        assert!((faces.room(1, &graph)[0].h - CHANNEL_H).abs() < f32::EPSILON);
    }

    #[test]
    fn a_nonsense_size_is_left_out() {
        let graph = WorkspaceSnapshot::starter().graph;
        let faces = Faces::default();
        let before = faces.sizes(1, &graph);
        faces.report(1, &graph, vec![face("device", f32::NAN, -4.0)]);
        assert_eq!(faces.sizes(1, &graph), before);
    }

    #[tokio::test]
    async fn waiting_ends_when_the_browser_reports() {
        let graph = WorkspaceSnapshot::starter().graph;
        let faces = Faces::default();
        let node = ["device".to_owned()];
        let wait = Duration::from_millis(20);
        assert!(!faces.drawn(1, &node, wait).await);
        faces.report(1, &graph, vec![face("scope", 10.0, 10.0)]);
        assert!(!faces.drawn(1, &node, wait).await);
        faces.report(1, &graph, vec![face("device", 10.0, 10.0)]);
        assert!(faces.drawn(1, &node, wait).await);
    }
}
