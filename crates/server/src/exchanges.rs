//! Two-way contacts on Encoder nodes: the reply to a picked decode, and each contact once it is
//! complete. Nothing here sends: a message leaves only through the encoder's own Send.

use std::{
    collections::HashMap,
    sync::{Mutex, PoisonError},
};

use sdrmm_decoder::encoder::{EncoderError, Exchange, Heard, encoder};
use sdrmm_wire::{
    DecodedRecord, DecoderEvent, EncoderNode, EventKind, EventOrigin, NO_CHANNEL, NodeBody,
    RadioContact,
};
use serde_json::Value;
use tokio::sync::broadcast::{Receiver, error::RecvError};

use crate::{
    AppState,
    decoded::Decoded,
    events::Routed,
    resolved::{Resolved, ResolvedHub},
    rest::AppError,
    supervise::Restart,
};

const NOT_WIRED: &str = "No wire brings that decode here";

/// The open contacts of one encoder node, on the settings they last took.
struct Held {
    type_id: String,
    settings: Value,
    answers: Vec<EventKind>,
    exchange: Box<dyn Exchange>,
    refused: Option<EncoderError>,
}

impl Held {
    fn open(node: &EncoderNode) -> Option<Self> {
        let encoder = encoder(&node.encoder_type).ok()?;
        let mut held = Self {
            type_id: node.encoder_type.clone(),
            settings: node.settings.clone(),
            answers: encoder.descriptor().answers.clone(),
            exchange: encoder.exchange()?,
            refused: None,
        };
        held.set();
        Some(held)
    }

    fn set(&mut self) {
        self.refused = self.exchange.set(&self.settings).err();
        if let Some(error) = &self.refused {
            tracing::warn!(%error, "an encoder follows no contacts on these settings");
        }
    }

    fn follow(&mut self, settings: &Value) {
        if self.settings != *settings {
            self.settings = settings.clone();
            self.set();
        }
    }
}

#[derive(Default)]
struct Inner {
    workspace: Option<i64>,
    held: HashMap<String, Held>,
}

fn encoder_node<'a>(resolved: &'a Resolved, node: &str) -> Option<&'a EncoderNode> {
    match resolved.graph.node(node).map(|found| &found.body) {
        Some(NodeBody::Encoder(encoder)) => Some(encoder),
        _ => None,
    }
}

impl Inner {
    /// Forgets what the patch no longer holds. Node ids repeat between workspaces, contacts do
    /// not carry over.
    fn follow(&mut self, resolved: &Resolved) {
        if self.workspace != resolved.patch.workspace {
            self.workspace = resolved.patch.workspace;
            self.held.clear();
        }
        self.held.retain(|id, held| {
            encoder_node(resolved, id).is_some_and(|node| node.encoder_type == held.type_id)
        });
    }

    fn held(&mut self, resolved: &Resolved, id: &str) -> Option<&mut Held> {
        let node = encoder_node(resolved, id)?;
        if !self.held.contains_key(id) {
            self.held.insert(id.to_owned(), Held::open(node)?);
        }
        let held = self.held.get_mut(id)?;
        held.follow(&node.settings);
        Some(held)
    }
}

#[derive(Default)]
pub(crate) struct Exchanges {
    inner: Mutex<Inner>,
}

impl Exchanges {
    /// Runs `run` on the contacts of `node` under the settings the patch gives it now, read
    /// under the lock so an older patch never undoes a newer one. None where `node` is no
    /// encoder that answers.
    fn with<R>(
        &self,
        hub: &ResolvedHub,
        node: &str,
        run: impl FnOnce(&Resolved, &mut Held) -> R,
    ) -> Result<Option<R>, EncoderError> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let resolved = hub.current();
        inner.follow(&resolved);
        let Some(held) = inner.held(&resolved, node) else {
            return Ok(None);
        };
        if let Some(refused) = &held.refused {
            return Err(refused.clone());
        }
        Ok(Some(run(&resolved, held)))
    }
}

fn heard_of(record: &DecodedRecord) -> Heard<'_> {
    Heard {
        event: &record.event,
        at: &record.at,
        freq_hz: record.freq_hz,
    }
}

pub(crate) fn start(state: &AppState) {
    let followed = state.clone();
    state
        .supervisor
        .keep("contacts", Restart::OnPanic, move || {
            run(followed.clone(), followed.decoded.subscribe())
        });
}

async fn run(state: AppState, mut records: Receiver<Decoded>) {
    loop {
        match records.recv().await {
            Ok(Decoded::Record(routed)) => hear(&state, &routed),
            Ok(Decoded::Lost(_)) => {}
            Err(RecvError::Lagged(count)) => {
                tracing::warn!(count, "contacts fell behind the decoded events");
            }
            Ok(Decoded::End) | Err(RecvError::Closed) => return,
        }
    }
}

/// Follows a routed decode in every encoder it reached.
fn hear(state: &AppState, routed: &Routed) {
    let record = &routed.record;
    let resolved = state.resolved.current();
    let encoders = record
        .sinks
        .iter()
        .filter(|sink| encoder_node(&resolved, sink).is_some());
    for node in encoders {
        let completed = state.exchanges.with(&state.resolved, node, |now, held| {
            if now.patch.workspace != routed.workspace || !held.answers.contains(&record.event.kind)
            {
                return None;
            }
            held.exchange.heard(&heard_of(record))
        });
        publish(state, node, completed.ok().flatten().flatten());
    }
}

/// The filled message that answers `record`, a decode on `node`'s events wire.
pub(crate) fn answer(
    state: &AppState,
    node: &str,
    record: &DecodedRecord,
) -> Result<Option<Value>, AppError> {
    crate::encoders::require_encoder(&state.resolved.current(), node)?;
    state
        .exchanges
        .with(&state.resolved, node, |now, held| {
            takes(now, node, held, record)?;
            held.exchange
                .answer(&heard_of(record))
                .map_err(|error| AppError::bad_request(error.to_string()))
        })
        .map_err(|error| AppError::bad_request(error.to_string()))?
        .ok_or_else(|| crate::encoders::takes_no_such_action(node))?
}

fn takes(
    resolved: &Resolved,
    node: &str,
    held: &Held,
    record: &DecodedRecord,
) -> Result<(), AppError> {
    let kind = &record.event.kind;
    let wired = record.origin.as_ref().is_some_and(|origin| {
        resolved
            .events
            .routes_from(&origin.node)
            .iter()
            .any(|route| route.sink == node && route.accepts.contains(kind))
    });
    if !wired {
        return Err(AppError::bad_request(NOT_WIRED));
    }
    if !held.answers.contains(kind) {
        let names: Vec<String> = held.answers.iter().map(EventKind::name).collect();
        return Err(AppError::bad_request(format!(
            "Answers only {}",
            names.join(", ")
        )));
    }
    Ok(())
}

/// Follows a message `node` was handed, where an armed transmitter sends it.
pub(crate) fn sent(state: &AppState, node: &str, message: &Value) {
    let armed = state
        .engine
        .transmitters()
        .iter()
        .any(|(_, request)| request.source.encoder() == Some(node));
    if !armed {
        return;
    }
    let at = format!("{:.9}", jiff::Timestamp::now());
    let completed = state.exchanges.with(&state.resolved, node, |_, held| {
        held.exchange.sent(message, &at)
    });
    publish(state, node, completed.ok().flatten().flatten());
}

/// Sends a completed contact out of `node`. Settings an exchange refused were told when they
/// were taken, so callers pass nothing for them.
fn publish(state: &AppState, node: &str, completed: Option<RadioContact>) {
    if let Some(contact) = completed {
        state.engine.publish_decoded(contact_record(node, &contact));
    }
}

fn contact_record(node: &str, contact: &RadioContact) -> DecodedRecord {
    DecodedRecord {
        origin: Some(EventOrigin {
            node: node.to_owned(),
            transmission: 0,
        }),
        device_set: 0,
        channel: NO_CHANNEL,
        at: contact.ended_at.clone(),
        freq_hz: contact.freq_hz,
        event: DecoderEvent::of(contact),
        sinks: Vec::new(),
        view: None,
        callsign: None,
    }
}
