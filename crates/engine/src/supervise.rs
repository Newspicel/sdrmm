//! Threads that serve the engine for its whole life. Each waits without holding the engine and
//! holds it for one tick at a time, so no service keeps the engine alive, and a tick that panics
//! is counted where the pipeline health reads it instead of ending the service unheard.

use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex, PoisonError, Weak,
        atomic::{AtomicU64, Ordering},
        mpsc::{Receiver, RecvTimeoutError},
    },
    time::{Duration, Instant},
};

use arc_swap::ArcSwapOption;
use sdrmm_device::{DeviceError, Latency, Stop, Supervised, catch_panic};
use sdrmm_wire::{ServerEvent, StateScope, ThreadFault};

use crate::{Engine, EngineError};

/// The longest a service waits before it looks at its stop again.
pub(crate) const STOP_POLL: Duration = Duration::from_millis(100);

/// A thread that serves the engine: it waits for work without the engine, then runs a tick
/// with it.
pub(crate) trait Service: Send + 'static {
    type Wake: Send;

    /// Blocks until there is work. `None` ends the service.
    fn wait(&mut self, stop: &Stop) -> Option<Self::Wake>;

    fn tick(&mut self, engine: &Arc<Engine>, wake: Self::Wake);
}

/// A service that ticks every `interval`.
pub(crate) struct Every<F>(pub(crate) Duration, pub(crate) F);

impl<F: FnMut(&Arc<Engine>) + Send + 'static> Service for Every<F> {
    type Wake = ();

    fn wait(&mut self, stop: &Stop) -> Option<()> {
        stop.sleep(self.0).then_some(())
    }

    fn tick(&mut self, engine: &Arc<Engine>, (): ()) {
        (self.1)(engine);
    }
}

/// A service that ticks once for each item its channel carries, until every sender is gone.
pub(crate) struct Inbox<T, F>(pub(crate) Receiver<T>, pub(crate) F);

impl<T: Send + 'static, F: FnMut(&Arc<Engine>, T) + Send + 'static> Service for Inbox<T, F> {
    type Wake = T;

    fn wait(&mut self, stop: &Stop) -> Option<T> {
        loop {
            match receive(stop, &self.0, None) {
                Received::Item(item) => return Some(item),
                Received::Idle => {}
                Received::Closed => return None,
            }
        }
    }

    fn tick(&mut self, engine: &Arc<Engine>, item: T) {
        (self.1)(engine, item);
    }
}

pub(crate) enum Received<T> {
    Item(T),
    /// `until` passed with nothing on the channel.
    Idle,
    /// Every sender is gone, or a stop was asked for.
    Closed,
}

/// Receives from `rx` until `until`, looking at `stop` at least every [`STOP_POLL`].
pub(crate) fn receive<T>(stop: &Stop, rx: &Receiver<T>, until: Option<Instant>) -> Received<T> {
    loop {
        if stop.requested() {
            return Received::Closed;
        }
        let slice = until.map_or(STOP_POLL, |until| {
            until
                .saturating_duration_since(Instant::now())
                .min(STOP_POLL)
        });
        if slice.is_zero() {
            return Received::Idle;
        }
        match rx.recv_timeout(slice) {
            Ok(item) => return Received::Item(item),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Received::Closed,
        }
    }
}

/// How a thread has fared: how often it panicked and what it said last.
#[derive(Debug, Default)]
pub(crate) struct Health {
    panics: AtomicU64,
    last: ArcSwapOption<String>,
}

impl Health {
    pub(crate) fn record(&self, fault: String) {
        let panics = self.panics.fetch_add(1, Ordering::Relaxed) + 1;
        if panics.is_power_of_two() {
            tracing::error!(panics, "{fault}");
        }
        self.last.store(Some(Arc::new(fault)));
    }

    pub(crate) fn fault(&self, thread: &str, node: Option<&str>) -> Option<ThreadFault> {
        let error = self.last.load_full()?;
        Some(ThreadFault {
            thread: thread.to_owned(),
            node: node.map(str::to_owned),
            panics: self.panics.load(Ordering::Relaxed),
            error: error.as_ref().clone(),
        })
    }
}

/// The faults of helper threads by thread and node, each with its count and what it said
/// last: publishers, reclaimers, coders and the like. They start deep in a runtime, far from
/// any engine, so the process keeps them.
static HELPERS: Mutex<BTreeMap<Helper, Filed>> = Mutex::new(BTreeMap::new());

/// A helper thread's name and the node it serves, if any.
type Helper = (String, Option<String>);

/// How often a helper thread panicked and what it said last.
type Filed = (u64, String);

/// Files a helper thread's panic where [`Engine::thread_faults`] reads it, under `node` when
/// the thread serves one.
pub(crate) fn report(thread: &str, node: Option<&str>, error: String) {
    let mut faults = HELPERS.lock().unwrap_or_else(PoisonError::into_inner);
    let (panics, last) = faults
        .entry((thread.to_owned(), node.map(str::to_owned)))
        .or_default();
    *panics += 1;
    if panics.is_power_of_two() {
        tracing::error!(panics = *panics, "{error}");
    }
    *last = error;
}

/// What a helper thread named `name` does with its own panic: it files it.
pub(crate) fn reported(name: &str) -> impl FnOnce(String) + Send + 'static + use<> {
    let thread = name.to_owned();
    move |fault| report(&thread, None, fault)
}

/// Starts a helper thread whose panic is filed by [`report`].
pub(crate) fn helper(
    name: &str,
    latency: Latency,
    body: impl FnOnce(Stop) + Send + 'static,
) -> Result<Supervised, DeviceError> {
    Supervised::spawn(name, latency, reported(name), body)
}

/// Runs one unit of a helper thread's work. A panic in it is filed and `None` comes back, so
/// the thread serves on.
pub(crate) fn unit<T>(work: impl FnOnce() -> T) -> Option<T> {
    catch_panic(work)
        .map_err(|text| {
            let current = std::thread::current();
            let name = current.name().unwrap_or("helper");
            report(name, None, format!("{name} panicked: {text}"));
        })
        .ok()
}

pub(crate) fn helper_faults() -> Vec<ThreadFault> {
    HELPERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|((thread, node), (panics, error))| ThreadFault {
            thread: thread.clone(),
            node: node.clone(),
            panics: *panics,
            error: error.clone(),
        })
        .collect()
}

struct Running {
    name: &'static str,
    health: Arc<Health>,
    thread: Supervised,
}

impl Running {
    /// What the service said when it panicked, or that it ended while the engine still needs it.
    fn fault(&self) -> Option<ThreadFault> {
        self.health.fault(self.name, None).or_else(|| {
            (!self.thread.alive()).then(|| ThreadFault {
                thread: self.name.to_owned(),
                node: None,
                panics: 0,
                error: format!("{} stopped", self.name),
            })
        })
    }
}

/// Every service the engine runs. Dropped last with the engine, so each is stopped and joined.
#[derive(Default)]
pub(crate) struct Services(Mutex<Vec<Running>>);

impl Drop for Services {
    /// Asks every service to stop before any is joined, so they wind down together.
    fn drop(&mut self) {
        for running in self
            .0
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
        {
            running.thread.signal_stop();
        }
    }
}

impl Services {
    fn faults(&self) -> Vec<ThreadFault> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter_map(Running::fault)
            .collect()
    }
}

fn told(engine: &Engine) {
    engine.emit(ServerEvent::StateChanged {
        scope: StateScope::All,
    });
}

fn serve<S: Service>(engine: &Weak<Engine>, mut service: S, stop: &Stop, health: &Health) {
    while !stop.requested() {
        let Some(wake) = service.wait(stop) else {
            return;
        };
        let Some(engine) = engine.upgrade() else {
            return;
        };
        if let Err(text) = catch_panic(|| service.tick(&engine, wake)) {
            let name = std::thread::current()
                .name()
                .unwrap_or("service")
                .to_owned();
            health.record(format!("{name} panicked: {text}"));
            told(&engine);
        }
    }
}

impl Engine {
    /// Runs `service` on a thread named `name` until it ends or the engine goes.
    pub(crate) fn spawn_service<S: Service>(
        self: &Arc<Self>,
        name: &'static str,
        service: S,
    ) -> Result<(), EngineError> {
        let health = Arc::new(Health::default());
        let (weak, served) = (Arc::downgrade(self), health.clone());
        let (faulted, reported) = (Arc::downgrade(self), health.clone());
        let thread = Supervised::spawn(
            name,
            Latency::Ordinary,
            move |fault| {
                reported.record(fault);
                if let Some(engine) = faulted.upgrade() {
                    told(&engine);
                }
            },
            move |stop| serve(&weak, service, &stop, &served),
        )?;
        self.services
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Running {
                name,
                health,
                thread,
            });
        Ok(())
    }

    /// Every engine thread that has panicked: services, encoders and helpers alike, a decoder's
    /// helpers among them.
    #[must_use]
    pub fn thread_faults(&self) -> Vec<ThreadFault> {
        let mut faults = self.services.faults();
        faults.extend(self.encoders().faults());
        faults.extend(helper_faults());
        faults.extend(sdrmm_decoder::helper::faults());
        faults
    }
}

#[cfg(test)]
mod tests;
