//! Owned, watched tasks and threads. Nothing else in the server spawns: every task has an owner
//! that aborts it on drop, and a panic is told when it happens, never lost.

use std::{
    borrow::Cow,
    collections::BTreeMap,
    future::Future,
    panic::AssertUnwindSafe,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    task::{Context, Poll},
    time::{Duration, Instant},
};

use futures::FutureExt;
use sdrmm_engine::Engine;
use sdrmm_wire::{ServerEvent, diagnostics::PartFault};
use tokio::{runtime::Handle, task::JoinHandle};

/// The first wait before a part that panicked runs again. It doubles with each panic in a row.
const FIRST_BACKOFF: Duration = Duration::from_millis(500);
/// The longest wait between runs, and how long a run must last to count as healthy again.
const MAX_BACKOFF: Duration = Duration::from_secs(30);

/// What a part does once it panicked. A part that returns is done either way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Restart {
    Never,
    OnPanic,
}

/// A panic caught at the edge of a task, thread or job, with the text it carried.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub(crate) struct Panicked(pub(crate) String);

/// Why an owned task gave no value.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Ended {
    #[error("crashed: {0}")]
    Panicked(Panicked),
    #[error("stopped")]
    Aborted,
    #[error("no runtime to run on")]
    NoRuntime,
}

impl From<tokio::task::JoinError> for Ended {
    fn from(error: tokio::task::JoinError) -> Self {
        match error.try_into_panic() {
            Ok(payload) => Self::Panicked(Panicked::from_payload(&*payload)),
            Err(_) => Self::Aborted,
        }
    }
}

impl Panicked {
    fn from_payload(payload: &(dyn std::any::Any + Send)) -> Self {
        Self(sdrmm_device::worker::panic_text(payload).to_owned())
    }
}

/// Runs `job` to its end on this thread, handing back a panic as a value.
pub(crate) fn run_job<T>(job: impl FnOnce() -> T) -> Result<T, Panicked> {
    std::panic::catch_unwind(AssertUnwindSafe(job))
        .map_err(|payload| Panicked::from_payload(&*payload))
}

/// Awaits `work`, handing back a panic as a value.
pub(crate) async fn catch<T>(work: impl Future<Output = T>) -> Result<T, Panicked> {
    AssertUnwindSafe(work)
        .catch_unwind()
        .await
        .map_err(|payload| Panicked::from_payload(&*payload))
}

/// Runs a blocking `job` on the runtime's blocking pool, handing back a panic as a value.
pub(crate) async fn blocking<T: Send + 'static>(
    job: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Panicked> {
    match tokio::task::spawn_blocking(move || run_job(job)).await {
        Ok(done) => done,
        Err(error) => Err(Panicked(error.to_string())),
    }
}

/// A task that ends when its owner lets go of it. Awaiting it gives its value or why it ended.
#[must_use = "dropping an owned task aborts it"]
#[derive(Debug)]
pub(crate) struct Owned<T> {
    handle: Option<JoinHandle<T>>,
}

impl<T> Owned<T> {
    const fn unstarted() -> Self {
        Self { handle: None }
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.handle.as_ref().is_none_or(JoinHandle::is_finished)
    }
}

impl<T> Future for Owned<T> {
    type Output = Result<T, Ended>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        match self.handle.as_mut() {
            Some(handle) => Pin::new(handle).poll(cx).map_err(Ended::from),
            None => Poll::Ready(Err(Ended::NoRuntime)),
        }
    }
}

impl<T> Drop for Owned<T> {
    fn drop(&mut self) {
        if let Some(handle) = &self.handle {
            handle.abort();
        }
    }
}

/// Runs `work` as a task named `name` on the current runtime. A panic is logged when it
/// happens and ends the task, so its owner sees it end.
pub(crate) fn spawn<T: Send + 'static>(
    name: impl Into<Cow<'static, str>>,
    work: impl Future<Output = T> + Send + 'static,
) -> Owned<T> {
    let name = name.into();
    let Ok(runtime) = Handle::try_current() else {
        tracing::error!(part = %name, "no runtime: {name} does not run");
        return Owned::unstarted();
    };
    spawn_on(&runtime, name, work)
}

/// [`spawn`] on `runtime`, for a caller outside the runtime's context.
#[expect(clippy::disallowed_methods, reason = "the one place a task is spawned")]
pub(crate) fn spawn_on<T: Send + 'static>(
    runtime: &Handle,
    name: impl Into<Cow<'static, str>>,
    work: impl Future<Output = T> + Send + 'static,
) -> Owned<T> {
    Owned {
        handle: Some(runtime.spawn(logged(name.into(), work))),
    }
}

async fn logged<T>(name: Cow<'static, str>, work: impl Future<Output = T>) -> T {
    match AssertUnwindSafe(work).catch_unwind().await {
        Ok(value) => value,
        Err(payload) => {
            let text = sdrmm_device::worker::panic_text(&*payload);
            tracing::error!(part = %name, "{name} crashed: {text}");
            std::panic::resume_unwind(payload)
        }
    }
}

/// Runs `work` to its end with no owner, for work that ends on its own: a download, or the
/// cleanup after its owner went. A panic is logged when it happens.
#[expect(
    clippy::disallowed_methods,
    reason = "the one place a task runs without an owner"
)]
pub(crate) fn detach(name: &'static str, work: impl Future<Output = ()> + Send + 'static) {
    let Ok(runtime) = Handle::try_current() else {
        tracing::error!(part = name, "no runtime: {name} does not run");
        return;
    };
    drop(runtime.spawn(logged(name.into(), work)));
}

/// A thread whose panic was told when it happened. Dropping it lets the thread run to its end.
#[derive(Debug)]
pub(crate) struct Thread {
    handle: std::thread::JoinHandle<()>,
}

impl Thread {
    pub(crate) fn is_finished(&self) -> bool {
        self.handle.is_finished()
    }

    /// Waits for the thread to end.
    pub(crate) fn join(self) {
        if self.handle.join().is_err() {
            tracing::error!("a supervised thread unwound past its guard");
        }
    }
}

/// Runs `work` on a thread named `name`. A panic is logged when it happens.
pub(crate) fn thread(name: &str, work: impl FnOnce() + Send + 'static) -> std::io::Result<Thread> {
    let part = name.to_owned();
    start_thread(name, move || {
        if let Err(panicked) = run_job(work) {
            tracing::error!(part, "{part} crashed: {panicked}");
        }
    })
}

#[expect(
    clippy::disallowed_methods,
    reason = "the one place a thread is spawned"
)]
fn start_thread(name: &str, body: impl FnOnce() + Send + 'static) -> std::io::Result<Thread> {
    let handle = std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(body)?;
    Ok(Thread { handle })
}

/// The server's parts and what went wrong with them. A part that panics posts one error naming
/// it, counts toward the diagnostics, and runs again when its restart says so. Clones share one
/// supervisor.
#[derive(Clone, Default)]
pub(crate) struct Supervisor {
    inner: Arc<Inner>,
}

#[derive(Default)]
struct Inner {
    engine: Weak<Engine>,
    faults: Mutex<BTreeMap<String, PartFault>>,
    kept: Mutex<Vec<Kept>>,
    #[cfg(test)]
    probes: Mutex<BTreeMap<String, Arc<probe::Probe>>>,
}

struct Kept {
    name: Cow<'static, str>,
    task: Owned<()>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Supervisor {
    pub(crate) fn new(engine: Weak<Engine>) -> Self {
        Self {
            inner: Arc::new(Inner {
                engine,
                ..Inner::default()
            }),
        }
    }

    /// Runs the task `make` builds as the part `name`. Its first run is built now, so what it
    /// subscribes to it hears from this moment.
    pub(crate) fn task<F, Fut>(
        &self,
        name: impl Into<Cow<'static, str>>,
        restart: Restart,
        mut make: F,
    ) -> Owned<()>
    where
        F: FnMut() -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let first = make();
        self.run_part(name.into(), restart, first, Some(make))
    }

    /// [`Supervisor::task`] for work that runs once, such as a scan the operator started.
    pub(crate) fn task_once<Fut>(&self, name: impl Into<Cow<'static, str>>, work: Fut) -> Owned<()>
    where
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.run_part(name.into(), Restart::Never, work, None::<fn() -> Fut>)
    }

    /// [`Supervisor::task`] for a background part the supervisor keeps until it stops.
    pub(crate) fn keep<F, Fut>(&self, name: impl Into<Cow<'static, str>>, restart: Restart, make: F)
    where
        F: FnMut() -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let name = name.into();
        let task = self.task(name.clone(), restart, make);
        self.hold(name, task);
    }

    /// [`Supervisor::keep`] for work that runs once, such as a server on a bound port.
    pub(crate) fn keep_once<Fut>(&self, name: impl Into<Cow<'static, str>>, work: Fut)
    where
        Fut: Future<Output = ()> + Send + 'static,
    {
        let name = name.into();
        let task = self.task_once(name.clone(), work);
        self.hold(name, task);
    }

    /// Keeps a part named `name` that runs the blocking `step` every `period`. A step that panics
    /// is told and the next one runs on time.
    pub(crate) fn every<F>(&self, name: &'static str, period: Duration, step: F)
    where
        F: Fn() + Send + Sync + 'static,
    {
        let step = Arc::new(step);
        let inner = Arc::downgrade(&self.inner);
        self.keep(name, Restart::OnPanic, move || {
            ticks(inner.clone(), name, period, step.clone())
        });
    }

    /// Runs `work` on a thread named `name` as the part `name`, again after a panic when
    /// `restart` says so. The panic is told on the thread when it happens.
    pub(crate) fn thread<F>(
        &self,
        name: impl Into<Cow<'static, str>>,
        restart: Restart,
        work: F,
    ) -> std::io::Result<Thread>
    where
        F: Fn() + Send + 'static,
    {
        let watcher = self.watcher(name.into());
        let label = watcher.name.clone();
        start_thread(&label, move || {
            let mut backoff = Backoff::default();
            loop {
                let began = Instant::now();
                let Err(panicked) = run_job(&work) else {
                    return;
                };
                watcher.fault(&panicked);
                if restart == Restart::Never {
                    return;
                }
                std::thread::sleep(backoff.after(began));
            }
        })
    }

    /// [`Supervisor::thread`] for work that runs once: a panic is told and ends the thread.
    pub(crate) fn thread_once(
        &self,
        name: impl Into<Cow<'static, str>>,
        work: impl FnOnce() + Send + 'static,
    ) -> std::io::Result<Thread> {
        let watcher = self.watcher(name.into());
        let label = watcher.name.clone();
        start_thread(&label, move || {
            if let Err(panicked) = run_job(work) {
                watcher.fault(&panicked);
            }
        })
    }

    /// Runs one blocking step of the part `name` on the blocking pool. A panic is told and gives
    /// None, so the part goes on with its next step.
    pub(crate) async fn step<T: Send + 'static>(
        &self,
        name: &str,
        job: impl FnOnce() -> T + Send + 'static,
    ) -> Option<T> {
        blocking(job)
            .await
            .map_err(|panicked| self.report(name, &panicked))
            .ok()
    }

    /// Tells that the part `name` panicked: one error event, a log line and a count.
    pub(crate) fn report(&self, name: &str, panicked: &Panicked) {
        report(&self.inner, name, panicked);
    }

    /// Every part that panicked since the server started, by name.
    pub(crate) fn faults(&self) -> Vec<PartFault> {
        lock(&self.inner.faults).values().cloned().collect()
    }

    /// Stops every part the supervisor keeps.
    pub(crate) fn stop(&self) {
        let kept = std::mem::take(&mut *lock(&self.inner.kept));
        for part in kept {
            tracing::debug!(part = %part.name, "stopping");
        }
    }

    /// Keeps `task` and lets go of the kept parts that ended.
    fn hold(&self, name: Cow<'static, str>, task: Owned<()>) {
        let mut kept = lock(&self.inner.kept);
        kept.retain(|kept| !kept.task.is_finished());
        kept.push(Kept { name, task });
    }

    fn run_part<F, Fut>(
        &self,
        name: Cow<'static, str>,
        restart: Restart,
        first: Fut,
        make: Option<F>,
    ) -> Owned<()>
    where
        F: FnMut() -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let watcher = self.watcher(name);
        let Ok(runtime) = Handle::try_current() else {
            watcher.fault(&Panicked("no runtime to run on".to_owned()));
            return Owned::unstarted();
        };
        let name = watcher.name.clone();
        spawn_on(&runtime, name, supervise(watcher, restart, first, make))
    }

    fn watcher(&self, name: Cow<'static, str>) -> Watcher {
        Watcher {
            #[cfg(test)]
            probe: probe::register(&self.inner, &name),
            inner: Arc::downgrade(&self.inner),
            name,
        }
    }
}

fn report(inner: &Inner, name: &str, panicked: &Panicked) {
    let message = format!("{} crashed: {panicked}", capitalized(name));
    tracing::error!(part = name, "{message}");
    lock(&inner.faults)
        .entry(name.to_owned())
        .and_modify(|fault| {
            fault.count += 1;
            fault.last.clone_from(&panicked.0);
        })
        .or_insert_with(|| PartFault {
            part: name.to_owned(),
            count: 1,
            last: panicked.0.clone(),
        });
    if let Some(engine) = inner.engine.upgrade() {
        engine.emit_event(ServerEvent::Error { message });
    }
}

fn capitalized(name: &str) -> String {
    let mut chars = name.chars();
    chars
        .next()
        .map_or_default(|first| first.to_uppercase().chain(chars).collect())
}

/// What a run loop needs from its supervisor, held weakly so a kept part never keeps its
/// supervisor alive.
struct Watcher {
    name: Cow<'static, str>,
    inner: Weak<Inner>,
    #[cfg(test)]
    probe: Arc<probe::Probe>,
}

impl Watcher {
    fn fault(&self, panicked: &Panicked) {
        if let Some(inner) = self.inner.upgrade() {
            report(&inner, &self.name, panicked);
        } else {
            tracing::error!(part = %self.name, "{} crashed: {panicked}", self.name);
        }
    }
}

#[derive(Default)]
struct Backoff {
    next: Option<Duration>,
}

impl Backoff {
    /// How long to wait after a run that began at `began` panicked.
    fn after(&mut self, began: Instant) -> Duration {
        let wait = match self.next {
            Some(next) if began.elapsed() < MAX_BACKOFF => next,
            _ => FIRST_BACKOFF,
        };
        self.next = Some((wait * 2).min(MAX_BACKOFF));
        wait
    }
}

async fn ticks<F>(inner: Weak<Inner>, name: &'static str, period: Duration, step: Arc<F>)
where
    F: Fn() + Send + Sync + 'static,
{
    let mut tick = tokio::time::interval(period);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        let Some(inner) = inner.upgrade() else {
            return;
        };
        let step = step.clone();
        Supervisor { inner }.step(name, move || step()).await;
    }
}

async fn supervise<F, Fut>(watcher: Watcher, restart: Restart, first: Fut, mut make: Option<F>)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = ()>,
{
    let mut next = Some(first);
    let mut backoff = Backoff::default();
    loop {
        let Some(work) = next.take().or_else(|| make.as_mut().map(|make| make())) else {
            return;
        };
        let began = Instant::now();
        #[cfg(test)]
        let work = probe::crashable(&watcher.probe, work);
        let Err(panicked) = catch(work).await else {
            return;
        };
        watcher.fault(&panicked);
        if restart == Restart::Never {
            return;
        }
        tokio::time::sleep(backoff.after(began)).await;
    }
}

#[cfg(test)]
pub(crate) mod probe;

#[cfg(test)]
mod tests;
