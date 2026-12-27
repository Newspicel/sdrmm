use std::{
    io::Write as _,
    net::{TcpListener, TcpStream},
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use sdrmm_device::{Claim, DeviceError, Latency, Stop, Supervised};
use sdrmm_iqlink::{CONTROL_PORT, Reply};

use crate::iio::Paths;

const HANDOVER: Duration = Duration::from_secs(2);
const HANDOVER_POLL: Duration = Duration::from_millis(20);
const SESSION_THREAD: &str = "iqlinkd-session";

mod cpu;
mod iio;
#[cfg(target_os = "linux")]
mod keepalive;
mod loss;
#[cfg(target_os = "linux")]
mod mapped;
mod packets;
mod ring;
mod session;
mod udp;

fn main() -> ExitCode {
    let port = match port(std::env::args().skip(1)) {
        Ok(port) => port,
        Err(usage) => {
            eprintln!("{usage}");
            return ExitCode::FAILURE;
        }
    };
    let listener = match TcpListener::bind(("0.0.0.0", port)) {
        Ok(listener) => listener,
        Err(e) => {
            eprintln!("iqlinkd: cannot listen on {port}: {e}");
            return ExitCode::FAILURE;
        }
    };
    eprintln!("iqlinkd: listening on {port}");
    let mut sessions = Sessions::default();
    for control in listener.incoming() {
        match control.map(|control| sessions.admit(control)) {
            Ok(Ok(())) => {}
            Ok(Err(e)) => eprintln!("iqlinkd: {e}"),
            Err(e) => eprintln!("iqlinkd: accept: {e}"),
        }
    }
    ExitCode::SUCCESS
}

/// A supervised thread whose panic is told on stderr, where this daemon logs.
fn supervised(
    name: &'static str,
    body: impl FnOnce(Stop) + Send + 'static,
) -> Result<Supervised, DeviceError> {
    Supervised::spawn(
        name,
        Latency::Ordinary,
        |fault| eprintln!("iqlinkd: {fault}"),
        body,
    )
}

fn port(mut args: impl Iterator<Item = String>) -> Result<u16, String> {
    let usage = || "usage: sdrmm-iqlinkd [--port N]".to_string();
    match (args.next().as_deref(), args.next(), args.next()) {
        (None, _, _) => Ok(CONTROL_PORT),
        (Some("--port"), Some(port), None) => port.parse().map_err(|_| usage()),
        _ => Err(usage()),
    }
}

/// The one session slot and the threads that hold it or wait for it, each kept until it ends.
#[derive(Default)]
struct Sessions {
    busy: Arc<AtomicBool>,
    threads: Vec<Supervised>,
}

impl Sessions {
    fn admit(&mut self, control: TcpStream) -> Result<(), DeviceError> {
        self.threads.retain(Supervised::alive);
        let busy = self.busy.clone();
        let thread = supervised(SESSION_THREAD, move |halt| {
            let Some(_slot) = slot(&busy, Instant::now() + HANDOVER, &halt) else {
                refuse(&control);
                return;
            };
            serve(control);
        })?;
        self.threads.push(thread);
        Ok(())
    }
}

fn serve(control: TcpStream) {
    let peer = control
        .peer_addr()
        .map_or_else(|_| "unknown".to_string(), |peer| peer.to_string());
    match session::serve(control, &Paths::default()) {
        Ok(()) => eprintln!("iqlinkd: session from {peer} ended"),
        Err(e) => eprintln!("iqlinkd: session from {peer}: {e}"),
    }
}

fn refuse(mut control: &TcpStream) {
    let refusal = Reply::Refused("another session is streaming".to_string());
    if let Err(e) = control.write_all(refusal.line().as_bytes()) {
        eprintln!("iqlinkd: refusing a second session: {e}");
    }
}

/// The one session slot, freed however its holder ends, a panic included. `None` when it stays
/// taken past `deadline`.
fn slot(busy: &AtomicBool, deadline: Instant, halt: &Stop) -> Option<Claim<impl FnOnce()>> {
    claim(busy, deadline, halt).then(|| Claim::new(|| busy.store(false, Ordering::Release)))
}

fn claim(busy: &AtomicBool, deadline: Instant, halt: &Stop) -> bool {
    loop {
        if !busy.swap(true, Ordering::AcqRel) {
            return true;
        }
        if Instant::now() >= deadline || !halt.sleep(HANDOVER_POLL) {
            return false;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;

    fn args(list: &[&str]) -> impl Iterator<Item = String> {
        list.iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .into_iter()
    }

    #[test]
    fn the_port_defaults_and_can_be_moved() {
        assert_eq!(port(args(&[])), Ok(CONTROL_PORT));
        assert_eq!(port(args(&["--port", "4000"])), Ok(4000));
        assert!(port(args(&["--port"])).is_err());
        assert!(port(args(&["--port", "x"])).is_err());
        assert!(port(args(&["--port", "1", "2"])).is_err());
    }

    #[test]
    fn a_session_that_panics_is_heard_and_frees_the_slot() {
        let busy = Arc::new(AtomicBool::new(false));
        let held = busy.clone();
        let mut session = supervised("test-session", move |halt| {
            let _slot = slot(&held, Instant::now() + HANDOVER, &halt).expect("a free slot");
            assert!(held.load(Ordering::Acquire));
            panic!("boom");
        })
        .expect("spawn");
        session.join();
        assert_eq!(session.fault(), Some("test-session panicked: boom"));
        assert!(!busy.load(Ordering::Acquire));
    }

    #[test]
    fn a_session_told_to_stop_gives_up_waiting_for_the_slot() {
        let busy = Arc::new(AtomicBool::new(true));
        let taken = busy.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut session = supervised("test-session", move |halt| {
            let got = slot(&taken, Instant::now() + Duration::from_secs(60), &halt).is_some();
            tx.send(got).expect("the test outlives the session");
        })
        .expect("spawn");
        session.stop_and_join();
        assert!(!rx.try_recv().expect("the session returned"));
        assert!(busy.load(Ordering::Acquire), "the holder keeps the slot");
    }

    #[test]
    fn a_session_waits_for_the_previous_one_to_hand_over() {
        let busy = Arc::new(AtomicBool::new(true));
        let releaser = {
            let busy = busy.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(50));
                busy.store(false, Ordering::Release);
            })
        };
        let halt = Stop::default();
        assert!(claim(&busy, Instant::now() + Duration::from_secs(2), &halt));
        releaser.join().expect("releaser");
        assert!(!claim(
            &busy,
            Instant::now() + Duration::from_millis(30),
            &halt
        ));
    }
}
