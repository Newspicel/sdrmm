use super::*;

async fn listed(app: &Router) -> sdrmm_wire::LessonsResponse {
    let (status, body) = request(app.clone(), "GET", "/api/lessons", None).await;
    assert_eq!(status, StatusCode::OK);
    serde_json::from_slice(&body).expect("json")
}

async fn start(app: &Router, id: &str) -> (StatusCode, Bytes) {
    request(
        app.clone(),
        "POST",
        &format!("/api/lessons/{id}/start"),
        None,
    )
    .await
}

#[tokio::test]
async fn lessons_list_every_shipped_lesson() {
    let app = test_router();
    let ids: Vec<String> = listed(&app)
        .await
        .lessons
        .into_iter()
        .map(|l| l.id)
        .collect();
    assert!(ids.contains(&"first-signal".to_owned()));
    assert!(ids.contains(&"event-filter".to_owned()));
    assert!(ids.contains(&"multi-channel".to_owned()));
    assert!(ids.contains(&"rack-workflow".to_owned()));
}

#[tokio::test]
async fn starting_every_lesson_creates_a_valid_workspace() {
    let app = test_router();
    for lesson in listed(&app).await.lessons {
        let (status, body) = start(&app, &lesson.id).await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let created: CreatedRowId = serde_json::from_slice(&body).expect("json");
        let (status, detail_body) = request(
            app.clone(),
            "GET",
            &format!("/api/workspaces/{}", created.id),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let detail: sdrmm_wire::WorkspaceDetail =
            serde_json::from_slice(&detail_body).expect("json");
        detail.snapshot.validate().expect("valid snapshot");
    }
}

#[tokio::test]
async fn starting_event_filter_lesson_wires_both_generators_into_all_log() {
    let app = test_router();
    let (status, body) = start(&app, "event-filter").await;
    assert_eq!(status, StatusCode::OK);
    let created: CreatedRowId = serde_json::from_slice(&body).expect("json");
    let (_, detail_body) = request(
        app.clone(),
        "GET",
        &format!("/api/workspaces/{}", created.id),
        None,
    )
    .await;
    let detail: sdrmm_wire::WorkspaceDetail = serde_json::from_slice(&detail_body).expect("json");
    let patch = sdrmm_wire::patch::resolve::compile(&detail.snapshot.graph, &Default::default())
        .expect("compiles");
    let sources: Vec<&str> = patch
        .feeds("log_all", "events")
        .iter()
        .map(|feed| feed.source.as_str())
        .collect();
    assert!(sources.contains(&"ch_aprs"));
    assert!(sources.contains(&"ch_pocsag"));
}

#[tokio::test]
async fn starting_an_unknown_lesson_is_not_found() {
    let app = test_router();
    let (status, _) = start(&app, "unknown-lesson").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
