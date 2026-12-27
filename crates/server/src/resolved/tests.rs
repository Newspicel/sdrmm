use std::sync::Arc;

use axum::http::StatusCode;
use sdrmm_wire::{
    ChannelNode, ChannelSettings, DeviceBackend, DeviceRef, NodeBody, PatchEdge, PatchNode,
    PortRef, Position, ResolvedState, Runs, UpdateWorkspaceRequest, WorkspaceSnapshot,
};
use tokio::sync::broadcast;

use super::*;

struct Bench {
    engine: Arc<Engine>,
    store: Store,
    board: ProblemBoard,
    hub: ResolvedHub,
    workspace: i64,
}

impl Bench {
    fn new() -> Self {
        let mut registry = sdrmm_device::DeviceRegistry::new();
        registry.register(1, Box::new(sdrmm_device_virtual::VirtualDriver::new()));
        let engine = Engine::with_registry(registry, None);
        let store = Store::open(None).expect("store");
        let workspace = store
            .create_workspace("bench", &snapshot(&["voice"]))
            .expect("create");
        store.activate_workspace(workspace).expect("activate");
        Self {
            engine,
            store,
            board: ProblemBoard::default(),
            hub: ResolvedHub::default(),
            workspace,
        }
    }

    fn reload(&self) -> bool {
        self.hub.reload(&self.store, &self.engine, &self.board)
    }

    fn rebind(&self) -> bool {
        self.hub.rebind(&self.engine, &self.board)
    }

    fn save(&self, channels: &[&str]) {
        let revision = self
            .store
            .workspace(self.workspace)
            .expect("workspace")
            .info
            .revision;
        self.store
            .update_workspace(
                self.workspace,
                &UpdateWorkspaceRequest {
                    revision,
                    name: None,
                    snapshot: Some(snapshot(channels)),
                },
                None,
            )
            .expect("update");
    }

    fn epoch(&self) -> u64 {
        self.hub.current().patch.epoch
    }
}

fn snapshot(channels: &[&str]) -> WorkspaceSnapshot {
    let mut snapshot = WorkspaceSnapshot::starter();
    if let NodeBody::Device(device) = &mut snapshot.graph.nodes[0].body {
        device.device = Some(DeviceRef {
            backend: DeviceBackend::VIRTUAL,
            serial: None,
            key: Some("band".to_owned()),
        });
    }
    for id in channels {
        snapshot.graph.nodes.push(PatchNode {
            id: (*id).to_owned(),
            body: NodeBody::Channel(ChannelNode {
                channel_type: "nfm".to_owned(),
                tuning_locked: false,
                audio: Default::default(),
            }),
            position: Position { x: 0.0, y: 0.0 },
            size: None,
            label: None,
        });
        snapshot.graph.edges.push(PatchEdge {
            from: PortRef {
                node: "device".to_owned(),
                port: "iq".to_owned(),
            },
            to: PortRef {
                node: (*id).to_owned(),
                port: "iq".to_owned(),
            },
        });
    }
    snapshot
}

fn published(rx: &mut broadcast::Receiver<ServerEvent>) -> usize {
    std::iter::from_fn(|| rx.try_recv().ok())
        .filter(|event| matches!(event, ServerEvent::PatchResolved(_)))
        .count()
}

#[test]
fn a_graph_edit_publishes_once() {
    let bench = Bench::new();
    let mut rx = bench.engine.subscribe_events();
    assert!(bench.reload());
    assert!(!bench.reload(), "nothing changed, nothing to publish");
    assert_eq!(published(&mut rx), 1);
    let before = bench.epoch();

    bench.save(&["voice", "other"]);
    assert!(bench.reload());
    assert!(!bench.reload());
    assert_eq!(published(&mut rx), 1);
    assert_eq!(bench.epoch(), before + 1);
    assert!(bench.hub.current().patch.node("other").is_some());
}

#[test]
fn a_refused_wire_is_logged_once_not_on_every_resolve() {
    let hub = ResolvedHub::default();
    let refused = |reason: &str| {
        vec![RefusedEdge {
            edge: snapshot(&["voice"]).graph.edges.remove(0),
            reason: reason.to_owned(),
        }]
    };
    assert!(hub.warn_once(1, refused("no such port")));
    assert!(!hub.warn_once(1, refused("no such port")));
    assert!(hub.warn_once(1, refused("a loop")));
    assert!(hub.warn_once(2, refused("a loop")));
}

#[test]
fn opening_a_radio_publishes_once_with_a_rising_epoch() {
    let bench = Bench::new();
    bench.reload();
    let before = bench.epoch();
    assert!(matches!(
        bench.hub.current().patch.runs("device"),
        Some(Runs::Unbound { .. })
    ));
    let mut rx = bench.engine.subscribe_events();

    let set = bench
        .engine
        .create_device_set("virtual:band")
        .expect("radio");
    assert!(bench.rebind());
    assert!(!bench.rebind());
    assert_eq!(published(&mut rx), 1);
    assert_eq!(bench.epoch(), before + 1);
    assert_eq!(bench.hub.current().patch.device_set("device"), Some(set));
}

#[test]
fn a_scanner_step_publishes_nothing() {
    let bench = Bench::new();
    let set = bench
        .engine
        .create_device_set("virtual:band")
        .expect("radio");
    let settings = sdrmm_decoder::default_settings("nfm").expect("nfm");
    let channel = bench
        .engine
        .add_channel_for(set, 0, settings.clone(), Some("voice"))
        .expect("channel");
    bench.reload();
    assert!(bench.hub.current().patch.channel("voice").is_some());
    let epoch = bench.epoch();
    let mut rx = bench.engine.subscribe_events();

    bench
        .engine
        .patch_channel(
            set,
            channel,
            ChannelSettings {
                frequency_hz: settings.frequency_hz + 25_000.0,
                ..settings
            },
        )
        .expect("retune");
    assert!(!bench.rebind());
    assert_eq!(published(&mut rx), 0);
    assert_eq!(bench.epoch(), epoch);
}

#[test]
fn a_missing_radio_is_a_problem_on_its_node() {
    let bench = Bench::new();
    bench.reload();
    assert_eq!(
        bench.board.of("device"),
        [sdrmm_wire::UnboundReason::RadioAbsent.text()]
    );
    bench
        .engine
        .create_device_set("virtual:band")
        .expect("radio");
    bench.rebind();
    assert!(bench.board.of("device").is_empty());
}

#[tokio::test]
async fn the_active_workspace_is_served_resolved() {
    let (app, state) = crate::tests::test_router_with_state();
    state
        .engine
        .create_device_set("virtual:band")
        .expect("the radio opens");
    let workspace = state
        .store
        .active_workspace_id()
        .expect("store")
        .expect("seeded workspace");
    let revision = state
        .store
        .workspace(workspace)
        .expect("workspace")
        .info
        .revision;
    state
        .store
        .update_workspace(
            workspace,
            &UpdateWorkspaceRequest {
                revision,
                name: None,
                snapshot: Some(snapshot(&["voice"])),
            },
            None,
        )
        .expect("update");
    state
        .resolved
        .reload(&state.store, &state.engine, &state.problems);

    let (status, body) =
        crate::tests::request(app, "GET", "/api/workspaces/active/resolved", None).await;
    assert_eq!(status, StatusCode::OK);
    let served: ResolvedState = serde_json::from_slice(&body).expect("json");
    assert_eq!(served.patch.workspace, Some(workspace));
    let voice = served.patch.node("voice").expect("voice resolved");
    assert_eq!(voice.input("iq").map(|port| port.feeds.len()), Some(1));
    assert!(served.patch.device_set("device").is_some());
    let raw: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(raw["patch"]["nodes"][0]["runs"]["runs"], "radio");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_follow_step_that_panics_is_told_and_following_goes_on() {
    use std::sync::atomic::{AtomicU32, Ordering};

    let store = Arc::new(Store::open(None).expect("store"));
    let state = crate::tests::state_over(store.clone());
    let mut events = state.engine.subscribe_events();
    let steps = Arc::new(AtomicU32::new(0));
    let counted = steps.clone();
    track(&state, "tuning", move |_| {
        assert!(counted.fetch_add(1, Ordering::AcqRel) > 0, "bad patch");
    });
    let told = loop {
        match tokio::time::timeout(std::time::Duration::from_secs(10), events.recv()).await {
            Ok(Ok(ServerEvent::Error { message })) => break message,
            Ok(Ok(_)) => {}
            other => panic!("no error was told: {other:?}"),
        }
    };
    assert_eq!(told, "Tuning crashed: bad patch");

    let workspace = store
        .create_workspace("bench", &snapshot(&["voice"]))
        .expect("create");
    store.activate_workspace(workspace).expect("activate");
    assert!(state.resolve_now());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while steps.load(Ordering::Acquire) < 2 {
        assert!(std::time::Instant::now() < deadline, "following stopped");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(
        state.supervisor.runs("tuning"),
        1,
        "the part itself never stopped"
    );
}

static REFUSING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

const TUNER: Follower = Follower::new(
    Part {
        name: "tuner",
        source: ProblemSource::Speaker,
    },
    |_| Some(Arc::new(tune)),
);

fn tune(_: &AppState, refusals: &mut crate::problems::Refusals) {
    if REFUSING.load(std::sync::atomic::Ordering::Acquire) {
        refusals.refuse("voice", "No card");
    }
}

async fn until(what: &str, done: impl Fn() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !done() {
        assert!(std::time::Instant::now() < deadline, "{what}");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_follower_refusal_lands_on_its_node_and_clears_on_the_next_clean_pass() {
    let store = Arc::new(Store::open(None).expect("store"));
    let state = crate::tests::state_over(store.clone());
    follow(&state, TUNER);
    until("the refusal never reached its node", || {
        state.problems.of("voice") == ["No card"]
    })
    .await;

    REFUSING.store(false, std::sync::atomic::Ordering::Release);
    let workspace = store
        .create_workspace("bench", &snapshot(&["voice"]))
        .expect("create");
    store.activate_workspace(workspace).expect("activate");
    assert!(state.resolve_now());
    until(
        "the refusal outlived the pass that stopped making it",
        || state.problems.of("voice").is_empty(),
    )
    .await;

    let mut events = state.engine.subscribe_events();
    let step = (TUNER.start)(&state).expect("step");
    beat(&state, TUNER.part, &step);
    beat(&state, TUNER.part, &step);
    let told = std::iter::from_fn(|| events.try_recv().ok())
        .filter(|event| matches!(event, ServerEvent::NodeProblems { .. }))
        .count();
    assert_eq!(told, 0, "an unchanged pass announced problems");
}

static OWED: std::sync::LazyLock<watch::Sender<bool>> =
    std::sync::LazyLock::new(|| watch::Sender::new(false));
static TAKEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

const TAKER: Follower = Follower::new(
    Part {
        name: "taker",
        source: ProblemSource::Speaker,
    },
    |_| Some(Arc::new(take)),
)
.taking(|_| OWED.subscribe());

/// Makes work of its own, as a step may, and takes all that waits.
fn take(_: &AppState, _: &mut crate::problems::Refusals) {
    OWED.send_replace(true);
    OWED.send_if_modified(|owed| {
        *owed = false;
        false
    });
    TAKEN.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_follower_runs_again_for_what_waits_and_not_for_what_its_step_took() {
    let taken = || TAKEN.load(std::sync::atomic::Ordering::Acquire);
    let settle = std::time::Duration::from_millis(200);
    let state = crate::tests::state_over(Arc::new(Store::open(None).expect("store")));
    follow(&state, TAKER);
    until("the step never ran", || taken() == 1).await;
    tokio::time::sleep(settle).await;
    assert_eq!(taken(), 1, "the step woke itself with what it took");

    OWED.send_replace(true);
    until("the step slept through what waited", || taken() >= 2).await;
    tokio::time::sleep(settle).await;
    assert_eq!(taken(), 2, "the step ran again with nothing waiting");
}

#[tokio::test(flavor = "multi_thread")]
async fn catching_up_waits_for_a_slow_part_to_run_on_the_new_patch() {
    use std::sync::atomic::{AtomicU32, Ordering};

    let store = Arc::new(Store::open(None).expect("store"));
    let state = crate::tests::state_over(store.clone());
    let steps = Arc::new(AtomicU32::new(0));
    let counted = steps.clone();
    track(&state, "slow", move |_| {
        std::thread::sleep(std::time::Duration::from_millis(300));
        counted.fetch_add(1, Ordering::AcqRel);
    });
    until("the part never ran", || state.resolved.ran("slow")).await;
    assert_eq!(steps.load(Ordering::Acquire), 1);

    let workspace = store
        .create_workspace("bench", &snapshot(&["voice"]))
        .expect("create");
    store.activate_workspace(workspace).expect("activate");
    assert!(state.resolve_now());
    state.resolved.caught_up().await;
    assert_eq!(steps.load(Ordering::Acquire), 2);
}
