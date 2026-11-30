use axum::http::StatusCode;
use sdrmm_wire::{DeviceBackend, DeviceRef, NodeBody, UpdateWorkspaceRequest, WorkspaceSnapshot};

use crate::tests::{request, test_router_with_state};

#[tokio::test]
async fn deleting_the_last_workspace_closes_its_radio() {
    let (app, state) = test_router_with_state();
    let workspace = state
        .store
        .active_workspace_id()
        .expect("store")
        .expect("seeded workspace");
    let revision = state
        .store
        .workspace(workspace)
        .expect("workspace")
        .info
        .revision;
    let mut snapshot = WorkspaceSnapshot::starter();
    let NodeBody::Device(device) = &mut snapshot.graph.nodes[0].body else {
        panic!("the starter opens with a receiver")
    };
    device.device = Some(DeviceRef {
        backend: DeviceBackend::VIRTUAL,
        serial: None,
        key: Some("band".to_owned()),
    });
    state
        .store
        .update_workspace(
            workspace,
            &UpdateWorkspaceRequest {
                revision,
                name: None,
                snapshot: Some(snapshot),
            },
            None,
        )
        .expect("update");
    let (status, body) = request(
        app.clone(),
        "POST",
        &format!("/api/workspaces/{workspace}/apply"),
        Some("{}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(state.engine.snapshot().device_sets.len(), 1);

    let (status, _) = request(app, "DELETE", &format!("/api/workspaces/{workspace}"), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(state.store.active_workspace_id().expect("store"), None);
    assert!(state.engine.snapshot().device_sets.is_empty());
}
