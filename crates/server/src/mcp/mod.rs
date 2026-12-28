use std::sync::{Arc, LazyLock};

use axum::{Router, http::Method, http::request::Parts};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    handler::server::router::tool::ToolRouter,
    model::{
        CallToolResult, ContentBlock, GetPromptRequestParams, GetPromptResponse, GetPromptResult,
        Implementation, IntoContents, ListPromptsResult, PaginatedRequestParams, Prompt,
        PromptMessage, Role, ServerCapabilities, ServerConfig,
    },
    service::RequestContext,
    tool, tool_handler, tool_router,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use sdrmm_wire::{
    ArrayTuneRequest, DeviceSettings, EncoderMessage, NodeAction, NodeBody, TransmitAction,
    TransmitArrayAction,
};
use serde_json::{Value, json};

use self::{
    api::{Api, Caller},
    args::{
        ArrangeArgs, CallArgs, ControlArgs, DescribeArgs, EditArgs, FindSignalsArgs, HistoryAction,
        HistoryArgs, InspectArgs, ListenArgs, LogArgs, OpenArgs, OverviewArgs, ReadArgs,
        ScreenshotArgs, SearchArgs, SpectrumArgs, TransmitArgs, TransmitStep, TuneArgs,
    },
    schema::{Args, input},
};
use crate::{
    AppState, array,
    rest::{self, AppError},
    store::Store,
};

mod api;
mod args;
mod canvas;
mod draw;
mod events;
mod font;
mod guides;
mod layout;
mod look;
mod schema;
mod search;
mod signals;

pub(crate) const MCP_AUTHOR: &str = "mcp";
const MCP_NAME: &str = "MCP";
/// Clients cut an answer near 25000 tokens; one that says what it left out is worth more.
const MAX_ANSWER_CHARS: usize = 60_000;
const MAX_REFS: usize = 10;
const MAX_HISTORY_STEPS: u32 = 20;
const INSTRUCTIONS: &str = "Drives SDRmm, a software radio whose patch is a canvas of nodes and \
    wires. Everyone connected sees what you change. Start with overview. Find anything with \
    search, read its settings and the how-to guides with describe. Build whole patches in one \
    edit_canvas call and leave positions out. Measure with spectrum and find_signals, read \
    decodes with query_log and listen. What has no tool of its own is in read_api and call_api. \
    Frequencies are in Hz.";

static ROUTER: LazyLock<ToolRouter<SdrMcp>> = LazyLock::new(SdrMcp::tool_router);

pub(crate) fn router(state: &AppState) -> Router<AppState> {
    LazyLock::force(&ROUTER);
    let state = state.clone();
    let api = Api::new(&state).map(Arc::new).map_err(|err| {
        tracing::error!(%err, "the API description does not serialize, MCP is off");
        std::io::Error::other(err).to_string()
    });
    let service = StreamableHttpService::new(
        move || {
            Ok(SdrMcp {
                state: state.clone(),
                api: api.clone().map_err(std::io::Error::other)?,
                tool_router: ROUTER.clone(),
            })
        },
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default()
            .with_legacy_session_mode(false)
            .with_json_response(true)
            .disable_allowed_hosts(),
    );
    Router::new().nest_service("/mcp", service)
}

/// A tool that could not do its job. It reaches the model as text it can act on.
#[derive(Debug)]
pub(super) struct Refused(String);

impl Refused {
    fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    fn text(&self) -> &str {
        &self.0
    }
}

impl From<AppError> for Refused {
    fn from(err: AppError) -> Self {
        if !err.is_client_error() {
            tracing::warn!(error = %err.message(), "an MCP tool failed");
        }
        Self(err.message())
    }
}

impl IntoContents for Refused {
    fn into_contents(self) -> Vec<ContentBlock> {
        vec![ContentBlock::text(self.0)]
    }
}

/// Reads `value` as `T`, or says which field is wrong.
fn parse<T: serde::de::DeserializeOwned>(value: &Value) -> Result<T, String> {
    let text = value.to_string();
    let mut reader = serde_json::Deserializer::from_str(&text);
    serde_path_to_error::deserialize(&mut reader).map_err(|err| {
        let path = err.path().to_string();
        let said = err.into_inner().to_string();
        let why = said
            .rsplit_once(" at line ")
            .map_or(said.as_str(), |(why, _)| why);
        if path == "." {
            why.to_owned()
        } else {
            format!("{path}: {why}")
        }
    })
}

type Answer = Result<CallToolResult, Refused>;

#[derive(Clone)]
struct SdrMcp {
    state: AppState,
    api: Arc<Api>,
    tool_router: ToolRouter<Self>,
}

fn structured<T: serde::Serialize>(value: &T) -> Answer {
    let value = serde_json::to_value(value)
        .map_err(|err| Refused::new(format!("the answer does not serialize: {err}")))?;
    Ok(CallToolResult::structured(fit(value)))
}

/// `value`, or an outline of it when it is too long to send.
fn fit(value: Value) -> Value {
    let length = value.to_string().len();
    if length <= MAX_ANSWER_CHARS {
        return value;
    }
    json!({
        "too_long": format!("{length} characters, at most {MAX_ANSWER_CHARS} fit"),
        "narrow_with": "fewer nodes, a smaller limit, or pick, offset and limit in read_api",
        "outline": outline(&value, 2),
    })
}

fn outline(value: &Value, depth: usize) -> Value {
    match value {
        Value::Array(items) => json!(format!("list of {}", items.len())),
        Value::Object(fields) if depth > 0 => fields
            .iter()
            .take(60)
            .map(|(key, field)| (key.clone(), outline(field, depth - 1)))
            .collect(),
        Value::Object(fields) => json!(format!("object of {}", fields.len())),
        Value::String(text) if text.len() > 80 => json!(format!("text of {}", text.len())),
        other => other.clone(),
    }
}

fn clipped(text: &str) -> String {
    if text.len() <= MAX_ANSWER_CHARS {
        return text.to_owned();
    }
    let kept: String = text.chars().take(MAX_ANSWER_CHARS).collect();
    format!("{kept}\n[cut, {} bytes in all]", text.len())
}

fn picture(png: &[u8]) -> ContentBlock {
    ContentBlock::image(STANDARD.encode(png), "image/png")
}

fn caller(parts: &Parts) -> Result<Caller, Refused> {
    Caller::of(parts).ok_or_else(|| Refused::new("this request carries no sign-in"))
}

impl SdrMcp {
    async fn blocking<T: Send + 'static>(
        &self,
        job: impl FnOnce(&AppState) -> Result<T, AppError> + Send + 'static,
    ) -> Result<T, Refused> {
        let state = self.state.clone();
        Ok(tokio::task::spawn_blocking(move || job(&state))
            .await
            .map_err(AppError::from)??)
    }

    async fn act(&self, node: String, action: NodeAction) -> Answer {
        let acted = self
            .blocking(move |state| rest::act(state, &node, action, Some(MCP_AUTHOR)))
            .await?;
        structured(&acted)
    }
}

#[tool_router]
impl SdrMcp {
    #[tool(
        description = "The open workspace at a glance: problems, nodes with their state, \
                       frequency and box [x, y, w, h], wires, overlaps, and the other \
                       workspaces. Start here.",
        input_schema = input::<OverviewArgs>(),
        annotations(title = "Overview", read_only_hint = true, open_world_hint = false)
    )]
    async fn overview(&self, Args(args): Args<OverviewArgs>) -> Answer {
        let args = args?;
        structured(
            &self
                .blocking(move |state| look::overview(state, &args))
                .await?,
        )
    }

    #[tool(
        description = "Everything about some nodes: settings, ports and what is wired to them, \
                       problems, and the live radio with its capabilities, decoder, scan or \
                       array.",
        input_schema = input::<InspectArgs>(),
        annotations(title = "Inspect nodes", read_only_hint = true, open_world_hint = false)
    )]
    async fn inspect(&self, Args(args): Args<InspectArgs>) -> Answer {
        let args = args?;
        let state = self.state.clone();
        let seen = tokio::task::spawn_blocking(move || look::inspect(&state, &args.nodes))
            .await
            .map_err(AppError::from)??;
        structured(&seen)
    }

    #[tool(
        description = "A picture of the canvas layout: every node as a box with its name, every \
                       wire as a line. Nodes on top of each other are red. It shows places, not \
                       live content.",
        input_schema = input::<ScreenshotArgs>(),
        annotations(title = "Screenshot", read_only_hint = true, open_world_hint = false)
    )]
    async fn screenshot(&self, Args(args): Args<ScreenshotArgs>) -> Answer {
        let args = args?;
        let png = self
            .blocking(move |state| {
                let detail = canvas::active(state)?;
                let graph = &detail.snapshot.graph;
                let shown = canvas::members(graph, &args.nodes)?;
                let sizes = state.faces.sizes(detail.info.id, graph);
                draw::canvas(graph, &sizes, &shown).map_err(AppError::bad_request)
            })
            .await?;
        Ok(CallToolResult::success(vec![picture(&png)]))
    }

    #[tool(
        description = "Finds anything by words or by frequency: canvas nodes, node types, \
                       decoders, encoders, radios, recordings, bookmarks, bands, satellites, \
                       examples, guides and API calls. A device hit carries the device object a \
                       device node takes.",
        input_schema = input::<SearchArgs>(),
        annotations(title = "Search", read_only_hint = true)
    )]
    async fn search(
        &self,
        Args(args): Args<SearchArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let caller = caller(request_parts(&context)?)?;
        structured(&search::search(&self.state, (&self.api, &caller), &args?).await?)
    }

    #[tool(
        description = "The full story behind refs from search: settings and ports of a node \
                       type, settings of a decoder or encoder, the shape of an API call, or a \
                       how-to guide.",
        input_schema = input::<DescribeArgs>(),
        annotations(title = "Describe", read_only_hint = true, open_world_hint = false)
    )]
    async fn describe(&self, Args(args): Args<DescribeArgs>) -> Answer {
        let refs = args?.refs;
        if refs.is_empty() || refs.len() > MAX_REFS {
            return Err(Refused::new(format!("name 1 to {MAX_REFS} refs")));
        }
        let mut found = serde_json::Map::new();
        for reference in refs {
            let view = search::describe(&self.state, &self.api, &reference)?;
            found.insert(reference, view);
        }
        structured(&found)
    }

    #[tool(
        description = "Builds and changes the patch: add, set, remove, connect and disconnect \
                       in one go, all or nothing, one undo step. New nodes land beside what \
                       they are wired to and never on top of another. Radios open and decoders \
                       start at once. \"guide:build\" in describe has an example.",
        input_schema = input::<EditArgs>(),
        annotations(title = "Edit canvas", destructive_hint = true, open_world_hint = false)
    )]
    async fn edit_canvas(&self, Args(args): Args<EditArgs>) -> Answer {
        let args = args?;
        let mut edited = self
            .blocking(move |state| canvas::edit(state, args))
            .await?;
        if edited.dry_run {
            return structured(&edited);
        }
        rest::resolve_now(self.state.clone()).await?;
        let placed = edited.placed.clone();
        if let Some(moved) = canvas::settle(&self.state, edited.workspace, placed).await? {
            edited.undo_steps += 1;
            for at in moved {
                if let Some(held) = edited.placed.iter_mut().find(|held| held.node == at.node) {
                    *held = at;
                }
            }
        }
        edited.problems = self.state.problems.all();
        structured(&edited)
    }

    #[tool(
        description = "Tidies the canvas: lays nodes out left to right along their wires with \
                       no overlaps. Moves nodes the user placed too, so name nodes unless they \
                       asked for all.",
        input_schema = input::<ArrangeArgs>(),
        annotations(
            title = "Arrange",
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn arrange(&self, Args(args): Args<ArrangeArgs>) -> Answer {
        let args = args?;
        let mut arranged = self
            .blocking(move |state| canvas::arrange(state, &args))
            .await?;
        rest::resolve_now(self.state.clone()).await?;
        let placed = arranged.placed.clone();
        if let Some(moved) = canvas::settle(&self.state, arranged.workspace, placed).await? {
            arranged.undo_steps += 1;
            for at in moved {
                if let Some(held) = arranged.placed.iter_mut().find(|held| held.node == at.node) {
                    *held = at;
                }
            }
        }
        structured(&arranged)
    }

    #[tool(
        description = "Undoes or redoes your own changes to the open workspace. Others' changes \
                       stay.",
        input_schema = input::<HistoryArgs>(),
        annotations(title = "Undo or redo", destructive_hint = true, open_world_hint = false)
    )]
    async fn history(&self, Args(args): Args<HistoryArgs>) -> Answer {
        let args = args?;
        let id = self
            .blocking(|state| Ok(canvas::active(state)?.info.id))
            .await?;
        let step: rest::HistoryStep = match args.action {
            HistoryAction::Undo => Store::undo_workspace,
            HistoryAction::Redo => Store::redo_workspace,
        };
        let mut done = 0;
        let mut left = None;
        for _ in 0..args.steps.unwrap_or(1).clamp(1, MAX_HISTORY_STEPS) {
            let author = Some(MCP_AUTHOR.to_owned());
            match rest::step_history(self.state.clone(), id, author, step).await {
                Ok(detail) => {
                    done += 1;
                    left = Some(detail.0.history);
                }
                Err(err) if done == 0 => return Err(err.into()),
                Err(_) => break,
            }
        }
        structured(&json!({ "steps": done, "history": left }))
    }

    #[tool(
        description = "Opens a workspace for everyone: a stored one, a new empty one or an \
                       example. The radios of the one before close.",
        input_schema = input::<OpenArgs>(),
        annotations(title = "Open workspace", destructive_hint = true, open_world_hint = false)
    )]
    async fn open_workspace(
        &self,
        Args(args): Args<OpenArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let caller = caller(request_parts(&context)?)?;
        let created = |answer: Value| {
            answer["id"]
                .as_i64()
                .ok_or_else(|| Refused::new("the new workspace has no id"))
        };
        let id = match args? {
            OpenArgs {
                id: Some(id),
                create: None,
                example: None,
            } => id,
            OpenArgs {
                id: None,
                create: Some(name),
                example: None,
            } => {
                let body = Some(json!({ "name": name }));
                let path = "/api/workspaces";
                created(self.api.json(&caller, Method::POST, path, body).await?)?
            }
            OpenArgs {
                id: None,
                create: None,
                example: Some(example),
            } => {
                let path = format!("/api/examples/{example}/import");
                created(self.api.json(&caller, Method::POST, &path, None).await?)?
            }
            _ => return Err(Refused::new("give exactly one of id, create and example")),
        };
        let switched = self
            .blocking(move |state| {
                let _serialized = rest::lock_gate(&state.apply_gate);
                rest::switch(state, id, Some(MCP_NAME.to_owned()))
            })
            .await?;
        let report = switched.settle(self.state.clone()).await?;
        structured(&json!({ "workspace": id, "report": report }))
    }

    #[tool(
        description = "Tunes a node and changes its live settings: a radio's frequency, sample \
                       rate and gain, an array, or a channel's frequency, squelch and decoder \
                       settings. A channel without a radio keeps them for later.",
        input_schema = input::<TuneArgs>(),
        annotations(title = "Tune", destructive_hint = false, idempotent_hint = true)
    )]
    async fn tune(&self, Args(args): Args<TuneArgs>) -> Answer {
        let args = args?;
        structured(&self.blocking(move |state| tune(state, args)).await?)
    }

    #[tool(
        description = "Runs a node's action: start, stop or skip a scan, hunt a signal, play a \
                       recording back, export IQ, change a channel's decoder. Recording is a \
                       setting instead: edit_canvas set, data {\"recording\": true}.",
        input_schema = input::<ControlArgs>(),
        annotations(title = "Control", destructive_hint = false)
    )]
    async fn control(&self, Args(args): Args<ControlArgs>) -> Answer {
        let args = args?;
        if ["transmit", "transmit_array", "send"].contains(&args.action.as_str()) {
            return Err(Refused::new("use transmit to put something on the air"));
        }
        let mut asked = json!({ "action": args.action });
        if !args.with.is_null() {
            asked["with"] = args.with;
        }
        let action: NodeAction =
            parse(&asked).map_err(|err| Refused::new(format!("unusable action: {err}")))?;
        self.act(args.node, action).await
    }

    #[tool(
        description = "Puts something on the air: arm or disarm a transmitter, send an \
                       encoder's message, calibrate a transmit array. Radiates for real. \
                       \"guide:transmit\" in describe has the steps.",
        input_schema = input::<TransmitArgs>(),
        annotations(title = "Transmit", destructive_hint = true, open_world_hint = true)
    )]
    async fn transmit(&self, Args(args): Args<TransmitArgs>) -> Answer {
        let args = args?;
        let action = match args.step {
            TransmitStep::Arm => NodeAction::Transmit(TransmitAction::Arm),
            TransmitStep::Disarm => NodeAction::Transmit(TransmitAction::Disarm),
            TransmitStep::CalibrateArray => {
                NodeAction::TransmitArray(TransmitArrayAction::Calibrate)
            }
            TransmitStep::Send if args.message.is_null() => {
                return Err(Refused::new("send needs a message"));
            }
            TransmitStep::Send => NodeAction::Send(EncoderMessage {
                message: args.message,
            }),
        };
        self.act(args.node, action).await
    }

    #[tool(
        description = "What a radio hears now: noise floor, occupied share and every signal \
                       with frequency, width and level, averaged over a while. A channel node \
                       shows its own slice. Optional levels and picture.",
        input_schema = input::<SpectrumArgs>(),
        annotations(title = "Spectrum", read_only_hint = true)
    )]
    async fn spectrum(&self, Args(args): Args<SpectrumArgs>) -> Answer {
        let args = args?;
        let (reading, sweep) = signals::spectrum(&self.state, &args).await?;
        let mut answer = structured(&reading)?;
        if args.image {
            let png = draw::spectrum(&sweep, reading.floor_db).map_err(Refused::new)?;
            answer.content.push(picture(&png));
        }
        Ok(answer)
    }

    #[tool(
        description = "Sweeps a radio over any range and lists the signals there with width, \
                       level, band plan name, likely decoder and bookmark. Decoders on that \
                       radio go quiet meanwhile; it goes back to its frequency after.",
        input_schema = input::<FindSignalsArgs>(),
        annotations(title = "Find signals", destructive_hint = false)
    )]
    async fn find_signals(&self, Args(args): Args<FindSignalsArgs>) -> Answer {
        structured(&signals::find(&self.state, args?).await?)
    }

    #[tool(
        description = "Searches the decodes that Decoder log, Export and Propagation nodes \
                       kept, newest first, by text, kind, node and time, or counts them per \
                       frequency or station.",
        input_schema = input::<LogArgs>(),
        annotations(title = "Query log", read_only_hint = true, open_world_hint = false)
    )]
    async fn query_log(&self, Args(args): Args<LogArgs>) -> Answer {
        let args = args?;
        let state = self.state.clone();
        let found = tokio::task::spawn_blocking(move || events::log(&state, &args))
            .await
            .map_err(AppError::from)??;
        structured(&found)
    }

    #[tool(
        description = "Waits for live decodes and returns them, logged or not. Use it to check \
                       that a decoder works.",
        input_schema = input::<ListenArgs>(),
        annotations(title = "Listen", read_only_hint = true)
    )]
    async fn listen(&self, Args(args): Args<ListenArgs>) -> Answer {
        structured(&events::listen(&self.state, &args?).await)
    }

    #[tool(
        description = "Reads any GET call of the REST API: recordings, call audio, pictures, \
                       surveys, satellites, presets, diagnostics. Pictures and audio come back \
                       as such. search, scope api, lists the calls.",
        input_schema = input::<ReadArgs>(),
        annotations(title = "Read API", read_only_hint = true)
    )]
    async fn read_api(
        &self,
        Args(args): Args<ReadArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let caller = caller(request_parts(&context)?)?;
        self.api.read(&caller, args?).await
    }

    #[tool(
        description = "Makes any POST, PUT, PATCH or DELETE call of the REST API, with your \
                       sign-in's rights: bookmarks, presets, recordings, workspaces, handheld \
                       radio programming, bench tools, accounts. Look the call up with search \
                       and describe first. Deletes are final.",
        input_schema = input::<CallArgs>(),
        annotations(title = "Call API", destructive_hint = true)
    )]
    async fn call_api(
        &self,
        Args(args): Args<CallArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let caller = caller(request_parts(&context)?)?;
        self.api.call(&caller, args?).await
    }
}

fn request_parts(context: &RequestContext<RoleServer>) -> Result<&Parts, Refused> {
    context
        .extensions
        .get::<Parts>()
        .ok_or_else(|| Refused::new("this call came without an HTTP request"))
}

fn tune(state: &AppState, args: TuneArgs) -> Result<Value, AppError> {
    let graph = canvas::active(state)?.snapshot.graph;
    let node = graph
        .node(&args.node)
        .ok_or_else(|| canvas::unknown(&graph, &args.node))?;
    if args.freq_hz.is_none() && args.settings.is_empty() {
        return Err(AppError::bad_request("give freq_hz or settings"));
    }
    match &node.body {
        NodeBody::Channel(_) => tune_channel(state, args),
        NodeBody::Array(_) => {
            let (request, ignored) = canvas::merged(
                &ArrayTuneRequest::default(),
                &centered(args.settings, args.freq_hz),
            )?;
            array::tune(state, &args.node, request, Some(MCP_AUTHOR))?;
            let status = state
                .engine
                .array_statuses()
                .into_iter()
                .find(|status| status.node == args.node);
            Ok(json!({ "array": status, "ignored": ignored }))
        }
        body if body.opens_device() => {
            let (settings, ignored) = canvas::merged(
                &DeviceSettings::default(),
                &centered(args.settings, args.freq_hz),
            )?;
            let set = rest::set_device(state, &args.node, settings, Some(MCP_AUTHOR))?;
            let live = state.engine.snapshot();
            let radio = live.device_sets.iter().find(|held| held.id == set);
            Ok(json!({
                "radio": radio.map(|radio| &radio.settings),
                "error": radio.and_then(|radio| radio.error.as_ref()),
                "ignored": ignored,
            }))
        }
        _ => {
            let Some(freq_hz) = args.freq_hz.filter(|_| args.settings.is_empty()) else {
                return Err(AppError::bad_request(
                    "this node only takes freq_hz here; change its settings with edit_canvas set",
                ));
            };
            let acted = rest::act(
                state,
                &args.node,
                NodeAction::Tune { freq_hz },
                Some(MCP_AUTHOR),
            )?;
            Ok(json!(acted))
        }
    }
}

fn centered(mut settings: args::Object, freq_hz: Option<f64>) -> Value {
    if let Some(freq_hz) = freq_hz {
        settings.insert("center_hz".to_owned(), json!(freq_hz));
    }
    Value::Object(settings)
}

fn tune_channel(state: &AppState, args: TuneArgs) -> Result<Value, AppError> {
    let held = rest::channel_settings(state, &args.node)?;
    let (settings, ignored) = canvas::channel_settings(&held, args.settings, args.freq_hz)?;
    let live = rest::set_channel(state, &args.node, settings, Some(&held), Some(MCP_AUTHOR))?;
    let snapshot = state.engine.snapshot();
    let miss = snapshot
        .device_sets
        .iter()
        .flat_map(|set| &set.channels)
        .find(|channel| channel.node.as_deref() == Some(args.node.as_str()))
        .and_then(|channel| channel.out_of_band.as_ref());
    Ok(json!({
        "live": live,
        "channel": rest::channel_settings(state, &args.node)?,
        "out_of_band": miss,
        "ignored": ignored,
    }))
}

#[tool_handler(router = self.tool_router)]
#[expect(
    clippy::unused_async_trait_impl,
    reason = "tool_handler generates the async fns"
)]
impl ServerHandler for SdrMcp {
    fn get_info(&self) -> ServerConfig {
        let capabilities = ServerCapabilities::builder()
            .enable_tools()
            .enable_prompts()
            .build();
        ServerConfig::new(capabilities)
            .with_server_info(Implementation::new("SDRmm", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, ErrorData> {
        let prompts = guides::GUIDES
            .iter()
            .map(|guide| Prompt::new(guide.id, Some(guide.about), None).with_title(guide.title))
            .collect();
        Ok(ListPromptsResult::with_all_items(prompts))
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, ErrorData> {
        let guide = guides::guide(&request.name).ok_or_else(|| {
            ErrorData::invalid_params(format!("no prompt {:?}", request.name), None)
        })?;
        let message = PromptMessage::new_text(Role::User, guide.text);
        Ok(GetPromptResult::new(vec![message])
            .with_description(guide.about)
            .into())
    }
}

#[cfg(test)]
mod tests;
