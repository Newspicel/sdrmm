use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use sdrmm_engine::Engine;
use sdrmm_wire::{
    ChannelDescriptor, DeviceInfo, NodeBody, NodeProblem, PatchGraph, ProblemSource, RefusedEdge,
    ResolveCtx, ResolvedPatch, ServerEvent, StateScope, StateSnapshot, patch::resolve,
};
use tokio::sync::{
    broadcast::{Receiver, error::TryRecvError},
    watch,
};

use crate::{
    AppState, Store, events::EventRoutes, gps::PositionRoutes, problems::ProblemBoard,
    run_gate::RunGate,
};

#[derive(Debug, Default)]
pub(crate) struct Resolved {
    pub patch: ResolvedPatch,
    pub graph: Arc<PatchGraph>,
    pub events: EventRoutes,
    pub positions: Arc<PositionRoutes>,
}

impl Resolved {
    pub(crate) fn of(graph: PatchGraph, live: &StateSnapshot) -> Self {
        let patch = crate::workspace::resolve(&graph, live);
        Self {
            events: EventRoutes::resolve(&patch, &graph),
            positions: Arc::new(PositionRoutes::resolve(&patch)),
            patch,
            graph: Arc::new(graph),
        }
    }
}

#[derive(Clone)]
struct Loaded {
    workspace: i64,
    revision: u64,
    graph: Arc<PatchGraph>,
}

/// How long a switch waits for the parts that follow the patch before it greets anyway.
const CATCH_UP: Duration = Duration::from_secs(2);

pub(crate) struct ResolvedHub {
    tx: watch::Sender<Arc<Resolved>>,
    /// The patch each part that follows it last ran on.
    followed: watch::Sender<HashMap<&'static str, Arc<Resolved>>>,
    descriptors: Vec<ChannelDescriptor>,
    loaded: Mutex<Option<Loaded>>,
    /// The refused wires last logged, and the workspace they are in.
    warned: Mutex<(i64, Vec<RefusedEdge>)>,
    runs: Arc<RunGate>,
}

impl Default for ResolvedHub {
    fn default() -> Self {
        Self::new(sdrmm_engine::channel_types())
    }
}

impl ResolvedHub {
    pub(crate) fn new(descriptors: Vec<ChannelDescriptor>) -> Self {
        Self {
            tx: watch::channel(Arc::new(Resolved::default())).0,
            followed: watch::channel(HashMap::new()).0,
            descriptors,
            loaded: Mutex::new(None),
            warned: Mutex::default(),
            runs: Arc::default(),
        }
    }

    pub(crate) fn gated_by(self, runs: Arc<RunGate>) -> Self {
        Self { runs, ..self }
    }

    pub(crate) fn current(&self) -> Arc<Resolved> {
        self.tx.borrow().clone()
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<Arc<Resolved>> {
        self.tx.subscribe()
    }

    /// Whether the part `part` has finished a run and said what it ran on.
    #[cfg(test)]
    pub(crate) fn ran(&self, part: &str) -> bool {
        self.followed.borrow().contains_key(part)
    }

    fn followed(&self, part: &'static str, ran_on: Arc<Resolved>) {
        self.followed.send_modify(|followed| {
            followed.insert(part, ran_on);
        });
    }

    /// Waits until every part that follows the patch has run on the one resolved now, so what
    /// they hold matches it.
    pub(crate) async fn caught_up(&self) {
        let mut followed = self.followed.subscribe();
        let all_ran = followed.wait_for(|followed| {
            let current = self.current();
            followed
                .values()
                .all(|ran_on| Arc::ptr_eq(ran_on, &current))
        });
        if tokio::time::timeout(CATCH_UP, all_ran).await.is_err() {
            tracing::warn!("a part that follows the patch is still behind it");
        }
    }

    /// Shows the parts `resolved` as the patch, without a workspace behind it.
    #[cfg(test)]
    pub(crate) fn show(&self, resolved: Resolved) {
        self.tx.send_replace(Arc::new(resolved));
    }

    pub(crate) fn reload(&self, store: &Store, engine: &Engine, problems: &ProblemBoard) -> bool {
        let mut loaded = self.lock();
        match store.active_workspace() {
            Ok(active) => {
                *loaded = active.map(|detail| Loaded {
                    workspace: detail.info.id,
                    revision: detail.info.revision,
                    graph: Arc::new(detail.snapshot.graph),
                });
            }
            Err(error) => {
                tracing::error!(%error, "could not read the active workspace to resolve it");
                return false;
            }
        }
        self.publish(loaded.as_ref(), engine, problems)
    }

    pub(crate) fn rebind(&self, engine: &Engine, problems: &ProblemBoard) -> bool {
        let loaded = self.lock();
        self.publish(loaded.as_ref(), engine, problems)
    }

    fn lock(&self) -> MutexGuard<'_, Option<Loaded>> {
        self.loaded.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn resolve(
        &self,
        (loaded, graph): (&Loaded, &PatchGraph),
        (live, attached): (&StateSnapshot, &[DeviceInfo]),
    ) -> (ResolvedPatch, Vec<NodeProblem>) {
        let ctx = ResolveCtx {
            descriptors: Some(&self.descriptors),
            live: Some(live),
        };
        let (mut patch, refused) = resolve::compile_draft(graph, &ctx);
        self.warn_once(loaded.workspace, refused);
        let problems = resolve::bind(&mut patch, graph, live, attached);
        patch.workspace = Some(loaded.workspace);
        patch.revision = loaded.revision;
        (patch, problems)
    }

    /// Logs the refused wires when they differ from the last ones logged. True if they did.
    fn warn_once(&self, workspace: i64, refused: Vec<RefusedEdge>) -> bool {
        let mut warned = self.warned.lock().unwrap_or_else(PoisonError::into_inner);
        let found = (workspace, refused);
        if *warned == found {
            return false;
        }
        for wire in &found.1 {
            tracing::warn!(
                from = %wire.edge.from.node,
                to = %wire.edge.to.node,
                reason = %wire.reason,
                workspace,
                "the active workspace holds a refused wire"
            );
        }
        *warned = found;
        true
    }

    fn publish(&self, loaded: Option<&Loaded>, engine: &Engine, problems: &ProblemBoard) -> bool {
        let live = engine.snapshot();
        let (mut patch, found, graph) = match loaded {
            Some(loaded) => {
                let graph = Arc::new(self.runs.gated(&loaded.graph));
                let (patch, found) =
                    self.resolve((loaded, &graph), (&live, &engine.attached_devices()));
                (patch, found, graph)
            }
            None => (ResolvedPatch::default(), Vec::new(), Arc::default()),
        };
        lock_lanes(engine, &live, &patch, &graph);
        problems.settle(engine, ProblemSource::Bind, &found.into_iter().collect());
        problems.retain(engine, |node, _| patch.node(node).is_some());
        let events = EventRoutes::resolve(&patch, &graph);
        let current = self.current();
        let patch_changed = !current.patch.same_binding(&patch);
        if !patch_changed && current.graph.same_topology(&graph) && current.events == events {
            return false;
        }
        patch.epoch = current.patch.epoch + u64::from(patch_changed);
        let next = Arc::new(Resolved {
            positions: Arc::new(PositionRoutes::resolve(&patch)),
            patch,
            graph,
            events,
        });
        self.tx.send_replace(next.clone());
        if patch_changed {
            engine.emit_event(ServerEvent::PatchResolved(Box::new(next.patch.clone())));
        }
        patch_changed
    }
}

fn lock_lanes(engine: &Engine, live: &StateSnapshot, patch: &ResolvedPatch, graph: &PatchGraph) {
    for set in &live.device_sets {
        let locked = graph
            .nodes
            .iter()
            .find(|node| patch.device_set(&node.id) == Some(set.id))
            .and_then(|node| match &node.body {
                NodeBody::Device(device) => Some(device.locked_streams.iter().copied().collect()),
                _ => None,
            })
            .unwrap_or_default();
        engine.lock_lanes(set.id, locked);
    }
}

#[derive(Clone, Copy, Default)]
struct Wake {
    reload: bool,
    rebind: bool,
}

impl Wake {
    fn note(&mut self, event: &Result<ServerEvent, TryRecvError>) -> bool {
        match event {
            Ok(ServerEvent::StateChanged {
                scope: StateScope::All | StateScope::Workspaces | StateScope::Workspace(_),
            })
            | Err(TryRecvError::Lagged(_)) => self.reload = true,
            Ok(ServerEvent::StateChanged {
                scope: StateScope::Devices | StateScope::DeviceSet(_) | StateScope::Arrays,
            }) => self.rebind = true,
            Ok(_) => {}
            Err(TryRecvError::Empty | TryRecvError::Closed) => return false,
        }
        true
    }
}

pub(crate) async fn run(state: AppState) {
    let mut events = state.engine.subscribe_events();
    refresh(
        &state,
        Wake {
            reload: true,
            rebind: false,
        },
    )
    .await;
    loop {
        let first = match events.recv().await {
            Ok(event) => Ok(event),
            Err(tokio::sync::broadcast::error::RecvError::Lagged(count)) => {
                Err(TryRecvError::Lagged(count))
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
        };
        let mut wake = Wake::default();
        wake.note(&first);
        drain(&mut events, &mut wake);
        if wake.reload || wake.rebind {
            refresh(&state, wake).await;
        }
    }
}

fn drain(events: &mut Receiver<ServerEvent>, wake: &mut Wake) {
    while wake.note(&events.try_recv()) {}
}

async fn refresh(state: &AppState, wake: Wake) {
    let app = state.clone();
    let resolve = move || {
        if wake.reload {
            app.resolved.reload(&app.store, &app.engine, &app.problems)
        } else {
            app.resolved.rebind(&app.engine, &app.problems)
        }
    };
    state.supervisor.step("patch resolver", resolve).await;
}

impl AppState {
    pub(crate) fn resolve_now(&self) -> bool {
        self.resolved
            .reload(&self.store, &self.engine, &self.problems)
    }
}

mod follow;
pub(crate) use follow::{Follower, Part, Step, follow, track, track_every};
#[cfg(test)]
pub(crate) use follow::{beat, once};

#[cfg(test)]
mod tests;
