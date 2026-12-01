//! A way for tests to crash a running part and count its runs.

use std::{
    future::Future,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use futures::FutureExt;
use tokio::sync::Notify;

use super::{Inner, Supervisor, lock};

pub(crate) const INJECTED: &str = "a panic injected by a test";

#[derive(Default)]
pub(crate) struct Probe {
    crash: Notify,
    runs: AtomicU64,
}

pub(super) fn register(inner: &Inner, name: &str) -> Arc<Probe> {
    lock(&inner.probes)
        .entry(name.to_owned())
        .or_default()
        .clone()
}

/// Runs `work` until it ends or a test crashes it.
pub(super) async fn crashable(probe: &Probe, work: impl Future<Output = ()>) {
    probe.runs.fetch_add(1, Ordering::AcqRel);
    tokio::select! {
        biased;
        () = probe.crash.notified() => panic!("{INJECTED}"),
        () = work => {}
    }
}

impl Probe {
    /// Counts a run of a thread's work, and panics if a test crashed the part since its last.
    pub(super) fn begin(&self) {
        self.runs.fetch_add(1, Ordering::AcqRel);
        assert!(self.crash.notified().now_or_never().is_none(), "{INJECTED}");
    }
}

impl Supervisor {
    /// The parts this supervisor keeps, by name.
    pub(crate) fn names(&self) -> Vec<String> {
        lock(&self.inner.kept)
            .iter()
            .map(|kept| kept.name.to_string())
            .collect()
    }

    /// Makes the part `name` panic: a task where it runs or next starts, a thread when its work
    /// next starts.
    pub(crate) fn crash(&self, name: &str) {
        register(&self.inner, name).crash.notify_one();
    }

    /// How often the part `name` started a run.
    pub(crate) fn runs(&self, name: &str) -> u64 {
        lock(&self.inner.probes)
            .get(name)
            .map_or(0, |probe| probe.runs.load(Ordering::Acquire))
    }
}
