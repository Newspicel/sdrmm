use sdrmm_wire::{NodeKind, WorkspaceNoticeKind};
use serde_json::{Value, json};

use super::graph_nodes;
use crate::store::node_kind;

const RETIRED_BASEBAND_RECORDER: &str = "baseband_recorder";

/// A Recorder takes a channel's baseband as well as a radio's IQ, so a stored baseband recorder
/// becomes a Recorder on the same wires, still switched as it was.
pub(super) fn baseband_recorders_become_recorders(
    snapshot: &mut Value,
) -> Vec<WorkspaceNoticeKind> {
    for node in graph_nodes(snapshot) {
        if node_kind(node) != Some(RETIRED_BASEBAND_RECORDER) {
            continue;
        }
        let recording = node
            .get("data")
            .and_then(|data| data.get("recording"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        node["kind"] = Value::String(NodeKind::Recorder.as_str().to_owned());
        node["data"] = json!({ "recording": recording, "pre_roll_s": 0 });
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_baseband_recorder_becomes_a_recorder_on_the_same_wires() {
        let mut snapshot = json!({
            "graph": {
                "nodes": [
                    { "id": "ch", "kind": "channel", "data": { "channel_type": "nfm" } },
                    {
                        "id": "bb",
                        "kind": RETIRED_BASEBAND_RECORDER,
                        "data": { "recording": true },
                        "position": { "x": 1.0, "y": 2.0 },
                    },
                ],
                "edges": [{
                    "from": { "node": "ch", "port": "baseband" },
                    "to": { "node": "bb", "port": "baseband" },
                }],
            }
        });
        let edges = snapshot["graph"]["edges"].clone();
        assert!(baseband_recorders_become_recorders(&mut snapshot).is_empty());
        assert_eq!(
            snapshot["graph"]["nodes"][1],
            json!({
                "id": "bb",
                "kind": "recorder",
                "data": { "recording": true, "pre_roll_s": 0 },
                "position": { "x": 1.0, "y": 2.0 },
            })
        );
        assert_eq!(snapshot["graph"]["nodes"][0]["kind"], "channel");
        assert_eq!(snapshot["graph"]["edges"], edges);
    }

    #[test]
    fn a_baseband_recorder_saved_without_data_opens_idle() {
        let mut snapshot = json!({
            "graph": { "nodes": [{ "id": "bb", "kind": RETIRED_BASEBAND_RECORDER }] }
        });
        baseband_recorders_become_recorders(&mut snapshot);
        assert_eq!(
            snapshot["graph"]["nodes"][0]["data"],
            json!({ "recording": false, "pre_roll_s": 0 })
        );
    }
}
