use sdrmm_wire::{
    Account, AccountService, AccountsResponse, MatrixLogin, MatrixSignInState, Secret,
};

use super::*;

const TOKEN: &str = "discord-bot-token";

fn parse(body: &[u8]) -> Account {
    serde_json::from_slice(body).expect("account")
}

fn stored(secret: &Secret) -> &str {
    match secret {
        Secret::Stored { secret } => secret,
        Secret::Inline(_) => panic!("answered a value, not an id"),
    }
}

#[tokio::test]
async fn created_account_keeps_token_out_of_the_body() {
    let (app, store) = test_router_with_store();

    let (status, body) = request(
        app.clone(),
        "POST",
        "/api/accounts",
        Some(&format!(
            r#"{{"id":"","name":"Net","service":"discord","token":"{TOKEN}"}}"#
        )),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert!(!String::from_utf8_lossy(&body).contains(TOKEN));
    let account = parse(&body);
    let AccountService::Discord { token, .. } = &account.service else {
        panic!("a discord account stays discord");
    };
    assert_eq!(
        store.secret(stored(token)).expect("read").as_deref(),
        Some(TOKEN)
    );

    let (_, listed) = request(app, "GET", "/api/accounts", None).await;
    assert!(!String::from_utf8_lossy(&listed).contains(TOKEN));
    let listed: AccountsResponse = serde_json::from_slice(&listed).expect("list");
    assert_eq!(listed.accounts, vec![account]);
}

fn sign_in_only() -> ServerOptions {
    ServerOptions {
        oidc: Some(OidcOptions {
            issuer: "https://id.example".to_owned(),
            client_id: "sdrmm".to_owned(),
            client_secret: None,
            public_url: "https://sdr.example".parse().expect("url"),
            groups_claim: "groups".to_owned(),
            admin_groups: Vec::new(),
            operator_groups: Vec::new(),
            viewer_groups: Vec::new(),
            default_role: None,
        }),
        ..ServerOptions::default()
    }
}

fn old_export(store: &Store) -> String {
    let active = store.active_workspace().expect("read").expect("seeded");
    let export = store.export_workspace(active.info.id).expect("export");
    let mut document = serde_json::to_value(export).expect("json");
    document["snapshot"]["graph"]["nodes"]
        .as_array_mut()
        .expect("nodes")
        .push(serde_json::json!({
            "id": "hook",
            "position": { "x": 0.0, "y": 400.0 },
            "kind": "event_output",
            "data": { "target": {
                "service": "webhook", "url": "https://hook.example/x", "format": "json"
            }}
        }));
    document.to_string()
}

#[tokio::test]
async fn only_an_admin_imports_a_login_as_an_account() {
    let state = state_over(Arc::new(Store::open(None).expect("store")));
    let (app, background) = router_with_state(state.clone(), &sign_in_only());
    background.detach();
    let document = old_export(&state.store);
    for (role, accounts) in [
        (sdrmm_wire::UserRole::Operator, 0),
        (sdrmm_wire::UserRole::Admin, 1),
    ] {
        let user = auth::User {
            subject: "ada".to_owned(),
            name: "Ada".to_owned(),
            email: None,
            role,
        };
        let session = state.auth.sessions.open(user, None).expect("session");
        let cookie = format!("{}={session}", auth::SESSION_COOKIE);
        let (status, _, body) = request_parts(
            app.clone(),
            "POST",
            "/api/workspaces/import",
            Some(&document),
            &[("cookie", &cookie)],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        assert_eq!(state.store.accounts().expect("list").len(), accounts);
    }
}

#[tokio::test]
async fn teamspeak_account_gets_an_identity() {
    let (app, store) = test_router_with_store();

    let (status, body) = request(
        app,
        "POST",
        "/api/accounts",
        Some(r#"{"id":"","name":"Club","service":"teamspeak","address":"ts.example"}"#),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let AccountService::Teamspeak {
        identity, password, ..
    } = parse(&body).service
    else {
        panic!("a teamspeak account stays teamspeak");
    };
    assert!(!password.is_set());
    let identity = store.secret(stored(&identity)).expect("read");
    assert!(identity.is_some_and(|text| !text.is_empty()));
}

#[tokio::test]
async fn deleting_an_unknown_account_is_404() {
    let (app, _) = test_router_with_store();

    let (status, _) = request(app.clone(), "DELETE", "/api/accounts/nope", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _) = request(
        app,
        "PUT",
        "/api/accounts/nope",
        Some(r#"{"id":"nope","name":"Net","service":"discord"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn an_output_account_keeps_its_token_and_names_a_bad_field() {
    let (app, store) = test_router_with_store();

    let (status, body) = request(
        app.clone(),
        "POST",
        "/api/accounts",
        Some(
            r#"{"id":"","name":"Room","service":"matrix","homeserver_url":"https://matrix.example","access_token":"mx-token"}"#,
        ),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert!(!String::from_utf8_lossy(&body).contains("mx-token"));
    let AccountService::Matrix { access_token, .. } = parse(&body).service else {
        panic!("a matrix account stays matrix");
    };
    assert_eq!(
        store
            .secret(stored(&access_token))
            .expect("read")
            .as_deref(),
        Some("mx-token")
    );

    let (status, body) = request(
        app,
        "POST",
        "/api/accounts",
        Some(r#"{"id":"","name":"Hook","service":"webhook","url":"http://hooks.example/a"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(String::from_utf8_lossy(&body).contains("url"));
}

fn matrix_bot(login: MatrixLogin) -> Account {
    Account {
        id: String::new(),
        name: "Bot".to_owned(),
        service: AccountService::Matrix {
            homeserver_url: "https://matrix.example".to_owned(),
            user: "@bot:matrix.example".to_owned(),
            login,
            access_token: Secret::default(),
            password: Secret::Inline("pw".to_owned()),
            nickname: String::new(),
            recovery_key: Secret::default(),
            session: Secret::default(),
            store_key: Secret::default(),
        },
    }
}

#[tokio::test]
async fn sign_in_refuses_a_password_account() {
    let (app, store) = test_router_with_store();
    let made = store
        .create_account(matrix_bot(MatrixLogin::Password))
        .expect("created");
    let uri = format!("/api/accounts/{}/sign-in", made.id);

    let (status, body) = request(app.clone(), "POST", &uri, None).await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "{}",
        String::from_utf8_lossy(&body)
    );

    let (status, body) = request(app.clone(), "GET", &uri, None).await;
    assert_eq!(status, StatusCode::OK);
    let state: MatrixSignInState = serde_json::from_slice(&body).expect("state");
    assert_eq!(state, MatrixSignInState::Idle);

    let (status, _) = request(app, "POST", "/api/accounts/nope/sign-in", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn deleting_removes_the_store_folder() {
    let dir = tempfile::tempdir().expect("data dir");
    let store = Arc::new(Store::open(None).expect("store"));
    let mut state = state_over(store.clone());
    state.chat_sessions = Arc::new(crate::voice_chat::Sessions::new(
        store.clone(),
        Some(dir.path().to_path_buf()),
    ));
    let (app, background) = router_with_state(state, &ServerOptions::default());
    background.detach();
    let made = store
        .create_account(matrix_bot(MatrixLogin::Password))
        .expect("created");
    let folder = dir.path().join("matrix").join(&made.id);
    std::fs::create_dir_all(&folder).expect("folder");
    std::fs::write(folder.join("matrix-sdk-state.sqlite3"), b"keys").expect("file");
    let kept = dir.path().join("matrix").join("other");
    std::fs::create_dir_all(&kept).expect("other folder");

    let (status, _) = request(app, "DELETE", &format!("/api/accounts/{}", made.id), None).await;

    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!folder.exists());
    assert!(kept.exists());
}
