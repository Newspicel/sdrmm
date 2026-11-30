//! Threads that serve the engine for its whole life. Each waits without holding the engine and
//! holds it for one tick at a time, so no service keeps the engine alive, and a tick that panics
//! is counted where the pipeline health reads it instead of ending the service unheard.

use std::{
    sync::{
        Arc, Mutex, PoisonError, Weak,
        atomic::{AtomicU64, Ordering},
        mpsc::{Receiver, RecvTimeoutError},
    },
    time::{Duration, Instant},
};

use arc_swap::ArcSwapOption;
use sdrmm_device::{Latency, Stop, Supervised, catch_panic};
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

    /// Every engine thread that has panicked, services and encoders alike.
    #[must_use]
    pub fn thread_faults(&self) -> Vec<ThreadFault> {
        let mut faults = self.services.faults();
        faults.extend(self.encoders().faults());
        faults
    }
}

#[cfg(test)]
mod tests;
