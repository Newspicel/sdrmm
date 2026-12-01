use sdrmm_wire::{NodeKind, WorkspaceNoticeKind};
use serde_json::{Value, json};

use super::graph_nodes;
use crate::store::node_kind;

const RETIRED_BEARING_FIX: &str = "bearing_fix";

/// A Triangulation crosses each station's newest bearing with its Lines method, so a stored
/// bearing fix becomes a Triangulation set to Lines on the same wires.
pub(super) fn bearing_fixes_become_triangulations(
    snapshot: &mut Value,
) -> Vec<WorkspaceNoticeKind> {
    for node in graph_nodes(snapshot) {
        if node_kind(node) != Some(RETIRED_BEARING_FIX) {
            continue;
        }
        node["kind"] = Value::String(NodeKind::Triangulation.as_str().to_owned());
        node["data"] = json!({ "settings": { "method": "lines" } });
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use sdrmm_wire::{FixMethod, NodeBody, PatchNode, TriangulationParams};

    use super::*;

    #[test]
    fn a_bearing_fix_becomes_a_triangulation_crossing_lines() {
        let mut snapshot = json!({
            "graph": {
                "nodes": [
                    { "id": "fix", "kind": RETIRED_BEARING_FIX, "position": { "x": 3.0, "y": 4.0 } },
                    { "id": "map", "kind": "map", "position": { "x": 0.0, "y": 0.0 } },
                ],
                "edges": [{
                    "from": { "node": "fix", "port": "events" },
                    "to": { "node": "map", "port": "events" },
                }],
            }
        });
        let edges = snapshot["graph"]["edges"].clone();
        assert!(bearing_fixes_become_triangulations(&mut snapshot).is_empty());
        let node: PatchNode =
            serde_json::from_value(snapshot["graph"]["nodes"][0].clone()).expect("a node");
        let NodeBody::Triangulation(triangulation) = node.body else {
            panic!("not a triangulation: {:?}", node.body);
        };
        assert_eq!(
            triangulation.settings,
            TriangulationParams {
                method: FixMethod::Lines,
                ..TriangulationParams::default()
            }
        );
        assert_eq!(snapshot["graph"]["nodes"][1]["kind"], "map");
        assert_eq!(snapshot["graph"]["edges"], edges);
    }
}
