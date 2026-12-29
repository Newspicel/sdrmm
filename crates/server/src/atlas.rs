use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use sdrmm_wire::{
    AtlasAction, AtlasEmitters, AtlasMode, AtlasPanorama, AtlasStatus, BandSweep, DecodedRecord,
    DecoderEvent, EmitterChange, EmitterState, EventOrigin, MAX_EMITTERS, NO_CHANNEL, NodeBody,
    PanoramaQuery, ServerEvent, Transmission,
};
use tokio::sync::broadcast::{self, error::RecvError};

use crate::{
    AppState,
    decoded::Decoded,
    resolved::{self, Resolved},
    store::Store,
    supervise::Restart,
};

mod book;
mod panorama;
#[cfg(test)]
mod tests;

use book::{Book, Saved};

pub(crate) const PART: &str = "atlas";
const TICK: Duration = Duration::from_secs(1);
const SAVE_EVERY: Duration = Duration::from_secs(30);

#[derive(Debug, PartialEq)]
pub(crate) enum AtlasRefusal {
    Missing(String),
    NoEmitter(u64),
}

/// One atlas node: its book and what the server keeps beside it.
#[derive(Debug, Default)]
struct Leaf {
    workspace: Option<i64>,
    book: Book,
    dropped: u64,
    error: Option<String>,
    stale: bool,
    /// The revision and sweep count last told.
    told: (u64, u64),
    /// The revision the store holds.
    saved: u64,
    saved_at: Option<Instant>,
}

impl Leaf {
    fn fault(&self) -> Option<String> {
        if self.error.is_some() {
            return self.error.clone();
        }
        if self.book.full() {
            return Some(format!("holds {MAX_EMITTERS} signals, more are left out"));
        }
        self.book
            .panorama()
            .over()
            .then(|| "the band is too wide to draw whole".to_owned())
    }

    fn status(&self, node: &str) -> AtlasStatus {
        let book = &self.book;
        let band = book.band();
        AtlasStatus {
            node: node.to_owned(),
            mode: book.mode(),
            phase: book.phase(),
            round: book.rounds(),
            revision: book.revision(),
            sweeps: book.sweeps(),
            emitters: book.len(),
            fresh: book.count(EmitterState::New),
            gone: book.count(EmitterState::Gone),
            start_hz: band.map(|band| band.0),
            stop_hz: band.map(|band| band.1),
            dropped: self.dropped,
            error: self.fault(),
            waiting: None,
            readouts: Vec::new(),
        }
        .with_readouts()
    }

    /// The status, when it is not the one told last.
    fn news(&mut self, node: &str) -> Option<AtlasStatus> {
        let now = (self.book.revision(), self.book.sweeps());
        let stale = std::mem::take(&mut self.stale) || self.told != now;
        self.told = now;
        stale.then(|| self.status(node))
    }
}

#[derive(Default)]
pub(crate) struct AtlasHub {
    leaves: Mutex<HashMap<String, Leaf>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn update(status: AtlasStatus) -> ServerEvent {
    ServerEvent::AtlasUpdate {
        status: Box::new(status),
    }
}

fn change_record(node: &str, from: &DecodedRecord, change: &EmitterChange) -> DecodedRecord {
    DecodedRecord {
        origin: Some(EventOrigin {
            node: node.to_owned(),
            transmission: 0,
        }),
        device_set: from.device_set,
        channel: NO_CHANNEL,
        at: from.at.clone(),
        freq_hz: change.emitter.frequency_hz,
        event: DecoderEvent::of(change),
        sinks: Vec::new(),
        callsign: None,
        view: None,
    }
}

impl AtlasHub {
    pub(crate) fn snapshot(&self) -> Vec<ServerEvent> {
        locked(&self.leaves)
            .iter()
            .map(|(node, leaf)| update(leaf.status(node)))
            .collect()
    }

    pub(crate) fn emitters(&self, node: &str) -> Result<AtlasEmitters, AtlasRefusal> {
        self.read(node, |book| AtlasEmitters {
            revision: book.revision(),
            emitters: book.emitters(),
        })
    }

    pub(crate) fn panorama(
        &self,
        node: &str,
        query: PanoramaQuery,
    ) -> Result<AtlasPanorama, AtlasRefusal> {
        self.read(node, |book| book.panorama().view(query))
    }

    fn read<T>(&self, node: &str, read: impl FnOnce(&Book) -> T) -> Result<T, AtlasRefusal> {
        locked(&self.leaves)
            .get(node)
            .map(|leaf| read(&leaf.book))
            .ok_or_else(|| AtlasRefusal::Missing(node.to_owned()))
    }

    pub(crate) fn act(
        &self,
        state: &AppState,
        node: &str,
        action: AtlasAction,
    ) -> Result<(), AtlasRefusal> {
        let status = self.apply(&state.store, node, action)?;
        state.engine.emit_event(update(status));
        Ok(())
    }

    fn apply(
        &self,
        store: &Store,
        node: &str,
        action: AtlasAction,
    ) -> Result<AtlasStatus, AtlasRefusal> {
        let mut leaves = locked(&self.leaves);
        let leaf = leaves
            .get_mut(node)
            .ok_or_else(|| AtlasRefusal::Missing(node.to_owned()))?;
        match action {
            AtlasAction::Clear => {
                leaf.book.clear();
                leaf.dropped = 0;
                let cleared = leaf
                    .workspace
                    .map_or(Ok(()), |workspace| store.clear_atlas(workspace, node));
                leaf.error = cleared.err().map(|error| error.to_string());
                leaf.saved = leaf.book.revision();
            }
            AtlasAction::Know { id } if leaf.book.know(id) => {}
            AtlasAction::Forget { id } if leaf.book.forget(id) => {}
            AtlasAction::Know { id } | AtlasAction::Forget { id } => {
                return Err(AtlasRefusal::NoEmitter(id));
            }
        }
        leaf.stale = false;
        leaf.told = (leaf.book.revision(), leaf.book.sweeps());
        Ok(leaf.status(node))
    }

    /// Gives a sweep or a transmission to every atlas it is wired into. What they tell of it.
    fn observe(&self, record: &DecodedRecord) -> Vec<DecodedRecord> {
        let mut leaves = locked(&self.leaves);
        if !record.sinks.iter().any(|sink| leaves.contains_key(sink)) {
            return Vec::new();
        }
        let source = record
            .origin
            .as_ref()
            .map_or("", |origin| origin.node.as_str());
        let sweep = record.event.read::<BandSweep>();
        let heard = record.event.read::<Transmission>();
        let mut told = Vec::new();
        for sink in &record.sinks {
            let Some(leaf) = leaves.get_mut(sink) else {
                continue;
            };
            if let Some(sweep) = &sweep {
                let changes = leaf.book.sweep(source, sweep);
                told.extend(
                    changes
                        .iter()
                        .map(|change| change_record(sink, record, change)),
                );
            }
            if let Some(heard) = &heard {
                leaf.book.sight(heard, &record.at);
            }
        }
        told
    }

    /// Events were lost before they got here, for which atlas nobody knows.
    fn lost(&self, count: u64) {
        for leaf in locked(&self.leaves).values_mut() {
            leaf.dropped += count;
            leaf.book.lost();
            leaf.stale = true;
        }
    }

    /// Brings the atlases in line with the patch, saves what changed and tells what is new.
    fn tend(&self, state: &AppState) -> Vec<AtlasStatus> {
        let resolved = state.resolved.current();
        let wanted = wanted(&resolved);
        let workspace = resolved.patch.workspace;
        self.retire(&state.store, &wanted, workspace);
        for (node, mode) in &wanted {
            self.open(&state.store, node, *mode, workspace);
        }
        self.save(&state.store, SAVE_EVERY);
        locked(&self.leaves)
            .iter_mut()
            .filter_map(|(node, leaf)| leaf.news(node))
            .collect()
    }

    /// Saves and lets go of the atlases the patch no longer draws.
    fn retire(&self, store: &Store, wanted: &HashMap<String, AtlasMode>, workspace: Option<i64>) {
        let keeps =
            |node: &str, leaf: &Leaf| wanted.contains_key(node) && leaf.workspace == workspace;
        if locked(&self.leaves)
            .iter()
            .all(|(node, leaf)| keeps(node, leaf))
        {
            return;
        }
        self.save(store, Duration::ZERO);
        locked(&self.leaves).retain(|node, leaf| keeps(node, leaf));
    }

    /// Takes up an atlas: a new one reads back what the store kept of it.
    fn open(&self, store: &Store, node: &str, mode: AtlasMode, workspace: Option<i64>) {
        if let Some(leaf) = locked(&self.leaves).get_mut(node) {
            leaf.book.set_mode(mode);
            return;
        }
        let kept = workspace.map_or(Ok(None), |workspace| store.atlas_book(workspace, node));
        let (book, error) = match kept {
            Ok(None) => (Book::new(mode), None),
            Ok(Some(json)) => match serde_json::from_str::<Saved>(&json) {
                Ok(saved) => (Book::restored(mode, saved), None),
                Err(_) => (
                    Book::new(mode),
                    Some("what the store kept of it is unreadable".to_owned()),
                ),
            },
            Err(error) => (Book::new(mode), Some(error.to_string())),
        };
        let leaf = Leaf {
            workspace,
            saved: book.revision(),
            book,
            error,
            stale: true,
            ..Leaf::default()
        };
        locked(&self.leaves).entry(node.to_owned()).or_insert(leaf);
    }

    /// Writes every atlas out, for a server about to stop.
    pub(crate) fn flush(&self, store: &Store) {
        self.save(store, Duration::ZERO);
    }

    /// Writes the atlases that changed since they were saved at least `every` ago. What the
    /// store refuses shows on its atlas and is tried again.
    fn save(&self, store: &Store, every: Duration) {
        let due: Vec<(String, i64, u64, serde_json::Result<String>)> = locked(&self.leaves)
            .iter()
            .filter(|(_, leaf)| leaf.saved != leaf.book.revision())
            .filter(|(_, leaf)| leaf.saved_at.is_none_or(|at| at.elapsed() >= every))
            .filter_map(|(node, leaf)| {
                let json = serde_json::to_string(&leaf.book.saved());
                Some((node.clone(), leaf.workspace?, leaf.book.revision(), json))
            })
            .collect();
        for (node, workspace, revision, json) in due {
            let saved = json.map_err(|error| error.to_string()).and_then(|json| {
                store
                    .save_atlas(workspace, &node, &json)
                    .map_err(|error| error.to_string())
            });
            if let Err(error) = &saved {
                tracing::error!(node, %error, "an atlas could not be saved");
            }
            let mut leaves = locked(&self.leaves);
            let Some(leaf) = leaves
                .get_mut(&node)
                .filter(|leaf| leaf.workspace == Some(workspace))
            else {
                continue;
            };
            leaf.saved_at = Some(Instant::now());
            let failed = saved.err();
            if failed.is_none() {
                leaf.saved = revision;
            }
            if leaf.error != failed {
                leaf.error = failed;
                leaf.stale = true;
            }
        }
    }
}

fn wanted(resolved: &Resolved) -> HashMap<String, AtlasMode> {
    resolved
        .graph
        .nodes
        .iter()
        .filter_map(|node| match &node.body {
            NodeBody::Atlas(atlas) => Some((node.id.clone(), atlas.settings.mode)),
            _ => None,
        })
        .collect()
}

/// Takes sweeps and transmissions from the decoded feed, and tends the atlases on a clock and
/// at once on a patch change.
pub(crate) fn start(state: &AppState) {
    let fed = state.clone();
    state.supervisor.keep(PART, Restart::OnPanic, move || {
        observe(fed.clone(), fed.decoded.subscribe())
    });
    resolved::track_every(state, "atlases", TICK, |state| {
        for status in state.atlas.tend(state) {
            state.engine.emit_event(update(status));
        }
    });
}

async fn observe(state: AppState, mut records: broadcast::Receiver<Decoded>) {
    loop {
        match records.recv().await {
            Ok(Decoded::Record(routed)) if !routed.record.sinks.is_empty() => {
                for told in state.atlas.observe(&routed.record) {
                    state.engine.publish_decoded(told);
                }
            }
            Ok(Decoded::Record(_)) => {}
            Ok(Decoded::Lost(count)) | Err(RecvError::Lagged(count)) => {
                tracing::warn!(count, "atlases missed events");
                state.atlas.lost(count);
            }
            Ok(Decoded::End) | Err(RecvError::Closed) => break,
        }
    }
}
