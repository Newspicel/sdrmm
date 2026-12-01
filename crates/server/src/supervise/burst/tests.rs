use std::sync::atomic::{AtomicU32, Ordering};

use sdrmm_engine::Engine;
use sdrmm_wire::StateScope;
use tokio::sync::broadcast;

use super::*;

const BURST: Burst = Burst {
    idle: Duration::from_millis(100),
    max_wait: Duration::from_secs(1),
};

fn changed() -> ServerEvent {
    ServerEvent::StateChanged {
        scope: StateScope::All,
    }
}

fn other() -> ServerEvent {
    ServerEvent::Error {
        message: "noise".to_owned(),
    }
}

fn is_change(event: &ServerEvent) -> bool {
    matches!(event, ServerEvent::StateChanged { .. })
}

#[tokio::test(start_paused = true)]
async fn a_burst_is_over_once_its_events_stay_away() {
    let (events, mut heard) = broadcast::channel(16);
    let began = Instant::now();
    let feed = tokio::spawn(async move {
        for _ in 0..3 {
            events.send(changed()).expect("heard");
            tokio::time::sleep(BURST.idle / 2).await;
            events.send(other()).expect("heard");
        }
        std::future::pending::<()>().await;
    });
    assert_eq!(BURST.next(&mut heard, is_change).await, Some(true));
    assert_eq!(began.elapsed(), BURST.idle * 2);
    feed.abort();
}

#[tokio::test(start_paused = true)]
async fn a_burst_that_never_rests_is_over_at_its_longest_wait() {
    let (events, mut heard) = broadcast::channel(16);
    let began = Instant::now();
    let feed = tokio::spawn(async move {
        loop {
            events.send(changed()).expect("heard");
            tokio::time::sleep(BURST.idle / 2).await;
        }
    });
    assert_eq!(BURST.next(&mut heard, is_change).await, Some(true));
    assert_eq!(began.elapsed(), BURST.max_wait);
    feed.abort();
}

#[tokio::test(start_paused = true)]
async fn other_events_start_no_burst() {
    let (events, mut heard) = broadcast::channel(16);
    events.send(other()).expect("heard");
    let waited = tokio::time::timeout(BURST.max_wait * 4, BURST.next(&mut heard, is_change)).await;
    assert!(waited.is_err(), "nothing it waits for came");
}

#[tokio::test(start_paused = true)]
async fn events_that_end_say_whether_a_burst_still_waits() {
    let (events, mut heard) = broadcast::channel(16);
    events.send(changed()).expect("heard");
    drop(events);
    assert_eq!(BURST.next(&mut heard, is_change).await, Some(false));
    assert_eq!(BURST.next(&mut heard, is_change).await, None);
}

#[tokio::test(start_paused = true)]
async fn a_part_runs_its_step_once_after_each_burst() {
    let engine = Engine::new(None);
    let supervisor = Supervisor::new(Arc::downgrade(&engine));
    let runs = Arc::new(AtomicU32::new(0));
    let counted = runs.clone();
    supervisor.after_bursts("saver", BURST, is_change, move || {
        counted.fetch_add(1, Ordering::AcqRel);
    });
    for round in 1..=2 {
        for _ in 0..3 {
            engine.emit_event(changed());
            tokio::time::sleep(BURST.idle / 2).await;
        }
        assert_eq!(
            runs.load(Ordering::Acquire),
            round - 1,
            "the burst still runs"
        );
        tokio::time::sleep(BURST.idle).await;
        assert_eq!(runs.load(Ordering::Acquire), round);
        engine.emit_event(other());
        tokio::time::sleep(BURST.max_wait * 2).await;
        assert_eq!(runs.load(Ordering::Acquire), round);
    }
}

#[tokio::test(start_paused = true)]
async fn a_step_that_panics_runs_again_after_the_next_burst() {
    let engine = Engine::new(None);
    let supervisor = Supervisor::new(Arc::downgrade(&engine));
    let runs = Arc::new(AtomicU32::new(0));
    let counted = runs.clone();
    supervisor.after_bursts("saver", BURST, is_change, move || {
        assert!(counted.fetch_add(1, Ordering::AcqRel) > 0, "first save");
    });
    for round in 1..=2 {
        engine.emit_event(changed());
        tokio::time::sleep(BURST.idle * 2).await;
        assert_eq!(runs.load(Ordering::Acquire), round);
    }
    assert_eq!(supervisor.faults()[0].last, "first save");
}
