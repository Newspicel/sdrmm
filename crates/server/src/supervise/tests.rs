use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

use sdrmm_engine::Engine;
use sdrmm_wire::ServerEvent;
use tokio::sync::broadcast::{Receiver, error::TryRecvError};

use super::*;

fn errors(events: &mut Receiver<ServerEvent>) -> Vec<String> {
    let mut seen = Vec::new();
    loop {
        match events.try_recv() {
            Ok(ServerEvent::Error { message }) => seen.push(message),
            Ok(_) | Err(TryRecvError::Lagged(_)) => {}
            Err(TryRecvError::Empty | TryRecvError::Closed) => return seen,
        }
    }
}

async fn settle() {
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
}

fn until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A hook that keeps what a panic showed, and where to read it.
fn shown() -> (
    impl Fn(&Panicked) + Send + 'static,
    std::sync::mpsc::Receiver<String>,
) {
    let (said, heard) = std::sync::mpsc::channel();
    let hook = move |panicked: &Panicked| {
        let _ = said.send(panicked.shown());
    };
    (hook, heard)
}

#[tokio::test(start_paused = true)]
async fn a_panicking_task_restarts_after_backoff_and_says_so_once() {
    let engine = Engine::new(None);
    let mut events = engine.subscribe_events();
    let supervisor = Supervisor::new(Arc::downgrade(&engine));
    let runs = Arc::new(AtomicU32::new(0));
    let counted = runs.clone();
    let _task = supervisor.task("tuner", Restart::OnPanic, move || {
        let run = counted.fetch_add(1, Ordering::AcqRel);
        async move {
            assert!(run > 0, "bad block");
            std::future::pending::<()>().await;
        }
    });
    settle().await;
    assert_eq!(runs.load(Ordering::Acquire), 1);
    assert_eq!(errors(&mut events), ["Tuner crashed: bad block"]);

    tokio::time::sleep(FIRST_BACKOFF / 2).await;
    settle().await;
    assert_eq!(runs.load(Ordering::Acquire), 1, "it waits out its backoff");

    tokio::time::sleep(FIRST_BACKOFF).await;
    settle().await;
    assert_eq!(runs.load(Ordering::Acquire), 2);
    assert!(errors(&mut events).is_empty());
    let faults = supervisor.faults();
    assert_eq!(faults.len(), 1);
    assert_eq!(faults[0].part, "tuner");
    assert_eq!(faults[0].count, 1);
    assert_eq!(faults[0].last, "bad block");
}

#[tokio::test(start_paused = true)]
async fn a_part_that_never_restarts_runs_once() {
    let supervisor = Supervisor::default();
    let runs = Arc::new(AtomicU32::new(0));
    let counted = runs.clone();
    let task = supervisor.task("once", Restart::Never, move || {
        counted.fetch_add(1, Ordering::AcqRel);
        async { panic!("gone") }
    });
    assert!(task.await.is_ok(), "the supervisor caught the panic");
    tokio::time::sleep(MAX_BACKOFF * 2).await;
    assert_eq!(runs.load(Ordering::Acquire), 1);
    assert_eq!(supervisor.faults()[0].count, 1);
}

#[tokio::test]
async fn work_that_runs_once_puts_itself_right_after_a_panic() {
    let engine = Engine::new(None);
    let mut events = engine.subscribe_events();
    let supervisor = Supervisor::new(Arc::downgrade(&engine));
    let (crashed, heard) = shown();
    let task = supervisor.task_once("scan", async { panic!("no dish") }, crashed);
    assert!(task.await.is_ok(), "the supervisor caught the panic");
    assert_eq!(heard.try_iter().collect::<Vec<_>>(), ["Crashed: no dish"]);
    assert_eq!(errors(&mut events), ["Scan crashed: no dish"]);
}

#[tokio::test]
async fn work_that_runs_once_and_ends_well_has_nothing_to_put_right() {
    let supervisor = Supervisor::default();
    let (crashed, heard) = shown();
    let task = supervisor.task_once("scan", async {}, crashed);
    assert!(task.await.is_ok());
    assert_eq!(heard.try_iter().count(), 0);
    assert!(supervisor.faults().is_empty());
}

#[tokio::test]
async fn a_test_can_crash_work_that_runs_once() {
    let supervisor = Supervisor::default();
    let (crashed, heard) = shown();
    let task = supervisor.task_once("scan", std::future::pending(), crashed);
    supervisor.crash("scan");
    assert!(task.await.is_ok());
    assert_eq!(
        heard.try_iter().collect::<Vec<_>>(),
        [format!("Crashed: {}", probe::INJECTED)]
    );
}

#[tokio::test]
async fn a_panic_while_putting_right_is_told_too() {
    let supervisor = Supervisor::default();
    let crashed = |_: &Panicked| panic!("no status");
    let task = supervisor.task_once("scan", async { panic!("no dish") }, crashed);
    assert!(task.await.is_ok());
    let fault = &supervisor.faults()[0];
    assert_eq!((fault.count, fault.last.as_str()), (2, "no status"));
}

#[tokio::test]
async fn an_owned_task_ends_when_dropped() {
    let (held, gone) = tokio::sync::oneshot::channel::<()>();
    let task = spawn("holder", async move {
        let _held = held;
        std::future::pending::<()>().await;
    });
    assert!(!task.is_finished());
    drop(task);
    assert!(gone.await.is_err(), "the task let go of what it held");
}

#[tokio::test]
async fn an_owned_task_hands_back_its_panic() {
    let task = spawn("bad", async { panic!("no frame") });
    match task.await {
        Err(Ended::Panicked(panicked)) => assert_eq!(panicked.0, "no frame"),
        other => panic!("expected a panic, got {other:?}"),
    }
}

#[test]
fn a_task_without_a_runtime_says_why_it_did_not_run() {
    let task = spawn("nowhere", async {});
    assert!(task.is_finished());
    let ended = futures::executor::block_on(task);
    assert!(matches!(ended, Err(Ended::NoRuntime)));
}

#[test]
fn a_panicking_thread_is_told_when_it_panics_not_at_join() {
    let engine = Engine::new(None);
    let mut events = engine.subscribe_events();
    let supervisor = Supervisor::new(Arc::downgrade(&engine));
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = Mutex::new(held);
    let thread = supervisor
        .thread("decoder", Restart::Never, move || {
            let _ = lock(&held).recv();
            panic!("lost sync");
        })
        .expect("thread");
    release.send(()).expect("release");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut seen = Vec::new();
    while seen.is_empty() && Instant::now() < deadline {
        seen = errors(&mut events);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(seen, ["Decoder crashed: lost sync"]);
    assert_eq!(supervisor.faults()[0].part, "decoder");
    thread.join();
}

#[test]
fn a_thread_that_restarts_runs_again_after_its_backoff() {
    let supervisor = Supervisor::default();
    let runs = Arc::new(AtomicU32::new(0));
    let counted = runs.clone();
    let thread = supervisor
        .thread("scanner", Restart::OnPanic, move || {
            assert!(counted.fetch_add(1, Ordering::AcqRel) > 0, "first run");
        })
        .expect("thread");
    until("its second run", || runs.load(Ordering::Acquire) == 2);
    thread.join();
    assert_eq!(supervisor.runs("scanner"), 2);
    assert_eq!(supervisor.faults()[0].count, 1);
}

#[test]
fn a_thread_shows_itself_down_before_it_runs_again() {
    let supervisor = Supervisor::default();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (ran, crashed) = (seen.clone(), seen.clone());
    let mut runs = 0;
    let work = move || {
        runs += 1;
        lock(&ran).push(format!("run {runs}"));
        assert!(runs > 1, "no link");
    };
    let thread = supervisor
        .thread_or("driver", Restart::OnPanic, work, move |panicked| {
            lock(&crashed).push(panicked.shown());
        })
        .expect("thread");
    until("its second run", || lock(&seen).len() == 3);
    thread.join();
    assert_eq!(*lock(&seen), ["run 1", "Crashed: no link", "run 2"]);
}

#[test]
fn a_thread_waiting_to_run_again_ends_when_its_owner_stops_it() {
    let supervisor = Supervisor::default();
    let thread = supervisor
        .thread("driver", Restart::OnPanic, || panic!("no link"))
        .expect("thread");
    thread.stop();
    assert_eq!(supervisor.runs("driver"), 1);
    assert_eq!(supervisor.faults()[0].count, 1);
}

#[test]
fn a_stopped_thread_ends_its_run_in_progress_and_starts_no_other() {
    let supervisor = Supervisor::default();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = Mutex::new(held);
    let thread = supervisor
        .thread("driver", Restart::OnPanic, move || {
            let _ = lock(&held).recv();
            panic!("no link");
        })
        .expect("thread");
    until("its first run", || supervisor.runs("driver") == 1);
    drop(release);
    thread.stop();
    assert_eq!(supervisor.runs("driver"), 1);
}

#[test]
fn a_joined_thread_waiting_to_run_again_runs_to_its_end() {
    let supervisor = Supervisor::default();
    let runs = Arc::new(AtomicU32::new(0));
    let counted = runs.clone();
    let thread = supervisor
        .thread("scanner", Restart::OnPanic, move || {
            assert!(counted.fetch_add(1, Ordering::AcqRel) > 0, "first run");
        })
        .expect("thread");
    thread.join();
    assert_eq!(runs.load(Ordering::Acquire), 2);
    assert_eq!(supervisor.faults()[0].count, 1);
}

#[test]
fn a_test_can_crash_a_thread_when_its_work_next_starts() {
    let supervisor = Supervisor::default();
    supervisor.crash("driver");
    let (crashed, heard) = shown();
    let thread = supervisor
        .thread_or("driver", Restart::OnPanic, || {}, crashed)
        .expect("thread");
    until("its second run", || supervisor.runs("driver") == 2);
    thread.join();
    assert_eq!(
        heard.try_iter().collect::<Vec<_>>(),
        [format!("Crashed: {}", probe::INJECTED)]
    );
}

#[test]
fn run_job_hands_back_a_panic() {
    assert_eq!(run_job(|| 7), Ok(7));
    assert_eq!(
        run_job(|| -> u8 { panic!("bad image") }),
        Err(Panicked("bad image".to_owned()))
    );
}

#[tokio::test]
async fn a_step_that_panics_is_told_and_gives_nothing() {
    let engine = Engine::new(None);
    let mut events = engine.subscribe_events();
    let supervisor = Supervisor::new(Arc::downgrade(&engine));
    assert_eq!(supervisor.step("speakers", || 3).await, Some(3));
    assert_eq!(
        supervisor
            .step("speakers", || -> u8 { panic!("no device") })
            .await,
        None
    );
    assert_eq!(errors(&mut events), ["Speakers crashed: no device"]);
}

#[tokio::test(start_paused = true)]
async fn a_part_without_work_waits_for_its_wake_and_not_for_its_period() {
    let supervisor = Supervisor::default();
    let (wake, busy) = (Arc::new(Notify::new()), Arc::new(AtomicU32::new(0)));
    let (left, steps) = (busy.clone(), Arc::new(AtomicU32::new(0)));
    let (asked, counted) = (left.clone(), steps.clone());
    supervisor.every_while(
        "sampler",
        Duration::from_millis(100),
        wake.clone(),
        move || asked.load(Ordering::Acquire) > 0,
        move || {
            counted.fetch_add(1, Ordering::AcqRel);
            left.fetch_sub(1, Ordering::AcqRel);
        },
    );
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert_eq!(steps.load(Ordering::Acquire), 0);

    busy.store(3, Ordering::Release);
    wake.notify_one();
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert_eq!(steps.load(Ordering::Acquire), 3);
}

#[tokio::test]
async fn stopping_ends_every_kept_part() {
    let supervisor = Supervisor::default();
    let (held, gone) = tokio::sync::oneshot::channel::<()>();
    let mut held = Some(held);
    supervisor.keep("holder", Restart::OnPanic, move || {
        let held = held.take();
        async move {
            let _held = held;
            std::future::pending::<()>().await;
        }
    });
    assert_eq!(supervisor.names(), ["holder"]);
    supervisor.stop();
    assert!(gone.await.is_err());
    assert!(supervisor.names().is_empty());
}

#[test]
fn backoff_doubles_to_its_cap_and_starts_over_after_a_long_run() {
    let mut backoff = Backoff::default();
    let now = Instant::now();
    assert_eq!(backoff.after(now), FIRST_BACKOFF);
    assert_eq!(backoff.after(now), FIRST_BACKOFF * 2);
    for _ in 0..10 {
        backoff.after(now);
    }
    assert_eq!(backoff.after(now), MAX_BACKOFF);
    let long_ago = now.checked_sub(MAX_BACKOFF * 2).expect("a past instant");
    assert_eq!(backoff.after(long_ago), FIRST_BACKOFF);
}
