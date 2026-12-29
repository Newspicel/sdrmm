#![cfg_attr(test, allow(clippy::disallowed_methods))]

use std::{
    collections::HashSet,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use axum::Router;
use sdrmm_engine::Engine;
use supervise::Restart;
use tower_http::{
    compression::predicate::{NotForContentType, Predicate},
    cors::CorsLayer,
};

pub const HOTPLUG_INTERVAL: Duration = Duration::from_secs(5);
pub const LEVEL_INTERVAL: Duration = Duration::from_millis(100);

mod activity;
mod aims;
mod apply;
mod array;
mod assets;
mod atlas;
mod audio_files;
mod audio_fx;
mod auth;
mod bandplan;
mod bearing_fix;
mod calibration;
mod calls;
pub(crate) mod chat;
mod control;
pub(crate) mod cps;
mod decoded;
mod decoderlog;
pub mod denoise_models;
pub(crate) mod df_fusion;
pub mod diagnostics;
pub mod doctor;
mod encoders;
mod event_output;
mod events;
mod examples;
mod exchanges;
mod faces;
mod followers;
mod fusion_routes;
mod gps;
mod images;
mod ionosonde;
mod json;
mod lessons;
mod mcp;
mod merge;
mod missions;
mod monitor;
mod net;
pub mod notices;
mod packed;
pub mod phones;
mod placement;
mod presence;
mod problems;
mod rebind;
mod recorders;
mod reference;
mod remember;
mod reports;
mod resolved;
mod rest;
mod rotators;
mod run_gate;
mod satellites;
mod schedules;
mod sinks;
mod sky;
mod sky_maps;
mod sky_scans;
mod speakers;
mod spectrometers;
mod speech_models;
mod star_trackers;
mod stop;
mod store;
mod stream_out;
mod supervise;
mod surfaces;
mod survey;
mod sweeps;
mod take_recovery;
mod templates;
mod test_workspace;
pub mod tls;
mod transcriber;
mod transmit;
mod trunking;
mod voice_chat;
mod workspace;
mod ws;

pub use auth::OidcOptions;
pub use stop::Stopper;
pub use store::{Store, StoreError};

pub trait NativeShell: Send + Sync + std::fmt::Debug {
    fn reveal(&self, path: &Path) -> std::io::Result<()>;
    fn notify(&self, title: &str, body: &str) -> std::io::Result<()>;
}

#[derive(Clone, Debug, Default)]
pub struct ServerOptions {
    pub dev_cors: bool,
    pub token: Option<String>,
    pub oidc: Option<OidcOptions>,
    pub shell: Option<Arc<dyn NativeShell>>,
}

#[derive(Clone)]
pub(crate) struct AppState {
    pub engine: Arc<Engine>,
    pub store: Arc<Store>,
    pub auth: auth::Auth,
    pub db_path: Option<PathBuf>,
    pub recordings_gate: Arc<std::sync::Mutex<()>>,
    pub apply_gate: Arc<std::sync::Mutex<()>>,
    decoder_log_dropped: Arc<AtomicU64>,
    pub(crate) decoded: decoded::Feed,
    pub(crate) activity: Arc<activity::Activity>,
    pub(crate) sinks: Arc<sinks::SinkHub>,
    pub(crate) calls: Arc<calls::Calls>,
    pub(crate) images: Arc<images::Images>,
    pub(crate) ionosonde: Arc<ionosonde::Ionosonde>,
    pub clients: Arc<std::sync::atomic::AtomicU32>,
    pub(crate) tools: Arc<sdrmm_tools::ToolRegistry>,
    pub(crate) unrestored: Arc<std::sync::Mutex<Vec<String>>>,
    pub(crate) restored: Arc<std::sync::Mutex<HashSet<(i64, String, u32)>>>,
    pub(crate) gps: Arc<gps::GpsHub>,
    pub(crate) resolved: Arc<resolved::ResolvedHub>,
    pub(crate) problems: Arc<problems::ProblemBoard>,
    pub(crate) presence: Arc<presence::Presence>,
    pub(crate) faces: Arc<faces::Faces>,
    pub(crate) webtransport: Arc<ws::webtransport::Advert>,
    pub(crate) pictures: Arc<ws::jpeg::Memo>,
    pub(crate) spectra: Arc<ws::spectrum::SpectrumShare>,
    pub(crate) control: Arc<control::ControlBus>,
    pub(crate) runs: Arc<run_gate::RunGate>,
    pub(crate) satellites: Arc<satellites::SatelliteHub>,
    pub(crate) schedules: Arc<schedules::ScheduleHub>,
    pub(crate) rotators: Arc<rotators::RotatorHub>,
    pub(crate) aims: Arc<aims::AimHub>,
    pub(crate) sky_scans: Arc<sky_scans::SkyScanHub>,
    pub(crate) star_trackers: Arc<star_trackers::StarTrackerHub>,
    pub(crate) spectrometers: Arc<spectrometers::SpectrometerHub>,
    pub(crate) sky_maps: Arc<sky_maps::SkyMapHub>,
    pub(crate) atlas: Arc<atlas::AtlasHub>,
    pub(crate) monitors: Arc<monitor::MonitorBoard>,
    pub(crate) reference: Arc<reference::Reference>,
    pub(crate) sweeps: Arc<sweeps::SweepGate>,
    pub(crate) cps: Arc<cps::CpsHub>,
    pub(crate) fusion: df_fusion::SharedFusion,
    pub(crate) shell: Option<Arc<dyn NativeShell>>,
    pub(crate) arrays: Arc<array::ArrayHub>,
    pub(crate) reports: Arc<reports::ReportHub>,
    pub(crate) surfaces: Arc<surfaces::SurfaceHub>,
    pub(crate) survey: Arc<survey::SurveyHub>,
    pub(crate) encoders: Arc<encoders::EncoderLinks>,
    pub(crate) audio_files: Arc<audio_files::AudioFileHub>,
    pub(crate) phones: Arc<phones::Phones>,
    pub(crate) gate: Arc<phones::gate::PhoneGate>,
    pub(crate) server_id: Arc<str>,
    pub(crate) server_name: Arc<str>,
    pub(crate) dev_cors: bool,
    pub(crate) data_dir: Option<PathBuf>,
    pub(crate) chat_sessions: Arc<chat::Sessions>,
    pub(crate) denoise: Arc<denoise_models::Downloads>,
    pub(crate) speech: Arc<speech_models::SpeechModels>,
    pub(crate) transcribers: Arc<transcriber::TranscriberHub>,
    pub(crate) exchanges: Arc<exchanges::Exchanges>,
    pub(crate) streams: Arc<stream_out::StreamHub>,
    pub(crate) supervisor: supervise::Supervisor,
    started: std::time::Instant,
}

impl AppState {
    fn new(engine: Arc<Engine>, store: Arc<Store>) -> Self {
        let server_id = store.server_id();
        let clips = engine.recordings_dir().map(calls::clips_dir);
        let phones = Arc::new(phones::Phones::new(store.clone()));
        let runs = Arc::new(run_gate::RunGate::default());
        let sessions = Arc::new(auth::Sessions::new(store.clone()));
        let chat_sessions = Arc::new(chat::Sessions::new(store.clone(), None));
        let supervisor = supervise::Supervisor::new(Arc::downgrade(&engine));
        Self {
            engine,
            store,
            auth: auth::Auth::open(sessions),
            db_path: None,
            recordings_gate: Arc::new(std::sync::Mutex::new(())),
            apply_gate: Arc::new(std::sync::Mutex::new(())),
            decoder_log_dropped: Arc::new(AtomicU64::new(0)),
            decoded: decoded::feed(),
            activity: Arc::default(),
            sinks: Arc::default(),
            calls: Arc::new(calls::Calls::keeping(clips)),
            images: Arc::new(images::Images::default()),
            ionosonde: Arc::new(ionosonde::Ionosonde::default()),
            clients: Arc::new(std::sync::atomic::AtomicU32::new(0)),
            tools: Arc::new(sdrmm_tools::ToolRegistry::with_builtins()),
            unrestored: Arc::new(std::sync::Mutex::new(Vec::new())),
            restored: Arc::new(std::sync::Mutex::new(HashSet::new())),
            gps: Arc::new(gps::GpsHub::default()),
            resolved: Arc::new(resolved::ResolvedHub::default().gated_by(runs.clone())),
            problems: Arc::default(),
            presence: Arc::default(),
            faces: Arc::default(),
            webtransport: Arc::default(),
            pictures: Arc::default(),
            spectra: Arc::default(),
            control: Arc::new(control::ControlBus::gated_by(runs.clone())),
            runs,
            satellites: Arc::new(satellites::SatelliteHub::default()),
            schedules: Arc::default(),
            rotators: Arc::default(),
            aims: Arc::default(),
            sky_scans: Arc::default(),
            star_trackers: Arc::default(),
            spectrometers: Arc::default(),
            sky_maps: Arc::default(),
            atlas: Arc::default(),
            monitors: Arc::default(),
            reference: Arc::default(),
            cps: Arc::new(cps::CpsHub::default()),
            sweeps: Arc::default(),
            fusion: Arc::new(df_fusion::FusionHub::default()),
            shell: None,
            arrays: Arc::default(),
            reports: Arc::default(),
            surfaces: Arc::default(),
            survey: Arc::default(),
            encoders: Arc::default(),
            audio_files: Arc::default(),
            phones,
            gate: Arc::default(),
            server_id,
            server_name: net::host_label().into(),
            dev_cors: false,
            data_dir: None,
            chat_sessions,
            denoise: Arc::default(),
            speech: Arc::default(),
            transcribers: Arc::default(),
            exchanges: Arc::default(),
            streams: Arc::default(),
            supervisor,
            started: std::time::Instant::now(),
        }
    }

    pub(crate) fn uptime(&self) -> std::time::Duration {
        self.started.elapsed()
    }

    pub fn decoder_log_dropped(&self) -> u64 {
        self.decoder_log_dropped.load(Ordering::Relaxed)
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    pub bind: SocketAddr,
    pub db_path: Option<PathBuf>,
    pub tls: Option<tls::Tls>,
    pub options: ServerOptions,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bind: SocketAddr::from(([0, 0, 0, 0], 8080)),
            db_path: None,
            tls: None,
            options: ServerOptions::default(),
        }
    }
}

#[must_use]
pub fn openapi() -> utoipa::openapi::OpenApi {
    let (_router, api) = rest::openapi_router().split_for_parts();
    api
}

fn openapi_route(api: &utoipa::openapi::OpenApi) -> axum::routing::MethodRouter<AppState> {
    let spec = serde_json::to_vec(api)
        .map(axum::body::Bytes::from)
        .map_err(|error| error.to_string());
    axum::routing::get(move || {
        let spec = spec.clone();
        async move {
            use axum::response::IntoResponse;
            match spec {
                Ok(body) => (
                    [(axum::http::header::CONTENT_TYPE, "application/json")],
                    body,
                )
                    .into_response(),
                Err(error) => (
                    axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(sdrmm_wire::ApiError {
                        error: "OpenAPI document failed to serialize".to_string(),
                        detail: Some(error),
                        code: None,
                    }),
                )
                    .into_response(),
            }
        }
    })
}

fn configure(state: &mut AppState, options: &ServerOptions) -> std::io::Result<()> {
    let oidc = options
        .oidc
        .clone()
        .map(|oidc| {
            if let Some(secret) = &oidc.client_secret {
                diagnostics::hide_secret(secret);
            }
            auth::Oidc::new(oidc).map_err(std::io::Error::other)
        })
        .transpose()?;
    state.auth = state.auth.configured(options.token.as_deref(), oidc);
    state.shell.clone_from(&options.shell);
    state.dev_cors = options.dev_cors;
    if let Some(token) = &options.token {
        diagnostics::hide_secret(token);
    }
    Ok(())
}

#[cfg(test)]
fn router_with_state(state: AppState, options: &ServerOptions) -> (Router, Background) {
    main_router(state, options, false)
}

#[cfg(test)]
fn main_router(mut state: AppState, options: &ServerOptions, tls: bool) -> (Router, Background) {
    configure(&mut state, options).expect("sign-in client");
    let background = start_runtime(&state);
    let app = app(&state, auth::ListenerRole::Main, tls);
    (app, background)
}

fn app(state: &AppState, role: auth::ListenerRole, tls: bool) -> Router {
    let (api_router, api) = rest::openapi_router().split_for_parts();
    let mut routes = Router::new()
        .merge(api_router)
        .route("/api/ws", axum::routing::get(ws::handler));
    if role == auth::ListenerRole::Main {
        routes = routes
            .merge(mcp::router(state))
            .route("/api/openapi.json", openapi_route(&api))
            .route("/api/docs", axum::routing::get(assets::api_docs))
            .route("/api/docs/", axum::routing::get(assets::api_docs));
    }
    routes = routes.route_layer(axum::middleware::from_fn_with_state(
        auth::AuthGate::new(state, role, tls),
        auth::authenticate,
    ));
    if role == auth::ListenerRole::Main {
        routes = routes.fallback(assets::static_handler);
    }
    let mut app = routes.with_state(state.clone()).layer(
        tower_http::compression::CompressionLayer::new().compress_when(
            tower_http::compression::predicate::DefaultPredicate::new()
                .and(NotForContentType::const_new("application/x-tar"))
                .and(NotForContentType::const_new("audio/wav"))
                .and(NotForContentType::const_new("video/mp2t")),
        ),
    );
    if state.dev_cors && role == auth::ListenerRole::Main {
        app = app.layer(CorsLayer::very_permissive());
    }
    app
}

fn start_runtime(state: &AppState) -> Background {
    let background = start_background(state);
    workspace::spawn_autosave(state);
    placement::spawn_settling(state);
    resolved::track(state, "positions", |state| state.gps.reconcile(state));
    resolved::track(state, "satellites", |state| {
        state.satellites.reconcile(state);
    });
    resolved::track(state, "rotators", |state| state.rotators.reconcile(state));
    resolved::track(state, "control", |state| {
        state
            .control
            .settle(&state.engine, &state.resolved.current().patch);
    });
    run_gate::follow(state);
    schedules::follow(state);
    stream_out::follow(state);
    array::start_pump(state);
    reports::start(state);
    aims::start(state);
    sky_scans::follow(state);
    star_trackers::start(state);
    spectrometers::follow(state);
    audio_files::follow(state);
    sky_maps::start(state);
    atlas::start(state);
    df_fusion::start(state);
    fusion_routes::start(state);
    bearing_fix::start(state);
    transcriber::start(state);
    exchanges::start(state);
    sinks::start(state);
    followers::start(state);
    missions::watch::spawn(state);
    state.gps.spawn_watchdog(state);
    state.gps.spawn_replay(state);
    phones::spawn_flusher(state);
    background
}

/// Stops every background part when the server it belongs to goes.
struct Background {
    supervisor: supervise::Supervisor,
    detached: bool,
}

#[cfg(test)]
impl Background {
    fn detach(mut self) {
        self.detached = true;
    }
}

impl Drop for Background {
    fn drop(&mut self) {
        if !self.detached {
            self.supervisor.stop();
        }
    }
}

fn start_background(state: &AppState) -> Background {
    let parts = &state.supervisor;
    let kept = state.clone();
    parts.keep("patch resolver", Restart::OnPanic, move || {
        resolved::run(kept.clone())
    });
    let kept = state.clone();
    parts.keep("decoded records", Restart::OnPanic, move || {
        decoded::run(decoded::Router {
            engine: Arc::downgrade(&kept.engine),
            resolved: kept.resolved.subscribe(),
            feed: kept.decoded.clone(),
            reference: kept.reference.clone(),
            activity: kept.activity.clone(),
        })
    });
    let kept = state.clone();
    parts.keep("activity", Restart::OnPanic, move || {
        activity::run(
            Arc::downgrade(&kept.engine),
            kept.activity.clone(),
            kept.resolved.subscribe(),
        )
    });
    let kept = state.clone();
    parts.keep("rebind", Restart::OnPanic, move || {
        rebind::run(kept.clone(), rebind::Saved::active(&kept))
    });
    let kept = state.clone();
    parts.keep(decoderlog::PART, Restart::OnPanic, move || {
        decoderlog::run(
            kept.decoded.subscribe(),
            Arc::downgrade(&kept.engine),
            kept.store.clone(),
            kept.decoder_log_dropped.clone(),
        )
    });
    let kept = state.clone();
    parts.keep("trunking", Restart::OnPanic, move || {
        trunking::watch_patch(
            Arc::downgrade(&kept.engine),
            kept.store.clone(),
            kept.resolved.subscribe(),
        )
    });
    let kept = state.clone();
    parts.keep("monitors", Restart::OnPanic, move || {
        monitor::run(monitor::Watch {
            engine: Arc::downgrade(&kept.engine),
            resolved: kept.resolved.subscribe(),
            problems: kept.problems.clone(),
            calls: kept.calls.clone(),
            board: kept.monitors.clone(),
        })
    });
    let kept = state.clone();
    parts.keep("calls", Restart::OnPanic, move || {
        calls::run(calls::CallWatch {
            engine: Arc::downgrade(&kept.engine),
            calls: kept.calls.clone(),
            resolved: kept.resolved.subscribe(),
            problems: kept.problems.clone(),
        })
    });
    let kept = state.clone();
    parts.keep("images", Restart::OnPanic, move || {
        images::run(kept.clone())
    });
    let kept = state.clone();
    parts.keep(event_output::PART, Restart::OnPanic, move || {
        event_output::run(
            kept.decoded.subscribe(),
            Arc::downgrade(&kept.engine),
            kept.resolved.subscribe(),
            kept.calls.clone(),
            kept.shell.clone(),
            Some(kept.chat_sessions.clone()),
            kept.store.clone(),
        )
    });
    Background {
        supervisor: state.supervisor.clone(),
        detached: false,
    }
}

pub struct ServerHandle {
    pub local_addr: SocketAddr,
    pub scheme: &'static str,
    task: supervise::Owned<std::io::Result<()>>,
    stopper: Stopper,
    _gate: phones::gate::GateGuard,
    _background: Background,
}

impl ServerHandle {
    #[must_use]
    pub fn stopper(&self) -> Stopper {
        self.stopper.clone()
    }

    pub async fn join(mut self) -> std::io::Result<()> {
        match (&mut self.task).await {
            Ok(res) => res,
            Err(ended) => Err(std::io::Error::other(ended)),
        }
    }
}

pub async fn serve(config: Config, engine: Arc<Engine>) -> std::io::Result<ServerHandle> {
    refuse_phone_token(&config.options)?;
    #[cfg(feature = "dvsi")]
    if !sdrmm_codec::voice::chip::install_vocoder_chips(Arc::new(sdrmm_dvsi::Chips::new())) {
        tracing::debug!("vocoder chips already installed");
    }
    engine.start_hotplug_prober(HOTPLUG_INTERVAL)?;
    engine.start_level_meter(LEVEL_INTERVAL)?;
    log_start(&config, &engine);
    let waiting = tidy_recordings(&engine);
    let store = Store::open(config.db_path.as_deref()).map_err(std::io::Error::other)?;
    workspace::adopt_named_devices(&engine, &store);
    let mut state = AppState::new(engine, Arc::new(store));
    configure(&mut state, &config.options)?;
    state.db_path = config.db_path.clone();
    state.data_dir = config
        .db_path
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_path_buf);
    state.chat_sessions = Arc::new(chat::Sessions::new(
        state.store.clone(),
        state.data_dir.clone(),
    ));
    if let Some(dir) = &state.data_dir {
        state
            .engine
            .denoise_models()
            .set_dir(dir.join("denoise-models"));
        state.speech.set_dir(dir.join("speech-models"));
        state.reference.attach(dir.join("reference"));
    }
    let served = config
        .tls
        .as_ref()
        .map(tls::load)
        .transpose()
        .map_err(std::io::Error::other)?;
    let listener = std::net::TcpListener::bind(config.bind)?;
    listener.set_nonblocking(true)?;
    let local_addr = listener.local_addr()?;
    state.gate.set_main(main_listener(
        local_addr,
        config.tls.as_ref(),
        served.as_ref(),
    ));
    let background = start_runtime(&state);
    take_recovery::retry_later(&state, waiting);
    let reference = state.reference.clone();
    state
        .supervisor
        .keep("reference data", Restart::OnPanic, move || {
            reference.clone().run()
        });
    let app = app(&state, auth::ListenerRole::Main, served.is_some());
    let scheme = if served.is_some() { "https" } else { "http" };
    if served.is_some()
        && let Err(error) = ws::webtransport::start(&state, local_addr)
    {
        tracing::warn!(%error, "WebTransport is off");
    }
    tracing::info!(%local_addr, scheme, "SDRmm server listening");
    let task = if let Some(served) = served {
        let server = axum_server::from_tcp_rustls(
            listener,
            axum_server::tls_rustls::RustlsConfig::from_config(served.config),
        )?
        .map(tls::redirect::RedirectPlain::before);
        supervise::spawn("web server", async move {
            server.serve(app.into_make_service()).await
        })
    } else {
        let listener = tokio::net::TcpListener::from_std(listener)?;
        supervise::spawn(
            "web server",
            async move { axum::serve(listener, app).await },
        )
    };
    let gate = phones::gate::GateGuard::new(state.gate.clone());
    state.gate.restore(&state).await;
    Ok(ServerHandle {
        local_addr,
        scheme,
        task,
        stopper: Stopper::new(&state),
        _gate: gate,
        _background: background,
    })
}

fn refuse_phone_token(options: &ServerOptions) -> std::io::Result<()> {
    if options
        .token
        .as_deref()
        .is_some_and(|token| token.starts_with(sdrmm_wire::phone::PHONE_TOKEN_PREFIX))
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the token must not start with sdrmm-phone.",
        ));
    }
    Ok(())
}

fn log_start(config: &Config, engine: &Engine) {
    if let Some(path) = &config.db_path {
        tracing::info!(db = %path.display(), "opening database");
    } else {
        tracing::info!("using in-memory database (nothing will persist)");
    }
    if let Some(dir) = engine.recordings_dir() {
        tracing::info!(dir = %dir.display(), "recordings directory");
    } else {
        tracing::info!("recording disabled (engine has no recordings directory)");
    }
    if config.options.token.is_some() {
        tracing::info!("shared-token auth enabled");
    } else {
        tracing::info!("no token: LAN-trusted, unauthenticated");
    }
}

/// Hands back the takes a crash cut off too recently to recover yet.
fn tidy_recordings(engine: &Engine) -> Vec<PathBuf> {
    let Some(dir) = engine.recordings_dir() else {
        return Vec::new();
    };
    sweep_import_spools(dir);
    take_recovery::sweep(dir)
}

fn sweep_import_spools(dir: &Path) {
    match sdrmm_recorder::sweep_spools(dir) {
        Ok(removed) => {
            for path in removed {
                tracing::info!(path = %path.display(), "removed a spool a crashed import left");
            }
        }
        Err(error) => {
            tracing::warn!(dir = %dir.display(), %error, "could not clear old import spools");
        }
    }
}

fn main_listener(
    local_addr: SocketAddr,
    asked: Option<&tls::Tls>,
    served: Option<&tls::Served>,
) -> phones::gate::MainListener {
    let own_key = matches!(asked, Some(tls::Tls::SelfSigned { .. }));
    let named = matches!(asked, Some(tls::Tls::SelfSigned { names, .. }) if !names.is_empty());
    phones::gate::MainListener {
        record: phones::gate::ListenerRecord {
            role: auth::ListenerRole::Main,
            port: local_addr.port(),
            bound: local_addr.ip(),
            pin: served.map(|served| served.pin.clone()),
            stable_key: own_key && served.is_some(),
            names: served
                .filter(|_| named)
                .map_or_default(|served| served.names.clone()),
        },
        own_key: served
            .filter(|_| own_key)
            .map(|served| served.config.clone()),
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
/// Every test in this binary runs against the built-in decoders and processors, installed once
/// before main.
#[ctor::ctor(unsafe)]
fn install_for_tests() {
    sdrmm_channels::builtin::install();
    sdrmm_array::builtin::install();
}
