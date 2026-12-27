use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{RecvTimeoutError, sync_channel},
    },
    time::Duration,
};

use crate::DeviceError;

/// How often a wait on a server looks whether the capture was stopped.
pub const STOP_POLL: Duration = Duration::from_millis(50);

/// Why a dial ended that a stopped capture no longer waits for.
#[must_use]
pub fn stopped() -> DeviceError {
    DeviceError::Io("stopped while connecting".to_string())
}

/// Runs a dial nothing can interrupt on a thread of its own and lets go of it once `running`
/// clears, so stopping a radio never waits out a server that does not answer.
pub fn while_running<T: Send + 'static>(
    running: &AtomicBool,
    dial: impl FnOnce() -> Result<T, DeviceError> + Send + 'static,
) -> Result<T, DeviceError> {
    if !running.load(Ordering::Acquire) {
        return Err(stopped());
    }
    let (done, answer) = sync_channel(1);
    std::thread::Builder::new()
        .name("sdrmm-dial".to_string())
        .spawn(move || drop(done.send(dial())))
        .map_err(|error| DeviceError::Io(format!("cannot spawn a dial: {error}")))?;
    loop {
        match answer.recv_timeout(STOP_POLL) {
            Ok(dialled) => return dialled,
            Err(RecvTimeoutError::Disconnected) => {
                return Err(DeviceError::Io("the dial ended unanswered".to_string()));
            }
            Err(RecvTimeoutError::Timeout) if running.load(Ordering::Acquire) => {}
            Err(RecvTimeoutError::Timeout) => return Err(stopped()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Instant};

    use super::*;

    #[test]
    fn a_dial_hands_back_its_answer() {
        let running = AtomicBool::new(true);
        assert_eq!(while_running(&running, || Ok(7)).expect("answered"), 7);
    }

    #[test]
    fn a_stop_lets_go_of_a_dial_that_hangs() {
        let running = Arc::new(AtomicBool::new(true));
        let (release, held) = std::sync::mpsc::channel::<()>();
        let stopper = running.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            stopper.store(false, Ordering::Release);
        });
        let started = Instant::now();
        let dialled = while_running(&running, move || {
            let _ = held.recv_timeout(Duration::from_secs(30));
            Ok(())
        });
        assert!(dialled.is_err());
        assert!(started.elapsed() < Duration::from_secs(5));
        drop(release);
    }
}
