use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

use super::*;

#[test]
fn a_body_runs_until_the_flag_clears() {
    let (tx, rx) = mpsc::channel();
    let mut worker = Worker::new();
    worker
        .start("test-worker", Faults::none(), move |running| {
            while running.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
            tx.send(()).expect("receiver outlives the body");
        })
        .expect("spawn");
    assert!(worker.is_running());
    worker.stop();
    assert!(!worker.is_running());
    rx.try_recv().expect("the body saw the flag clear");
}

#[test]
fn a_second_start_is_refused_while_one_runs() {
    let mut worker = Worker::new();
    worker
        .start("test-worker", Faults::none(), |running| {
            while running.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
        })
        .expect("spawn");
    assert!(matches!(
        worker.start("test-worker", Faults::none(), |_| {}),
        Err(DeviceError::AlreadyStreaming)
    ));
    worker.stop();
    worker
        .start("test-worker", Faults::none(), |_| {})
        .expect("restart");
}

#[test]
fn a_finished_body_still_stops_cleanly() {
    let mut worker = Worker::new();
    worker
        .start("test-worker", Faults::none(), |_| {})
        .expect("spawn");
    let deadline = Instant::now() + Duration::from_secs(5);
    worker.stop();
    assert!(Instant::now() < deadline, "stop must not block");
    assert!(!worker.is_running());
}

#[test]
fn stop_is_idempotent() {
    let mut worker = Worker::new();
    worker
        .start("test-worker", Faults::none(), |_| {})
        .expect("spawn");
    worker.stop();
    worker.stop();
    assert!(!worker.is_running());
}

fn reporting(tx: &mpsc::Sender<String>) -> RxSink {
    let tx = tx.clone();
    RxSink::with_fatal_handler(
        |_, _| {},
        move |error| {
            let _ = tx.send(error.to_string());
        },
    )
}

#[test]
fn a_panicking_body_fails_every_sink_with_its_name_and_text() {
    let (tx, rx) = mpsc::channel();
    let sinks = vec![reporting(&tx), reporting(&tx)];
    let mut worker = Worker::new();
    worker
        .start("test-worker", Faults::of(&sinks), move |_| {
            drop(sinks);
            panic!("boom");
        })
        .expect("spawn");
    for _ in 0..2 {
        let fault = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("every sink hears the panic");
        assert!(fault.contains("test-worker panicked: boom"), "{fault}");
    }
    worker.stop();
    assert!(!worker.is_running());
    assert!(rx.try_recv().is_err(), "each sink fails once");
}

#[test]
fn a_body_that_returns_fails_nothing() {
    let (tx, rx) = mpsc::channel();
    let sink = reporting(&tx);
    let mut worker = Worker::new();
    worker
        .start("test-worker", Faults::of([&sink]), move |_| drop(sink))
        .expect("spawn");
    worker.stop();
    assert!(!worker.is_running());
    assert!(rx.try_recv().is_err());
}

#[test]
fn a_claim_releases_when_its_thread_panics() {
    let released = Arc::new(AtomicBool::new(false));
    let flag = released.clone();
    let (tx, rx) = mpsc::channel();
    let mut thread = Supervised::spawn(
        "test-claim",
        Latency::Interactive,
        move |fault| tx.send(fault).expect("receiver outlives the thread"),
        move |_| {
            let _claim = Claim::new(move || flag.store(true, Ordering::Release));
            panic!("claimed");
        },
    )
    .expect("spawn");
    thread.join();
    assert!(released.load(Ordering::Acquire));
    assert_eq!(rx.try_recv().as_deref(), Ok("test-claim panicked: claimed"));
    assert_eq!(thread.fault(), Some("test-claim panicked: claimed"));
}

#[test]
fn a_supervised_thread_says_whether_it_still_runs() {
    let (go, wait) = mpsc::channel::<()>();
    let mut thread = Supervised::spawn(
        "test-alive",
        Latency::Interactive,
        |_| {},
        move |_| {
            wait.recv().ok();
        },
    )
    .expect("spawn");
    assert!(thread.alive());
    go.send(()).expect("the thread waits");
    thread.join();
    assert!(!thread.alive());
    assert_eq!(thread.fault(), None);
}

#[test]
fn stopping_wakes_a_body_asleep_on_its_stop() {
    let (tx, rx) = mpsc::channel();
    let thread = Supervised::spawn(
        "test-sleep",
        Latency::Interactive,
        |_| {},
        move |stop| {
            tx.send(stop.sleep(Duration::from_secs(60)))
                .expect("receiver outlives the thread");
        },
    )
    .expect("spawn");
    let asked = Instant::now();
    drop(thread);
    assert!(
        asked.elapsed() < Duration::from_secs(5),
        "drop stops and joins"
    );
    assert_eq!(rx.try_recv(), Ok(false));
}

#[test]
fn a_thread_that_drops_its_own_handle_runs_out() {
    let (tx, rx) = mpsc::channel();
    let slot: Arc<std::sync::Mutex<Option<Supervised>>> = Arc::default();
    let own = slot.clone();
    let (go, wait) = mpsc::channel::<()>();
    let thread = Supervised::spawn(
        "test-self",
        Latency::Interactive,
        |_| {},
        move |_| {
            wait.recv().ok();
            let handle = own.lock().expect("lock").take();
            drop(handle);
            tx.send(()).expect("receiver outlives the thread");
        },
    )
    .expect("spawn");
    *slot.lock().expect("lock") = Some(thread);
    go.send(()).expect("the thread waits");
    rx.recv_timeout(Duration::from_secs(5))
        .expect("dropping its own handle does not join itself");
}

#[test]
fn a_caught_panic_hands_back_its_text() {
    assert_eq!(catch_panic(|| 7), Ok(7));
    assert_eq!(
        catch_panic(|| -> u8 { panic!("lost {}", 1) }),
        Err("lost 1".to_owned())
    );
}
