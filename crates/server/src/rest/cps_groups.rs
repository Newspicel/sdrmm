use sdrmm_cps::model;
use sdrmm_wire::cps::{CpsGroupRadioRequest, CpsGroupRequest, CpsGroupWriteRequest, CpsJob};

use super::{
    ApiError, AppError, AppState, CreatedRowId, Json, OpenApiRouter, Path, State, StatusCode,
    cps::unknown_model, routes,
};

pub(super) fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(create_cps_group))
        .routes(routes!(update_cps_group, delete_cps_group))
        .routes(routes!(add_cps_group_radio))
        .routes(routes!(write_cps_group_radio))
}

#[utoipa::path(
    post, path = "/api/cps/groups",
    request_body = CpsGroupRequest,
    responses(
        (status = 200, description = "Group stored", body = CreatedRowId),
        (status = 400, description = "Unusable field", body = ApiError),
        (status = 409, description = "That name is taken", body = ApiError),
    ),
)]
pub(super) async fn create_cps_group(
    State(state): State<AppState>,
    Json(req): Json<CpsGroupRequest>,
) -> Result<Json<CreatedRowId>, AppError> {
    let store = state.store.clone();
    let id = tokio::task::spawn_blocking(move || store.create_cps_group(&req)).await??;
    Ok(Json(CreatedRowId { id }))
}

#[utoipa::path(
    patch, path = "/api/cps/groups/{id}",
    params(("id" = i64, Path, description = "Group id")),
    request_body = CpsGroupRequest,
    responses(
        (status = 204, description = "Group updated"),
        (status = 400, description = "Unusable field", body = ApiError),
        (status = 404, description = "Group not found", body = ApiError),
        (status = 409, description = "That name is taken", body = ApiError),
    ),
)]
pub(super) async fn update_cps_group(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(req): Json<CpsGroupRequest>,
) -> Result<StatusCode, AppError> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || store.update_cps_group(id, &req)).await??;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    delete, path = "/api/cps/groups/{id}",
    params(("id" = i64, Path, description = "Group id")),
    responses(
        (status = 204, description = "Group removed; its people and radios stay"),
        (status = 404, description = "Group not found", body = ApiError),
    ),
)]
pub(super) async fn delete_cps_group(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, AppError> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || store.delete_cps_group(id)).await??;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post, path = "/api/cps/groups/{id}/radios",
    params(("id" = i64, Path, description = "Group id")),
    request_body = CpsGroupRadioRequest,
    responses(
        (status = 200, description = "The radio that joined", body = CreatedRowId),
        (status = 400, description = "Unusable field", body = ApiError),
        (status = 404, description = "Group or radio model not found", body = ApiError),
    ),
)]
pub(super) async fn add_cps_group_radio(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(req): Json<CpsGroupRadioRequest>,
) -> Result<Json<CreatedRowId>, AppError> {
    if model(&req.model_id).is_none() {
        return Err(unknown_model(&req.model_id));
    }
    let store = state.store.clone();
    let id = tokio::task::spawn_blocking(move || store.add_cps_group_radio(id, &req)).await??;
    Ok(Json(CreatedRowId { id }))
}

#[utoipa::path(
    post, path = "/api/cps/groups/{id}/write",
    params(("id" = i64, Path, description = "Group id")),
    request_body = CpsGroupWriteRequest,
    responses(
        (status = 200, description = "The write is running; poll the job", body = CpsJob),
        (status = 400, description = "Not confirmed, or the radio lacks a codeplug or DMR ID", body = ApiError),
        (status = 404, description = "Group or radio not found", body = ApiError),
    ),
)]
pub(super) async fn write_cps_group_radio(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(req): Json<CpsGroupWriteRequest>,
) -> Result<Json<CpsJob>, AppError> {
    let hub = state.cps.clone();
    let store = state.store.clone();
    let job =
        tokio::task::spawn_blocking(move || hub.write_group_radio(&store, id, &req)).await??;
    Ok(Json(job))
}
