//! Work that waits for a burst of engine events to end.

use std::{
    sync::{Arc, Weak},
    time::Duration,
};

use sdrmm_wire::ServerEvent;
use tokio::{
    sync::broadcast::{Receiver, error::RecvError},
    time::Instant,
};

use super::{Inner, Restart, Supervisor};

/// When a burst of events is over: once none came for `idle`, and `max_wait` after its first
/// at the latest.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Burst {
    pub(crate) idle: Duration,
    pub(crate) max_wait: Duration,
}

impl Burst {
    /// Waits for an event `wanted` picks and for the burst it starts to end. None when the
    /// events ended before a burst began, else whether more can come.
    async fn next(
        self,
        events: &mut Receiver<ServerEvent>,
        wanted: fn(&ServerEvent) -> bool,
    ) -> Option<bool> {
        loop {
            match events.recv().await {
                Ok(event) if !wanted(&event) => {}
                Ok(_) | Err(RecvError::Lagged(_)) => break,
                Err(RecvError::Closed) => return None,
            }
        }
        let hard = Instant::now() + self.max_wait;
        let mut idle = Instant::now() + self.idle;
        loop {
            tokio::select! {
                () = tokio::time::sleep_until(idle.min(hard)) => return Some(true),
                received = events.recv() => match received {
                    Ok(event) if !wanted(&event) => {}
                    Ok(_) | Err(RecvError::Lagged(_)) => idle = Instant::now() + self.idle,
                    Err(RecvError::Closed) => return Some(false),
                },
            }
        }
    }
}

impl Supervisor {
    /// Keeps a part named `name` that runs the blocking `step` after each burst of the engine
    /// events `wanted` picks. A step that panics is told and the next burst runs it again.
    pub(crate) fn after_bursts<F>(
        &self,
        name: &'static str,
        burst: Burst,
        wanted: fn(&ServerEvent) -> bool,
        step: F,
    ) where
        F: Fn() + Send + Sync + 'static,
    {
        let step = Arc::new(step);
        let inner = Arc::downgrade(&self.inner);
        self.keep(name, Restart::OnPanic, move || {
            let events = inner
                .upgrade()
                .and_then(|inner| inner.engine.upgrade())
                .map(|engine| engine.subscribe_events());
            let heard = Heard {
                burst,
                wanted,
                events,
            };
            bursts(inner.clone(), name, heard, step.clone())
        });
    }
}

/// The events a part waits on and what makes a burst of them.
struct Heard {
    burst: Burst,
    wanted: fn(&ServerEvent) -> bool,
    events: Option<Receiver<ServerEvent>>,
}

async fn bursts<F>(inner: Weak<Inner>, name: &'static str, heard: Heard, step: Arc<F>)
where
    F: Fn() + Send + Sync + 'static,
{
    let Some(mut events) = heard.events else {
        return;
    };
    while let Some(open) = heard.burst.next(&mut events, heard.wanted).await {
        let Some(inner) = inner.upgrade() else {
            return;
        };
        let step = step.clone();
        Supervisor { inner }.step(name, move || step()).await;
        if !open {
            return;
        }
    }
}

#[cfg(test)]
mod tests;
