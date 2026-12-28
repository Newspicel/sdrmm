use axum::{
    Extension,
    http::{HeaderMap, StatusCode},
};

use crate::{
    auth::Identity,
    packed::{accepts_gzip, inflate},
};

use super::{
    AboutResponse, ApiError, AppError, AppState, AuthInfo, BandPlan, BandRegionMatch,
    BandRegionsResponse, ClientsResponse, DiagnosticsReport, DoctorReport, IntoResponse,
    IonosondeReport, Json, LicenseTextResponse, LocateQuery, PatchCatalog, Path, Query, Response,
    ServerStatus, State, ToolRequest, ToolResponse, ToolsResponse, TransportInfo, header,
};

#[utoipa::path(
    get, path = "/api/patch/catalog",
    responses((
        status = 200,
        description = "The node palette: every node kind this build offers, its category and \
                       its ports. The canvas renders its \"add node\" menu and enforces its \
                       drag-time connection rules from this, so a new node type needs no \
                       frontend table",
        body = PatchCatalog,
    )),
)]
pub(super) async fn get_patch_catalog() -> Json<PatchCatalog> {
    Json(PatchCatalog::build().with_families_of(&sdrmm_decoder::descriptors()))
}

#[utoipa::path(
    get, path = "/api/bandplan/regions",
    responses((
        status = 200,
        description = "Selectable band-plan regions and the one to use with no stored \
                       preference. Static: the tables ship with the binary",
        body = BandRegionsResponse,
    )),
)]
pub(super) async fn list_band_regions() -> Json<BandRegionsResponse> {
    Json(crate::bandplan::regions())
}

#[utoipa::path(
    get, path = "/api/bandplan/regions/{region}",
    params(("region" = String, Path, description = "Region id from /api/bandplan/regions")),
    responses(
        (
            status = 200,
            description = "The region's allocations, already layered most-specific-wins, as one \
                           lane per view: the regulatory stack merged into one, and each amateur \
                           band plan as an overlay. Clipping it to a scope's window and \
                           searching it are client-side arithmetic over this document",
            body = BandPlan,
        ),
        (status = 404, description = "No such region", body = ApiError),
    ),
)]
pub(super) async fn get_band_plan(
    Path(region): Path<String>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let packed = tokio::task::spawn_blocking({
        let region = region.clone();
        move || crate::bandplan::served(&region)
    })
    .await?
    .ok_or_else(|| AppError::not_found(format!("no band plan for region {region}")))?;
    let unread = |error: &std::io::Error| {
        AppError::internal(format!("band plan {region} does not serialize: {error}"))
    };
    let plan = packed.as_ref().map_err(unread)?;
    let about = [
        (header::CACHE_CONTROL, "private, max-age=3600"),
        (header::VARY, "accept-encoding"),
        (header::ETAG, plan.etag.as_str()),
    ];
    if holds(&headers, &plan.etag) {
        return Ok((StatusCode::NOT_MODIFIED, about).into_response());
    }
    let json = [(header::CONTENT_TYPE, "application/json")];
    if accepts_gzip(&headers) {
        let gzip = [(header::CONTENT_ENCODING, "gzip")];
        return Ok((about, json, gzip, plan.gzipped.clone()).into_response());
    }
    let raw = inflate(&plan.gzipped).map_err(|error| unread(&error))?;
    Ok((about, json, raw).into_response())
}

/// Whether the client says it still holds the body `etag` names.
fn holds(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(|tag| tag.trim().trim_start_matches("W/"))
        .any(|tag| tag == etag || tag == "*")
}

#[utoipa::path(
    get, path = "/api/bandplan/locate",
    params(LocateQuery),
    responses(
        (
            status = 200,
            description = "The region a coordinate falls in. Coarse by construction, bounding \
                           boxes over the national footprints and an approximation of the ITU \
                           lines, so `approximate` says when only the ITU region could be \
                           decided and the operator should confirm it",
            body = BandRegionMatch,
        ),
        (status = 400, description = "Coordinate out of range", body = ApiError),
    ),
)]
pub(super) async fn locate_band_region(
    Query(at): Query<LocateQuery>,
) -> Result<Json<BandRegionMatch>, AppError> {
    if !(-90.0..=90.0).contains(&at.lat) || !(-180.0..=180.0).contains(&at.lon) {
        return Err(AppError::bad_request(format!(
            "lat must be -90..90 and lon -180..180, got {}, {}",
            at.lat, at.lon
        )));
    }
    Ok(Json(crate::bandplan::locate(at.lat, at.lon)))
}

#[utoipa::path(
    get, path = "/api/clients",
    responses((
        status = 200,
        description = "WebSocket clients connected right now, including the caller's own \
                       socket. Invalidated by the `clients` scope, never polled",
        body = ClientsResponse,
    )),
)]
pub(super) async fn get_clients(State(state): State<AppState>) -> Json<ClientsResponse> {
    Json(ClientsResponse {
        clients: state.clients.load(std::sync::atomic::Ordering::Relaxed),
    })
}

#[utoipa::path(
    get, path = "/api/ionosonde",
    responses((
        status = 200,
        description = "The ionosonde network's current MUF(3000 km) per sounding site, cached \
                       for fifteen minutes: the interval the upstream map is rebuilt on. \
                       A server with no route to the feed answers the same shape with an empty \
                       station list and the reason in `error`, so the propagation map degrades \
                       to what this receiver measured on its own",
        body = IonosondeReport,
    )),
)]
pub(super) async fn get_ionosonde(State(state): State<AppState>) -> Json<IonosondeReport> {
    Json(state.ionosonde.report().await)
}

#[utoipa::path(
    get, path = "/api/auth",
    responses((
        status = 200,
        description = "Whether this server takes the shared token and offers sign-in. \
                       Answered without authentication so a client can prompt before its \
                       first real request",
        body = AuthInfo,
    )),
)]
pub(super) async fn get_auth(State(state): State<AppState>) -> Json<AuthInfo> {
    Json(AuthInfo {
        token_required: state.auth.token_required(),
        sign_in: state.auth.oidc().is_some(),
    })
}

#[utoipa::path(
    get, path = "/api/transport",
    responses((
        status = 200,
        description = "What a browser can connect over besides the WebSocket. Read it before \
                       every WebTransport connection: the certificate to pin rotates",
        body = TransportInfo,
    )),
)]
pub(super) async fn get_transport(
    State(state): State<AppState>,
    Extension(identity): Extension<Identity>,
) -> Json<TransportInfo> {
    let webtransport = state.webtransport.current();
    let ticket = webtransport
        .as_ref()
        .and(identity.user())
        .and_then(|user| state.auth.sessions.ticket(user.clone()));
    Json(TransportInfo {
        webtransport,
        ticket,
    })
}

#[utoipa::path(
    get, path = "/api/status",
    responses((
        status = 200,
        description = "Liveness probe: version, platform and uptime. Public and instant, unlike \
                       /api/doctor, so health checks need no token",
        body = ServerStatus,
    )),
)]
pub(super) async fn get_status(State(state): State<AppState>) -> Json<ServerStatus> {
    Json(ServerStatus {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        platform: format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH),
        uptime_secs: state.uptime().as_secs(),
    })
}

#[utoipa::path(
    get, path = "/api/doctor",
    responses((
        status = 200,
        description = "Environment diagnostics: compiled backends, devices found, USB \
                       permissions and storage paths (the same report `sdrmm --doctor` prints)",
        body = DoctorReport,
    )),
)]
pub(super) async fn get_doctor(
    State(state): State<AppState>,
) -> Result<Json<DoctorReport>, AppError> {
    let engine = state.engine.clone();
    let db_path = state.db_path.clone();
    let report =
        tokio::task::spawn_blocking(move || crate::doctor::served(&engine, db_path.as_deref()))
            .await?;
    Ok(Json(report))
}

#[utoipa::path(
    get, path = "/api/diagnostics",
    responses((
        status = 200,
        description = "Everything the server can say about a problem in one document: the \
                       `--doctor` environment report plus the tail of this run's log. Redacted \
                       at the point the line is recorded: the shared token, the operator's home \
                       directory and any address that is not the loopback never enter the ring, \
                       so what this returns is what a bug report may carry",
        body = DiagnosticsReport,
    )),
)]
pub(super) async fn get_diagnostics(
    State(state): State<AppState>,
) -> Result<Json<DiagnosticsReport>, AppError> {
    let engine = state.engine.clone();
    let db_path = state.db_path.clone();
    let doctor =
        tokio::task::spawn_blocking(move || crate::doctor::served(&engine, db_path.as_deref()))
            .await?;
    let log = crate::diagnostics::log();
    Ok(Json(DiagnosticsReport {
        generated_at: jiff::Timestamp::now().to_string(),
        doctor,
        log: log.lines(),
        dropped: log.dropped(),
        faults: state
            .supervisor
            .faults()
            .into_iter()
            .map(|fault| sdrmm_wire::PartFault {
                last: crate::diagnostics::redact_text(&fault.last),
                ..fault
            })
            .collect(),
    }))
}

#[utoipa::path(
    get, path = "/api/tools",
    responses((
        status = 200,
        description = "Every tool this build offers. Tools stand beside the receiver: they own \
                       no device set and no channel, and a build without a tool's hardware \
                       support simply does not list it",
        body = ToolsResponse,
    )),
)]
pub(super) async fn list_tools(State(state): State<AppState>) -> Json<ToolsResponse> {
    Json(ToolsResponse {
        tools: state.tools.descriptors(),
    })
}

#[utoipa::path(
    post, path = "/api/tools/run",
    request_body = ToolRequest,
    responses(
        (
            status = 200,
            description = "The tool's answer, tagged with the same tool id the request carried",
            body = ToolResponse,
        ),
        (status = 400, description = "The tool refused the request", body = ApiError),
        (status = 404, description = "No such tool in this build", body = ApiError),
        (status = 503, description = "The tool's hardware is not attached", body = ApiError),
    ),
)]
pub(super) async fn run_tool(
    State(state): State<AppState>,
    Json(request): Json<ToolRequest>,
) -> Result<Json<ToolResponse>, AppError> {
    let tools = state.tools.clone();
    let response = tokio::task::spawn_blocking(move || tools.run(request)).await??;
    Ok(Json(response))
}

#[utoipa::path(
    get, path = "/api/about",
    responses((
        status = 200,
        description = "This build, its license, and every third-party component it distributes",
        body = AboutResponse,
    )),
)]
pub(super) async fn get_about(State(state): State<AppState>) -> Json<AboutResponse> {
    Json(AboutResponse {
        reveal: state.shell.is_some(),
        notify: state.shell.is_some(),
        ..crate::notices::about(&state.server_id, &state.server_name)
    })
}

#[utoipa::path(
    get, path = "/api/about/licenses/{id}",
    params(("id" = String, Path, description = "Content id from an attribution's `texts`")),
    responses(
        (status = 200, description = "The full license text", body = LicenseTextResponse),
        (status = 404, description = "No component ships a text with that id", body = ApiError),
    ),
)]
pub(super) async fn get_license_text(
    Path(id): Path<String>,
) -> Result<Json<LicenseTextResponse>, AppError> {
    crate::notices::license_text(&id).map(Json).ok_or_else(|| {
        AppError::not_found("unknown license text".to_string())
            .with_detail(format!("no component ships a license text with id `{id}`"))
    })
}
