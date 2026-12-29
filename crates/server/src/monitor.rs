use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    time::{Duration, Instant},
};

use sdrmm_engine::{Engine, monitor::MonitorHandle};
use sdrmm_wire::{
    BandSweep, DecodedRecord, DecoderEvent, DeviceSetStatus, EVENTS_PORT, EventOrigin, IQ_PORT,
    Keeps, NodeBody, ProblemSource, ServerEvent, SpectrumMonitorNode, SpectrumMonitorStatus,
    StateScope, Transmission,
};
use tokio::sync::{broadcast::error::RecvError, watch};

use crate::{calls::Calls, problems::ProblemBoard, resolved::Resolved};

/// How often at most a sweeping monitor tells where it is.
const STATUS_EVERY: Duration = Duration::from_millis(250);

struct Shown {
    status: SpectrumMonitorStatus,
    told: Instant,
}

/// Where every running monitor is in its sweep.
#[derive(Default)]
pub(crate) struct MonitorBoard {
    shown: Mutex<HashMap<String, Shown>>,
}

fn update(status: SpectrumMonitorStatus) -> ServerEvent {
    ServerEvent::SpectrumMonitorUpdate {
        status: Box::new(status),
    }
}

impl MonitorBoard {
    fn shown(&self) -> MutexGuard<'_, HashMap<String, Shown>> {
        self.shown.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn snapshot(&self) -> Vec<ServerEvent> {
        self.shown()
            .values()
            .map(|shown| update(shown.status.clone()))
            .collect()
    }

    /// Takes a stretch `node` swept. Its status, when the one told last is old enough or of
    /// another round.
    fn swept(&self, node: &str, sweep: &BandSweep, now: Instant) -> Option<ServerEvent> {
        let status = SpectrumMonitorStatus::of(node, sweep).with_readouts();
        let mut shown = self.shown();
        let due = shown.get(node).is_none_or(|last| {
            last.status.round != status.round || now.duration_since(last.told) >= STATUS_EVERY
        });
        let told = match shown.get(node) {
            Some(last) if !due => last.told,
            _ => now,
        };
        shown.insert(
            node.to_owned(),
            Shown {
                status: status.clone(),
                told,
            },
        );
        due.then(|| update(status))
    }

    /// Keeps a status for every monitor the patch draws and for no other. One that does not
    /// run is told empty, so its face keeps its shape and shows none of a sweep that is over.
    fn keep(&self, drawn: &[&str], runs: impl Fn(&str) -> bool, now: Instant) -> Vec<ServerEvent> {
        let mut shown = self.shown();
        shown.retain(|node, _| drawn.contains(&node.as_str()));
        let mut told = Vec::new();
        for &node in drawn {
            let stale = shown
                .get(node)
                .is_none_or(|last| last.status.at_hz.is_some() && !runs(node));
            if !stale {
                continue;
            }
            let status = SpectrumMonitorStatus {
                node: node.to_owned(),
                ..SpectrumMonitorStatus::default()
            }
            .with_readouts();
            told.push(update(status.clone()));
            shown.insert(node.to_owned(), Shown { status, told: now });
        }
        told
    }
}

#[derive(Clone, PartialEq)]
struct Binding {
    node: String,
    device_set: u32,
    stream: u32,
    settings: SpectrumMonitorNode,
}

struct Active {
    binding: Binding,
    handle: MonitorHandle,
}

pub(crate) struct Watch {
    pub(crate) engine: Weak<Engine>,
    pub(crate) resolved: watch::Receiver<Arc<Resolved>>,
    pub(crate) problems: Arc<ProblemBoard>,
    pub(crate) calls: Arc<Calls>,
    pub(crate) board: Arc<MonitorBoard>,
}

/// What a monitor's outputs need besides the engine.
#[derive(Clone)]
struct Outlets {
    calls: Arc<Calls>,
    board: Arc<MonitorBoard>,
}

pub(crate) async fn run(mut watch: Watch) {
    let Some(strong) = watch.engine.upgrade() else {
        return;
    };
    let mut events = strong.subscribe_events();
    drop(strong);
    let mut active = HashMap::<String, Active>::new();
    loop {
        let Some(engine) = watch.engine.upgrade() else {
            return;
        };
        let resolved = watch.resolved.borrow_and_update().clone();
        let problems = watch.problems.clone();
        let outlets = Outlets {
            calls: watch.calls.clone(),
            board: watch.board.clone(),
        };
        let reconciled = tokio::task::spawn_blocking(move || {
            reconcile(&engine, &resolved, &outlets, &problems, &mut active);
            active
        })
        .await;
        match reconciled {
            Ok(next) => active = next,
            Err(error) => {
                tracing::error!(%error, "spectrum monitor reconciliation failed");
                return;
            }
        }
        if !next_change(&mut watch.resolved, &mut events).await {
            return;
        }
    }
}

async fn next_change(
    resolved: &mut watch::Receiver<Arc<Resolved>>,
    events: &mut tokio::sync::broadcast::Receiver<ServerEvent>,
) -> bool {
    loop {
        tokio::select! {
            changed = resolved.changed() => return changed.is_ok(),
            event = events.recv() => match event {
                Ok(ServerEvent::StateChanged {
                    scope: StateScope::All | StateScope::Devices | StateScope::DeviceSet(_),
                })
                | Err(RecvError::Lagged(_)) => return true,
                Ok(_) => {}
                Err(RecvError::Closed) => return false,
            },
        }
    }
}

fn desired(engine: &Engine, resolved: &Resolved) -> Vec<Binding> {
    let snapshot = engine.snapshot();
    resolved
        .graph
        .nodes
        .iter()
        .filter_map(|node| {
            let NodeBody::SpectrumMonitor(settings) = &node.body else {
                return None;
            };
            let (device_set, stream) = resolved
                .patch
                .first_feed(&node.id, IQ_PORT)?
                .tap
                .as_ref()?
                .lane()?;
            snapshot
                .device_sets
                .iter()
                .any(|set| set.id == device_set && set.status == DeviceSetStatus::Running)
                .then(|| Binding {
                    node: node.id.clone(),
                    device_set,
                    stream,
                    settings: SpectrumMonitorNode {
                        keep_clips: resolved.patch.keeps(&node.id, EVENTS_PORT, Keeps::Clips),
                        ..settings.clone()
                    },
                })
        })
        .collect()
}

fn reconcile(
    engine: &Arc<Engine>,
    resolved: &Resolved,
    outlets: &Outlets,
    problems: &ProblemBoard,
    active: &mut HashMap<String, Active>,
) {
    let desired = desired(engine, resolved);
    active.retain(|_, running| running.handle.is_active() && desired.contains(&running.binding));
    let drawn: Vec<&str> = resolved
        .graph
        .nodes
        .iter()
        .filter(|node| matches!(node.body, NodeBody::SpectrumMonitor(_)))
        .map(|node| node.id.as_str())
        .collect();
    let idle = outlets
        .board
        .keep(&drawn, |node| active.contains_key(node), Instant::now());
    for status in idle {
        engine.emit_event(status);
    }
    problems.pass(engine, ProblemSource::Monitor, |refusals| {
        for binding in desired {
            if active.contains_key(&binding.node) {
                continue;
            }
            let node = binding.node.clone();
            if let Some(handle) = refusals.outcome([&node], start(engine, outlets, &binding)) {
                active.insert(node, Active { binding, handle });
            }
        }
    });
}

fn start(
    engine: &Arc<Engine>,
    outlets: &Outlets,
    binding: &Binding,
) -> Result<MonitorHandle, sdrmm_engine::EngineError> {
    let weak = Arc::downgrade(engine);
    let Outlets { calls, board } = outlets.clone();
    let origin = binding.node.clone();
    let device_set = binding.device_set;
    engine.monitor(
        device_set,
        binding.stream,
        binding.settings.clone(),
        move |mut output| {
            let Some(engine) = weak.upgrade() else {
                return;
            };
            if let Some(sweep) = output.event.read::<BandSweep>()
                && let Some(told) = board.swept(&origin, &sweep, Instant::now())
            {
                engine.emit_event(told);
            }
            let transmission = output.event.read::<Transmission>();
            if !output.audio.is_empty()
                && let Some(mut transmission) = transmission.clone()
            {
                let (audio, evicted) = calls.store_clip(&output.audio);
                transmission.audio = Some(audio);
                if evicted {
                    transmission.error.get_or_insert_with(|| {
                        "older audio evicted by the temporary buffer limit".to_owned()
                    });
                }
                output.event = DecoderEvent::of(&transmission);
            }
            let at = transmission
                .and_then(|t| t.ended_at)
                .unwrap_or_else(|| format!("{:.9}", jiff::Timestamp::now()));
            engine.publish_decoded(DecodedRecord {
                origin: Some(EventOrigin {
                    node: origin.clone(),
                    transmission: output.transmission,
                }),
                device_set,
                channel: u32::MAX,
                at,
                freq_hz: output.frequency_hz,
                event: output.event,
                sinks: Vec::new(),
                callsign: None,
                view: None,
            });
        },
    )
}

#[cfg(test)]
mod tests {
    use sdrmm_wire::DeviceBackend;

    use sdrmm_device::DeviceRegistry;
    use sdrmm_wire::{DeviceRef, PatchEdge, PatchNode, PortRef, Position, WorkspaceSnapshot};

    use super::*;
    use crate::{Store, resolved::ResolvedHub};

    struct Bench {
        engine: Arc<Engine>,
        store: Store,
        hub: ResolvedHub,
        problems: ProblemBoard,
        outlets: Outlets,
        set: u32,
    }

    impl Bench {
        fn new() -> Self {
            let mut registry = DeviceRegistry::new();
            registry.register(1, Box::new(sdrmm_device_virtual::VirtualDriver::new()));
            let engine = Engine::with_registry(registry, None);
            let set = engine
                .create_device_set("virtual:band")
                .expect("virtual radio");
            Self {
                engine,
                store: Store::open(None).expect("store"),
                hub: ResolvedHub::default(),
                problems: ProblemBoard::default(),
                outlets: Outlets {
                    calls: Arc::new(Calls::default()),
                    board: Arc::default(),
                },
                set,
            }
        }

        fn activate(&self, snapshot: &WorkspaceSnapshot) {
            let name = format!(
                "monitor {}",
                self.store.list_workspaces().expect("list").workspaces.len()
            );
            let id = self
                .store
                .create_workspace(&name, snapshot)
                .expect("workspace");
            self.store.activate_workspace(id).expect("activate");
            self.hub.reload(&self.store, &self.engine, &self.problems);
        }

        fn reconcile(&self, active: &mut HashMap<String, Active>) {
            reconcile(
                &self.engine,
                &self.hub.current(),
                &self.outlets,
                &self.problems,
                active,
            );
        }
    }

    fn watching(port: &str) -> WorkspaceSnapshot {
        let mut snapshot = WorkspaceSnapshot::starter();
        if let Some(NodeBody::Device(device)) = snapshot
            .graph
            .nodes
            .iter_mut()
            .find(|node| node.id == "device")
            .map(|node| &mut node.body)
        {
            device.device = Some(DeviceRef {
                backend: DeviceBackend::VIRTUAL,
                serial: None,
                key: Some("band".to_owned()),
            });
        }
        snapshot.graph.nodes.push(PatchNode {
            id: "monitor".to_owned(),
            body: NodeBody::SpectrumMonitor(SpectrumMonitorNode::default()),
            position: Position { x: 100.0, y: 0.0 },
            size: None,
            label: None,
        });
        snapshot.graph.edges.push(PatchEdge {
            from: PortRef {
                node: "device".to_owned(),
                port: port.to_owned(),
            },
            to: PortRef {
                node: "monitor".to_owned(),
                port: "iq".to_owned(),
            },
        });
        snapshot
    }

    #[test]
    fn wiring_creates_one_monitor_and_unwiring_releases_it_without_channels() {
        let bench = Bench::new();
        bench.activate(&watching("iq"));
        let mut active = HashMap::new();
        bench.reconcile(&mut active);
        assert_eq!(active.len(), 1);
        let id = active["monitor"].binding.clone();
        bench.reconcile(&mut active);
        assert_eq!(active.len(), 1);
        assert!(active["monitor"].binding == id);
        assert!(
            bench
                .engine
                .snapshot()
                .device_sets
                .iter()
                .find(|device| device.id == bench.set)
                .is_some_and(|device| device.channels.is_empty())
        );
        bench.activate(&WorkspaceSnapshot::empty());
        bench.reconcile(&mut active);
        assert!(active.is_empty());
    }

    #[test]
    fn the_monitor_keeps_clips_only_while_its_events_reach_a_log() {
        let bench = Bench::new();
        bench.activate(&watching("iq"));
        let mut active = HashMap::new();
        bench.reconcile(&mut active);
        assert!(!active["monitor"].binding.settings.keep_clips);

        let mut wired = watching("iq");
        wired.graph.nodes.push(PatchNode {
            id: "log".to_owned(),
            body: NodeBody::default_for(sdrmm_wire::NodeKind::DecoderLog),
            position: Position { x: 200.0, y: 0.0 },
            size: None,
            label: None,
        });
        wired.graph.edges.push(PatchEdge {
            from: PortRef {
                node: "monitor".to_owned(),
                port: EVENTS_PORT.to_owned(),
            },
            to: PortRef {
                node: "log".to_owned(),
                port: EVENTS_PORT.to_owned(),
            },
        });
        bench.activate(&wired);
        bench.reconcile(&mut active);
        assert!(active["monitor"].binding.settings.keep_clips);
    }

    fn stretch(round: u64) -> BandSweep {
        BandSweep {
            round,
            start_hz: 100e6,
            stop_hz: 101e6,
            first_hz: 100.2e6,
            step_hz: 1_000.0,
            db: vec![-90.0; 200],
            floor_db: -90.0,
            firmware: false,
            standing: false,
        }
    }

    fn told(event: Option<ServerEvent>) -> Option<SpectrumMonitorStatus> {
        match event? {
            ServerEvent::SpectrumMonitorUpdate { status } => Some(*status),
            _ => None,
        }
    }

    #[test]
    fn a_sweeping_monitor_tells_where_it_is_at_a_pace_and_at_once_on_a_new_round() {
        let board = MonitorBoard::default();
        let start = Instant::now();
        let first = told(board.swept("monitor", &stretch(1), start)).expect("the first is told");
        assert_eq!((first.round, first.at_hz), (1, Some(100.3e6)));
        assert_eq!(first.how, sdrmm_wire::SweepHow::Stepping);
        assert_eq!(first.readouts.len(), 3);
        let soon = start + STATUS_EVERY / 2;
        assert!(board.swept("monitor", &stretch(1), soon).is_none());
        assert!(board.swept("monitor", &stretch(2), soon).is_some());
        assert!(
            board
                .swept("monitor", &stretch(2), soon + STATUS_EVERY)
                .is_some()
        );
        assert_eq!(board.snapshot().len(), 1);
    }

    #[test]
    fn a_monitor_that_does_not_run_is_told_empty_and_one_off_the_patch_is_forgotten() {
        let board = MonitorBoard::default();
        let now = Instant::now();
        let first = board.keep(&["monitor", "other"], |_| true, now);
        assert_eq!(first.len(), 2, "a monitor yet to sweep shows empty");
        board.swept("monitor", &stretch(1), now);
        board.swept("other", &stretch(1), now);
        assert!(board.keep(&["monitor", "other"], |_| true, now).is_empty());

        let stopped = board.keep(&["monitor", "other"], |node| node == "other", now);
        assert_eq!(stopped.len(), 1);
        let status = told(stopped.into_iter().next()).expect("a status");
        assert_eq!((status.node.as_str(), status.at_hz), ("monitor", None));
        assert_eq!(status.readouts.len(), 3, "an empty face keeps its shape");
        assert!(
            board
                .keep(&["monitor", "other"], |node| node == "other", now)
                .is_empty()
        );

        assert!(board.keep(&["other"], |_| true, now).is_empty());
        assert_eq!(board.snapshot().len(), 1);
    }

    #[test]
    fn a_running_monitor_shows_its_sweep() {
        let bench = Bench::new();
        bench.activate(&watching("iq"));
        let mut active = HashMap::new();
        bench.reconcile(&mut active);
        let swept = || {
            bench
                .outlets
                .board
                .shown()
                .get("monitor")
                .is_some_and(|shown| shown.status.at_hz.is_some())
        };
        let deadline = Instant::now() + Duration::from_secs(20);
        while !swept() {
            assert!(Instant::now() < deadline, "no sweep was told");
            std::thread::sleep(Duration::from_millis(20));
        }
        bench.activate(&WorkspaceSnapshot::empty());
        bench.reconcile(&mut active);
        assert!(bench.outlets.board.snapshot().is_empty());
    }

    #[test]
    fn a_monitor_that_cannot_start_is_a_problem_not_a_record() {
        let bench = Bench::new();
        let mut decoded = bench.engine.subscribe_decoded();
        bench.activate(&watching("iq4"));
        let mut active = HashMap::new();
        bench.reconcile(&mut active);
        assert!(active.is_empty());
        assert_eq!(bench.problems.of("monitor").len(), 1);
        assert!(decoded.try_recv().is_err(), "a failure became a record");

        bench.activate(&watching("iq"));
        bench.reconcile(&mut active);
        assert_eq!(active.len(), 1);
        assert!(bench.problems.of("monitor").is_empty());
    }
}
