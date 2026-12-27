use std::{
    collections::{HashMap, hash_map::Entry},
    sync::{Arc, OnceLock},
    time::Duration,
};

use axum::body::Bytes;
use futures::FutureExt;
use reqwest::{Client, Response, Url, multipart};
use rumqttc::{
    AsyncClient, AsyncClientBuilder, ConnectReturnCode, ConnectionError, Event, EventLoop,
    MqttOptions, Outgoing, PublishOptions, Transport,
};
use sdrmm_engine::Engine;
use sdrmm_recorder::{AUDIO_SUFFIX, audio_stem, save_unique};
use sdrmm_wire::{
    DecodedRecord, EVENTS_PORT, EventOutputTarget, NodeBody, StateScope, WebhookFormat,
    present::Presentation,
};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{
    broadcast::{Receiver, error::RecvError},
    mpsc, watch,
};

use crate::{
    NativeShell, Store,
    calls::Calls,
    decoded::Decoded,
    resolved::Resolved,
    supervise::{self, Ended, Owned},
};
use login::Login;

pub(crate) mod adif;
pub(crate) mod csv;
mod feed;
mod file;
mod influx;
mod layout;
mod login;
mod postgres;
mod status;
pub(crate) mod text;
mod tunnel;

pub(crate) const PART: &str = "event outputs";
const DELIVERY_QUEUE: usize = 64;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_ERROR_BODY: usize = 1_024;
const MAX_MESSAGE_CHARS: usize = 1_900;
const MAX_DELIVERY_ATTEMPTS: u32 = 4;
/// With the first delay doubling each time, half a minute: a restarting database or broker.
const MAX_OUTAGE_ATTEMPTS: u32 = 6;
const FIRST_OUTAGE_DELAY: Duration = Duration::from_secs(1);
/// How long an event for a destination its output no longer has may still take, so events for the
/// new one do not wait out the old one's retries.
const REPLACED_GRACE: Duration = Duration::from_secs(3);
const DEFAULT_RETRY_DELAY: Duration = Duration::from_secs(5);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(60);
const MATRIX_HTML_FORMAT: &str = "org.matrix.custom.html";
const MQTT_CAPACITY: usize = 8;
const MQTT_KEEP_ALIVE_SECS: u16 = 30;
const MQTT_DISCONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const MQTT_CLIENT_ID_LEN: usize = 23;
const MQTT_PORT: u16 = 1_883;
const MQTTS_PORT: u16 = 8_883;

#[derive(Clone)]
struct Binding {
    node: String,
    target: EventOutputTarget,
    message: String,
    login: Result<Arc<Login>, String>,
}

#[cfg(test)]
impl Binding {
    fn plain(node: &str, target: EventOutputTarget) -> Self {
        Self {
            node: node.to_owned(),
            target,
            message: String::new(),
            login: Ok(Arc::new(Login::None)),
        }
    }
}

#[derive(Default)]
struct Routing {
    bindings: Vec<Binding>,
}

struct Delivery {
    node: String,
    target: EventOutputTarget,
    login: Result<Arc<Login>, String>,
    event: String,
    message: OutputMessage,
}

/// Where an output delivers to now and how it signs in there.
#[derive(Clone, PartialEq)]
struct Destination {
    target: EventOutputTarget,
    login: Result<Arc<Login>, String>,
}

impl Destination {
    fn of(delivery: &Delivery) -> Self {
        Self {
            target: delivery.target.clone(),
            login: delivery.login.clone(),
        }
    }

    fn serves(&self, delivery: &Delivery) -> bool {
        self.target == delivery.target && self.login == delivery.login
    }
}

struct OutputMessage {
    body: String,
    html: Option<String>,
    payload: serde_json::Value,
    transaction: String,
    audio: Option<OutputAudio>,
    audio_error: Option<String>,
    facts: EventFacts,
    /// The body follows the operator's layout rather than the usual one.
    laid_out: bool,
}

struct EventFacts {
    at: String,
    kind: String,
    device_set: u32,
    channel: u32,
    freq_hz: f64,
    station: Option<String>,
    summary: String,
    record: serde_json::Value,
}

#[derive(Debug)]
enum DeliveryError {
    RateLimited(Duration),
    /// The other end could not be reached or could not answer now.
    Transient(String),
    Failed(String),
}

impl DeliveryError {
    /// How long to wait after `attempt` attempts, None when another is not worth it.
    fn retry_in(&self, attempt: u32, first: Duration) -> Option<Duration> {
        match self {
            Self::RateLimited(wait) => (attempt < MAX_DELIVERY_ATTEMPTS).then_some(*wait),
            Self::Transient(_) => (attempt < MAX_OUTAGE_ATTEMPTS)
                .then(|| first.saturating_mul(2_u32.saturating_pow(attempt.saturating_sub(1)))),
            Self::Failed(_) => None,
        }
    }
}

impl std::fmt::Display for DeliveryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RateLimited(wait) => write!(f, "rate limited for {} ms", wait.as_millis()),
            Self::Transient(message) | Self::Failed(message) => f.write_str(message),
        }
    }
}

struct OutputAudio {
    bytes: Bytes,
    stem: String,
    duration_ms: u64,
}

impl OutputAudio {
    fn filename(&self) -> String {
        format!("{}{AUDIO_SUFFIX}", self.stem)
    }
}

pub(crate) async fn run(
    decoded: Receiver<Decoded>,
    engine: std::sync::Weak<Engine>,
    mut patch: watch::Receiver<Arc<Resolved>>,
    calls: Arc<Calls>,
    shell: Option<Arc<dyn NativeShell>>,
    store: Arc<Store>,
) {
    let mut secret_changes = store.subscribe_secrets();
    let mut account_changes = store.subscribe_accounts();
    let mut decoded = decoded;
    let client = match Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
    {
        Ok(client) => client,
        Err(error) => {
            tracing::error!(%error, "could not build the event output HTTP client");
            return;
        }
    };
    let statuses = status::Statuses::default();
    let senders = Senders {
        client,
        engine: engine.clone(),
        shell,
        first_retry: FIRST_OUTAGE_DELAY,
    };
    let mut workers = Workers::default();
    let mut routing = routing_of(&patch.borrow_and_update());
    let mut tunnels = tunnel::Outputs::new(statuses.clone());
    let mut feeds = feed::Outputs::default();
    configure(&routing, &mut workers, &mut tunnels, &mut feeds, &statuses);
    sign_in(&store, &mut routing.bindings, &statuses, &workers).await;
    let mut status_tick = tokio::time::interval(Duration::from_secs(1));
    let mut decoded_open = true;
    let mut decoded_sequence = 0_u64;
    loop {
        tokio::select! {
            _ = status_tick.tick() => {
                feeds.retry();
                if let Some(engine) = engine.upgrade() {
                    feeds.publish_status(&engine);
                    statuses.publish(&engine);
                }
            },
            changed = patch.changed() => match changed {
                Ok(()) => {
                    routing = routing_of(&patch.borrow_and_update());
                    configure(&routing, &mut workers, &mut tunnels, &mut feeds, &statuses);
                    sign_in(&store, &mut routing.bindings, &statuses, &workers).await;
                }
                Err(_) => break,
            },
            Ok(()) = secret_changes.changed() => {
                sign_in(&store, &mut routing.bindings, &statuses, &workers).await;
            },
            Ok(()) = account_changes.changed() => {
                sign_in(&store, &mut routing.bindings, &statuses, &workers).await;
            },
            record = decoded.recv(), if decoded_open => match record {
                Ok(Decoded::Record(routed)) => {
                    tunnels.push(&routing.bindings, &routed.record);
                    feeds.push(&routed.record);
                    decoded_sequence = decoded_sequence.wrapping_add(1);
                    for delivery in decoded_deliveries(&routing, &routed.record, decoded_sequence, &calls) {
                        workers.enqueue(&senders, &statuses, delivery);
                    }
                }
                Ok(Decoded::Lost(count)) | Err(RecvError::Lagged(count)) => {
                    tracing::error!(count, "event output missed decoded events");
                    feeds.lost(count);
                    statuses.lost(count);
                }
                Ok(Decoded::End) => break,
                Err(RecvError::Closed) => decoded_open = false,
            },
        }
    }
    workers.stop().await;
}

/// Each output delivers through a queue and worker of its own, so one that is slow or rate
/// limited fills and drops only its own events.
#[derive(Default)]
struct Workers {
    running: HashMap<String, Worker>,
}

struct Worker {
    deliveries: mpsc::Sender<Delivery>,
    destination: watch::Sender<Destination>,
    task: Owned<()>,
}

impl Workers {
    /// Ends the workers of outputs that are gone, with what they still hold.
    fn configure(&mut self, bindings: &[Binding]) {
        self.running
            .retain(|node, _| bindings.iter().any(|binding| binding.node == *node));
    }

    /// Tells each worker where its output delivers to now.
    fn redirect(&self, bindings: &[Binding]) {
        for binding in bindings {
            let Some(worker) = self.running.get(&binding.node) else {
                continue;
            };
            let now = Destination {
                target: binding.target.clone(),
                login: binding.login.clone(),
            };
            worker.destination.send_if_modified(|held| {
                let changed = *held != now;
                *held = now;
                changed
            });
        }
    }

    fn enqueue(&mut self, senders: &Senders, statuses: &status::Statuses, delivery: Delivery) {
        let worker = self
            .running
            .entry(delivery.node.clone())
            .or_insert_with(|| spawn_worker(senders, statuses, &delivery));
        if let Some(ended) = (&mut worker.task).now_or_never() {
            worker_ended(&delivery.node, ended, statuses);
            *worker = spawn_worker(senders, statuses, &delivery);
        }
        enqueue(&worker.deliveries, statuses, delivery);
    }

    async fn stop(self) {
        for Worker {
            deliveries, task, ..
        } in self.running.into_values()
        {
            drop(deliveries);
            let _ = task.await;
        }
    }
}

fn spawn_worker(senders: &Senders, statuses: &status::Statuses, first: &Delivery) -> Worker {
    let (deliveries, receiver) = mpsc::channel(DELIVERY_QUEUE);
    let (destination, now) = watch::channel(Destination::of(first));
    let task = supervise::spawn(
        "event output delivery",
        deliver_all(senders.clone(), receiver, now, statuses.clone()),
    );
    Worker {
        deliveries,
        destination,
        task,
    }
}

/// A worker only ends on its own when something escaped the per-batch guard. Its output hears
/// why, and its next event starts a fresh worker.
fn worker_ended(node: &str, ended: Result<(), Ended>, statuses: &status::Statuses) {
    let reason = match ended {
        Ok(()) => "Delivery worker stopped, restarted".to_owned(),
        Err(error) => format!("Delivery worker failed, restarted: {error}"),
    };
    tracing::error!(output = %node, %reason, "event output delivery worker ended");
    statuses.failed(node, 0, reason);
}

fn configure(
    routing: &Routing,
    workers: &mut Workers,
    tunnels: &mut tunnel::Outputs,
    feeds: &mut feed::Outputs,
    statuses: &status::Statuses,
) {
    statuses.configure(&routing.bindings);
    workers.configure(&routing.bindings);
    tunnels.configure(&routing.bindings);
    feeds.configure(&routing.bindings);
}

/// Reads each output's account again and tells the workers what became of their destination.
async fn sign_in(
    store: &Arc<Store>,
    bindings: &mut [Binding],
    statuses: &status::Statuses,
    workers: &Workers,
) {
    resolve_logins(store, bindings, statuses).await;
    workers.redirect(bindings);
}

/// Reads each output's account again. One that cannot sign in says why before an event finds
/// out, and its deliveries fail with that reason.
async fn resolve_logins(store: &Arc<Store>, bindings: &mut [Binding], statuses: &status::Statuses) {
    for binding in bindings {
        binding.login = login::resolve(store, &binding.target).await.map(Arc::new);
        statuses.unresolved(&binding.node, binding.login.as_ref().err().cloned());
    }
}

fn enqueue(delivery_tx: &mpsc::Sender<Delivery>, statuses: &status::Statuses, delivery: Delivery) {
    let (delivery, reason) = match delivery_tx.try_send(delivery) {
        Ok(()) => return,
        Err(mpsc::error::TrySendError::Full(delivery)) => (delivery, "Delivery queue full"),
        Err(mpsc::error::TrySendError::Closed(delivery)) => (delivery, "Delivery worker stopped"),
    };
    tracing::error!(output = %delivery.node, event = %delivery.event, reason, "event output dropped an event");
    statuses.failed(&delivery.node, 1, reason.to_owned());
}

fn decoded_deliveries(
    routing: &Routing,
    record: &DecodedRecord,
    sequence: u64,
    calls: &Calls,
) -> Vec<Delivery> {
    routing
        .bindings
        .iter()
        .filter(|binding| {
            !matches!(
                binding.target,
                EventOutputTarget::Tunnel { .. } | EventOutputTarget::Feed { .. }
            )
        })
        .filter(|binding| record.sinks.contains(&binding.node))
        .map(|binding| {
            let view = view_of(record);
            let clip = clip_of(binding, record, &view, calls);
            Delivery {
                node: binding.node.clone(),
                target: binding.target.clone(),
                login: binding.login.clone(),
                event: event_label(record, &view),
                message: decoded_message(
                    &binding.node,
                    record,
                    sequence,
                    view,
                    clip,
                    &binding.message,
                ),
            }
        })
        .filter(recordable)
        .collect()
}

fn view_of(record: &DecodedRecord) -> Presentation {
    record
        .view
        .clone()
        .unwrap_or_else(|| record.event.present())
}

fn event_label(record: &DecodedRecord, view: &Presentation) -> String {
    let kind = record.event.kind();
    match (&view.clip, &view.entity) {
        (Some(clip), _) => format!("{kind} {}", clip.url),
        (None, Some(entity)) => format!("{kind} {entity} at {}", record.at),
        (None, None) => format!("{kind} decode at {}", record.at),
    }
}

fn recordable(delivery: &Delivery) -> bool {
    let message = &delivery.message;
    !matches!(delivery.target, EventOutputTarget::Recordings)
        || message.audio.is_some()
        || message.audio_error.is_some()
}

fn clip_of(
    binding: &Binding,
    record: &DecodedRecord,
    view: &Presentation,
    calls: &Calls,
) -> Option<OutputAudio> {
    if !binding.target.keeps_clips() {
        return None;
    }
    let bytes = calls.event_audio(view.clip.as_ref()?)?;
    Some(OutputAudio {
        bytes,
        stem: clip_stem(record, view),
        duration_ms: view.duration_ms.unwrap_or_default(),
    })
}

fn started(at: &str) -> jiff::Timestamp {
    at.parse().unwrap_or(jiff::Timestamp::UNIX_EPOCH)
}

fn clip_stem(record: &DecodedRecord, view: &Presentation) -> String {
    let name = view.clip_name.clone().unwrap_or_default();
    let at = name.started_at.as_deref().unwrap_or(&record.at);
    let mut stem = audio_stem(
        started(at),
        &name.mode,
        name.freq_hz.unwrap_or(record.freq_hz),
    );
    if let Some(tag) = &name.tag {
        stem.push('_');
        stem.push_str(tag);
    }
    stem
}

fn routing_of(resolved: &Resolved) -> Routing {
    let bindings = resolved
        .graph
        .nodes
        .iter()
        .filter_map(|node| {
            let NodeBody::EventOutput(settings) = &node.body else {
                return None;
            };
            let connected = !resolved.patch.feeds(&node.id, EVENTS_PORT).is_empty();
            (settings.target.configured()
                && (!matches!(settings.target, EventOutputTarget::Feed { .. }) || connected))
                .then(|| Binding {
                    node: node.id.clone(),
                    target: settings.target.clone(),
                    message: if settings.target.takes_message() {
                        settings.message.clone()
                    } else {
                        String::new()
                    },
                    login: Ok(Arc::new(Login::None)),
                })
        })
        .collect();
    Routing { bindings }
}

#[derive(Clone)]
struct Senders {
    client: Client,
    engine: std::sync::Weak<Engine>,
    shell: Option<Arc<dyn NativeShell>>,
    first_retry: Duration,
}

async fn deliver_all(
    senders: Senders,
    mut deliveries: mpsc::Receiver<Delivery>,
    mut destination: watch::Receiver<Destination>,
    statuses: status::Statuses,
) {
    let mut given_up: Option<Destination> = None;
    let mut databases = postgres::Connections::default();
    let mut brokers = MqttSessions::default();
    let mut pending = Vec::with_capacity(DELIVERY_QUEUE);
    while deliveries.recv_many(&mut pending, DELIVERY_QUEUE).await > 0 {
        for batch in pending.chunk_by(same_batch) {
            let outputs = Outputs {
                client: &senders.client,
                databases: &mut databases,
                brokers: &mut brokers,
                engine: &senders.engine,
                shell: senders.shell.as_ref(),
                first_retry: senders.first_retry,
                statuses: &statuses,
            };
            let Some(first) = batch.first() else {
                continue;
            };
            let replaced = !destination.borrow().serves(first);
            let outcome = if replaced && given_up.as_ref().is_some_and(|old| old.serves(first)) {
                Err(replaced_first())
            } else {
                let delivery = Box::pin(guarded(deliver_with_retries(outputs, batch)));
                until_replaced(delivery, first, &mut destination).await
            };
            match outcome {
                Ok(()) => statuses.delivered(&first.node, batch.len()),
                Err(error) => {
                    statuses.failed(&first.node, batch.len(), error.to_string());
                    given_up = Some(Destination::of(first));
                }
            }
        }
        pending.clear();
    }
    brokers.close().await;
}

/// Runs `delivery` of `event`, giving up shortly after its output got another destination.
async fn until_replaced(
    delivery: impl std::future::Future<Output = Result<(), DeliveryError>>,
    event: &Delivery,
    destination: &mut watch::Receiver<Destination>,
) -> Result<(), DeliveryError> {
    let replaced = async {
        let gone = destination
            .wait_for(|now| !now.serves(event))
            .await
            .is_err();
        if gone {
            std::future::pending::<()>().await;
        }
        tokio::time::sleep(REPLACED_GRACE).await;
    };
    tokio::select! {
        outcome = delivery => outcome,
        () = replaced => {
            tracing::error!(output = %event.node, event = %event.event, "event output changed before it delivered");
            Err(replaced_first())
        }
    }
}

fn replaced_first() -> DeliveryError {
    DeliveryError::Failed("Output changed before it delivered".to_owned())
}

/// A panic while delivering one batch fails that batch and leaves the worker serving the rest.
async fn guarded(
    delivery: impl std::future::Future<Output = Result<(), DeliveryError>>,
) -> Result<(), DeliveryError> {
    supervise::catch(delivery).await.unwrap_or_else(|panicked| {
        Err(DeliveryError::Failed(format!(
            "Delivery crashed: {panicked}"
        )))
    })
}

fn same_batch(first: &Delivery, next: &Delivery) -> bool {
    matches!(
        first.target,
        EventOutputTarget::Postgres { .. }
            | EventOutputTarget::Influx { .. }
            | EventOutputTarget::Csv { .. }
            | EventOutputTarget::Text { .. }
    ) && first.node == next.node
        && first.target == next.target
        && first.login == next.login
}

fn batch_name(batch: &[Delivery]) -> String {
    match batch {
        [delivery] => delivery.event.clone(),
        _ => format!("{} events", batch.len()),
    }
}

struct Outputs<'a> {
    client: &'a Client,
    databases: &'a mut postgres::Connections,
    brokers: &'a mut MqttSessions,
    engine: &'a std::sync::Weak<Engine>,
    shell: Option<&'a Arc<dyn NativeShell>>,
    first_retry: Duration,
    statuses: &'a status::Statuses,
}

async fn deliver_with_retries(
    mut outputs: Outputs<'_>,
    batch: &[Delivery],
) -> Result<(), DeliveryError> {
    let Some(first) = batch.first() else {
        return Ok(());
    };
    let mut attempt = 1;
    loop {
        let error = match deliver(&mut outputs, batch).await {
            Ok(()) => {
                tracing::info!(
                    output = %first.node,
                    event = %batch_name(batch),
                    "event output delivered"
                );
                return Ok(());
            }
            Err(error) => error,
        };
        let Some(wait) = error.retry_in(attempt, outputs.first_retry) else {
            tracing::error!(
                output = %first.node,
                event = %batch_name(batch),
                %error,
                "event output delivery failed"
            );
            return Err(error);
        };
        tracing::warn!(
            output = %first.node,
            event = %batch_name(batch),
            %error,
            wait_ms = wait.as_millis(),
            "event output held up, waiting before the next attempt"
        );
        outputs.statuses.failed(&first.node, 0, error.to_string());
        tokio::time::sleep(wait).await;
        attempt += 1;
    }
}

/// A request that got no answer. Only one that could never be sent, or an answer that makes no
/// sense, is not worth another try. The error leaves out the URL, which can hold a credential.
fn unanswered(what: &str, error: reqwest::Error) -> DeliveryError {
    let permanent = error.is_builder() || error.is_decode();
    let message = format!("{what}: {}", error.without_url());
    if permanent {
        DeliveryError::Failed(message)
    } else {
        DeliveryError::Transient(message)
    }
}

fn refused(status: reqwest::StatusCode, message: String) -> DeliveryError {
    if status.is_server_error() || status == reqwest::StatusCode::REQUEST_TIMEOUT {
        DeliveryError::Transient(message)
    } else {
        DeliveryError::Failed(message)
    }
}

async fn deliver(outputs: &mut Outputs<'_>, batch: &[Delivery]) -> Result<(), DeliveryError> {
    let Some(delivery) = batch.first() else {
        return Ok(());
    };
    let login = delivery
        .login
        .as_deref()
        .map_err(|problem| DeliveryError::Failed(problem.clone()))?;
    match &delivery.target {
        EventOutputTarget::Recordings => save_recording(outputs.engine, &delivery.message).await,
        EventOutputTarget::Desktop => notify(outputs.shell, &delivery.message).await,
        EventOutputTarget::Csv { file: name } => {
            file::append(outputs.engine, file::Format::Csv, name, batch).await
        }
        EventOutputTarget::Text { file: name } => {
            file::append(outputs.engine, file::Format::Text, name, batch).await
        }
        EventOutputTarget::Tunnel { .. } | EventOutputTarget::Feed { .. } => Err(
            DeliveryError::Failed("Network streams use the dedicated writer".to_owned()),
        ),
        _ => sign_in_and_deliver(outputs, batch, delivery, login).await,
    }
}

async fn sign_in_and_deliver(
    outputs: &mut Outputs<'_>,
    batch: &[Delivery],
    delivery: &Delivery,
    login: &Login,
) -> Result<(), DeliveryError> {
    let client = outputs.client;
    match (&delivery.target, login) {
        (EventOutputTarget::Webhook { format, .. }, Login::Webhook { url }) => {
            send_webhook(client, url, *format, &delivery.message).await
        }
        (
            EventOutputTarget::Matrix { room_id, .. },
            Login::Matrix {
                homeserver_url,
                access_token,
            },
        ) => {
            let target = MatrixTarget {
                homeserver_url,
                room_id,
                access_token,
            };
            send_matrix(client, target, &delivery.message).await
        }
        (
            EventOutputTarget::Mqtt { topic, .. },
            Login::Mqtt {
                broker_url,
                username,
                password,
            },
        ) => {
            let target = MqttTarget {
                broker_url,
                topic,
                username,
                password,
                client_id: &mqtt_client_id(&delivery.node),
            };
            outputs
                .brokers
                .publish(&delivery.node, target, &delivery.message)
                .await
        }
        (
            EventOutputTarget::Postgres { table, .. },
            Login::Postgres {
                url,
                username,
                password,
            },
        ) => {
            let settings = postgres::PostgresTarget {
                url,
                table,
                username,
                password,
            };
            outputs
                .databases
                .insert(&delivery.node, &settings, batch)
                .await
        }
        (EventOutputTarget::Influx { bucket, .. }, Login::Influx { url, org, token }) => {
            let target = influx::InfluxTarget {
                url,
                bucket,
                org,
                token,
            };
            influx::send(client, target, batch).await
        }
        _ => Err(DeliveryError::Failed(
            "The account does not fit this output".to_owned(),
        )),
    }
}

async fn save_recording(
    engine: &std::sync::Weak<Engine>,
    message: &OutputMessage,
) -> Result<(), DeliveryError> {
    let Some(audio) = &message.audio else {
        let reason = message.audio_error.as_deref().unwrap_or("no audio");
        return Err(DeliveryError::Failed(format!("nothing to save: {reason}")));
    };
    let engine = engine
        .upgrade()
        .ok_or_else(|| DeliveryError::Failed("the engine has stopped".to_owned()))?;
    let dir = engine
        .audio_recordings_dir()
        .ok_or_else(|| DeliveryError::Failed("no recordings directory configured".to_owned()))?;
    let (stem, bytes) = (audio.stem.clone(), audio.bytes.clone());
    tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(&dir)?;
        save_unique(&dir, &stem, &bytes)
    })
    .await
    .map_err(|error| DeliveryError::Failed(format!("saving audio stopped: {error}")))?
    .map_err(|error| DeliveryError::Failed(format!("saving audio failed: {error}")))?;
    engine.emit_scope(StateScope::Recordings);
    Ok(())
}

async fn notify(
    shell: Option<&Arc<dyn NativeShell>>,
    message: &OutputMessage,
) -> Result<(), DeliveryError> {
    let shell = shell
        .cloned()
        .ok_or_else(|| DeliveryError::Failed("Notifications need the desktop app".to_owned()))?;
    let (title, body) = notification_text(&message.body);
    let (title, body) = (title.to_owned(), body.to_owned());
    tokio::task::spawn_blocking(move || shell.notify(&title, &body))
        .await
        .map_err(|error| DeliveryError::Failed(format!("Notification stopped: {error}")))?
        .map_err(|error| DeliveryError::Failed(format!("Notification failed: {error}")))
}

fn notification_text(body: &str) -> (&str, &str) {
    body.split_once('\n')
        .or_else(|| body.split_once(" · "))
        .unwrap_or((body, ""))
}

async fn send_webhook(
    client: &Client,
    url: &str,
    format: WebhookFormat,
    message: &OutputMessage,
) -> Result<(), DeliveryError> {
    match format {
        WebhookFormat::Discord => send_discord(client, url, message).await,
        WebhookFormat::Json => send_json(client, url, message).await,
    }
}

async fn send_json(
    client: &Client,
    webhook_url: &str,
    message: &OutputMessage,
) -> Result<(), DeliveryError> {
    let response = client
        .post(webhook_url)
        .json(&message.payload)
        .send()
        .await
        .map_err(|error| unanswered("Webhook request", error))?;
    checked("Webhook", response).await
}

async fn send_discord(
    client: &Client,
    webhook_url: &str,
    message: &OutputMessage,
) -> Result<(), DeliveryError> {
    let mut url = Url::parse(webhook_url)
        .map_err(|error| DeliveryError::Failed(format!("Discord webhook URL: {error}")))?;
    set_query(&mut url, "wait", "true");
    let payload = json!({
        "content": message.body,
        "allowed_mentions": { "parse": [] },
    });
    let request = client.post(url);
    let response = match &message.audio {
        Some(audio) => {
            let part = multipart::Part::bytes(audio.bytes.to_vec())
                .file_name(audio.filename())
                .mime_str("audio/wav")
                .map_err(|error| {
                    DeliveryError::Failed(format!("Discord audio attachment: {error}"))
                })?;
            let form = multipart::Form::new()
                .text("payload_json", payload.to_string())
                .part("files[0]", part);
            request.multipart(form).send().await
        }
        None => request.json(&payload).send().await,
    }
    .map_err(|error| unanswered("Discord request", error))?;
    checked("Discord", response).await
}

#[derive(Deserialize)]
struct MatrixUpload {
    content_uri: String,
}

#[derive(Clone, Copy)]
struct MatrixTarget<'a> {
    homeserver_url: &'a str,
    room_id: &'a str,
    access_token: &'a str,
}

async fn send_matrix(
    client: &Client,
    target: MatrixTarget<'_>,
    message: &OutputMessage,
) -> Result<(), DeliveryError> {
    let base = Url::parse(target.homeserver_url)
        .map_err(|error| DeliveryError::Failed(format!("Matrix homeserver URL: {error}")))?;
    let mut content = match &message.audio {
        Some(audio) => {
            let mut upload_url = endpoint_url(&base, &["_matrix", "media", "v3", "upload"])
                .map_err(|error| DeliveryError::Failed(format!("Matrix upload URL: {error}")))?;
            upload_url
                .query_pairs_mut()
                .append_pair("filename", &audio.filename());
            let response = client
                .post(upload_url)
                .bearer_auth(target.access_token)
                .header(reqwest::header::CONTENT_TYPE, "audio/wav")
                .body(audio.bytes.clone())
                .send()
                .await
                .map_err(|error| unanswered("Matrix upload", error))?;
            let response = checked_response("Matrix upload", response).await?;
            let uploaded: MatrixUpload = response
                .json()
                .await
                .map_err(|error| unanswered("Matrix upload response", error))?;
            json!({
                "msgtype": "m.audio",
                "body": message.body,
                "filename": audio.filename(),
                "url": uploaded.content_uri,
                "info": {
                    "duration": audio.duration_ms,
                    "mimetype": "audio/wav",
                    "size": audio.bytes.len(),
                },
            })
        }
        None => json!({ "msgtype": "m.text", "body": message.body }),
    };
    if let Some(html) = &message.html {
        content["format"] = json!(MATRIX_HTML_FORMAT);
        content["formatted_body"] = json!(html);
    }
    let send_url = endpoint_url(
        &base,
        &[
            "_matrix",
            "client",
            "v3",
            "rooms",
            target.room_id,
            "send",
            "m.room.message",
            &message.transaction,
        ],
    )
    .map_err(|error| DeliveryError::Failed(format!("Matrix message URL: {error}")))?;
    let response = client
        .put(send_url)
        .bearer_auth(target.access_token)
        .json(&content)
        .send()
        .await
        .map_err(|error| unanswered("Matrix message", error))?;
    checked("Matrix message", response).await
}

fn endpoint_url(base: &Url, segments: &[&str]) -> Result<Url, String> {
    let mut url = base.clone();
    url.set_query(None);
    url.set_fragment(None);
    url.path_segments_mut()
        .map_err(|()| "homeserver cannot be used as a base URL".to_owned())?
        .pop_if_empty()
        .extend(segments);
    Ok(url)
}

struct MqttTarget<'a> {
    broker_url: &'a str,
    topic: &'a str,
    username: &'a str,
    password: &'a str,
    client_id: &'a str,
}

/// One broker connection per output, kept open across events so each publish costs one round
/// trip. A connection that failed or whose settings changed is closed and the next event opens a
/// fresh one.
#[derive(Default)]
struct MqttSessions {
    open: HashMap<String, MqttSession>,
}

impl MqttSessions {
    async fn publish(
        &mut self,
        node: &str,
        target: MqttTarget<'_>,
        message: &OutputMessage,
    ) -> Result<(), DeliveryError> {
        let payload = serde_json::to_vec(&message.payload)
            .map_err(|error| DeliveryError::Failed(format!("MQTT payload: {error}")))?;
        let stale = self
            .open
            .get(node)
            .is_some_and(|session| !session.serves(&target) || session.eventloop.is_finished());
        if stale && let Some(session) = self.open.remove(node) {
            session.close().await;
        }
        let session = match self.open.entry(node.to_owned()) {
            Entry::Occupied(open) => open.into_mut(),
            Entry::Vacant(slot) => slot.insert(MqttSession::open(&target)?),
        };
        let published = session.publish(target.topic, payload).await;
        if published.is_err()
            && let Some(session) = self.open.remove(node)
        {
            session.close().await;
        }
        published
    }

    async fn close(self) {
        for session in self.open.into_values() {
            session.close().await;
        }
    }
}

/// A client whose event loop runs in a task of its own, which answers keep-alives between events
/// and ends with the reason the connection failed.
struct MqttSession {
    broker_url: String,
    username: String,
    password: String,
    client_id: String,
    client: AsyncClient,
    eventloop: Owned<MqttEnd>,
}

/// Why a broker connection ended.
struct MqttEnd {
    reason: String,
    /// The broker turned our sign-in down, which another try does not change.
    refused: bool,
}

impl MqttEnd {
    fn broken(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            refused: false,
        }
    }
}

impl From<MqttEnd> for DeliveryError {
    fn from(end: MqttEnd) -> Self {
        let message = format!("MQTT broker: {}", end.reason);
        if end.refused {
            Self::Failed(message)
        } else {
            Self::Transient(message)
        }
    }
}

impl MqttSession {
    fn open(target: &MqttTarget<'_>) -> Result<Self, DeliveryError> {
        let (client, eventloop) = AsyncClientBuilder::new(mqtt_options(target)?)
            .capacity(MQTT_CAPACITY)
            .try_build()
            .map_err(|error| DeliveryError::Failed(format!("MQTT client: {error}")))?;
        Ok(Self {
            broker_url: target.broker_url.to_owned(),
            username: target.username.to_owned(),
            password: target.password.to_owned(),
            client_id: target.client_id.to_owned(),
            client,
            eventloop: supervise::spawn("MQTT connection", drive_mqtt(eventloop)),
        })
    }

    fn serves(&self, target: &MqttTarget<'_>) -> bool {
        self.broker_url == target.broker_url
            && self.username == target.username
            && self.password == target.password
            && self.client_id == target.client_id
    }

    async fn publish(&mut self, topic: &str, payload: Vec<u8>) -> Result<(), DeliveryError> {
        tokio::time::timeout(REQUEST_TIMEOUT, async {
            let notice = self
                .client
                .publish_tracked(topic, payload, PublishOptions::at_least_once())
                .await
                .map_err(|error| DeliveryError::Transient(format!("MQTT publish: {error}")))?;
            let ended = tokio::select! {
                acked = notice.wait_completion_async() => match acked {
                    Ok(()) => return Ok(()),
                    Err(_) => None,
                },
                ended = &mut self.eventloop => Some(mqtt_ended(ended)),
            };
            let end = match ended {
                Some(end) => end,
                None => self.ended().await,
            };
            Err(end.into())
        })
        .await
        .unwrap_or_else(|_| {
            Err(DeliveryError::Transient(
                "MQTT broker did not acknowledge the publish in time".to_owned(),
            ))
        })
    }

    async fn ended(&mut self) -> MqttEnd {
        match tokio::time::timeout(MQTT_DISCONNECT_TIMEOUT, &mut self.eventloop).await {
            Ok(ended) => mqtt_ended(ended),
            Err(_) => MqttEnd::broken("the connection dropped the publish"),
        }
    }

    async fn close(mut self) {
        if !self.eventloop.is_finished() && self.client.disconnect().await.is_ok() {
            let _ = tokio::time::timeout(MQTT_DISCONNECT_TIMEOUT, &mut self.eventloop).await;
        }
    }
}

fn mqtt_ended(ended: Result<MqttEnd, Ended>) -> MqttEnd {
    ended.unwrap_or_else(|error| MqttEnd::broken(error.to_string()))
}

async fn drive_mqtt(mut eventloop: EventLoop) -> MqttEnd {
    loop {
        match eventloop.poll().await {
            Ok(Event::Outgoing(Outgoing::Disconnect)) => return MqttEnd::broken("disconnected"),
            Ok(_) => {}
            Err(error) => {
                return MqttEnd {
                    refused: refuses_sign_in(&error),
                    reason: error.to_string(),
                };
            }
        }
    }
}

const fn refuses_sign_in(error: &ConnectionError) -> bool {
    matches!(
        error,
        ConnectionError::ConnectionRefused(
            ConnectReturnCode::BadUserNamePassword | ConnectReturnCode::NotAuthorized
        )
    )
}

fn mqtt_options(target: &MqttTarget<'_>) -> Result<MqttOptions, DeliveryError> {
    let (host, port, secure) = mqtt_broker(target.broker_url)?;
    let mut options = MqttOptions::new(target.client_id, (host, port));
    options.set_keep_alive(MQTT_KEEP_ALIVE_SECS);
    if secure {
        options.set_transport(mqtt_tls()?);
    }
    if !target.username.is_empty() {
        options.set_credentials(target.username, target.password.to_owned());
    }
    Ok(options)
}

/// Where a broker URL points and whether it asks for TLS, with the port its scheme implies when
/// the URL names none.
fn mqtt_broker(broker_url: &str) -> Result<(String, u16, bool), DeliveryError> {
    let url = Url::parse(broker_url)
        .map_err(|error| DeliveryError::Failed(format!("MQTT broker URL: {error}")))?;
    let secure = match url.scheme() {
        "mqtts" => true,
        "mqtt" => false,
        scheme => {
            return Err(DeliveryError::Failed(format!(
                "MQTT broker URL uses the unsupported scheme {scheme}"
            )));
        }
    };
    let host = url
        .host_str()
        .ok_or_else(|| DeliveryError::Failed("MQTT broker URL names no host".to_owned()))?;
    let port = url
        .port()
        .unwrap_or(if secure { MQTTS_PORT } else { MQTT_PORT });
    Ok((host.to_owned(), port, secure))
}

/// Reading the platform trust store takes seconds and asks the operating system for every root
/// it holds, so the first secure broker pays for it and the rest share what it found. A read
/// that failed is not kept, leaving the next publish free to try again.
fn mqtt_tls() -> Result<Transport, DeliveryError> {
    static TLS: OnceLock<Transport> = OnceLock::new();
    if let Some(transport) = TLS.get() {
        return Ok(transport.clone());
    }
    let transport = Transport::try_tls_with_default_config()
        .map_err(|error| DeliveryError::Failed(format!("MQTT TLS: {error}")))?;
    Ok(TLS.get_or_init(|| transport).clone())
}

fn mqtt_client_id(output_node: &str) -> String {
    let mut id = "sdrmm-".to_owned();
    let room = MQTT_CLIENT_ID_LEN.saturating_sub(id.len());
    id.extend(
        output_node
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .take(room),
    );
    id
}

fn decoded_transaction(output_node: &str, record: &DecodedRecord, sequence: u64) -> String {
    let stamp = transaction_stamp(&record.at);
    format!(
        "sdrmm-{output_node}-{stamp}-{}-{}-{}-{sequence}",
        record.device_set,
        record.channel,
        record.event.kind()
    )
}

fn transaction_stamp(at: &str) -> String {
    at.chars().filter(char::is_ascii_alphanumeric).collect()
}

fn set_query(url: &mut Url, name: &str, value: &str) {
    let mut pairs: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(key, _)| key != name)
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    pairs.push((name.to_owned(), value.to_owned()));
    url.set_query(None);
    url.query_pairs_mut().extend_pairs(pairs);
}

fn escape_html(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            _ => escaped.push(character),
        }
    }
    escaped
}

fn headline(record: &DecodedRecord, view: &Presentation) -> String {
    view.headline
        .clone()
        .unwrap_or_else(|| format!("{} decode", record.event.kind().name()))
}

fn message_lines(record: &DecodedRecord, view: &Presentation) -> Vec<String> {
    let mut lines = vec![headline(record, view)];
    if !view.summary.trim().is_empty() {
        lines.push(view.summary.clone());
    }
    if let Some(station) = &view.entity {
        lines.push(format!("Station: {station}"));
    }
    lines.push(format!(
        "Frequency: {:.6} MHz",
        record.freq_hz / 1_000_000.0
    ));
    lines.push(format!("Received: {}", record.at));
    if let Some(error) = &view.audio_error {
        lines.push(format!("Audio: {error}"));
    }
    lines
}

fn format_html(lines: &[String]) -> String {
    let (title, rest) = lines
        .split_first()
        .map_or(("", &[][..]), |(title, rest)| (title.as_str(), rest));
    let mut html = format!("<strong>{}</strong>", escape_html(title));
    for line in rest {
        html.push_str("<br/>");
        html.push_str(&escape_html(line));
    }
    html
}

fn encoded_record(record: &DecodedRecord) -> serde_json::Value {
    serde_json::to_value(record).unwrap_or_else(|error| {
        tracing::error!(%error, "could not encode a decoded record for an event output");
        serde_json::Value::Null
    })
}

fn event_payload(
    output_node: &str,
    record: &DecodedRecord,
    text: &str,
    encoded: &serde_json::Value,
) -> serde_json::Value {
    json!({
        "output": output_node,
        "kind": record.event.kind(),
        "text": text,
        "record": encoded,
    })
}

fn event_facts(
    record: &DecodedRecord,
    view: Presentation,
    encoded: &serde_json::Value,
) -> EventFacts {
    EventFacts {
        at: record.at.clone(),
        kind: record.event.kind.as_str().to_owned(),
        device_set: record.device_set,
        channel: record.channel,
        freq_hz: record.freq_hz,
        station: view.entity,
        summary: view.summary,
        record: encoded.clone(),
    }
}

fn decoded_message(
    output_node: &str,
    record: &DecodedRecord,
    sequence: u64,
    view: Presentation,
    audio: Option<OutputAudio>,
    layout: &str,
) -> OutputMessage {
    let encoded = encoded_record(record);
    let laid_out = !layout.trim().is_empty();
    let (body, html) = if laid_out {
        let body = layout::written(layout, record, &view, &encoded);
        (bounded_message(body), None)
    } else {
        let lines = message_lines(record, &view);
        let html = bounded_message(format_html(&lines));
        (bounded_message(lines.join("\n")), Some(html))
    };
    OutputMessage {
        payload: event_payload(output_node, record, &body, &encoded),
        html,
        body,
        transaction: decoded_transaction(output_node, record, sequence),
        audio,
        audio_error: view.audio_error.clone(),
        facts: event_facts(record, view, &encoded),
        laid_out,
    }
}

fn bounded_message(message: String) -> String {
    let suffix = "\n… [truncated]";
    if message.chars().count() <= MAX_MESSAGE_CHARS {
        return message;
    }
    let keep = MAX_MESSAGE_CHARS.saturating_sub(suffix.chars().count());
    let mut bounded: String = message.chars().take(keep).collect();
    bounded.push_str(suffix);
    bounded
}

async fn checked(service: &str, response: Response) -> Result<(), DeliveryError> {
    checked_response(service, response).await.map(|_| ())
}

async fn checked_response(
    service: &str,
    mut response: Response,
) -> Result<Response, DeliveryError> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let header_delay = retry_after_header(&response);
    let mut body = Vec::with_capacity(MAX_ERROR_BODY);
    while body.len() < MAX_ERROR_BODY {
        let chunk = match response.chunk().await {
            Ok(Some(chunk)) => chunk,
            Ok(None) => break,
            Err(error) => {
                return Err(refused(
                    status,
                    format!(
                        "{service} returned {status}: unreadable response: {}",
                        error.without_url()
                    ),
                ));
            }
        };
        let remaining = MAX_ERROR_BODY - body.len();
        body.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
    }
    let body = String::from_utf8_lossy(&body);
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        let delay = header_delay
            .or_else(|| retry_after_body(&body))
            .unwrap_or(DEFAULT_RETRY_DELAY)
            .min(MAX_RETRY_DELAY);
        return Err(DeliveryError::RateLimited(delay));
    }
    Err(refused(
        status,
        format!("{service} returned {status}: {body}"),
    ))
}

fn retry_after_header(response: &Response) -> Option<Duration> {
    response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<f64>().ok())
        .and_then(seconds_to_delay)
}

fn retry_after_body(body: &str) -> Option<Duration> {
    let parsed: serde_json::Value = serde_json::from_str(body).ok()?;
    if let Some(ms) = parsed
        .get("retry_after_ms")
        .and_then(serde_json::Value::as_f64)
    {
        return seconds_to_delay(ms / 1_000.0);
    }
    parsed
        .get("retry_after")
        .and_then(serde_json::Value::as_f64)
        .and_then(seconds_to_delay)
}

/// Clamps before converting: a server may ask for more seconds than a `Duration` holds.
fn seconds_to_delay(seconds: f64) -> Option<Duration> {
    (seconds.is_finite() && seconds >= 0.0)
        .then(|| Duration::from_secs_f64(seconds.min(MAX_RETRY_DELAY.as_secs_f64())))
}

#[cfg(test)]
mod tests;
