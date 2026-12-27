use std::{
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use sdrmm_wire::{
    ControlAck, ControlCommand, ControlVerb, HuntAction, NodeAction, NodeBody, PatchNode,
    ProblemSource, ScanAction, ScanSettings, StateSnapshot, SweepJob, SweepStatus,
};

use crate::{
    AppState, control,
    problems::Refusals,
    resolved::{Follower, Part, Resolved},
    rest::AppError,
};

/// How often a sweep waiting for its decoder is tried again.
const RECHECK: Duration = Duration::from_secs(2);

/// Holds the operator's start or stop and the server's resume apart, so neither lands halfway
/// through the other.
#[derive(Default)]
pub(crate) struct SweepGate(Mutex<()>);

impl SweepGate {
    pub(crate) fn hold(&self) -> MutexGuard<'_, ()> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The control a scanner or hunt node sends for `action`, None for any other pair.
pub(crate) fn command(action: sdrmm_wire::NodeAction, body: &NodeBody) -> Option<ControlCommand> {
    use sdrmm_wire::NodeAction;
    let job = match (action, body) {
        (NodeAction::Scan(action), NodeBody::Scanner(scanner)) => SweepJob::Scan {
            settings: scanner.settings.clone(),
            action,
        },
        (NodeAction::Hunt(action), NodeBody::Hunt(hunt)) => SweepJob::Hunt {
            params: hunt.sweep,
            action,
        },
        _ => return None,
    };
    Some(ControlCommand::Sweep(job))
}

/// Keeps in the node what the operator did: whether it runs, and the scan's lockouts.
pub(crate) fn remember(
    state: &AppState,
    node: &str,
    command: &ControlCommand,
    acks: &[ControlAck],
    author: Option<&str>,
) -> Result<(), AppError> {
    let ControlCommand::Sweep(job) = command else {
        return Ok(());
    };
    let taken = acks.iter().any(|ack| ack.error.is_none());
    let running = match control::runs(job) {
        Some(true) if taken => Some(true),
        Some(false) => Some(false),
        _ => None,
    };
    let lockouts = lockouts(acks);
    crate::remember::edit_node(state, node, author, |body| {
        kept(body, running, lockouts.as_deref())
    })
}

fn lockouts(acks: &[ControlAck]) -> Option<Vec<f64>> {
    acks.iter().find_map(|ack| match ack.sweep.as_deref() {
        Some(SweepStatus::Scan(status)) => Some(status.settings.lockouts.clone()),
        _ => None,
    })
}

fn kept(body: &mut NodeBody, running: Option<bool>, lockouts: Option<&[f64]>) -> bool {
    let before = body.clone();
    match body {
        NodeBody::Scanner(scanner) => {
            if let Some(on) = running {
                scanner.running = on;
            }
            if let Some(held) = lockouts {
                held.clone_into(&mut scanner.settings.lockouts);
            }
        }
        NodeBody::Hunt(hunt) => {
            if let Some(on) = running {
                hunt.running = on;
            }
        }
        _ => {}
    }
    *body != before
}

/// Starts every scan and hunt the patch says runs and stops the rest, whenever the patch moves
/// and while a decoder it waits for comes up.
pub(crate) const FOLLOWER: Follower = Follower::new(
    Part {
        name: "sweeps",
        source: ProblemSource::Sweep,
    },
    |_| Some(Arc::new(settle)),
)
.every(RECHECK);

fn settle(state: &AppState, refusals: &mut Refusals) {
    let _held = state.sweeps.hold();
    let resolved = state.resolved.current();
    let live = state.engine.snapshot();
    for node in &resolved.graph.nodes {
        if let Some(text) = sweep(state, &resolved, &live, node) {
            refusals.refuse(&node.id, text);
        }
    }
}

/// Brings one scan or hunt in line, and gives the real refusal if its decoder said no.
fn sweep(
    state: &AppState,
    resolved: &Resolved,
    live: &StateSnapshot,
    node: &PatchNode,
) -> Option<String> {
    let on = running(&node.body)?;
    let steps = steps(&node.body, on, sweeping(live, node))?;
    if !control::takes(&resolved.patch, &node.id, ControlVerb::Sweep) {
        return None;
    }
    let mut refusal = None;
    for step in steps {
        let command = command(step, &node.body)?;
        let acks = state
            .control
            .deliver(&state.engine, &resolved.patch, &node.id, &command);
        refusal = refusal.or_else(|| fault(&acks));
    }
    refusal
}

/// What it takes to bring node and engine in line: a start or a stop where one has a sweep and
/// the other does not, and a stop before the start where a running scan has been edited, since
/// a scan reads its settings once, when it starts.
fn steps(body: &NodeBody, on: bool, live: Option<Sweeping<'_>>) -> Option<Vec<NodeAction>> {
    match (on, live) {
        (true, None) => Some(vec![action(body, true)?]),
        (false, Some(_)) => Some(vec![action(body, false)?]),
        (true, Some(Sweeping::Scan(running))) if edited(body, running) => {
            Some(vec![action(body, false)?, action(body, true)?])
        }
        _ => None,
    }
}

/// Whether the operator changed a running scan. The engine fills in the decoder, its lane and
/// the measurement bandwidth, so only what the node itself carries is compared.
fn edited(body: &NodeBody, running: &ScanSettings) -> bool {
    let NodeBody::Scanner(scanner) = body else {
        return false;
    };
    let asked = ScanSettings {
        channel: running.channel,
        lane: running.lane,
        node: running.node.clone(),
        measure_bw_hz: scanner.settings.measure_bw_hz.or(running.measure_bw_hz),
        ..scanner.settings.clone()
    };
    asked != *running
}

const fn running(body: &NodeBody) -> Option<bool> {
    match body {
        NodeBody::Scanner(scanner) => Some(scanner.running),
        NodeBody::Hunt(hunt) => Some(hunt.running),
        _ => None,
    }
}

const fn action(body: &NodeBody, on: bool) -> Option<sdrmm_wire::NodeAction> {
    use sdrmm_wire::NodeAction;
    match (body, on) {
        (NodeBody::Scanner(_), true) => Some(NodeAction::Scan(ScanAction::Start)),
        (NodeBody::Scanner(_), false) => Some(NodeAction::Scan(ScanAction::Stop)),
        (NodeBody::Hunt(_), true) => Some(NodeAction::Hunt(HuntAction::Start)),
        (NodeBody::Hunt(_), false) => Some(NodeAction::Hunt(HuntAction::Stop)),
        _ => None,
    }
}

/// What the engine runs for a node, and for a scan the settings it started on.
enum Sweeping<'a> {
    Scan(&'a ScanSettings),
    Hunt,
}

fn sweeping<'a>(live: &'a StateSnapshot, node: &PatchNode) -> Option<Sweeping<'a>> {
    let mine = |from: Option<&String>| from.is_some_and(|from| *from == node.id);
    live.device_sets.iter().find_map(|set| match node.body {
        NodeBody::Scanner(_) => set
            .scanners
            .iter()
            .find(|scan| mine(scan.settings.node.as_ref()))
            .map(|scan| Sweeping::Scan(&scan.settings)),
        NodeBody::Hunt(_) => set
            .hunts
            .iter()
            .any(|hunt| mine(hunt.settings.node.as_ref()))
            .then_some(Sweeping::Hunt),
        _ => None,
    })
}

/// A real refusal, not a decoder or lane that is still on its way.
fn fault(acks: &[ControlAck]) -> Option<String> {
    acks.iter()
        .filter_map(|ack| ack.error.as_ref())
        .find(|error| !control::waiting(error))
        .cloned()
}

#[cfg(test)]
mod tests;
