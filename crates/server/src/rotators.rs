use std::{
    collections::HashMap,
    sync::{Arc, Mutex, mpsc},
};

use sdrmm_wire::{
    CONTROL_PORT, NodeBody, RotatorAxes, RotatorLink, RotatorNode, RotatorStatus, ServerEvent,
};

use crate::{
    AppState,
    resolved::Resolved,
    supervise::{Restart, Thread},
};

mod driver;
mod gs232;
mod link;
mod plan;
mod rotctld;
mod virtual_mount;
mod winegard;

use driver::Driver;

#[derive(Clone, Debug, PartialEq)]
struct Follow {
    wired: bool,
    settings: RotatorNode,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Connection {
    link: RotatorLink,
    axes: RotatorAxes,
}

#[derive(Clone, Debug, PartialEq)]
struct Wanted {
    node: String,
    connection: Connection,
    follow: Follow,
}

struct Worker {
    connection: Connection,
    follow: Arc<Mutex<Follow>>,
    wake: mpsc::Sender<()>,
    handle: Thread,
}

#[derive(Default)]
pub(crate) struct RotatorHub {
    workers: Mutex<HashMap<String, Worker>>,
    /// Drivers told to stop that may still hold their link; a successor waits one out before
    /// it opens the same port.
    retiring: Mutex<HashMap<String, Thread>>,
    statuses: Arc<Mutex<HashMap<String, RotatorStatus>>>,
}

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl RotatorHub {
    pub(crate) fn snapshot(&self) -> Vec<ServerEvent> {
        locked(&self.statuses)
            .values()
            .map(|status| ServerEvent::RotatorUpdate {
                status: Box::new(status.clone()),
            })
            .collect()
    }

    pub(crate) fn status(&self, node: &str) -> Option<RotatorStatus> {
        locked(&self.statuses).get(node).cloned()
    }

    pub(crate) fn reconcile(&self, state: &AppState) {
        let wanted = wanted(&state.resolved.current());
        let mut workers = locked(&self.workers);
        let stale: Vec<String> = workers
            .iter()
            .filter(|(node, worker)| {
                !wanted
                    .iter()
                    .any(|want| want.node == **node && want.connection == worker.connection)
            })
            .map(|(node, _)| node.clone())
            .collect();
        for node in stale {
            if let Some(worker) = workers.remove(&node) {
                self.retire(&node, worker);
            }
        }
        for want in wanted {
            if let Some(worker) = workers.get(&want.node) {
                *locked(&worker.follow) = want.follow;
                let _ = worker.wake.send(());
                continue;
            }
            if let Some(worker) = self.spawn(state, want.clone()) {
                workers.insert(want.node, worker);
            }
        }
    }

    fn retire(&self, node: &str, worker: Worker) {
        let Worker { handle, wake, .. } = worker;
        drop(wake);
        locked(&self.statuses).remove(node);
        let mut retiring = locked(&self.retiring);
        retiring.retain(|_, held| !held.is_finished());
        retiring.insert(node.to_owned(), handle);
    }

    fn spawn(&self, state: &AppState, want: Wanted) -> Option<Worker> {
        let (wake, woken) = mpsc::channel();
        let follow = Arc::new(Mutex::new(want.follow));
        let predecessor = locked(&self.retiring).remove(&want.node);
        let mut driver = Driver::new(
            want.node.clone(),
            want.connection.clone(),
            follow.clone(),
            self.statuses.clone(),
            predecessor,
            state,
        );
        let crashed = driver.shows_crash();
        let drive = move || driver.run(&woken);
        match state
            .supervisor
            .thread_or("rotator", Restart::OnPanic, drive, crashed)
        {
            Ok(handle) => Some(Worker {
                connection: want.connection,
                follow,
                wake,
                handle,
            }),
            Err(error) => {
                tracing::error!(%error, node = want.node, "could not start a rotator");
                None
            }
        }
    }
}

impl Drop for RotatorHub {
    fn drop(&mut self) {
        let workers: Vec<Worker> = locked(&self.workers).drain().map(|(_, w)| w).collect();
        let retiring: Vec<Thread> = locked(&self.retiring)
            .drain()
            .map(|(_, handle)| handle)
            .collect();
        let handles = workers
            .into_iter()
            .map(|worker| {
                drop(worker.wake);
                worker.handle
            })
            .collect::<Vec<_>>();
        for handle in handles.into_iter().chain(retiring) {
            handle.stop();
        }
    }
}

fn wanted(resolved: &Resolved) -> Vec<Wanted> {
    resolved
        .graph
        .nodes
        .iter()
        .filter_map(|node| match &node.body {
            NodeBody::Rotator(settings) => Some(Wanted {
                node: node.id.clone(),
                connection: Connection {
                    link: settings.link.clone()?,
                    axes: settings.axes,
                },
                follow: Follow {
                    wired: !resolved.patch.feeds(&node.id, CONTROL_PORT).is_empty(),
                    settings: settings.clone(),
                },
            }),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests;
