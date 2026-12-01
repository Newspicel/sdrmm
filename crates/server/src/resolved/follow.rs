use std::{sync::Arc, time::Duration};

use sdrmm_wire::ProblemSource;
use tokio::{
    sync::watch,
    time::{Interval, MissedTickBehavior},
};

use super::Resolved;
use crate::{AppState, problems::Refusals, supervise::Restart};

/// A background part that keeps the server in line with the patch, and the source its
/// refusals land under on their nodes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Part {
    pub(crate) name: &'static str,
    pub(crate) source: ProblemSource,
}

impl Part {
    /// One pass of the part: what `step` refuses replaces what the part said before.
    pub(crate) fn pass<T>(self, state: &AppState, step: impl FnOnce(&mut Refusals) -> T) -> T {
        state.problems.pass(&state.engine, self.source, step)
    }

    /// Takes refusals a run of the part gathered in steps of its own as all it says.
    pub(crate) fn settle(self, state: &AppState, refusals: &Refusals) {
        state.problems.settle(&state.engine, self.source, refusals);
    }
}

pub(crate) type Step = Arc<dyn Fn(&AppState, &mut Refusals) + Send + Sync>;

/// A part that follows the patch and can refuse a node. Its step runs now, after every patch
/// change and on its other beats, each run one pass of its part, so the only way it tells a
/// node what it could not do is a refusal that lands on that node.
#[derive(Clone, Copy)]
pub(crate) struct Follower {
    pub(crate) part: Part,
    /// Builds the step, or None where the part cannot run, such as without a runtime.
    pub(crate) start: fn(&AppState) -> Option<Step>,
    beats: Beats,
}

/// When a step runs besides now and after every patch change.
#[derive(Clone, Copy, Default)]
struct Beats {
    /// Again on a clock, for what no patch change announces.
    recheck: Option<Duration>,
    /// Again whenever this ticks.
    wake: Option<fn(&AppState) -> watch::Receiver<u64>>,
    /// Again once this turns true: something waits that only the step takes.
    waiting: Option<fn(&AppState) -> watch::Receiver<bool>>,
}

impl Follower {
    pub(crate) const fn new(part: Part, start: fn(&AppState) -> Option<Step>) -> Self {
        Self {
            part,
            start,
            beats: Beats {
                recheck: None,
                wake: None,
                waiting: None,
            },
        }
    }

    /// Runs the step again every `period`, for what no patch change announces.
    pub(crate) const fn every(self, period: Duration) -> Self {
        Self {
            beats: Beats {
                recheck: Some(period),
                ..self.beats
            },
            ..self
        }
    }

    /// Runs the step again whenever the watch `wake` gives ticks.
    pub(crate) const fn woken_by(self, wake: fn(&AppState) -> watch::Receiver<u64>) -> Self {
        Self {
            beats: Beats {
                wake: Some(wake),
                ..self.beats
            },
            ..self
        }
    }

    /// Runs the step again once the watch `waiting` gives turns true, for what waits on the
    /// step to take it.
    pub(crate) const fn taking(self, waiting: fn(&AppState) -> watch::Receiver<bool>) -> Self {
        Self {
            beats: Beats {
                waiting: Some(waiting),
                ..self.beats
            },
            ..self
        }
    }
}

/// One beat of a follower's step, as a pass of its part.
pub(crate) fn beat(state: &AppState, part: Part, step: &Step) {
    part.pass(state, |refusals| step(state, refusals));
}

/// Builds `follower`'s step and runs one pass of it, giving back what it refused.
#[cfg(test)]
pub(crate) fn once(state: &AppState, follower: Follower) -> Refusals {
    let step = (follower.start)(state).expect("the part runs here");
    follower.part.pass(state, |refusals| {
        step(state, refusals);
        refusals.clone()
    })
}

/// Keeps `follower` in line with the patch. A step that panics is told and the part goes on.
pub(crate) fn follow(state: &AppState, follower: Follower) {
    let Some(step) = (follower.start)(state) else {
        return;
    };
    let part = follower.part;
    let run: Run = Arc::new(move |state: &AppState| beat(state, part, &step));
    keep(state, part.name, follower.beats, run);
}

/// Runs `apply` now and after every patch change, as the background part `name`, for a part
/// that refuses no node: what it does shows in its own status. A part that can refuse a node
/// is a [`Follower`].
pub(crate) fn track<F>(state: &AppState, name: &'static str, apply: F)
where
    F: Fn(&AppState) + Send + Sync + 'static,
{
    keep(state, name, Beats::default(), Arc::new(apply));
}

/// [`track`] for a part that also runs every `period`, for what no patch change announces.
pub(crate) fn track_every<F>(state: &AppState, name: &'static str, period: Duration, apply: F)
where
    F: Fn(&AppState) + Send + Sync + 'static,
{
    let beats = Beats {
        recheck: Some(period),
        ..Beats::default()
    };
    keep(state, name, beats, Arc::new(apply));
}

type Run = Arc<dyn Fn(&AppState) + Send + Sync>;

fn keep(state: &AppState, name: &'static str, beats: Beats, run: Run) {
    let kept = state.clone();
    state.supervisor.keep(name, Restart::OnPanic, move || {
        follow_patch(kept.clone(), name, beats, run.clone())
    });
}

async fn follow_patch(state: AppState, name: &'static str, beats: Beats, run: Run) {
    let mut changes = state.resolved.subscribe();
    let mut clock = beats.recheck.map(clock);
    let mut wake = beats.wake.map(|wake| wake(&state));
    let mut waiting = beats.waiting.map(|waiting| waiting(&state));
    loop {
        let ran_on = changes.borrow_and_update().clone();
        let (app, step) = (state.clone(), run.clone());
        state.supervisor.step(name, move || step(&app)).await;
        state.resolved.followed(name, ran_on);
        let woken = Wakes {
            wake: wake.as_mut(),
            waiting: waiting.as_mut(),
        };
        if !next_beat(&mut changes, clock.as_mut(), woken).await {
            return;
        }
    }
}

/// The watches that wake a step besides the patch and the clock.
struct Wakes<'a> {
    wake: Option<&'a mut watch::Receiver<u64>>,
    waiting: Option<&'a mut watch::Receiver<bool>>,
}

fn clock(period: Duration) -> Interval {
    let mut clock = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
    clock.set_missed_tick_behavior(MissedTickBehavior::Skip);
    clock
}

/// Waits for the next reason to run: false once the patch has no more changes to give.
async fn next_beat(
    changes: &mut watch::Receiver<Arc<Resolved>>,
    clock: Option<&mut Interval>,
    wakes: Wakes<'_>,
) -> bool {
    tokio::select! {
        changed = changes.changed() => changed.is_ok(),
        () = tick(clock) => true,
        () = woken(wakes.wake) => true,
        () = owed(wakes.waiting) => true,
    }
}

async fn tick(clock: Option<&mut Interval>) {
    match clock {
        Some(clock) => {
            clock.tick().await;
        }
        None => std::future::pending().await,
    }
}

async fn woken(wake: Option<&mut watch::Receiver<u64>>) {
    if let Some(wake) = wake
        && wake.changed().await.is_ok()
    {
        return;
    }
    std::future::pending::<()>().await;
}

/// Waits for news that something waits. What the last step already took is no news, and what
/// it left is none either, so a step that takes nothing cannot spin.
async fn owed(waiting: Option<&mut watch::Receiver<bool>>) {
    if let Some(waiting) = waiting {
        while waiting.changed().await.is_ok() {
            if *waiting.borrow() {
                return;
            }
        }
    }
    std::future::pending::<()>().await;
}
