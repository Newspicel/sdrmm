use super::*;

#[tokio::test]
async fn token_auth_gates_the_api_and_advertises_itself() {
    let app = test_router_with_options(&ServerOptions {
        dev_cors: false,
        token: Some("s3cret".to_string()),
        ..ServerOptions::default()
    });

    let (status, body) = request(app.clone(), "GET", "/api/auth", None).await;
    assert_eq!(status, StatusCode::OK);
    let info: sdrmm_wire::AuthInfo = serde_json::from_slice(&body).expect("json");
    assert!(info.token_required);

    let (status, _) = request(app.clone(), "GET", "/api/state", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = request(app.clone(), "GET", "/api/state?token=s3cret", None).await;
    assert_eq!(status, StatusCode::OK);

    let (status, _) = request(app, "GET", "/", None).await;
    assert_ne!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn auth_reports_not_required_by_default() {
    let (status, body) = request(test_router(), "GET", "/api/auth", None).await;
    assert_eq!(status, StatusCode::OK);
    let info: sdrmm_wire::AuthInfo = serde_json::from_slice(&body).expect("json");
    assert!(!info.token_required);
}

#[tokio::test]
async fn mcp_is_mounted_and_shares_the_token_gate() {
    let app = test_router_with_options(&ServerOptions {
        dev_cors: false,
        token: Some("s3cret".to_string()),
        ..ServerOptions::default()
    });
    let call = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
    let (status, _) = request(app.clone(), "POST", "/mcp", Some(call)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .header("accept", "application/json, text/event-stream")
                .header("host", "sdrmm.local:8080")
                .header("authorization", "Bearer s3cret")
                .body(Body::from(call))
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
    let json: serde_json::Value = serde_json::from_slice(&bytes).expect("json-rpc body");
    let tools = json["result"]["tools"]
        .as_array()
        .unwrap_or_else(|| panic!("no tools in {json}"));
    assert!(
        tools.iter().any(|t| t["name"] == "overview"),
        "overview missing from the tool list"
    );
}

fn structured(answer: &serde_json::Value) -> &serde_json::Value {
    let content = &answer["result"]["structuredContent"];
    assert!(content.is_object(), "refused: {answer}");
    content
}

fn refusal(answer: &serde_json::Value) -> &str {
    assert_eq!(answer["result"]["isError"], true, "not refused: {answer}");
    answer["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("no text in {answer}"))
}

async fn run_tool(app: &Router, tool: &str, body: serde_json::Value) -> serde_json::Value {
    let call = serde_json::json!({
        "method": "POST",
        "path": "/api/tools/run",
        "body": { "tool": tool, "request": body },
    });
    mcp_call(app, "call_api", call).await
}

#[tokio::test]
async fn mcp_finds_and_runs_the_bench_tools() {
    let app = test_router();
    let listed = mcp_call(&app, "search", serde_json::json!({ "scopes": ["tool"] })).await;
    let hits = structured(&listed)["hits"].as_array().expect("hits");
    for tool in ["tool:antenna", "tool:nanovna"] {
        assert!(
            hits.iter().any(|hit| hit["ref"] == tool),
            "{tool} in {listed}"
        );
    }
    let found = run_tool(
        &app,
        "nanovna",
        serde_json::json!({ "action": "list_devices" }),
    )
    .await;
    assert!(found.to_string().contains("fixture-port"), "{found}");
    let unknown = run_tool(
        &app,
        "antenna",
        serde_json::json!({ "frequency_hz": 145_500_000.0, "design": { "type": "helix" } }),
    )
    .await;
    assert!(refusal(&unknown).contains("helix"), "{unknown}");
}

#[tokio::test]
async fn mcp_search_reads_words_frequencies_and_guides() {
    let app = test_router();
    let find = async |arguments| {
        let found = mcp_call(&app, "search", arguments).await;
        structured(&found)["hits"].as_array().expect("hits").clone()
    };
    let decoders = find(serde_json::json!({ "query": "nfm", "scopes": ["decoder"] })).await;
    assert_eq!(decoders[0]["ref"], "decoder:nfm");
    let bands = find(serde_json::json!({ "query": "145.5 MHz", "scopes": ["band"] })).await;
    assert!(!bands.is_empty());
    let radios = find(serde_json::json!({ "scopes": ["device"] })).await;
    assert!(
        radios
            .iter()
            .any(|hit| hit["device"]["backend"] == "virtual")
    );
    let calls = find(serde_json::json!({ "query": "bookmarks", "scopes": ["api"] })).await;
    assert!(
        calls
            .iter()
            .any(|hit| hit["ref"] == "api:GET /api/bookmarks"),
        "{calls:?}"
    );

    let refs = [
        "decoder:nfm",
        "node_type:scanner",
        "guide:build",
        "api:POST /api/bookmarks",
    ];
    let told = mcp_call(&app, "describe", serde_json::json!({ "refs": refs })).await;
    for reference in refs {
        assert!(
            structured(&told)[reference].is_object(),
            "{reference} in {told}"
        );
    }
    let nothing = mcp_call(
        &app,
        "describe",
        serde_json::json!({ "refs": ["decoder:x"] }),
    )
    .await;
    assert!(refusal(&nothing).contains("decoder:x"));
}

#[tokio::test]
async fn mcp_reads_and_calls_the_api() {
    let app = test_router();
    let mark = serde_json::json!({ "label": "Calling", "freq_hz": 145_500_000.0, "mode": "nfm" });
    let kept = mcp_call(
        &app,
        "call_api",
        serde_json::json!({ "method": "POST", "path": "/api/bookmarks", "body": mark }),
    )
    .await;
    assert_ne!(kept["result"]["isError"], true, "{kept}");
    let read = serde_json::json!({ "path": "/api/bookmarks" });
    let listed = mcp_call(&app, "read_api", read).await;
    assert!(listed.to_string().contains("Calling"), "{listed}");
    let missing = serde_json::json!({ "path": "/api/no_such_thing" });
    let missing = mcp_call(&app, "read_api", missing).await;
    assert!(!refusal(&missing).is_empty());
}

#[tokio::test]
async fn mcp_reads_the_log() {
    let (app, state) = test_router_with_state();
    seed_decoder_log(&state.store);
    let all = mcp_call(&app, "query_log", serde_json::json!({ "since": "1h" })).await;
    assert_eq!(structured(&all)["total"], 3, "{all}");
    let one = mcp_call(&app, "query_log", serde_json::json!({ "query": "DLH123" })).await;
    assert_eq!(structured(&one)["total"], 1, "{one}");
    let when = mcp_call(&app, "query_log", serde_json::json!({ "since": "soon" })).await;
    assert!(refusal(&when).contains("soon"));
    let quiet = mcp_call(&app, "listen", serde_json::json!({ "seconds": 1 })).await;
    assert_eq!(structured(&quiet)["count"], 0);
}

#[tokio::test]
async fn mcp_serves_its_guides_as_prompts() {
    let app = test_router();
    let ask = async |method: &str, params: serde_json::Value| {
        let call = serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": method, "params": params,
        });
        let (_, _, body) = request_parts(
            app.clone(),
            "POST",
            "/mcp",
            Some(&call.to_string()),
            &[
                ("accept", "application/json, text/event-stream"),
                ("host", "192.168.1.20:8080"),
            ],
        )
        .await;
        serde_json::from_slice::<serde_json::Value>(&body).expect("json-rpc body")
    };
    let listed = ask("prompts/list", serde_json::json!({})).await;
    let prompts = listed["result"]["prompts"]
        .as_array()
        .unwrap_or_else(|| panic!("no prompts in {listed}"));
    assert!(prompts.iter().any(|prompt| prompt["name"] == "build"));
    let build = ask("prompts/get", serde_json::json!({ "name": "build" })).await;
    let text = build["result"]["messages"][0]["content"]["text"].as_str();
    assert!(
        text.is_some_and(|text| text.contains("edit_canvas")),
        "{build}"
    );
}

#[tokio::test]
async fn a_phone_cannot_reach_mcp() {
    let (app, state) = tls_router_with_state();
    let paired = crate::phones::tests::pair_one(&state.phones);
    let bearer = format!("Bearer {}", paired.token);
    let call = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
    let (status, _, body) = request_parts(
        app,
        "POST",
        "/mcp",
        Some(call),
        &[
            ("authorization", bearer.as_str()),
            ("accept", "application/json, text/event-stream"),
        ],
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let error: ApiError = serde_json::from_slice(&body).expect("error body");
    assert_eq!(error.error, "Not open to phones");
}
