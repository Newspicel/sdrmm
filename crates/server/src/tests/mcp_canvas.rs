use serde_json::{Value, json};

use super::*;

const VIRTUAL: &str = "virtual";

async fn answer(app: &Router, tool: &str, arguments: Value) -> Value {
    let answer = mcp_call(app, tool, arguments).await;
    assert_ne!(
        answer["result"]["isError"], true,
        "{tool} refused: {answer}"
    );
    let content = &answer["result"]["structuredContent"];
    assert!(content.is_object(), "{tool}: {answer}");
    content.clone()
}

async fn refusal(app: &Router, tool: &str, arguments: Value) -> String {
    let answer = mcp_call(app, tool, arguments).await;
    assert_eq!(answer["result"]["isError"], true, "not refused: {answer}");
    answer["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("no text in {answer}"))
        .to_owned()
}

async fn edit(app: &Router, ops: Value) -> Value {
    answer(app, "edit_canvas", json!({ "ops": ops })).await
}

fn radio_op() -> Value {
    json!({ "op": "add", "name": "radio", "kind": "device",
        "data": { "device": { "backend": VIRTUAL, "key": "band" } } })
}

/// A radio at 100 MHz with a decoder on it, and their ids.
async fn receiver(app: &Router) -> (String, String) {
    let built = edit(
        app,
        json!([
            radio_op(),
            { "op": "add", "name": "nfm", "kind": "channel", "type": "nfm",
              "channel": { "frequency_hz": 100_025_000.0 } },
            { "op": "connect", "from": "radio", "to": "nfm" },
        ]),
    )
    .await;
    let id = |name: &str| built["ids"][name].as_str().expect("an id").to_owned();
    (id("radio"), id("nfm"))
}

async fn decoders(app: &Router) -> Vec<sdrmm_wire::ChannelInfo> {
    get_state(app)
        .await
        .device_sets
        .into_iter()
        .flat_map(|set| set.channels)
        .collect()
}

fn boxes(overview: &Value) -> Vec<[f64; 4]> {
    overview["nodes"]
        .as_array()
        .expect("nodes")
        .iter()
        .map(|node| serde_json::from_value(node["box"].clone()).expect("a box"))
        .collect()
}

#[tokio::test]
async fn one_edit_builds_a_receiver_and_another_takes_it_down() {
    let app = test_router();
    let (radio, decoder) = receiver(&app).await;
    let running = decoders(&app).await;
    assert_eq!(running.len(), 1);
    assert!((running[0].settings.frequency_hz - 100_025_000.0).abs() < 1.0);

    let tuned = answer(
        &app,
        "tune",
        json!({ "node": radio, "freq_hz": 100_100_000.0 }),
    )
    .await;
    assert_eq!(tuned["radio"]["center_hz"], 100_100_000.0, "{tuned}");
    let set = answer(
        &app,
        "tune",
        json!({ "node": decoder, "freq_hz": 100_050_000.0, "settings": { "nonsense": 1 } }),
    )
    .await;
    assert_eq!(set["live"], true, "{set}");
    assert_eq!(set["ignored"], json!(["nonsense"]));

    let seen = answer(&app, "inspect", json!({ "nodes": [decoder] })).await;
    let node = &seen["nodes"][0];
    assert_eq!(node["state"], "running", "{seen}");
    assert_eq!(
        node["channel"]["settings"]["params"]["type"], "nfm",
        "{seen}"
    );

    let cut = json!([{ "op": "disconnect", "from": radio, "to": decoder }]);
    edit(&app, cut).await;
    assert!(
        decoders(&app).await.is_empty(),
        "a cut wire closes the decoder"
    );
    edit(&app, json!([{ "op": "remove", "node": radio }])).await;
    assert!(get_state(&app).await.device_sets.is_empty());
}

#[tokio::test]
async fn many_new_nodes_never_land_on_each_other() {
    let app = test_router();
    let mut ops = vec![radio_op()];
    for at in 0..8 {
        let name = format!("ch{at}");
        ops.push(json!({ "op": "add", "name": name, "kind": "channel", "type": "nfm" }));
        ops.push(json!({ "op": "connect", "from": "radio", "to": name }));
    }
    ops.push(json!({ "op": "add", "name": "log", "kind": "decoder_log",
        "position": { "x": 0.0, "y": 0.0 } }));
    ops.push(json!({ "op": "connect", "from": "ch0.events", "to": "log" }));
    edit(&app, Value::Array(ops)).await;
    edit(
        &app,
        json!([{ "op": "add", "kind": "readout" }, { "op": "add", "kind": "map" }]),
    )
    .await;

    let seen = answer(&app, "overview", json!({})).await;
    assert_eq!(seen["overlap_count"], 0, "{}", seen["overlaps"]);
    let boxes = boxes(&seen);
    for (at, a) in boxes.iter().enumerate() {
        for b in &boxes[at + 1..] {
            let apart = a[0] + a[2] <= b[0]
                || b[0] + b[2] <= a[0]
                || a[1] + a[3] <= b[1]
                || b[1] + b[3] <= a[1];
            assert!(apart, "{a:?} on {b:?}");
        }
    }
}

#[tokio::test]
async fn arrange_untangles_a_pile_and_undo_brings_it_back() {
    let app = test_router();
    let (radio, decoder) = receiver(&app).await;
    let before = boxes(&answer(&app, "overview", json!({})).await);
    let arranged = answer(&app, "arrange", json!({})).await;
    assert!(arranged["moved"].as_u64().is_some(), "{arranged}");
    let after = answer(&app, "overview", json!({})).await;
    assert_eq!(after["overlap_count"], 0);
    let steps = arranged["undo_steps"].as_u64().expect("steps");
    if steps > 0 {
        answer(&app, "history", json!({ "action": "undo", "steps": steps })).await;
    }
    assert_eq!(boxes(&answer(&app, "overview", json!({})).await), before);
    let one = answer(&app, "arrange", json!({ "nodes": [radio, decoder] })).await;
    assert_eq!(one["placed"].as_array().map(Vec::len), Some(2));
}

#[tokio::test]
async fn a_refused_edit_changes_nothing_and_names_its_step() {
    let app = test_router();
    let before = answer(&app, "overview", json!({})).await["node_count"].clone();
    for (ops, step, word) in [
        (
            json!([{ "op": "add", "kind": "readout" }, { "op": "remove", "node": "nope" }]),
            1,
            "nope",
        ),
        (json!([{ "op": "add", "kind": "channel" }]), 0, "type"),
        (
            json!([{ "op": "add", "kind": "scope", "data": { "x": 1 } }]),
            0,
            "no settings",
        ),
        (json!([{ "op": "add", "kind": "readouts" }]), 0, "readouts"),
        (
            json!([
                { "op": "add", "name": "a", "kind": "readout" },
                { "op": "add", "name": "b", "kind": "map" },
                { "op": "connect", "from": "a", "to": "b" },
            ]),
            2,
            "inputs",
        ),
        (
            json!([
                { "op": "add", "name": "n", "kind": "channel", "type": "nfm" },
                { "op": "add", "name": "p", "kind": "propagation" },
                { "op": "disconnect", "from": "n", "to": "p" },
            ]),
            2,
            "no wire",
        ),
    ] {
        let said = refusal(&app, "edit_canvas", json!({ "ops": ops })).await;
        assert!(said.contains(&format!("ops[{step}]")), "{said}");
        assert!(said.contains(word), "{said}");
    }
    let typo = json!({ "ops": [{ "op": "add", "kind": "channel", "type": "nfmx" }] });
    assert!(refusal(&app, "edit_canvas", typo).await.contains("nfmx"));
    let unread = refusal(&app, "edit_canvas", json!({ "ops": [{ "op": "explode" }] })).await;
    assert!(unread.contains("explode"), "{unread}");
    assert_eq!(
        answer(&app, "overview", json!({})).await["node_count"],
        before
    );
}

#[tokio::test]
async fn a_dry_run_checks_without_changing() {
    let app = test_router();
    let before = answer(&app, "overview", json!({})).await["node_count"].clone();
    let tried = answer(
        &app,
        "edit_canvas",
        json!({ "dry_run": true, "ops": [{ "op": "add", "name": "x", "kind": "readout" }] }),
    )
    .await;
    assert!(tried["ids"]["x"].is_string(), "{tried}");
    assert_eq!(
        answer(&app, "overview", json!({})).await["node_count"],
        before
    );
}

#[tokio::test]
async fn edits_go_on_beside_a_decoder_that_is_not_loaded() {
    let (app, state) = test_router_with_state();
    let built = edit(
        &app,
        json!([{ "op": "add", "name": "n", "kind": "channel", "type": "nfm" }]),
    )
    .await;
    state
        .store
        .hold()
        .execute(
            "UPDATE workspaces SET snapshot = replace(snapshot, '\"nfm\"', '\"probe_missing\"')",
            [],
        )
        .expect("the plugin goes");
    let from = format!("{}.events", built["ids"]["n"].as_str().expect("an id"));
    edit(
        &app,
        json!([
            { "op": "add", "name": "log", "kind": "decoder_log" },
            { "op": "connect", "from": from, "to": "log.events" },
        ]),
    )
    .await;
}

#[tokio::test]
async fn settings_wait_on_a_decoder_that_runs_nowhere() {
    let app = test_router();
    let built = edit(
        &app,
        json!([{ "op": "add", "name": "n", "kind": "channel", "type": "nfm" }]),
    )
    .await;
    let node = built["ids"]["n"].clone();
    let set = answer(
        &app,
        "tune",
        json!({ "node": node, "freq_hz": 100_005_000.0 }),
    )
    .await;
    assert_eq!(set["live"], false);
    let seen = answer(&app, "inspect", json!({ "nodes": [node] })).await;
    let saved = &seen["nodes"][0]["saved_channel"];
    assert_eq!(saved["frequency_hz"], 100_005_000.0, "{seen}");
}

#[tokio::test]
async fn a_scan_is_started_and_stopped_through_its_node() {
    let app = test_router();
    let (radio, decoder) = receiver(&app).await;
    let built = edit(
        &app,
        json!([{ "op": "add", "name": "scan", "kind": "scanner", "data": { "settings": {
            "ranges": [{ "start_hz": 99_000_000.0, "stop_hz": 101_000_000.0, "step_hz": 100_000.0 }],
            "margin_db": 200.0,
            "hardware_sweep": false,
        } } }]),
    )
    .await;
    let scanner = built["ids"]["scan"].clone();
    let start = json!({ "node": scanner, "action": "scan", "with": "start" });
    let unwired = refusal(&app, "control", start.clone()).await;
    assert!(unwired.contains("control"), "{unwired}");

    edit(
        &app,
        json!([
            { "op": "connect", "from": scanner, "to": decoder },
            { "op": "connect", "from": radio, "to": scanner },
        ]),
    )
    .await;
    answer(&app, "control", start).await;
    let seen = answer(&app, "inspect", json!({ "nodes": [scanner] })).await;
    assert_eq!(seen["nodes"][0]["scan"]["targets"], 21, "{seen}");
    let stop = json!({ "node": scanner, "action": "scan", "with": "stop" });
    answer(&app, "control", stop).await;
    assert!(get_state(&app).await.device_sets[0].scanners.is_empty());
}

#[tokio::test]
async fn transmitting_goes_through_its_own_tool() {
    let app = test_router();
    let said = refusal(
        &app,
        "control",
        json!({ "node": "device", "action": "transmit", "with": "arm" }),
    )
    .await;
    assert!(said.contains("transmit"), "{said}");
    let empty = refusal(
        &app,
        "transmit",
        json!({ "node": "device", "step": "send" }),
    )
    .await;
    assert!(empty.contains("message"), "{empty}");
}

#[tokio::test]
async fn history_steps_the_canvas_back_and_forth() {
    let app = test_router();
    let count = async || answer(&app, "overview", json!({})).await["node_count"].as_u64();
    let before = count().await;
    edit(&app, json!([{ "op": "add", "kind": "readout" }])).await;
    let built = count().await;
    assert_ne!(before, built);
    answer(&app, "history", json!({ "action": "undo" })).await;
    assert_eq!(count().await, before);
    answer(&app, "history", json!({ "action": "redo" })).await;
    assert_eq!(count().await, built);
}

#[tokio::test]
async fn one_undo_takes_back_a_whole_build() {
    let app = test_router();
    let before = answer(&app, "overview", json!({})).await["node_count"].clone();
    receiver(&app).await;
    answer(&app, "history", json!({ "action": "undo" })).await;
    let after = answer(&app, "overview", json!({})).await;
    assert_eq!(after["node_count"], before);
    assert_eq!(after["can_undo"], false);
    let idle = edit(
        &app,
        json!([{ "op": "set", "node": "speaker", "data": { "nonsense": 1 } }]),
    )
    .await;
    assert_eq!(idle["undo_steps"], 0, "{idle}");
    let nothing = refusal(&app, "history", json!({ "action": "undo" })).await;
    assert!(!nothing.is_empty());
}

#[tokio::test]
async fn a_new_workspace_and_an_example_open_for_everyone() {
    let app = test_router();
    let opened = answer(&app, "open_workspace", json!({ "create": "Bench" })).await;
    let seen = answer(&app, "overview", json!({})).await;
    assert_eq!(seen["workspace"]["id"], opened["workspace"]);
    assert_eq!(seen["workspace"]["name"], "Bench");
    let two = refusal(&app, "open_workspace", json!({ "id": 1, "create": "x" })).await;
    assert!(two.contains("exactly one"), "{two}");

    let found = answer(&app, "search", json!({ "scopes": ["example"] })).await;
    let example = found["hits"][0]["ref"].as_str().expect("an example");
    let id = example.trim_start_matches("example:");
    answer(&app, "open_workspace", json!({ "example": id })).await;
}

#[tokio::test]
async fn a_screenshot_is_a_picture() {
    let app = test_router();
    let shot = mcp_call(&app, "screenshot", json!({})).await;
    let content = &shot["result"]["content"][0];
    assert_eq!(content["type"], "image", "{shot}");
    assert_eq!(content["mimeType"], "image/png");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_spectrum_shows_the_signals_of_the_virtual_band() {
    let app = test_router();
    let (radio, decoder) = receiver(&app).await;
    let read = mcp_call(
        &app,
        "spectrum",
        json!({ "node": radio, "image": true, "bins": 64 }),
    )
    .await;
    let seen = &read["result"]["structuredContent"];
    assert!(seen["floor_db"].is_number(), "{read}");
    assert!(seen["signal_count"].as_u64() > Some(0), "{seen}");
    assert_eq!(seen["bins_db"].as_array().map(Vec::len), Some(64));
    assert_eq!(read["result"]["content"][1]["type"], "image");
    let slice = answer(&app, "spectrum", json!({ "node": decoder })).await;
    assert!(
        slice["from_hz"].as_f64() > seen["from_hz"].as_f64(),
        "{slice}"
    );
    let outside = json!({ "node": radio, "from_hz": 1.0e6, "to_hz": 2.0e6 });
    assert!(
        refusal(&app, "spectrum", outside)
            .await
            .contains("find_signals")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sweep_finds_signals_and_puts_the_radio_back() {
    let app = test_router();
    let (radio, _) = receiver(&app).await;
    let tuning = async || {
        let state = get_state(&app).await;
        let settings = &state.device_sets[0].settings;
        (settings.center_hz, settings.tuning)
    };
    let before = tuning().await;
    let found = answer(
        &app,
        "find_signals",
        json!({ "node": radio, "from_hz": 97e6, "to_hz": 103e6, "dwell_ms": 100 }),
    )
    .await;
    assert!(found["steps"].as_u64() > Some(1), "{found}");
    assert!(found["signal_count"].as_u64() > Some(0), "{found}");
    let after = tuning().await;
    assert_eq!(after.0, before.0);
    assert_eq!(after.1.unwrap_or_default(), before.1.unwrap_or_default());
    let upside_down = json!({ "node": radio, "from_hz": 2e6, "to_hz": 1e6 });
    assert!(
        refusal(&app, "find_signals", upside_down)
            .await
            .contains("from_hz")
    );
}
