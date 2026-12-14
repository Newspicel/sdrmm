use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use sdrmm_engine::Engine;
use sdrmm_wire::{
    CONTROL_PORT, ChannelAddr, ControlAck, ControlCommand, ControlVerb, DopplerSteer, HuntAction,
    HuntSettings, IQ_PORT, Payload, ResolvedPatch, ScanAction, ScanSettings, SweepJob, SweepStatus,
    UplinkSteer, WatchedLane,
};
use tokio::sync::watch;

use crate::run_gate::RunGate;

mod pointing;

pub(crate) use pointing::Lead;
use pointing::Pointing;

pub(crate) const NOT_RUNNING: &str = "Not running";
const NO_LANE: &str = "Wire the lane it watches";

/// A node a controller's wire reaches and the verbs its input takes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) node: String,
    pub(crate) verbs: Vec<ControlVerb>,
}

pub(crate) struct Sweep<'a> {
    pub(crate) job: &'a SweepJob,
    pub(crate) from: &'a str,
    pub(crate) lane: WatchedLane,
}

pub(crate) trait Rig {
    fn tune(&self, at: ChannelAddr, freq_hz: f64) -> Result<(), String>;
    fn steer(&self, at: ChannelAddr, doppler: DopplerSteer) -> Result<(), String>;
    fn sweep(&self, at: ChannelAddr, sweep: &Sweep<'_>) -> Result<Option<SweepStatus>, String>;
    fn halt(&self, at: ChannelAddr, from: &str) -> Result<(), String>;
    /// Holds a transmitter node on an uplink, or with None hands it back its own frequency.
    fn uplink(&self, transmitter: &str, uplink: Option<UplinkSteer>) -> Result<(), String>;
}

#[derive(Clone, Default)]
struct Held {
    steered: BTreeMap<String, Option<ChannelAddr>>,
    swept: BTreeMap<String, ChannelAddr>,
    uplinked: BTreeSet<String>,
}

impl Held {
    fn is_empty(&self) -> bool {
        self.steered.is_empty() && self.swept.is_empty() && self.uplinked.is_empty()
    }

    fn split_off(&mut self, keep: impl Fn(&str) -> bool) -> Self {
        let (steered, kept) = std::mem::take(&mut self.steered)
            .into_iter()
            .partition(|(target, _)| !keep(target));
        self.steered = kept;
        let (swept, kept) = std::mem::take(&mut self.swept)
            .into_iter()
            .partition(|(target, _)| !keep(target));
        self.swept = kept;
        let (uplinked, kept) = std::mem::take(&mut self.uplinked)
            .into_iter()
            .partition(|target| !keep(target));
        self.uplinked = kept;
        Self {
            steered,
            swept,
            uplinked,
        }
    }
}

#[derive(Default)]
pub(crate) struct ControlBus {
    latest: Mutex<HashMap<String, watch::Sender<Option<Lead>>>>,
    pointing: Mutex<Pointing>,
    driven: Mutex<HashMap<String, Held>>,
    runs: Arc<RunGate>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl ControlBus {
    pub(crate) fn gated_by(runs: Arc<RunGate>) -> Self {
        Self {
            runs,
            ..Self::default()
        }
    }

    pub(crate) fn follow(&self, target: &str) -> watch::Receiver<Option<Lead>> {
        locked(&self.latest)
            .entry(target.to_owned())
            .or_insert_with(|| watch::channel(None).0)
            .subscribe()
    }

    pub(crate) fn deliver(
        &self,
        rig: &dyn Rig,
        patch: &ResolvedPatch,
        from: &str,
        command: &ControlCommand,
    ) -> Vec<ControlAck> {
        let targets = targets(patch, from);
        self.release_unwired(rig, patch, from, &targets);
        let acks: Vec<ControlAck> = targets
            .iter()
            .filter(|target| {
                command
                    .verb()
                    .is_none_or(|verb| target.verbs.contains(&verb))
            })
            .map(|target| self.apply(rig, patch, from, target, command))
            .collect();
        self.remember(patch, from, command, &acks);
        acks
    }

    fn release_all_but(&self, rig: &dyn Rig, patch: &ResolvedPatch, live: &dyn Fn(&str) -> bool) {
        let gone: Vec<(String, Held)> = {
            let mut driven = locked(&self.driven);
            let gone = driven
                .iter()
                .filter(|(from, _)| !live(from))
                .map(|(from, held)| (from.clone(), held.clone()))
                .collect();
            driven.retain(|from, _| live(from));
            gone
        };
        for (from, held) in gone {
            self.let_go(rig, patch, &from, held);
        }
    }

    pub(crate) fn settle(&self, rig: &dyn Rig, patch: &ResolvedPatch) {
        self.release_all_but(rig, patch, &|from: &str| patch.node(from).is_some());
        self.runs.retain(|node| patch.node(node).is_some());
        locked(&self.pointing).retain(|node| patch.node(node).is_some());
        let controllers: Vec<String> = locked(&self.driven).keys().cloned().collect();
        for from in controllers {
            self.release_unwired(rig, patch, &from, &targets(patch, &from));
        }
    }

    fn release_unwired(
        &self,
        rig: &dyn Rig,
        patch: &ResolvedPatch,
        from: &str,
        targets: &[Target],
    ) {
        let unwired = {
            let mut driven = locked(&self.driven);
            let Some(held) = driven.get_mut(from) else {
                return;
            };
            let unwired = held.split_off(|held| targets.iter().any(|target| target.node == held));
            if held.is_empty() {
                driven.remove(from);
            }
            unwired
        };
        self.let_go(rig, patch, from, unwired);
    }

    fn let_go(&self, rig: &dyn Rig, patch: &ResolvedPatch, from: &str, held: Held) {
        for (target, at) in held.steered {
            self.release(rig, patch, from, &target, at);
        }
        for (target, at) in held.swept {
            let at = patch.channel(&target).unwrap_or(at);
            if let Err(error) = rig.halt(at, from) {
                tracing::debug!(%error, target, from, "could not stop a sweep");
            }
        }
        for target in held.uplinked {
            if let Err(error) = rig.uplink(&target, None) {
                tracing::debug!(%error, target, from, "could not let go of an uplink");
            }
        }
    }

    fn remember(
        &self,
        patch: &ResolvedPatch,
        from: &str,
        command: &ControlCommand,
        acks: &[ControlAck],
    ) {
        let mut driven = locked(&self.driven);
        let held = driven.entry(from.to_owned()).or_default();
        let taken = acks
            .iter()
            .filter(|ack| ack.error.is_none())
            .map(|ack| ack.target.clone());
        match command {
            ControlCommand::Release => {
                held.steered.clear();
                held.uplinked.clear();
            }
            ControlCommand::Uplink(Some(_)) => held.uplinked.extend(taken),
            ControlCommand::Uplink(None) => {
                for target in taken {
                    held.uplinked.remove(&target);
                }
            }
            ControlCommand::Doppler(_) | ControlCommand::Point(_) => {
                held.steered.extend(taken.map(|target| {
                    let at = patch.channel(&target);
                    (target, at)
                }));
            }
            ControlCommand::Sweep(job) => match runs(job) {
                Some(true) => held.swept.extend(
                    taken.filter_map(|target| patch.channel(&target).map(|at| (target, at))),
                ),
                Some(false) => {
                    for target in taken {
                        held.swept.remove(&target);
                    }
                }
                None => {}
            },
            ControlCommand::Tune { .. } | ControlCommand::Run { .. } => {}
        }
        if held.is_empty() {
            driven.remove(from);
        }
    }

    fn apply(
        &self,
        rig: &dyn Rig,
        patch: &ResolvedPatch,
        from: &str,
        wired: &Target,
        command: &ControlCommand,
    ) -> ControlAck {
        let target = wired.node.as_str();
        let applied = if retunes(command) {
            patch.may_tune(target, Some(from))
        } else {
            Ok(())
        };
        let mut outranked = false;
        let applied = applied.and_then(|()| match command {
            ControlCommand::Point(sky) => {
                let lead = locked(&self.pointing).bid(target, from, sky);
                outranked = lead.as_ref().is_some_and(|lead| lead.from != from);
                self.publish(target, lead);
                Ok(None)
            }
            ControlCommand::Release => {
                self.runs.hold(from, target, false);
                self.release(rig, patch, from, target, None);
                if wired.verbs.contains(&ControlVerb::Uplink) {
                    rig.uplink(target, None)?;
                }
                Ok(None)
            }
            ControlCommand::Uplink(uplink) => rig.uplink(target, *uplink).map(|()| None),
            ControlCommand::Run { on } => {
                self.runs.hold(from, target, *on);
                Ok(None)
            }
            ControlCommand::Tune { freq_hz } => {
                on_channel(patch, target, |at| rig.tune(at, *freq_hz).map(|()| None))
            }
            ControlCommand::Doppler(doppler) => {
                on_channel(patch, target, |at| rig.steer(at, *doppler).map(|()| None))
            }
            ControlCommand::Sweep(job) => on_channel(patch, target, |at| {
                let lane = watched_lane(patch, from).ok_or_else(|| NO_LANE.to_owned())?;
                rig.sweep(at, &Sweep { job, from, lane })
            }),
        });
        let (sweep, error) = match applied {
            Ok(sweep) => (sweep.map(Box::new), None),
            Err(error) => (None, Some(error)),
        };
        ControlAck {
            target: target.to_owned(),
            verb: command.verb(),
            error,
            sweep,
            outranked,
        }
    }

    fn release(
        &self,
        rig: &dyn Rig,
        patch: &ResolvedPatch,
        from: &str,
        target: &str,
        held_at: Option<ChannelAddr>,
    ) {
        let lead = locked(&self.pointing).withdraw(target, from);
        self.publish(target, lead);
        if let Some(at) = patch.channel(target).or(held_at)
            && let Err(error) = rig.steer(at, DopplerSteer::default())
        {
            tracing::debug!(%error, target, "could not release a Doppler correction");
        }
    }

    fn publish(&self, target: &str, lead: Option<Lead>) {
        locked(&self.latest)
            .entry(target.to_owned())
            .or_insert_with(|| watch::channel(None).0)
            .send_replace(lead);
    }
}

const fn retunes(command: &ControlCommand) -> bool {
    match command {
        ControlCommand::Tune { .. } | ControlCommand::Doppler(_) => true,
        ControlCommand::Sweep(job) => matches!(runs(job), Some(true)),
        ControlCommand::Uplink(uplink) => uplink.is_some(),
        ControlCommand::Point(_) | ControlCommand::Run { .. } | ControlCommand::Release => false,
    }
}

pub(crate) const fn runs(job: &SweepJob) -> Option<bool> {
    match job {
        SweepJob::Scan {
            action: ScanAction::Start,
            ..
        }
        | SweepJob::Hunt {
            action: HuntAction::Start | HuntAction::Sweep,
            ..
        } => Some(true),
        SweepJob::Scan {
            action: ScanAction::Stop,
            ..
        }
        | SweepJob::Hunt {
            action: HuntAction::Stop,
            ..
        } => Some(false),
        SweepJob::Scan {
            action: ScanAction::Skip | ScanAction::Jump { .. },
            ..
        }
        | SweepJob::Hunt {
            action: HuntAction::Mark,
            ..
        } => None,
    }
}

/// Whether a control error only says the target is not up yet.
pub(crate) fn waiting(error: &str) -> bool {
    error == NOT_RUNNING || error == NO_LANE
}

pub(crate) fn takes(patch: &ResolvedPatch, from: &str, verb: ControlVerb) -> bool {
    targets(patch, from)
        .iter()
        .any(|target| target.verbs.contains(&verb))
}

pub(crate) fn targets(patch: &ResolvedPatch, from: &str) -> Vec<Target> {
    patch
        .reaches(from, CONTROL_PORT)
        .iter()
        .map(|reach| Target {
            node: reach.sink.clone(),
            verbs: patch
                .node(&reach.sink)
                .and_then(|node| node.input(&reach.port))
                .map_or_default(|port| match &port.spec.payload {
                    Payload::Control { verbs } => verbs.clone(),
                    _ => Vec::new(),
                }),
        })
        .collect()
}

fn watched_lane(patch: &ResolvedPatch, from: &str) -> Option<WatchedLane> {
    patch
        .first_feed(from, IQ_PORT)
        .and_then(|feed| feed.tap.as_ref()?.lane())
        .map(|(device_set, stream)| WatchedLane { device_set, stream })
}

fn on_channel(
    patch: &ResolvedPatch,
    target: &str,
    apply: impl FnOnce(ChannelAddr) -> Result<Option<SweepStatus>, String>,
) -> Result<Option<SweepStatus>, String> {
    patch
        .channel(target)
        .ok_or_else(|| NOT_RUNNING.to_owned())
        .and_then(apply)
}

impl Rig for Arc<Engine> {
    fn tune(&self, at: ChannelAddr, freq_hz: f64) -> Result<(), String> {
        self.tune_channel(at.device_set, at.channel, freq_hz)
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    fn steer(&self, at: ChannelAddr, doppler: DopplerSteer) -> Result<(), String> {
        self.steer_channel(at.device_set, at.channel, doppler)
            .map_err(|error| error.to_string())
    }

    fn sweep(&self, at: ChannelAddr, sweep: &Sweep<'_>) -> Result<Option<SweepStatus>, String> {
        let lane = sweep.lane;
        match sweep.job {
            SweepJob::Scan { settings, action } => scan(
                self,
                at,
                scan_settings(settings, sweep.from, at, lane),
                *action,
            )
            .map(|status| Some(SweepStatus::Scan(status))),
            SweepJob::Hunt { params, action } => {
                let settings = HuntSettings {
                    channel: at.channel,
                    lane: Some(lane),
                    node: Some(sweep.from.to_owned()),
                    sweep: *params,
                    ..HuntSettings::for_channel(at.channel)
                };
                hunt(self, at, settings, *action).map(|status| status.map(SweepStatus::Hunt))
            }
        }
        .map_err(|error| error.to_string())
    }

    fn uplink(&self, transmitter: &str, uplink: Option<UplinkSteer>) -> Result<(), String> {
        self.steer_transmitter(transmitter, uplink)
            .map_err(|error| error.to_string())
    }

    fn halt(&self, at: ChannelAddr, from: &str) -> Result<(), String> {
        let snapshot = self.snapshot();
        let Some(set) = snapshot
            .device_sets
            .iter()
            .find(|set| set.id == at.device_set)
        else {
            return Ok(());
        };
        let mine = |node: Option<&String>| node.is_some_and(|node| node == from);
        if set.scanners.iter().any(|scanner| {
            scanner.settings.channel == at.channel && mine(scanner.settings.node.as_ref())
        }) {
            self.stop_scan(at.device_set, at.channel)
                .map_err(|error| error.to_string())?;
        }
        if set
            .hunts
            .iter()
            .any(|hunt| hunt.settings.channel == at.channel && mine(hunt.settings.node.as_ref()))
        {
            self.stop_hunt(at.device_set, at.channel)
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }
}

fn scan_settings(
    settings: &ScanSettings,
    from: &str,
    at: ChannelAddr,
    lane: WatchedLane,
) -> ScanSettings {
    ScanSettings {
        channel: at.channel,
        lane: Some(lane),
        node: Some(from.to_owned()),
        ..settings.clone()
    }
}

fn scan(
    engine: &Arc<Engine>,
    at: ChannelAddr,
    settings: ScanSettings,
    action: ScanAction,
) -> Result<sdrmm_wire::ScannerStatus, sdrmm_engine::EngineError> {
    match action {
        ScanAction::Start => engine.start_scan(at.device_set, settings),
        ScanAction::Stop => engine.stop_scan(at.device_set, at.channel),
        ScanAction::Skip => engine.skip_scan(at.device_set, at.channel),
        ScanAction::Jump { hz } => engine.jump_scan(at.device_set, at.channel, hz),
    }
}

fn hunt(
    engine: &Arc<Engine>,
    at: ChannelAddr,
    settings: HuntSettings,
    action: HuntAction,
) -> Result<Option<sdrmm_wire::HuntStatus>, sdrmm_engine::EngineError> {
    match action {
        HuntAction::Start => engine.start_hunt(at.device_set, settings).map(Some),
        HuntAction::Stop => engine.stop_hunt(at.device_set, at.channel).map(Some),
        HuntAction::Sweep => engine
            .sweep_hunt(at.device_set, at.channel, Some(settings))
            .map(Some),
        HuntAction::Mark => engine.hunt_mark(at.device_set, at.channel).map(|_| None),
    }
}

#[cfg(test)]
mod tests;
