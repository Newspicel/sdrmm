use std::{net::IpAddr, sync::Arc};

mod oidc;
pub(crate) mod roles;
mod sessions;

pub use oidc::OidcOptions;
pub(crate) use oidc::{Callback, LOGIN_COOKIE, Oidc, PENDING_LIFETIME};
pub(crate) use roles::{command_needs, refusal_text};
pub(crate) use sessions::{
    COOKIE as SESSION_COOKIE, Sessions, User, clear_cookie, cookie, session_max_age, set_cookie,
};

use axum::{
    Json,
    extract::{MatchedPath, Request, State},
    http::{HeaderMap, StatusCode, Uri, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use sdrmm_wire::{
    ApiError, ErrorCode, Me, PhoneToken, UserRole, WS_BEARER_PROTOCOL_PREFIX,
    phone::PHONE_TOKEN_PREFIX, phone::unhex,
};

use crate::{
    AppState,
    phones::{Phones, Verified, phone_may},
};

const PUBLIC_PATHS: &[&str] = &[
    "/api/auth",
    "/api/auth/login",
    "/api/auth/callback",
    "/api/auth/logout",
    "/api/about",
    "/api/openapi.json",
    "/api/status",
];
const PUBLIC_PREFIXES: &[&str] = &["/api/docs"];
const PAIR_PATH: &str = "/api/phones/pair";
const KEYS_UNREADABLE: &str = "Phone keys unreadable, try again";
const LOCAL_NAME: &str = "localhost";
const LOCAL_SUFFIX: &str = ".localhost";

#[derive(Clone)]
pub(crate) struct Auth {
    token: Option<Arc<str>>,
    oidc: Option<Arc<Oidc>>,
    pub(crate) sessions: Arc<Sessions>,
}

impl Auth {
    pub(crate) fn open(sessions: Arc<Sessions>) -> Self {
        Self {
            token: None,
            oidc: None,
            sessions,
        }
    }

    pub(crate) fn configured(&self, token: Option<&str>, oidc: Option<Oidc>) -> Self {
        Self {
            token: match token {
                Some(t) if !t.is_empty() => Some(t.into()),
                Some(_) => {
                    tracing::warn!("empty --token ignored");
                    None
                }
                None => None,
            },
            oidc: oidc.map(Arc::new),
            sessions: self.sessions.clone(),
        }
    }

    pub(crate) fn required(&self) -> bool {
        self.token.is_some() || self.oidc.is_some()
    }

    pub(crate) fn token_required(&self) -> bool {
        self.token.is_some()
    }

    pub(crate) fn oidc(&self) -> Option<&Arc<Oidc>> {
        self.oidc.as_ref()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Identity {
    Anonymous,
    Open,
    Token,
    User(Arc<User>),
    Phone(String),
}

impl Identity {
    pub(crate) fn phone(&self) -> Option<&str> {
        match self {
            Self::Phone(id) => Some(id),
            Self::Anonymous | Self::Open | Self::Token | Self::User(_) => None,
        }
    }

    pub(crate) fn user(&self) -> Option<&Arc<User>> {
        match self {
            Self::User(user) => Some(user),
            Self::Anonymous | Self::Open | Self::Token | Self::Phone(_) => None,
        }
    }

    /// What this caller may do. The shared token and an open server hold every right; a phone
    /// is bounded by its own route list instead.
    pub(crate) fn role(&self) -> Option<UserRole> {
        match self {
            Self::Open | Self::Token => Some(UserRole::Admin),
            Self::User(user) => Some(user.role),
            Self::Anonymous | Self::Phone(_) => None,
        }
    }

    pub(crate) fn administers(&self) -> bool {
        self.role() == Some(UserRole::Admin)
    }

    pub(crate) fn me(&self) -> Option<Me> {
        let role = self.role()?;
        let user = self.user();
        Some(Me {
            name: user.map(|user| user.name.clone()),
            email: user.and_then(|user| user.email.clone()),
            role,
            signed_in: user.is_some(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ListenerRole {
    Main,
    Phones,
}

#[derive(Clone)]
pub(crate) struct AuthGate {
    role: ListenerRole,
    tls: bool,
    shared: Option<Arc<str>>,
    sign_in: bool,
    sessions: Arc<Sessions>,
    phones: Arc<Phones>,
    dev_cors: bool,
    allowed_hosts: Option<Arc<[String]>>,
}

impl AuthGate {
    pub(crate) fn new(state: &AppState, role: ListenerRole, tls: bool) -> Self {
        let shared = state.auth.token.clone();
        let allowed_hosts = (role == ListenerRole::Main && !state.auth.required())
            .then(|| Arc::from(trusted_names(state)));
        Self {
            role,
            tls,
            shared,
            sign_in: state.auth.oidc.is_some(),
            sessions: state.auth.sessions.clone(),
            phones: state.phones.clone(),
            dev_cors: state.dev_cors,
            allowed_hosts,
        }
    }

    fn admits(&self, request: &Request) -> Result<(), Refusal> {
        let (headers, uri) = (request.headers(), request.uri());
        if let Some(allowed) = &self.allowed_hosts
            && !addressed_here(headers, uri, allowed)
        {
            return Err(forbidden("Host not allowed"));
        }
        if !self.dev_cors && !same_origin(headers, uri) {
            return Err(forbidden("Cross-origin request refused"));
        }
        Ok(())
    }
}

impl AuthGate {
    /// Admits a WebTransport session, which can only claim with the token in its URL: a
    /// browser sets no headers on one.
    pub(crate) fn admit_session(&self, request: &Request) -> Result<Identity, Refusal> {
        self.admits(request)?;
        match self.claim(request) {
            Claim::Decided(decided) => decided,
            Claim::Phone(_) => Err(forbidden("Not open to phones")),
        }
    }
}

/// Names a tokenless server answers to beyond IP literals and `localhost`. Any other name, a
/// `.local` one included, can be rebound to this machine by whoever answers DNS or mDNS. A LAN
/// bind also trusts its own mDNS name, which a peer able to spoof it could reach directly anyway.
fn trusted_names(state: &AppState) -> Vec<String> {
    let mut names = state.gate.main_names().to_vec();
    if state.gate.main_bound().is_some_and(|ip| !ip.is_loopback()) {
        names.push(crate::net::mdns_host());
    }
    names
}

fn host<'a>(headers: &'a HeaderMap, uri: &'a Uri) -> Option<&'a str> {
    headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        .or_else(|| uri.authority().map(axum::http::uri::Authority::as_str))
}

fn same_origin(headers: &HeaderMap, uri: &Uri) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let host = host(headers, uri);
    let authority = origin
        .to_str()
        .ok()
        .and_then(|origin| origin.split_once("://"))
        .map(|(_, rest)| rest.split('/').next().unwrap_or(rest));
    matches!((host, authority), (Some(host), Some(authority)) if host.eq_ignore_ascii_case(authority))
}

fn addressed_here(headers: &HeaderMap, uri: &Uri, allowed: &[String]) -> bool {
    if headers.get(header::HOST).is_none() && uri.authority().is_none() {
        return true;
    }
    host(headers, uri)
        .and_then(host_name)
        .is_some_and(|name| unrebindable(name) || configured(allowed, name))
}

fn unrebindable(name: &str) -> bool {
    let lowered = name.to_ascii_lowercase();
    name.parse::<IpAddr>().is_ok() || lowered == LOCAL_NAME || lowered.ends_with(LOCAL_SUFFIX)
}

fn configured(allowed: &[String], name: &str) -> bool {
    allowed
        .iter()
        .any(|expected| expected.eq_ignore_ascii_case(name))
}

fn host_name(host: &str) -> Option<&str> {
    if let Some(bracketed) = host.strip_prefix('[') {
        return bracketed.split_once(']').map(|(address, _)| address);
    }
    Some(host.rsplit_once(':').map_or(host, |(name, _)| name))
}

#[derive(Debug)]
pub(crate) struct Refusal {
    status: StatusCode,
    code: ErrorCode,
    message: &'static str,
}

pub(crate) fn unauthorized(message: &'static str) -> Refusal {
    Refusal {
        status: StatusCode::UNAUTHORIZED,
        code: ErrorCode::Auth,
        message,
    }
}

pub(crate) fn forbidden(message: &'static str) -> Refusal {
    Refusal {
        status: StatusCode::FORBIDDEN,
        code: ErrorCode::Auth,
        message,
    }
}

fn unavailable(message: &'static str) -> Refusal {
    Refusal {
        status: StatusCode::SERVICE_UNAVAILABLE,
        code: ErrorCode::Storage,
        message,
    }
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        let body = Json(ApiError {
            error: self.message.to_owned(),
            detail: None,
            code: Some(self.code),
        });
        if self.status == StatusCode::UNAUTHORIZED {
            (self.status, [(header::WWW_AUTHENTICATE, "Bearer")], body).into_response()
        } else {
            (self.status, body).into_response()
        }
    }
}

enum Credential {
    Shared(String),
    Session(String),
    Ticket(String),
    Phone(PhoneToken),
    PhoneInQuery,
    Malformed,
}

enum Claim {
    Decided(Result<Identity, Refusal>),
    Phone(PhoneToken),
}

pub(crate) async fn authenticate(
    State(gate): State<AuthGate>,
    mut request: Request,
    next: Next,
) -> Response {
    if let Err(refusal) = gate.admits(&request) {
        return refusal.into_response();
    }
    let identity = match gate.claim(&request) {
        Claim::Decided(decided) => decided,
        Claim::Phone(token) => gate.phone(token).await,
    };
    let identity = match identity {
        Ok(identity) => identity,
        Err(refusal) => return refusal.into_response(),
    };
    if let Identity::Phone(id) = &identity {
        if !phone_may(request.method(), request.extensions().get::<MatchedPath>()) {
            return forbidden("Not open to phones").into_response();
        }
        gate.phones.touch(id);
    }
    if let Some(role) = identity.role() {
        let needed = roles::needed(request.method(), request.extensions().get::<MatchedPath>());
        if role < needed {
            return forbidden(refusal_text(needed)).into_response();
        }
    }
    request.extensions_mut().insert(identity);
    next.run(request).await
}

impl AuthGate {
    fn claim(&self, request: &Request) -> Claim {
        let path = request.uri().path();
        if path == PAIR_PATH {
            return Claim::Decided(if self.tls {
                Ok(Identity::Anonymous)
            } else {
                Err(forbidden("Pair over HTTPS"))
            });
        }
        if is_public(path) {
            return Claim::Decided(Ok(Identity::Anonymous));
        }
        Claim::Decided(match credential(request, self.role) {
            Some(Credential::Malformed) => Err(unauthorized("Bad credentials")),
            Some(Credential::PhoneInQuery) => Err(unauthorized(
                "Send the phone key in the Authorization header",
            )),
            Some(Credential::Phone(token)) => return Claim::Phone(token),
            Some(Credential::Shared(shared)) => self.shared(Some(&shared)),
            Some(Credential::Session(cookie)) => self.session(&cookie),
            Some(Credential::Ticket(ticket)) => self.ticket(&ticket),
            None => self.shared(None),
        })
    }

    async fn phone(&self, token: PhoneToken) -> Result<Identity, Refusal> {
        if !self.tls {
            return Err(unauthorized("Phones need HTTPS"));
        }
        let paired = match self.phones.verify_cached(&token) {
            Verified::Paired => true,
            Verified::Refused => false,
            Verified::Unknown => self.verify_stored(token.clone()).await?,
        };
        if paired {
            Ok(Identity::Phone(token.phone))
        } else {
            Err(unauthorized("Phone not paired"))
        }
    }

    async fn verify_stored(&self, token: PhoneToken) -> Result<bool, Refusal> {
        let phones = self.phones.clone();
        match tokio::task::spawn_blocking(move || phones.verify(&token)).await {
            Ok(Ok(paired)) => Ok(paired),
            Ok(Err(error)) => {
                tracing::warn!(%error, "phone keys cannot be read");
                Err(unavailable(KEYS_UNREADABLE))
            }
            Err(error) => {
                tracing::warn!(%error, "checking a phone key stopped");
                Err(unavailable(KEYS_UNREADABLE))
            }
        }
    }

    fn shared(&self, presented: Option<&str>) -> Result<Identity, Refusal> {
        if self.role == ListenerRole::Phones {
            return Err(unauthorized("Phone key required"));
        }
        match (self.shared.as_deref(), presented) {
            (None, _) if self.sign_in => Err(unauthorized("Sign in")),
            (None, _) => Ok(Identity::Open),
            (Some(expected), Some(presented))
                if bytes_eq(presented.as_bytes(), expected.as_bytes()) =>
            {
                Ok(Identity::Token)
            }
            (Some(_), Some(_)) => Err(unauthorized("Wrong token")),
            (Some(_), None) => Err(unauthorized("Token required")),
        }
    }

    fn session(&self, cookie: &str) -> Result<Identity, Refusal> {
        if self.role == ListenerRole::Phones || !self.sign_in {
            return self.shared(None);
        }
        self.sessions
            .find(cookie)
            .map(Identity::User)
            .ok_or_else(|| unauthorized("Session expired"))
    }

    fn ticket(&self, ticket: &str) -> Result<Identity, Refusal> {
        if !self.sign_in {
            return Err(unauthorized("Bad credentials"));
        }
        self.sessions
            .redeem(ticket)
            .map(Identity::User)
            .ok_or_else(|| unauthorized("Ticket expired"))
    }
}

fn is_public(path: &str) -> bool {
    PUBLIC_PATHS.contains(&path) || PUBLIC_PREFIXES.iter().any(|p| path.starts_with(p))
}

fn credential(request: &Request, role: ListenerRole) -> Option<Credential> {
    let headers = request.headers();
    if let Some(bearer) = bearer(headers) {
        return Some(classify(bearer.to_owned()));
    }
    if let Some(offered) = subprotocol_credential(headers) {
        return Some(offered);
    }
    if role != ListenerRole::Main {
        return None;
    }
    if let Some(token) = request.uri().query().and_then(query_token) {
        return Some(if token.starts_with(PHONE_TOKEN_PREFIX) {
            Credential::PhoneInQuery
        } else if token.starts_with(sessions::TICKET_PREFIX) {
            Credential::Ticket(token)
        } else {
            Credential::Shared(token)
        });
    }
    cookie(headers, SESSION_COOKIE).map(|value| Credential::Session(value.to_owned()))
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
}

fn subprotocol_credential(headers: &HeaderMap) -> Option<Credential> {
    let encoded = headers
        .get_all(header::SEC_WEBSOCKET_PROTOCOL)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .find_map(|offered| offered.strip_prefix(WS_BEARER_PROTOCOL_PREFIX))?;
    Some(
        unhex(encoded)
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .map_or(Credential::Malformed, classify),
    )
}

fn classify(text: String) -> Credential {
    if text.starts_with(PHONE_TOKEN_PREFIX) {
        PhoneToken::parse(&text).map_or(Credential::Malformed, Credential::Phone)
    } else {
        Credential::Shared(text)
    }
}

fn query_token(query: &str) -> Option<String> {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, _)| *key == "token")
        .map(|(_, value)| percent_decode(value))
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                if let Some(byte) = std::str::from_utf8(&bytes[i + 1..i + 3])
                    .ok()
                    .and_then(|hex| u8::from_str_radix(hex, 16).ok())
                {
                    out.push(byte);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(crate) fn bytes_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests;
