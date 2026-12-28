//! Owned, watched tasks and threads. Nothing else in the server spawns: every task has an owner
//! that aborts it on drop, and a panic is told when it happens, never lost.

use std::{
    borrow::Cow,
    collections::BTreeMap,
    future::Future,
    panic::AssertUnwindSafe,
    pin::Pin,
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak},
    task::{Context, Poll},
    time::{Duration, Instant},
};

use futures::FutureExt;
use sdrmm_engine::Engine;
use sdrmm_wire::{ServerEvent, diagnostics::PartFault};
use tokio::{runtime::Handle, sync::Notify, task::JoinHandle};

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

    /// What a part shows as its own error once it panicked.
    pub(crate) fn shown(&self) -> String {
        format!("Crashed: {self}")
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

/// A thread whose panic was told when it happened. Dropping it lets the thread run to its end,
/// through every run its restart still owes it.
#[derive(Debug)]
pub(crate) struct Thread {
    handle: std::thread::JoinHandle<()>,
    stop: Arc<Stop>,
}

impl Thread {
    pub(crate) fn is_finished(&self) -> bool {
        self.handle.is_finished()
    }

    /// Waits for the thread to finish its work, through every run its restart still owes it.
    /// For work that ends by itself, or was told to by its owner.
    pub(crate) fn join(self) {
        if self.handle.join().is_err() {
            tracing::error!("a supervised thread unwound past its guard");
        }
    }

    /// Lets the run in progress end and starts no other, then waits for the thread: one that
    /// waits to run again after a panic ends now. For an owner that lets go of the part.
    pub(crate) fn stop(self) {
        self.stop.ask();
        self.join();
    }
}

/// Whether the owner of a thread stopped it.
#[derive(Debug, Default)]
struct Stop {
    asked: Mutex<bool>,
    told: Condvar,
}

impl Stop {
    fn ask(&self) {
        *lock(&self.asked) = true;
        self.told.notify_all();
    }

    /// Waits `time`, or less once asked: true when asked.
    fn asked_within(&self, time: Duration) -> bool {
        let (asked, _) = self
            .told
            .wait_timeout_while(lock(&self.asked), time, |asked| !*asked)
            .unwrap_or_else(PoisonError::into_inner);
        *asked
    }
}

/// Runs `work` on a thread named `name`. A panic is logged when it happens.
pub(crate) fn thread(name: &str, work: impl FnOnce() + Send + 'static) -> std::io::Result<Thread> {
    let part = name.to_owned();
    start_thread(name, move |_| {
        if let Err(panicked) = run_job(work) {
            tracing::error!(part, "{part} crashed: {panicked}");
        }
    })
}

#[expect(
    clippy::disallowed_methods,
    reason = "the one place a thread is spawned"
)]
fn start_thread(name: &str, body: impl FnOnce(&Stop) + Send + 'static) -> std::io::Result<Thread> {
    let stop = Arc::new(Stop::default());
    let asked = stop.clone();
    let handle = std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || body(&asked))?;
    Ok(Thread { handle, stop })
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
        self.start(name.into(), move |watcher| {
            supervise(watcher, restart, first, make)
        })
    }

    /// [`Supervisor::task`] for work that runs once, such as a scan the operator started. It
    /// never runs again, so `crashed` puts right what a panic left behind, such as a status that
    /// still reads running.
    pub(crate) fn task_once<Fut, C>(
        &self,
        name: impl Into<Cow<'static, str>>,
        work: Fut,
        crashed: C,
    ) -> Owned<()>
    where
        Fut: Future<Output = ()> + Send + 'static,
        C: FnOnce(&Panicked) + Send + 'static,
    {
        self.start(name.into(), move |watcher| async move {
            if let Err(panicked) = watcher.run(work).await {
                watcher.settle(|| crashed(&panicked));
            }
        })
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

    /// [`Supervisor::every`] for a part with work only at times. While `busy` says it has none,
    /// no timer runs: the part waits for `wake`, which whoever brings work gives.
    pub(crate) fn every_while<B, F>(
        &self,
        name: &'static str,
        period: Duration,
        wake: Arc<Notify>,
        busy: B,
        step: F,
    ) where
        B: Fn() -> bool + Send + Sync + 'static,
        F: Fn() + Send + Sync + 'static,
    {
        let gate = Arc::new((wake, busy));
        let step = Arc::new(step);
        let inner = Arc::downgrade(&self.inner);
        self.keep(name, Restart::OnPanic, move || {
            let (gate, inner, step) = (gate.clone(), inner.clone(), step.clone());
            async move {
                let (wake, busy) = &*gate;
                let mut tick = ticker(period);
                loop {
                    while !busy() {
                        wake.notified().await;
                    }
                    if !tick_step(&mut tick, &inner, name, &step).await {
                        return;
                    }
                }
            }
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
        F: FnMut() + Send + 'static,
    {
        self.thread_or(name, restart, work, |_| {})
    }

    /// [`Supervisor::thread`] for a part with a status of its own: `crashed` hears each panic
    /// once it was told, and shows the part down until it runs again.
    pub(crate) fn thread_or<F, C>(
        &self,
        name: impl Into<Cow<'static, str>>,
        restart: Restart,
        mut work: F,
        crashed: C,
    ) -> std::io::Result<Thread>
    where
        F: FnMut() + Send + 'static,
        C: Fn(&Panicked) + Send + 'static,
    {
        let watcher = self.watcher(name.into());
        let label = watcher.name.clone();
        start_thread(&label, move |stop| {
            let mut backoff = Backoff::default();
            loop {
                let began = Instant::now();
                let Err(panicked) = watcher.job(&mut work) else {
                    return;
                };
                watcher.settle(|| crashed(&panicked));
                if restart == Restart::Never || stop.asked_within(backoff.after(began)) {
                    return;
                }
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

    /// Waits for the kept parts in `names` to end, once they were told to.
    pub(crate) async fn finished(&self, names: &[&str]) {
        let parts: Vec<Kept> = lock(&self.inner.kept)
            .extract_if(.., |kept| names.contains(&&*kept.name))
            .collect();
        for Kept { name, task } in parts {
            if let Err(error) = task.await {
                tracing::warn!(part = %name, %error, "ended before it finished");
            }
        }
    }

    /// Keeps `task` and lets go of the kept parts that ended.
    fn hold(&self, name: Cow<'static, str>, task: Owned<()>) {
        let mut kept = lock(&self.inner.kept);
        kept.retain(|kept| !kept.task.is_finished());
        kept.push(Kept { name, task });
    }

    /// Runs what `part` makes of its watcher as the task of the part `name`.
    fn start<Fut>(&self, name: Cow<'static, str>, part: impl FnOnce(Watcher) -> Fut) -> Owned<()>
    where
        Fut: Future<Output = ()> + Send + 'static,
    {
        let watcher = self.watcher(name);
        let Ok(runtime) = Handle::try_current() else {
            watcher.fault(&Panicked("no runtime to run on".to_owned()));
            return Owned::unstarted();
        };
        let name = watcher.name.clone();
        spawn_on(&runtime, name, part(watcher))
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

    /// Awaits one run of the part's task and tells its panic.
    async fn run(&self, work: impl Future<Output = ()>) -> Result<(), Panicked> {
        #[cfg(test)]
        let work = probe::crashable(&self.probe, work);
        catch(work)
            .await
            .inspect_err(|panicked| self.fault(panicked))
    }

    /// Runs the part's thread work once and tells its panic.
    fn job(&self, work: impl FnOnce()) -> Result<(), Panicked> {
        run_job(|| {
            #[cfg(test)]
            self.probe.begin();
            work();
        })
        .inspect_err(|panicked| self.fault(panicked))
    }

    /// Lets the part put right what its panic left behind. A panic in that is told too.
    fn settle(&self, crashed: impl FnOnce()) {
        if let Err(panicked) = run_job(crashed) {
            self.fault(&panicked);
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
    let mut tick = ticker(period);
    while tick_step(&mut tick, &inner, name, &step).await {}
}

fn ticker(period: Duration) -> tokio::time::Interval {
    let mut tick = tokio::time::interval(period);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    tick
}

/// Runs `step` at the next tick; false once the supervisor is gone.
async fn tick_step<F>(
    tick: &mut tokio::time::Interval,
    inner: &Weak<Inner>,
    name: &'static str,
    step: &Arc<F>,
) -> bool
where
    F: Fn() + Send + Sync + 'static,
{
    tick.tick().await;
    let Some(inner) = inner.upgrade() else {
        return false;
    };
    let step = step.clone();
    Supervisor { inner }.step(name, move || step()).await;
    true
}

async fn supervise<F, Fut>(watcher: Watcher, restart: Restart, first: Fut, mut make: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = ()>,
{
    let mut next = Some(first);
    let mut backoff = Backoff::default();
    loop {
        let work = next.take().unwrap_or_else(&mut make);
        let began = Instant::now();
        if watcher.run(work).await.is_ok() || restart == Restart::Never {
            return;
        }
        tokio::time::sleep(backoff.after(began)).await;
    }
}

mod burst;
pub(crate) use burst::Burst;

#[cfg(test)]
pub(crate) mod probe;

#[cfg(test)]
mod tests;
