use std::time::Instant;

use sdrmm_wire::StateScope;
use tokio::sync::watch;

use crate::{AppState, auth::Identity, phones::SessionGuard, supervise};

pub(super) struct RateBudget {
    tokens: f64,
    capacity: f64,
    per_second: f64,
    refilled: Instant,
}

impl RateBudget {
    pub(super) fn new(capacity: f64, per_second: f64) -> Self {
        Self {
            tokens: capacity,
            capacity,
            per_second,
            refilled: Instant::now(),
        }
    }

    pub(super) fn take(&mut self) -> bool {
        let now = Instant::now();
        let earned = now.duration_since(self.refilled).as_secs_f64() * self.per_second;
        self.tokens = (self.tokens + earned).min(self.capacity);
        self.refilled = now;
        if self.tokens < 1.0 {
            return false;
        }
        self.tokens -= 1.0;
        true
    }
}

/// A phone's socket session. Dropped without `leave`, as when its session task panics, it still
/// leaves on a task of its own, so the phone does not stay online.
pub(super) struct PhoneLink {
    state: AppState,
    guard: Option<SessionGuard>,
    revoked: watch::Receiver<bool>,
}

impl PhoneLink {
    pub(super) async fn join(state: &AppState, identity: &Identity) -> Option<Self> {
        let phone = identity.phone()?.to_owned();
        let (guard, first) = state.phones.join(&phone);
        if first {
            let app = state.clone();
            let marked =
                tokio::task::spawn_blocking(move || app.gps.phone_online(&app, &phone)).await;
            if let Err(error) = marked {
                tracing::warn!(%error, "marking a phone online stopped");
            }
            state.engine.emit_scope(StateScope::Phones);
        }
        Some(Self {
            state: state.clone(),
            revoked: guard.revoked.clone(),
            guard: Some(guard),
        })
    }

    pub(super) fn revoked(&self) -> watch::Receiver<bool> {
        self.revoked.clone()
    }

    pub(super) async fn leave(mut self) {
        if let Some(guard) = self.guard.take() {
            depart(self.state.clone(), guard).await;
        }
    }
}

impl Drop for PhoneLink {
    fn drop(&mut self) {
        let Some(guard) = self.guard.take() else {
            return;
        };
        if tokio::runtime::Handle::try_current().is_ok() {
            supervise::detach("phone departure", depart(self.state.clone(), guard));
            return;
        }
        let phone = guard.phone.clone();
        if self.state.phones.leave(guard) {
            self.state.gps.phone_offline(&self.state, &phone);
        }
    }
}

async fn depart(state: AppState, guard: SessionGuard) {
    let phone = guard.phone.clone();
    state.phones.touch(&phone);
    if state.phones.leave(guard) {
        let app = state.clone();
        let marked = tokio::task::spawn_blocking(move || app.gps.phone_offline(&app, &phone)).await;
        if let Err(error) = marked {
            tracing::warn!(%error, "marking a phone offline stopped");
        }
    }
    crate::phones::flush(state.phones.clone()).await;
    state.engine.emit_scope(StateScope::Phones);
}

pub(super) async fn revoked(signal: &mut Option<watch::Receiver<bool>>) {
    if let Some(signal) = signal {
        let fired = signal.wait_for(|revoked| *revoked).await.is_ok();
        if fired {
            return;
        }
    }
    std::future::pending::<()>().await;
}
