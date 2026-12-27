//! Publishes the takes a crash cut off, at the start and once more when their data has settled.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use sdrmm_recorder::{Recovery, SETTLED_AFTER, recover_unfinished, recover_waiting};
use sdrmm_wire::StateScope;

use crate::{
    AppState,
    rest::{lock_gate, reconcile_recordings},
    supervise::{Restart, blocking},
};

const RETRY_AFTER: Duration = SETTLED_AFTER.saturating_add(Duration::from_secs(1));

/// Recovers what settled before this start and hands back the takes that changed too recently.
pub(crate) fn sweep(dir: &Path) -> Vec<PathBuf> {
    match recover_unfinished(dir) {
        Ok(recovery) => {
            tell(&recovery);
            for stem in &recovery.waiting {
                tracing::info!(stem = %stem.display(), "a take a crash cut off waits to settle");
            }
            recovery.waiting
        }
        Err(error) => {
            tracing::warn!(
                dir = %dir.display(),
                %error,
                "could not look for takes a crash cut off"
            );
            Vec::new()
        }
    }
}

pub(crate) fn retry_later(state: &AppState, waiting: Vec<PathBuf>) {
    if waiting.is_empty() {
        return;
    }
    let kept = state.clone();
    state
        .supervisor
        .keep("take recovery", Restart::Never, move || {
            let (state, waiting) = (kept.clone(), waiting.clone());
            async move {
                tokio::time::sleep(RETRY_AFTER).await;
                if let Err(panicked) = blocking(move || retry(&state, &waiting)).await {
                    tracing::error!(%panicked, "recovering takes crashed");
                }
            }
        });
}

pub(crate) fn retry(state: &AppState, waiting: &[PathBuf]) {
    let recovery = recover_waiting(waiting);
    tell(&recovery);
    for stem in &recovery.waiting {
        tracing::warn!(stem = %stem.display(), "a take a crash cut off still changes, left alone");
    }
    if recovery.recovered.is_empty() {
        return;
    }
    if let Some(dir) = state.engine.recordings_dir() {
        let _gate = lock_gate(&state.recordings_gate);
        if let Err(error) = reconcile_recordings(dir, &state.store) {
            tracing::warn!(?error, "could not index a recovered recording");
        }
    }
    state.engine.emit_scope(StateScope::Recordings);
}

fn tell(recovery: &Recovery) {
    for stem in &recovery.recovered {
        tracing::info!(stem = %stem.display(), "recovered a take a crash cut off");
    }
    for (stem, error) in &recovery.failed {
        tracing::warn!(
            stem = %stem.display(),
            %error,
            "could not recover a take a crash cut off"
        );
    }
}
