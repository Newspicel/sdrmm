use axum::{
    Extension, Router,
    body::Body,
    http::Request as HttpRequest,
    routing::{get, post},
};
use sdrmm_wire::phone::hex;
use tower::ServiceExt;

use super::*;
use crate::{Store, phones::tests::pair_one};

fn phones() -> Arc<Phones> {
    Arc::new(Phones::new(Arc::new(
        Store::open(None).expect("in-memory store"),
    )))
}

fn sessions() -> Arc<Sessions> {
    Arc::new(Sessions::new(Arc::new(
        Store::open(None).expect("in-memory store"),
    )))
}

fn auth(token: Option<&str>) -> Auth {
    Auth::open(sessions()).configured(token, None)
}

fn gate(role: ListenerRole, tls: bool, token: Option<&str>, phones: &Arc<Phones>) -> AuthGate {
    AuthGate {
        role,
        tls,
        shared: auth(token).token,
        sign_in: false,
        sessions: sessions(),
        phones: phones.clone(),
        dev_cors: false,
        allowed_hosts: None,
    }
}

fn host_checked(role: ListenerRole, names: &[&str], phones: &Arc<Phones>) -> AuthGate {
    AuthGate {
        allowed_hosts: Some(names.iter().map(|name| (*name).to_owned()).collect()),
        ..gate(role, false, None, phones)
    }
}

async fn echo(Extension(identity): Extension<Identity>) -> String {
    format!("{identity:?}")
}

fn app(gate: AuthGate) -> Router {
    Router::new()
        .route("/api/state", get(echo))
        .route("/api/missions", get(echo))
        .route("/api/recordings", get(echo))
        .route("/api/auth", get(echo))
        .route("/api/about", get(echo))
        .route("/api/status", get(echo))
        .route("/api/phones/pair", post(echo))
        .route("/api/workspaces/1/activate", post(echo))
        .route("/api/phones", get(echo))
        .route("/api/docs/index.html", get(|| async { "docs" }))
        .route_layer(axum::middleware::from_fn_with_state(gate, authenticate))
        .fallback(|| async { "spa" })
}

fn main_app(token: Option<&str>) -> Router {
    app(gate(ListenerRole::Main, false, token, &phones()))
}

struct Answer {
    status: StatusCode,
    body: String,
    challenge: Option<String>,
}

impl Answer {
    fn error(&self) -> ApiError {
        serde_json::from_str(&self.body).expect("ApiError body")
    }
}

async fn call(app: &Router, method: &str, uri: &str, headers: &[(&str, &str)]) -> Answer {
    let mut builder = HttpRequest::builder().method(method).uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::empty()).expect("request"))
        .await
        .expect("response");
    let status = response.status();
    let challenge = response
        .headers()
        .get(header::WWW_AUTHENTICATE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 16)
        .await
        .expect("body");
    Answer {
        status,
        body: String::from_utf8_lossy(&bytes).into_owned(),
        challenge,
    }
}

async fn status(app: &Router, uri: &str, authorization: Option<&str>) -> StatusCode {
    let headers: Vec<(&str, &str)> =
        authorization.map_or_default(|value| vec![("authorization", value)]);
    call(app, "GET", uri, &headers).await.status
}

fn bearer_of(token: &str) -> String {
    format!("Bearer {token}")
}

#[tokio::test]
async fn no_token_configured_lets_everything_through() {
    let app = main_app(None);
    let open = call(&app, "GET", "/api/state", &[]).await;
    assert_eq!((open.status, open.body.as_str()), (StatusCode::OK, "Open"));
    assert_eq!(status(&app, "/", None).await, StatusCode::OK);
}

#[tokio::test]
async fn a_configured_token_gates_the_api_but_never_the_ui_shell() {
    let app = main_app(Some("s3cret"));
    assert_eq!(
        status(&app, "/api/state", None).await,
        StatusCode::UNAUTHORIZED
    );
    let operator = call(
        &app,
        "GET",
        "/api/state",
        &[("authorization", "Bearer s3cret")],
    )
    .await;
    assert_eq!(
        (operator.status, operator.body.as_str()),
        (StatusCode::OK, "Token")
    );
    assert_eq!(
        status(&app, "/api/state?token=s3cret", None).await,
        StatusCode::OK
    );
    assert_eq!(status(&app, "/", None).await, StatusCode::OK);
    assert_eq!(status(&app, "/api/auth", None).await, StatusCode::OK);
    assert_eq!(status(&app, "/api/about", None).await, StatusCode::OK);
    assert_eq!(status(&app, "/api/status", None).await, StatusCode::OK);
    assert_eq!(
        status(&app, "/api/docs/index.html", None).await,
        StatusCode::OK
    );
}

#[tokio::test]
async fn wrong_tokens_are_rejected_in_every_form() {
    let app = main_app(Some("s3cret"));
    for uri in [
        "/api/state?token=nope",
        "/api/state?token=",
        "/api/state?other=s3cret",
    ] {
        assert_eq!(
            status(&app, uri, None).await,
            StatusCode::UNAUTHORIZED,
            "{uri}"
        );
    }
    for header in ["s3cret", "Bearer  s3cret", "Basic s3cret", "Bearer s3cre"] {
        assert_eq!(
            status(&app, "/api/state", Some(header)).await,
            StatusCode::UNAUTHORIZED,
            "{header}"
        );
    }
    let wrong = call(
        &app,
        "GET",
        "/api/state",
        &[("authorization", "Bearer nope")],
    )
    .await;
    assert_eq!(wrong.error().error, "Wrong token");
}

#[tokio::test]
async fn unauthorized_answers_in_the_api_error_shape() {
    let answer = call(&main_app(Some("s3cret")), "GET", "/api/state", &[]).await;
    assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
    assert_eq!(answer.challenge.as_deref(), Some("Bearer"));
    let error = answer.error();
    assert_eq!(error.error, "Token required");
    assert_eq!(error.code, Some(ErrorCode::Auth));
}

#[tokio::test]
async fn a_phone_token_opens_allowlisted_routes_only() {
    let phones = phones();
    let paired = pair_one(&phones);
    let app = app(gate(ListenerRole::Main, true, Some("s3cret"), &phones));
    let key = bearer_of(&paired.token);
    let missions = call(&app, "GET", "/api/missions", &[("authorization", &key)]).await;
    assert_eq!(missions.status, StatusCode::OK);
    assert_eq!(missions.body, format!("Phone({:?})", paired.phone.id));
    let recordings = call(&app, "GET", "/api/recordings", &[("authorization", &key)]).await;
    assert_eq!(recordings.status, StatusCode::FORBIDDEN);
    let error = recordings.error();
    assert_eq!(
        (error.error.as_str(), error.code),
        ("Not open to phones", Some(ErrorCode::Auth))
    );
}

#[tokio::test]
async fn a_phone_token_in_the_query_is_refused() {
    let phones = phones();
    let paired = pair_one(&phones);
    let app = app(gate(ListenerRole::Main, true, None, &phones));
    let answer = call(
        &app,
        "GET",
        &format!("/api/missions?token={}", paired.token),
        &[],
    )
    .await;
    assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        answer.error().error,
        "Send the phone key in the Authorization header"
    );
}

#[tokio::test]
async fn a_revoked_phone_is_refused() {
    let phones = phones();
    let paired = pair_one(&phones);
    let app = app(gate(ListenerRole::Main, true, None, &phones));
    let key = bearer_of(&paired.token);
    assert_eq!(
        status(&app, "/api/missions", Some(&key)).await,
        StatusCode::OK
    );
    phones.remove(&paired.phone.id).expect("revoke");
    let answer = call(&app, "GET", "/api/missions", &[("authorization", &key)]).await;
    assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
    assert_eq!(answer.error().error, "Phone not paired");
    assert_eq!(answer.challenge.as_deref(), Some("Bearer"));
}

#[tokio::test]
async fn a_key_paired_by_another_process_is_found_in_the_store() {
    let store = Arc::new(Store::open(None).expect("in-memory store"));
    let pairing = Phones::new(store.clone());
    let paired = pair_one(&pairing);
    let serving = Arc::new(Phones::new(store));
    let app = app(gate(ListenerRole::Phones, true, None, &serving));
    assert_eq!(
        status(&app, "/api/missions", Some(&bearer_of(&paired.token))).await,
        StatusCode::OK
    );
}

#[tokio::test]
async fn an_unreadable_key_store_is_not_an_unpaired_phone() {
    let file = tempfile::NamedTempFile::new().expect("temp db");
    let store = Arc::new(Store::open(Some(file.path())).expect("store"));
    let paired = pair_one(&Phones::new(store.clone()));
    let serving = Arc::new(Phones::new(store));
    rusqlite::Connection::open(file.path())
        .expect("second connection")
        .execute_batch("ALTER TABLE phones RENAME TO phones_away")
        .expect("hide the keys");
    let app = app(gate(ListenerRole::Phones, true, None, &serving));
    let key = bearer_of(&paired.token);
    let answer = call(&app, "GET", "/api/missions", &[("authorization", &key)]).await;
    assert_eq!(answer.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(answer.error().code, Some(ErrorCode::Storage));
    assert!(serving.known(&paired.phone.id));
}

#[tokio::test]
async fn the_phone_listener_takes_phone_keys_only() {
    let phones = phones();
    let paired = pair_one(&phones);
    let app = app(gate(ListenerRole::Phones, true, Some("s3cret"), &phones));
    for authorization in [None, Some("Bearer s3cret")] {
        let headers: Vec<(&str, &str)> =
            authorization.map_or_default(|value| vec![("authorization", value)]);
        let answer = call(&app, "GET", "/api/missions", &headers).await;
        assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
        assert_eq!(answer.error().error, "Phone key required");
    }
    assert_eq!(
        status(&app, "/api/missions?token=s3cret", None).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        status(&app, "/api/missions", Some(&bearer_of(&paired.token))).await,
        StatusCode::OK
    );
    assert_eq!(status(&app, "/api/about", None).await, StatusCode::OK);
}

#[tokio::test]
async fn an_open_server_still_names_a_phone() {
    let phones = phones();
    let paired = pair_one(&phones);
    let app = app(gate(ListenerRole::Main, true, None, &phones));
    let answer = call(
        &app,
        "GET",
        "/api/state",
        &[("authorization", &bearer_of(&paired.token))],
    )
    .await;
    assert_eq!(answer.body, format!("Phone({:?})", paired.phone.id));
}

#[tokio::test]
async fn a_bad_phone_key_on_an_open_server_is_refused() {
    let phones = phones();
    let paired = pair_one(&phones);
    let app = app(gate(ListenerRole::Main, true, None, &phones));
    let wrong = PhoneToken::new(paired.phone.id.clone(), [1; 32]).encode();
    let answer = call(
        &app,
        "GET",
        "/api/state",
        &[("authorization", &bearer_of(&wrong))],
    )
    .await;
    assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
    assert_eq!(answer.error().error, "Phone not paired");
    let garbled = call(
        &app,
        "GET",
        "/api/state",
        &[("authorization", "Bearer sdrmm-phone.nonsense")],
    )
    .await;
    assert_eq!(garbled.status, StatusCode::UNAUTHORIZED);
    assert_eq!(garbled.error().error, "Bad credentials");
}

#[tokio::test]
async fn phone_keys_need_tls() {
    let phones = phones();
    let paired = pair_one(&phones);
    let app = app(gate(ListenerRole::Main, false, None, &phones));
    let answer = call(
        &app,
        "GET",
        "/api/missions",
        &[("authorization", &bearer_of(&paired.token))],
    )
    .await;
    assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
    assert_eq!(answer.error().error, "Phones need HTTPS");
}

#[tokio::test]
async fn pairing_needs_tls() {
    let phones = phones();
    let plain = call(
        &app(gate(ListenerRole::Main, false, None, &phones)),
        "POST",
        "/api/phones/pair",
        &[],
    )
    .await;
    assert_eq!(plain.status, StatusCode::FORBIDDEN);
    assert_eq!(plain.error().error, "Pair over HTTPS");
    let secure = call(
        &app(gate(ListenerRole::Phones, true, Some("s3cret"), &phones)),
        "POST",
        "/api/phones/pair",
        &[],
    )
    .await;
    assert_eq!(
        (secure.status, secure.body.as_str()),
        (StatusCode::OK, "Anonymous")
    );
}

#[tokio::test]
async fn the_socket_subprotocol_carries_the_shared_token() {
    let phones = phones();
    let paired = pair_one(&phones);
    let app = app(gate(ListenerRole::Main, true, Some("s3cret"), &phones));
    let offered = format!("sdrmm, {WS_BEARER_PROTOCOL_PREFIX}{}", hex(b"s3cret"));
    let operator = call(
        &app,
        "GET",
        "/api/state",
        &[("sec-websocket-protocol", &offered)],
    )
    .await;
    assert_eq!(
        (operator.status, operator.body.as_str()),
        (StatusCode::OK, "Token")
    );
    let phone = format!(
        "sdrmm,{WS_BEARER_PROTOCOL_PREFIX}{}",
        hex(paired.token.as_bytes())
    );
    let named = call(
        &app,
        "GET",
        "/api/state",
        &[("sec-websocket-protocol", &phone)],
    )
    .await;
    assert_eq!(named.body, format!("Phone({:?})", paired.phone.id));
    let bad = call(
        &app,
        "GET",
        "/api/state",
        &[("sec-websocket-protocol", "sdrmm, sdrmm.bearer.ZZ")],
    )
    .await;
    assert_eq!(bad.status, StatusCode::UNAUTHORIZED);
    assert_eq!(bad.error().error, "Bad credentials");
}

#[tokio::test]
async fn a_phone_prefixed_shared_token_is_refused_at_start() {
    let mut registry = sdrmm_device::DeviceRegistry::new();
    registry.register(1, Box::new(sdrmm_device_virtual::VirtualDriver::new()));
    let engine = sdrmm_engine::Engine::with_registry(registry, None);
    let refused = crate::serve(
        crate::Config {
            bind: "127.0.0.1:0".parse().expect("bind"),
            db_path: None,
            tls: None,
            options: crate::ServerOptions {
                token: Some("sdrmm-phone.shared".to_owned()),
                ..crate::ServerOptions::default()
            },
        },
        engine.clone(),
    )
    .await;
    match refused {
        Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput),
        Ok(_) => panic!("a phone-shaped token started a server"),
    }
    engine.shutdown();
}

#[tokio::test]
async fn a_served_loopback_listener_answers_only_local_names() {
    let mut registry = sdrmm_device::DeviceRegistry::new();
    registry.register(1, Box::new(sdrmm_device_virtual::VirtualDriver::new()));
    let engine = sdrmm_engine::Engine::with_registry(registry, None);
    let handle = crate::serve(
        crate::Config {
            bind: "127.0.0.1:0".parse().expect("bind"),
            db_path: None,
            tls: None,
            options: crate::ServerOptions::default(),
        },
        engine.clone(),
    )
    .await
    .expect("serve");
    let port = handle.local_addr.port();
    let state = format!("http://{}/api/state", handle.local_addr);
    let client = reqwest::Client::new();
    let status_for = |host: String| {
        let request = client.get(&state).header(header::HOST, host);
        async move { request.send().await.expect("request").status() }
    };
    assert_eq!(
        status_for(format!("localhost:{port}")).await,
        StatusCode::OK
    );
    assert_eq!(
        status_for(format!("evil.example:{port}")).await,
        StatusCode::FORBIDDEN
    );
    engine.shutdown();
}

#[test]
fn query_tokens_are_percent_decoded() {
    assert_eq!(query_token("token=a%2Fb").as_deref(), Some("a/b"));
    assert_eq!(query_token("x=1&token=a+b&y=2").as_deref(), Some("a b"));
    assert_eq!(query_token("token=100%").as_deref(), Some("100%"));
    assert_eq!(query_token("nope=1"), None);
}

#[test]
fn malformed_escapes_never_panic() {
    for query in [
        "token=%ää",
        "token=%",
        "token=%4",
        "token=%zz",
        "token=%e2%82%ac",
    ] {
        let _ = query_token(query);
    }
    assert_eq!(query_token("token=%e2%82%ac").as_deref(), Some("€"));
    assert_eq!(query_token("token=%zz").as_deref(), Some("%zz"));
}

#[test]
fn token_comparison_is_length_safe() {
    assert!(bytes_eq(b"abc", b"abc"));
    assert!(!bytes_eq(b"abc", b"abcd"));
    assert!(!bytes_eq(b"abcd", b"abc"));
    assert!(!bytes_eq(b"", b"abc"));
}

#[test]
fn empty_token_disables_auth() {
    assert!(!auth(Some("")).required());
    assert!(!auth(None).required());
    assert!(auth(Some("x")).required());
}

#[test]
fn only_admins_administer() {
    assert!(Identity::Open.administers());
    assert!(Identity::Token.administers());
    assert!(!Identity::User(Arc::new(user(UserRole::Operator))).administers());
    assert!(Identity::User(Arc::new(user(UserRole::Admin))).administers());
    assert!(!Identity::Anonymous.administers());
    assert!(!Identity::Phone("p0123456789abcdef".to_owned()).administers());
    assert_eq!(
        Identity::Phone("p0123456789abcdef".to_owned()).phone(),
        Some("p0123456789abcdef")
    );
    assert_eq!(Identity::Token.phone(), None);
}

#[tokio::test]
async fn a_foreign_page_cannot_post_to_an_open_server() {
    let app = main_app(None);
    let host = ("host", "192.168.1.20:8080");
    let foreign = call(
        &app,
        "POST",
        "/api/workspaces/1/activate",
        &[host, ("origin", "http://evil.example")],
    )
    .await;
    assert_eq!(foreign.status, StatusCode::FORBIDDEN);
    assert_eq!(foreign.error().error, "Cross-origin request refused");
    let own = call(
        &app,
        "POST",
        "/api/workspaces/1/activate",
        &[host, ("origin", "http://192.168.1.20:8080")],
    )
    .await;
    assert_eq!((own.status, own.body.as_str()), (StatusCode::OK, "Open"));
    let native = call(&app, "POST", "/api/workspaces/1/activate", &[host]).await;
    assert_eq!(native.status, StatusCode::OK);
}

#[tokio::test]
async fn dev_cors_lets_a_foreign_page_in() {
    let mut open = gate(ListenerRole::Main, false, None, &phones());
    open.dev_cors = true;
    let answer = call(
        &app(open),
        "POST",
        "/api/workspaces/1/activate",
        &[
            ("host", "127.0.0.1:8080"),
            ("origin", "http://localhost:5173"),
        ],
    )
    .await;
    assert_eq!(answer.status, StatusCode::OK);
}

#[tokio::test]
async fn a_foreign_host_cannot_reach_a_host_checked_server() {
    let app = app(host_checked(ListenerRole::Main, &[], &phones()));
    assert_eq!(
        call(&app, "GET", "/api/state", &[("host", "abc.example")])
            .await
            .status,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn an_operator_named_host_reaches_a_tokenless_server() {
    let app = app(host_checked(
        ListenerRole::Main,
        &["Radio.example"],
        &phones(),
    ));
    for host in ["radio.example", "radio.example:8080", "192.168.1.20:8080"] {
        let answer = call(&app, "GET", "/api/state", &[("host", host)]).await;
        assert_eq!(answer.status, StatusCode::OK, "{host}");
    }
    for host in ["nas.example", "nas.local:8080"] {
        let other = call(&app, "GET", "/api/state", &[("host", host)]).await;
        assert_eq!(other.status, StatusCode::FORBIDDEN, "{host}");
    }
}

#[tokio::test]
async fn a_rebound_name_cannot_reach_an_open_loopback_server() {
    let app = app(host_checked(ListenerRole::Main, &[], &phones()));
    for host in [
        "127.0.0.1:41234",
        "localhost:41234",
        "[::1]:41234",
        "app.localhost",
    ] {
        let answer = call(&app, "GET", "/api/state", &[("host", host)]).await;
        assert_eq!(answer.status, StatusCode::OK, "{host}");
    }
    let rebound = call(
        &app,
        "POST",
        "/api/workspaces/1/activate",
        &[
            ("host", "evil.example:41234"),
            ("origin", "http://evil.example:41234"),
        ],
    )
    .await;
    assert_eq!(rebound.status, StatusCode::FORBIDDEN);
    assert_eq!(rebound.error().error, "Host not allowed");
    let lookalike = call(
        &app,
        "GET",
        "/api/state",
        &[("host", "localhost.evil.example")],
    )
    .await;
    assert_eq!(lookalike.status, StatusCode::FORBIDDEN);
    let mdns = call(&app, "GET", "/api/state", &[("host", "evil.local:41234")]).await;
    assert_eq!(mdns.status, StatusCode::FORBIDDEN);
    let without_host = call(&app, "GET", "https://evil.example:41234/api/state", &[]).await;
    assert_eq!(without_host.status, StatusCode::FORBIDDEN);
    let loopback_authority = call(&app, "GET", "https://127.0.0.1:41234/api/state", &[]).await;
    assert_eq!(loopback_authority.status, StatusCode::OK);
}

fn bound_on(ip: std::net::IpAddr) -> AppState {
    named_on(ip, Vec::new())
}

fn named_on(ip: std::net::IpAddr, names: Vec<String>) -> AppState {
    let state = crate::tests::state_over(Arc::new(Store::open(None).expect("store")));
    state.gate.set_main(crate::phones::gate::MainListener {
        record: crate::phones::gate::ListenerRecord {
            role: ListenerRole::Main,
            port: 41234,
            bound: ip,
            pin: None,
            stable_key: false,
            names,
        },
        own_key: None,
    });
    state
}

#[test]
fn a_tokenless_main_listener_checks_the_host_wherever_it_is_bound() {
    let checks = |state: &AppState, role| AuthGate::new(state, role, false).allowed_hosts.is_some();
    let loopback = bound_on(std::net::Ipv4Addr::LOCALHOST.into());
    assert!(checks(&loopback, ListenerRole::Main));
    assert!(checks(
        &bound_on(std::net::Ipv6Addr::LOCALHOST.into()),
        ListenerRole::Main
    ));
    assert!(!checks(&loopback, ListenerRole::Phones));
    let named = named_on(
        std::net::Ipv4Addr::UNSPECIFIED.into(),
        vec!["radio.example".to_owned()],
    );
    assert!(
        AuthGate::new(&named, ListenerRole::Main, false)
            .allowed_hosts
            .is_some_and(|names| names.contains(&"radio.example".to_owned()))
    );
    let mut guarded = loopback;
    guarded.auth = guarded.auth.configured(Some("secret"), None);
    assert!(!checks(&guarded, ListenerRole::Main));
    let lan = bound_on(std::net::Ipv4Addr::UNSPECIFIED.into());
    assert!(checks(&lan, ListenerRole::Main));
}

#[test]
fn only_a_lan_bind_trusts_its_own_mdns_name() {
    let own = crate::net::mdns_host();
    let trusts = |ip: std::net::IpAddr| {
        AuthGate::new(&bound_on(ip), ListenerRole::Main, false)
            .allowed_hosts
            .is_some_and(|names| names.contains(&own))
    };
    assert!(!trusts(std::net::Ipv4Addr::LOCALHOST.into()));
    assert!(!trusts(std::net::Ipv6Addr::LOCALHOST.into()));
    assert!(trusts(std::net::Ipv4Addr::UNSPECIFIED.into()));
}

fn user(role: UserRole) -> User {
    User {
        subject: "ada".to_owned(),
        name: "Ada".to_owned(),
        email: None,
        role,
    }
}

fn sign_in_gate(role: ListenerRole, sessions: Arc<Sessions>) -> AuthGate {
    AuthGate {
        sign_in: true,
        sessions,
        ..gate(role, true, None, &phones())
    }
}

fn signed_in(role: UserRole) -> (Router, String) {
    let sessions = sessions();
    let cookie = sessions.open(user(role), None).expect("session");
    (
        app(sign_in_gate(ListenerRole::Main, sessions)),
        format!("{SESSION_COOKIE}={cookie}"),
    )
}

#[tokio::test]
async fn sign_in_without_a_token_admits_no_one_unsigned() {
    let (app, _) = signed_in(UserRole::Viewer);
    assert_eq!(
        status(&app, "/api/state", None).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        status(&app, "/api/state", Some("Bearer anything")).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(status(&app, "/api/auth", None).await, StatusCode::OK);
}

#[tokio::test]
async fn a_viewer_reads_but_changes_nothing() {
    let (app, cookie) = signed_in(UserRole::Viewer);
    let read = call(&app, "GET", "/api/state", &[("cookie", &cookie)]).await;
    assert_eq!(read.status, StatusCode::OK);
    let change = call(
        &app,
        "POST",
        "/api/workspaces/1/activate",
        &[("cookie", &cookie)],
    )
    .await;
    assert_eq!(change.status, StatusCode::FORBIDDEN);
    assert_eq!(change.error().error, "Needs the operator role");
}

#[tokio::test]
async fn an_operator_changes_things_but_only_an_admin_holds_access() {
    let (app, cookie) = signed_in(UserRole::Operator);
    let change = call(
        &app,
        "POST",
        "/api/workspaces/1/activate",
        &[("cookie", &cookie)],
    )
    .await;
    assert_eq!(change.status, StatusCode::OK);
    let phones = call(&app, "GET", "/api/phones", &[("cookie", &cookie)]).await;
    assert_eq!(phones.status, StatusCode::FORBIDDEN);
    assert_eq!(phones.error().error, "Needs the admin role");
    let (app, cookie) = signed_in(UserRole::Admin);
    let phones = call(&app, "GET", "/api/phones", &[("cookie", &cookie)]).await;
    assert_eq!(phones.status, StatusCode::OK);
}

#[tokio::test]
async fn the_shared_token_still_holds_every_right_beside_sign_in() {
    let gate = AuthGate {
        shared: Some("s3cret".into()),
        ..sign_in_gate(ListenerRole::Main, sessions())
    };
    let app = app(gate);
    let phones = call(
        &app,
        "GET",
        "/api/phones",
        &[("authorization", "Bearer s3cret")],
    )
    .await;
    assert_eq!(
        (phones.status, phones.body.as_str()),
        (StatusCode::OK, "Token")
    );
}

#[tokio::test]
async fn an_unknown_session_is_refused() {
    let (app, _) = signed_in(UserRole::Admin);
    let stale = call(
        &app,
        "GET",
        "/api/state",
        &[("cookie", "sdrmm_session=nope")],
    )
    .await;
    assert_eq!(stale.status, StatusCode::UNAUTHORIZED);
    assert_eq!(stale.error().error, "Session expired");
}

#[tokio::test]
async fn a_ticket_admits_once() {
    let sessions = sessions();
    let ticket = sessions
        .ticket(Arc::new(user(UserRole::Viewer)))
        .expect("ticket");
    let app = app(sign_in_gate(ListenerRole::Main, sessions));
    let uri = format!("/api/state?token={ticket}");
    assert_eq!(status(&app, &uri, None).await, StatusCode::OK);
    assert_eq!(status(&app, &uri, None).await, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn the_phone_listener_takes_no_session_cookie() {
    let sessions = sessions();
    let cookie = sessions.open(user(UserRole::Admin), None).expect("session");
    let app = app(sign_in_gate(ListenerRole::Phones, sessions));
    let header = format!("{SESSION_COOKIE}={cookie}");
    let refused = call(&app, "GET", "/api/state", &[("cookie", &header)]).await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
}

#[test]
fn every_account_and_phone_admin_route_needs_an_admin() {
    use axum::http::Method;

    let spec = serde_json::to_value(crate::openapi()).expect("OpenAPI");
    let paths = spec["paths"].as_object().expect("paths");
    let guarded = paths.iter().filter(|(path, _)| {
        (path.starts_with("/api/accounts") || path.starts_with("/api/phones"))
            && !matches!(path.as_str(), "/api/phones/pair" | "/api/phones/self")
    });
    for (path, item) in guarded {
        for method in [
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
        ] {
            if item[method.as_str().to_lowercase()].is_object() {
                assert_eq!(
                    super::roles::route_needs(&method, Some(path.as_str())),
                    UserRole::Admin,
                    "{method} {path}"
                );
            }
        }
    }
}

#[test]
fn a_viewer_may_ask_for_a_band_but_not_run_a_tool() {
    use axum::http::Method;

    let spec = serde_json::to_value(crate::openapi()).expect("OpenAPI");
    for (path, needed) in [
        ("/api/channeltypes/band", UserRole::Viewer),
        ("/api/tools/run", UserRole::Operator),
    ] {
        assert!(spec["paths"][path]["post"].is_object(), "no POST {path}");
        assert_eq!(
            super::roles::route_needs(&Method::POST, Some(path)),
            needed,
            "{path}"
        );
    }
}

#[test]
fn speaking_needs_an_operator() {
    let speak = sdrmm_wire::ClientCommand::Speak {
        node: "mic".to_owned(),
        pcm: String::new(),
    };
    assert_eq!(command_needs(&speak), UserRole::Operator);
}
