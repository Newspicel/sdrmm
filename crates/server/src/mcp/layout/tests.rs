use sdrmm_wire::{NodeBody, NodeKind, PatchEdge, PatchNode, PortRef};

use super::*;

const FACE: Size = Size { w: 400.0, h: 500.0 };

fn node(id: &str, x: f32, y: f32) -> PatchNode {
    PatchNode {
        id: id.to_owned(),
        body: NodeBody::default_for(NodeKind::Scope),
        position: Position { x, y },
        size: None,
        label: None,
    }
}

fn wire(from: &str, to: &str) -> PatchEdge {
    let end = |node: &str| PortRef {
        node: node.to_owned(),
        port: "iq".to_owned(),
    };
    PatchEdge {
        from: end(from),
        to: end(to),
    }
}

fn piled(ids: &[&str], wires: &[(&str, &str)]) -> (PatchGraph, Vec<Size>) {
    let graph = PatchGraph {
        nodes: ids.iter().map(|id| node(id, 0.0, 0.0)).collect(),
        edges: wires.iter().map(|(from, to)| wire(from, to)).collect(),
    };
    let sizes = vec![FACE; ids.len()];
    (graph, sizes)
}

fn x(graph: &PatchGraph, id: &str) -> f32 {
    graph.node(id).expect("node").position.x
}

fn all(graph: &PatchGraph) -> Vec<usize> {
    (0..graph.nodes.len()).collect()
}

#[test]
fn arranged_nodes_follow_their_wires_and_never_overlap() {
    let (mut graph, sizes) = piled(
        &["speaker", "radio", "a", "b", "log", "note"],
        &[
            ("radio", "a"),
            ("radio", "b"),
            ("a", "speaker"),
            ("a", "log"),
            ("b", "log"),
        ],
    );
    assert_eq!(overlaps(&graph, &sizes).len(), 15);
    let members = all(&graph);
    assert!(arrange(&mut graph, &sizes, &members) > 0);
    assert_eq!(overlaps(&graph, &sizes), []);
    assert!(x(&graph, "radio") < x(&graph, "a"));
    assert!(x(&graph, "a") < x(&graph, "log"));
    assert_eq!(
        arrange(&mut graph, &sizes, &members),
        0,
        "a tidy canvas stays"
    );
}

#[test]
fn a_loop_of_wires_still_lays_out() {
    let (mut graph, sizes) = piled(&["a", "b", "c"], &[("a", "b"), ("b", "c"), ("c", "a")]);
    let members = all(&graph);
    arrange(&mut graph, &sizes, &members);
    assert_eq!(overlaps(&graph, &sizes), []);
}

#[test]
fn arranging_some_nodes_leaves_the_others() {
    let (mut graph, sizes) = piled(&["a", "b", "kept"], &[("a", "b")]);
    arrange(&mut graph, &sizes, &[0, 1]);
    let kept = graph.node("kept").expect("node").position;
    assert_eq!((kept.x, kept.y), (0.0, 0.0));
    assert_eq!(overlaps(&graph, &sizes), []);
}

#[test]
fn a_new_node_lands_right_of_what_feeds_it() {
    let (mut graph, sizes) = piled(
        &["radio", "one", "two", "three"],
        &[("radio", "one"), ("radio", "two"), ("radio", "three")],
    );
    place(&mut graph, &sizes, &[1, 2, 3], &HashMap::new());
    assert_eq!(overlaps(&graph, &sizes), []);
    for id in ["one", "two", "three"] {
        assert!(x(&graph, id) >= FACE.w + GAP_X, "{id}");
    }
}

#[test]
fn a_wished_place_is_kept_when_free_and_moved_when_taken() {
    let (mut graph, sizes) = piled(&["held", "free", "taken"], &[]);
    let wishes = HashMap::from([
        (1, Position { x: 3000.0, y: 40.0 }),
        (2, Position { x: 50.0, y: 50.0 }),
    ]);
    place(&mut graph, &sizes, &[1, 2], &wishes);
    let free = graph.node("free").expect("node").position;
    assert_eq!((free.x, free.y), (3000.0, 40.0));
    assert_eq!(overlaps(&graph, &sizes), []);
}
