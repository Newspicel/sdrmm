use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use axum::{
    Router,
    body::{Body, Bytes},
    extract::{ConnectInfo, MatchedPath, Request},
    http::{HeaderMap, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rmcp::model::{CallToolResult, ContentBlock};
use serde_json::{Value, json};
use tower::ServiceExt;

use super::{
    Refused,
    args::{CallArgs, ReadArgs, Verb},
    fit,
};
use crate::{
    AppState,
    auth::{Identity, forbidden, refusal_text, roles},
    rest,
};

const TIMEOUT: Duration = Duration::from_secs(120);
const MAX_BODY: usize = 8 * 1024 * 1024;
const MAX_SCHEMA_CHARS: usize = 30_000;
const SCHEMA_REFS: &str = "#/components/schemas/";
const METHODS: &[&str] = &["get", "post", "put", "patch", "delete"];

/// Who asks: a call from here holds the rights of the MCP request it came with, no more.
#[derive(Clone)]
pub(super) struct Caller {
    identity: Identity,
    host: Option<header::HeaderValue>,
    peer: Option<ConnectInfo<std::net::SocketAddr>>,
}

impl Caller {
    pub(super) fn of(parts: &axum::http::request::Parts) -> Option<Self> {
        Some(Self {
            identity: parts.extensions.get::<Identity>()?.clone(),
            host: parts.headers.get(header::HOST).cloned(),
            peer: parts.extensions.get().copied(),
        })
    }
}

pub(super) struct Api {
    router: Router,
    spec: Value,
}

pub(super) struct Operation<'a> {
    pub method: String,
    pub path: &'a str,
    pub id: &'a str,
    pub about: &'a str,
}

struct Reply {
    kind: String,
    body: Bytes,
}

struct Ask {
    method: Method,
    path: String,
    query: BTreeMap<String, Value>,
    body: Option<(String, Vec<u8>)>,
}

async fn gate(request: Request, next: Next) -> Response {
    let role = request
        .extensions()
        .get::<Identity>()
        .and_then(Identity::role);
    let needed = roles::needed(request.method(), request.extensions().get::<MatchedPath>());
    if role.is_none_or(|role| role < needed) {
        return forbidden(refusal_text(needed)).into_response();
    }
    next.run(request).await
}

impl Api {
    pub(super) fn new(state: &AppState) -> serde_json::Result<Self> {
        let (router, spec) = rest::openapi_router().split_for_parts();
        Ok(Self {
            router: router
                .route_layer(axum::middleware::from_fn(gate))
                .with_state(state.clone()),
            spec: serde_json::to_value(spec)?,
        })
    }

    pub(super) async fn read(
        &self,
        caller: &Caller,
        args: ReadArgs,
    ) -> Result<CallToolResult, Refused> {
        let reply = self
            .ask(
                caller,
                Ask {
                    method: Method::GET,
                    path: args.path,
                    query: args.query,
                    body: None,
                },
            )
            .await?;
        answer(&reply, args.pick.as_deref(), args.offset, args.limit)
    }

    pub(super) async fn call(
        &self,
        caller: &Caller,
        args: CallArgs,
    ) -> Result<CallToolResult, Refused> {
        let body = match (args.body, args.body_base64) {
            (Some(_), Some(_)) => {
                return Err(Refused::new("give body or body_base64, not both"));
            }
            (Some(json), None) => Some(("application/json".to_owned(), json.to_string().into())),
            (None, Some(raw)) => Some((
                args.content_type
                    .unwrap_or_else(|| "application/octet-stream".to_owned()),
                STANDARD
                    .decode(raw.trim())
                    .map_err(|err| Refused::new(format!("body_base64 is not base64: {err}")))?,
            )),
            (None, None) => None,
        };
        let method = match args.method {
            Verb::Post => Method::POST,
            Verb::Put => Method::PUT,
            Verb::Patch => Method::PATCH,
            Verb::Delete => Method::DELETE,
        };
        let ask = Ask {
            method,
            path: args.path,
            query: args.query,
            body,
        };
        answer(&self.ask(caller, ask).await?, args.pick.as_deref(), 0, None)
    }

    pub(super) async fn json(
        &self,
        caller: &Caller,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value, Refused> {
        let ask = Ask {
            method,
            path: path.to_owned(),
            query: BTreeMap::new(),
            body: body.map(|body| ("application/json".to_owned(), body.to_string().into())),
        };
        let reply = self.ask(caller, ask).await?;
        serde_json::from_slice(&reply.body)
            .map_err(|err| Refused::new(format!("{path} did not answer JSON: {err}")))
    }

    async fn ask(&self, caller: &Caller, ask: Ask) -> Result<Reply, Refused> {
        let label = format!("{} {}", ask.method, ask.path);
        let request = request(caller, ask)?;
        let exchange = async {
            let response = match self.router.clone().oneshot(request).await {
                Ok(response) => response,
                Err(never) => match never {},
            };
            let (parts, body) = response.into_parts();
            let body = axum::body::to_bytes(body, MAX_BODY).await;
            (parts.status, parts.headers, body)
        };
        let (status, headers, body) =
            tokio::time::timeout(TIMEOUT, exchange).await.map_err(|_| {
                Refused::new(format!(
                    "{label} did not finish within {} s",
                    TIMEOUT.as_secs()
                ))
            })?;
        let body = body.map_err(|_| {
            Refused::new(format!(
                "{label} answers more than {} MiB; download it over HTTP instead",
                MAX_BODY / 1024 / 1024
            ))
        })?;
        if !status.is_success() {
            return Err(refusal(&label, status, &body));
        }
        Ok(Reply {
            kind: content_type(&headers),
            body,
        })
    }

    pub(super) fn operations(&self) -> impl Iterator<Item = Operation<'_>> {
        self.spec["paths"]
            .as_object()
            .into_iter()
            .flatten()
            .flat_map(|(path, item)| {
                METHODS.iter().filter_map(move |method| {
                    let operation = item.get(*method)?;
                    Some(Operation {
                        method: method.to_uppercase(),
                        path,
                        id: operation["operationId"].as_str().unwrap_or_default(),
                        about: about(operation),
                    })
                })
            })
    }

    /// One call: its parameters, body and answer, with the schemas they name.
    pub(super) fn describe(&self, call: &str) -> Option<Value> {
        let (method, path) = call.split_once(' ')?;
        let operation = self.spec["paths"]
            .get(path.trim())?
            .get(method.to_lowercase())?;
        let answers: Vec<Value> = operation["responses"]
            .as_object()?
            .iter()
            .map(|(status, response)| {
                json!({
                    "status": status,
                    "description": response["description"],
                    "schema": schema_of(&response["content"]),
                })
            })
            .collect();
        Some(self.with_schemas(json!({
            "call": call,
            "parameters": operation.get("parameters"),
            "body": schema_of(&operation["requestBody"]["content"]),
            "answers": answers,
        })))
    }

    pub(super) fn schema(&self, name: &str) -> Option<Value> {
        let schema = self.spec["components"]["schemas"].get(name)?;
        Some(self.with_schemas(json!({ "name": name, "schema": schema })))
    }

    /// The schema of a node kind's `data`.
    pub(super) fn node_data(&self, kind: &str) -> Option<Value> {
        self.spec["components"]["schemas"]["NodeBody"]["oneOf"]
            .as_array()?
            .iter()
            .find(|variant| {
                variant["properties"]["kind"]["enum"]
                    .as_array()
                    .is_some_and(|kinds| kinds.iter().any(|named| named == kind))
            })?["properties"]
            .get("data")
            .map(|data| self.with_schemas(data.clone()))
    }

    /// Puts the schemas `root` refers to beside it, nearest first, until they fill the room.
    /// What did not fit is named, to be asked for on its own.
    fn with_schemas(&self, mut root: Value) -> Value {
        let mut found = BTreeMap::new();
        let mut left_out = BTreeSet::new();
        let mut room = MAX_SCHEMA_CHARS;
        let mut next = refs(&root);
        while !next.is_empty() {
            let mut further = BTreeSet::new();
            for name in next {
                if found.contains_key(&name) || left_out.contains(&name) {
                    continue;
                }
                let schema = &self.spec["components"]["schemas"][&name];
                let length = schema.to_string().len();
                if length > room {
                    left_out.insert(name);
                    continue;
                }
                room -= length;
                further.extend(refs(schema));
                found.insert(name, schema.clone());
            }
            next = further;
        }
        if let Some(root) = root.as_object_mut() {
            if !found.is_empty() {
                root.insert("schemas".to_owned(), json!(found));
            }
            if !left_out.is_empty() {
                let refs: Vec<String> = left_out
                    .iter()
                    .map(|name| format!("schema:{name}"))
                    .collect();
                root.insert("describe_for_more".to_owned(), json!(refs));
            }
        }
        root
    }
}

fn request(caller: &Caller, ask: Ask) -> Result<Request, Refused> {
    if !ask.path.starts_with("/api/") {
        return Err(Refused::new(format!(
            "{:?} is not an API path; they start with /api/",
            ask.path
        )));
    }
    let mut uri = ask.path;
    if !ask.query.is_empty() {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        for (name, value) in ask.query.iter().filter(|(_, value)| !value.is_null()) {
            match value {
                Value::String(text) => query.append_pair(name, text),
                other => query.append_pair(name, &other.to_string()),
            };
        }
        uri = format!(
            "{uri}{}{}",
            if uri.contains('?') { '&' } else { '?' },
            query.finish()
        );
    }
    let mut request = Request::builder()
        .method(ask.method)
        .uri(&uri)
        .header(sdrmm_wire::AUTHOR_HEADER, super::MCP_AUTHOR);
    if let Some(host) = &caller.host {
        request = request.header(header::HOST, host);
    }
    let body = match ask.body {
        Some((kind, body)) => {
            request = request.header(header::CONTENT_TYPE, kind);
            Body::from(body)
        }
        None => Body::empty(),
    };
    let mut request = request
        .body(body)
        .map_err(|err| Refused::new(format!("{uri:?} is not a usable path: {err}")))?;
    request.extensions_mut().insert(caller.identity.clone());
    if let Some(peer) = caller.peer {
        request.extensions_mut().insert(peer);
    }
    Ok(request)
}

fn refusal(label: &str, status: StatusCode, body: &[u8]) -> Refused {
    let said = serde_json::from_slice::<sdrmm_wire::ApiError>(body).ok();
    let Some(said) = said else {
        let hint = if status == StatusCode::NOT_FOUND || status == StatusCode::METHOD_NOT_ALLOWED {
            ". Find the call with search, scope api"
        } else {
            ""
        };
        return Refused::new(format!("{label}: {status}{hint}"));
    };
    let detail = said.detail.map(|detail| format!(": {detail}"));
    Refused::new(format!(
        "{label}: {status}: {}{}",
        said.error,
        detail.unwrap_or_default()
    ))
}

fn content_type(headers: &HeaderMap) -> String {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|kind| kind.to_str().ok())
        .and_then(|kind| kind.split(';').next())
        .unwrap_or_default()
        .trim()
        .to_owned()
}

fn answer(
    reply: &Reply,
    pick: Option<&str>,
    offset: usize,
    limit: Option<usize>,
) -> Result<CallToolResult, Refused> {
    if reply.body.is_empty() {
        return Ok(CallToolResult::structured(json!({ "done": true })));
    }
    if reply.kind == "application/json" {
        let value: Value = serde_json::from_slice(&reply.body)
            .map_err(|err| Refused::new(format!("the answer is not JSON: {err}")))?;
        let part = picked(value, pick, offset, limit)?;
        return Ok(CallToolResult::structured(fit(part)));
    }
    let encoded = || STANDARD.encode(&reply.body);
    let content = if reply.kind.starts_with("image/") {
        ContentBlock::image(encoded(), reply.kind.clone())
    } else if reply.kind.starts_with("audio/") {
        ContentBlock::audio(encoded(), reply.kind.clone())
    } else {
        match std::str::from_utf8(&reply.body) {
            Ok(text) => ContentBlock::text(super::clipped(text)),
            Err(_) => ContentBlock::text(format!(
                "{} bytes of {}; download it over HTTP to use it",
                reply.body.len(),
                reply.kind
            )),
        }
    };
    Ok(CallToolResult::success(vec![content]))
}

fn picked(
    value: Value,
    pick: Option<&str>,
    offset: usize,
    limit: Option<usize>,
) -> Result<Value, Refused> {
    let part = match pick {
        None => value,
        Some(pointer) => value
            .pointer(pointer)
            .cloned()
            .ok_or_else(|| Refused::new(format!("nothing at {pointer:?} in the answer")))?,
    };
    Ok(match part {
        Value::Array(items) => {
            let total = items.len();
            let items: Vec<Value> = items
                .into_iter()
                .skip(offset)
                .take(limit.unwrap_or(usize::MAX))
                .collect();
            json!({ "total": total, "offset": offset, "items": items })
        }
        Value::Object(_) => part,
        scalar => json!({ "value": scalar }),
    })
}

fn about(operation: &Value) -> &str {
    operation["summary"]
        .as_str()
        .or_else(|| operation["description"].as_str())
        .or_else(|| {
            let responses = operation["responses"].as_object()?;
            responses
                .iter()
                .find(|(status, _)| status.starts_with('2'))?
                .1["description"]
                .as_str()
        })
        .unwrap_or_default()
}

fn schema_of(content: &Value) -> Option<&Value> {
    content.as_object()?.values().next()?.get("schema")
}

fn refs(value: &Value) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut open = vec![value];
    while let Some(value) = open.pop() {
        match value {
            Value::Object(object) => {
                if let Some(name) = object
                    .get("$ref")
                    .and_then(Value::as_str)
                    .and_then(|target| target.strip_prefix(SCHEMA_REFS))
                {
                    found.insert(name.to_owned());
                }
                open.extend(object.values());
            }
            Value::Array(items) => open.extend(items),
            _ => {}
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use sdrmm_wire::UserRole;

    use super::*;
    use crate::{auth::User, tests::test_router_with_state};

    fn caller(role: UserRole) -> Caller {
        let user = User {
            subject: "u1".to_owned(),
            name: "Ada".to_owned(),
            email: None,
            role,
        };
        Caller {
            identity: Identity::User(Arc::new(user)),
            host: None,
            peer: None,
        }
    }

    #[tokio::test]
    async fn a_call_from_here_has_the_callers_rights_and_no_more() {
        let (_, state) = test_router_with_state();
        let api = Api::new(&state).expect("an api");
        let accounts = async |role| {
            api.json(&caller(role), Method::GET, "/api/accounts", None)
                .await
        };
        let refused = accounts(UserRole::Operator).await.expect_err("refused");
        assert!(refused.text().contains("admin role"), "{}", refused.text());
        assert!(accounts(UserRole::Admin).await.is_ok());
        let outside = api
            .json(&caller(UserRole::Admin), Method::GET, "/mcp", None)
            .await
            .expect_err("no API path");
        assert!(outside.text().contains("/api/"));
    }

    #[test]
    fn a_described_call_brings_the_shapes_it_names() {
        let (_, state) = test_router_with_state();
        let api = Api::new(&state).expect("an api");
        let told = api.describe("POST /api/bookmarks").expect("known");
        assert!(told.to_string().contains("freq_hz"), "{told}");
        assert!(api.describe("POST /api/nope").is_none());
        for kind in sdrmm_wire::NodeKind::ALL {
            let settable = json!(sdrmm_wire::NodeBody::default_for(*kind))
                .get("data")
                .is_some();
            assert_eq!(api.node_data(kind.as_str()).is_some(), settable, "{kind}");
        }
    }
}
