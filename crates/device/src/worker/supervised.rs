use std::{
    any::Any,
    panic::{self, AssertUnwindSafe},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU8, Ordering},
    },
    thread::{self, JoinHandle, Thread},
    time::{Duration, Instant},
};

use crate::{
    DeviceError,
    schedule::{self, Latency},
};

/// The text a panic carried, or a stand-in when it carried none.
#[must_use]
pub fn panic_text(payload: &(dyn Any + Send)) -> &str {
    if let Some(text) = payload.downcast_ref::<&'static str>() {
        text
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.as_str()
    } else {
        "no message"
    }
}

/// Runs `work` and hands back the text of a panic instead of unwinding further, so one unit of
/// work that fails never takes its thread with it.
pub fn catch_panic<T>(work: impl FnOnce() -> T) -> Result<T, String> {
    panic::catch_unwind(AssertUnwindSafe(work)).map_err(|payload| panic_text(&*payload).to_owned())
}

const RUN: u8 = 0;
const STOP: u8 = 1;
#[cfg(any(test, feature = "test-util"))]
const CRASH: u8 = 2;

/// Asks a supervised thread to end. Clones share one flag.
#[derive(Clone, Debug, Default)]
pub struct Stop(Arc<AtomicU8>);

impl Stop {
    #[must_use]
    pub fn requested(&self) -> bool {
        let state = self.0.load(Ordering::Acquire);
        #[cfg(any(test, feature = "test-util"))]
        assert!(state != CRASH, "a panic injected by a test");
        state != RUN
    }

    pub fn request(&self) {
        self.0.store(STOP, Ordering::Release);
    }

    /// Sleeps `period` on the thread this stop belongs to, or less when a stop is asked for.
    /// True when the whole period passed.
    #[must_use]
    pub fn sleep(&self, period: Duration) -> bool {
        let deadline = Instant::now() + period;
        loop {
            if self.requested() {
                return false;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return true;
            }
            thread::park_timeout(left);
        }
    }
}

/// A named thread that is never lost: a panic in its body is recorded, logged and handed to
/// `on_fault`, the owner can ask whether it still runs, and dropping it stops and joins it. A
/// thread that drops its own handle runs out instead of joining itself.
#[derive(Debug)]
#[must_use = "dropping a supervised thread stops it"]
pub struct Supervised {
    stop: Stop,
    fault: Arc<OnceLock<String>>,
    handle: Option<JoinHandle<()>>,
}

impl Supervised {
    /// Spawns `body` on a thread named `name` at `latency`. `body` gets the stop it should
    /// watch. If it panics, `on_fault` hears "{name} panicked: {text}" on the same thread.
    pub fn spawn<F, B>(
        name: impl Into<String>,
        latency: Latency,
        on_fault: F,
        body: B,
    ) -> Result<Self, DeviceError>
    where
        F: FnOnce(String) + Send + 'static,
        B: FnOnce(Stop) + Send + 'static,
    {
        let name = name.into();
        let stop = Stop::default();
        let fault = Arc::new(OnceLock::new());
        let (label, watched, recorded) = (name.clone(), stop.clone(), fault.clone());
        let handle = thread::Builder::new()
            .name(name.clone())
            .spawn(move || {
                schedule::claim(latency);
                if let Err(text) = catch_panic(move || body(watched)) {
                    let fault: &String =
                        recorded.get_or_init(|| format!("{label} panicked: {text}"));
                    tracing::error!("{fault}");
                    on_fault(fault.clone());
                }
            })
            .map_err(|e| DeviceError::Io(format!("spawn {name}: {e}")))?;
        Ok(Self {
            stop,
            fault,
            handle: Some(handle),
        })
    }

    /// True until the body returns or panics.
    #[must_use]
    pub fn alive(&self) -> bool {
        self.handle
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
    }

    /// What the body's panic said, once it has panicked.
    #[must_use]
    pub fn fault(&self) -> Option<&str> {
        self.fault.get().map(String::as_str)
    }

    /// The body's thread, for an owner that wakes it when it parks.
    #[must_use]
    pub fn thread(&self) -> Option<&Thread> {
        self.handle.as_ref().map(JoinHandle::thread)
    }

    /// Lets go of the thread without stopping it: it runs on until its body returns, and a
    /// panic in it is still recorded, logged and handed to `on_fault`.
    pub fn detach(mut self) {
        self.stop = Stop::default();
        self.handle = None;
    }

    /// Asks the body to end and wakes it if it sleeps on its [`Stop`], without waiting.
    pub fn signal_stop(&self) {
        self.stop.request();
        if let Some(handle) = &self.handle {
            handle.thread().unpark();
        }
    }

    /// Makes the body panic the next time it looks at its [`Stop`], so a test can prove the
    /// panic is heard.
    #[cfg(any(test, feature = "test-util"))]
    pub fn inject_panic(&self) {
        self.stop.0.store(CRASH, Ordering::Release);
        if let Some(handle) = &self.handle {
            handle.thread().unpark();
        }
    }

    pub fn stop_and_join(&mut self) {
        self.signal_stop();
        self.join();
    }

    /// Waits for the thread to end. Called from the thread itself it returns at once.
    pub fn join(&mut self) {
        let Some(handle) = self.handle.take() else {
            return;
        };
        if handle.thread().id() == thread::current().id() {
            return;
        }
        if let Err(payload) = handle.join() {
            tracing::error!(
                panic = panic_text(&*payload),
                "a supervised thread's fault handler panicked"
            );
        }
    }
}

impl Drop for Supervised {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}
