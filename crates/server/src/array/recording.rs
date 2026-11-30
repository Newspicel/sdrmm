use std::{sync::Arc, time::Duration};

use sdrmm_wire::{ArrayRecordingRequest, NodeBody, ProblemSource};

use crate::{
    AppState,
    problems::Refusals,
    resolved::{Follower, Part},
    rest::{AppError, active_workspace, lock_gate},
};

/// How often an array set recording is checked for a take to start.
const RECHECK: Duration = Duration::from_secs(2);

/// Keeps whether the array records in the active workspace's state.
pub(super) fn remember(state: &AppState, node: &str, on: bool) -> Result<(), AppError> {
    let _serialized = lock_gate(&state.apply_gate);
    let active = active_workspace(&state.store)?;
    let mut saved = active.state;
    if saved.set_array_recording(node, on) {
        state.store.put_workspace_state(active.info.id, &saved)?;
    }
    Ok(())
}

/// Starts a take for every array the operator left recording, after a restart or a switch and
/// once the array runs.
pub(crate) const FOLLOWER: Follower = Follower::new(
    Part {
        name: "array recordings",
        source: ProblemSource::ArrayRecorder,
    },
    |_| Some(Arc::new(settle)),
)
.every(RECHECK);

fn settle(state: &AppState, refusals: &mut Refusals) {
    let Ok(active) = active_workspace(&state.store) else {
        return;
    };
    let idle: Vec<String> = state
        .engine
        .array_statuses()
        .into_iter()
        .filter(|status| status.recording.is_none())
        .map(|status| status.node)
        .collect();
    let resumed = active
        .snapshot
        .graph
        .nodes
        .iter()
        .filter(|node| matches!(node.body, NodeBody::Array(_)))
        .filter(|node| active.state.records_array(&node.id) && idle.contains(&node.id));
    for node in resumed {
        let started = state
            .engine
            .start_array_recording(&node.id, &ArrayRecordingRequest::default());
        refusals.outcome([&node.id], started);
    }
}
