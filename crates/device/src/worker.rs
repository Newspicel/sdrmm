use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use crate::{DeviceError, FatalHandle, RxSink, SweepSink, schedule::Latency};

mod supervised;

pub use supervised::{Stop, Supervised, catch_panic, panic_text};

/// The fatal handlers a worker fails when its body panics. Built from the sinks the body feeds,
/// or [`Faults::none`] for a body that feeds none, so every worker says which.
#[derive(Clone, Debug)]
pub struct Faults(Vec<FatalHandle>);

impl Faults {
    #[must_use]
    pub fn of<'a>(sinks: impl IntoIterator<Item = &'a RxSink>) -> Self {
        Self(sinks.into_iter().map(RxSink::fatal_handle).collect())
    }

    #[must_use]
    pub fn of_sweep(sink: &SweepSink) -> Self {
        Self(vec![sink.fatal_handle()])
    }

    #[must_use]
    pub const fn none() -> Self {
        Self(Vec::new())
    }

    pub fn fail(&self, error: &DeviceError) {
        for handle in &self.0 {
            handle.fail(error.clone());
        }
    }
}

/// Runs `release` however the scope that holds it ends, a panic included, so a thread that dies
/// never leaves a radio armed or a slot claimed.
#[must_use = "a claim releases when it is dropped"]
pub struct Claim<F: FnOnce()>(Option<F>);

impl<F: FnOnce()> Claim<F> {
    pub const fn new(release: F) -> Self {
        Self(Some(release))
    }
}

impl<F: FnOnce()> Drop for Claim<F> {
    fn drop(&mut self) {
        if let Some(release) = self.0.take() {
            release();
        }
    }
}

/// A critical-latency thread a driver streams on, stopped by clearing its running flag.
#[derive(Debug, Default)]
pub struct Worker {
    running: Arc<AtomicBool>,
    thread: Option<Supervised>,
}

impl Worker {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub const fn is_running(&self) -> bool {
        self.thread.is_some()
    }

    #[must_use]
    pub fn flag(&self) -> Arc<AtomicBool> {
        self.running.clone()
    }

    /// Runs `body` on a critical-latency thread until it returns or the flag clears. A body that
    /// panics fails every handle in `faults`.
    pub fn start<F>(
        &mut self,
        name: &'static str,
        faults: Faults,
        body: F,
    ) -> Result<(), DeviceError>
    where
        F: FnOnce(&AtomicBool) + Send + 'static,
    {
        if self.is_running() {
            return Err(DeviceError::AlreadyStreaming);
        }
        self.running.store(true, Ordering::Release);
        let running = self.running.clone();
        let spawned = Supervised::spawn(
            name,
            Latency::Critical,
            move |fault| faults.fail(&DeviceError::Io(fault)),
            move |_| body(&running),
        );
        match spawned {
            Ok(thread) => {
                self.thread = Some(thread);
                Ok(())
            }
            Err(e) => {
                self.running.store(false, Ordering::Release);
                Err(e)
            }
        }
    }

    pub fn signal_stop(&self) {
        self.running.store(false, Ordering::Release);
    }

    pub fn stop(&mut self) {
        self.signal_stop();
        self.join();
    }

    pub fn join(&mut self) {
        if let Some(mut thread) = self.thread.take() {
            thread.join();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests;
