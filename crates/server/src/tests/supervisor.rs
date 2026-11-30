use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

use sdrmm_wire::ServerEvent;
use tokio::sync::broadcast::{Receiver, error::TryRecvError};

use super::*;

const INJECTED: &str = "a panic injected by a test";

fn told(events: &mut Receiver<ServerEvent>, into: &mut BTreeSet<String>) {
    loop {
        match events.try_recv() {
            Ok(ServerEvent::Error { message }) => {
                into.insert(message.to_lowercase());
            }
            Ok(_) | Err(TryRecvError::Lagged(_)) => {}
            Err(TryRecvError::Empty | TryRecvError::Closed) => return,
        }
    }
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn every_background_part_runs_again_after_a_panic_and_says_so() {
    let state = state_over(Arc::new(Store::open(None).expect("in-memory store")));
    let mut events = state.engine.subscribe_events();
    let (_router, background) = router_with_state(state.clone(), &ServerOptions::default());
    let parts = &state.supervisor;
    let names = parts.names();
    let unique: BTreeSet<&String> = names.iter().collect();
    assert_eq!(unique.len(), names.len(), "each part has a name of its own");
    assert!(names.len() > 30, "only {} parts: {names:?}", names.len());
    until("every part to start", || {
        names.iter().all(|name| parts.runs(name) > 0)
    })
    .await;
    let before: BTreeMap<&String, u64> =
        names.iter().map(|name| (name, parts.runs(name))).collect();

    for name in &names {
        parts.crash(name);
    }

    let mut errors = BTreeSet::new();
    until("every part to run again", || {
        told(&mut events, &mut errors);
        names.iter().all(|name| {
            parts.runs(name) > before[name]
                && errors.contains(&format!("{name} crashed: {INJECTED}").to_lowercase())
        })
    })
    .await;
    let faults = parts.faults();
    assert_eq!(faults.len(), names.len());
    assert!(
        faults
            .iter()
            .all(|fault| fault.count == 1 && fault.last == INJECTED)
    );
    drop(background);
}
