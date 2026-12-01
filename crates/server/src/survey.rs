use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use sdrmm_engine::{EngineError, SpectrumSnapshot};
pub(crate) use sdrmm_wire::IQ_PORT;
use sdrmm_wire::{
    NodeBody, POSITION_PORT, PositionFix, ProblemSource, ServerEvent, SignalMapNode, SurveyAction,
    SurveyCell, SurveyGrid, SurveyStop, SurveyUpdate, survey::SURVEY_LEVEL_INTERVAL_MS,
};
use tokio::sync::broadcast::{self, error::RecvError};

use crate::{
    AppState,
    problems::Refusals,
    resolved::{Follower, Part, Resolved},
    rest::AppError,
    supervise::{Owned, Restart},
};

pub(crate) mod measure;

#[cfg(test)]
mod tests;

use measure::{Merged, measure_dbfs, merge, spans};

pub(crate) const LEVEL_INTERVAL: Duration = Duration::from_millis(SURVEY_LEVEL_INTERVAL_MS);

pub(crate) enum SurveyRefusal {
    Missing(String),
    NoRadio,
    NoPosition,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Radio {
    pub(crate) device_set: u32,
    pub(crate) stream: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Wiring {
    settings: SignalMapNode,
    iq_wired: bool,
    radio: Option<Radio>,
    position_node: Option<String>,
}

#[derive(Default)]
struct SurveySession {
    wiring: Wiring,
    recording: bool,
    frequency_hz: Option<f64>,
    cells: Vec<SurveyCell>,
    dropped: u64,
    last_fix: Option<String>,
    level_at: Option<Instant>,
    task: Option<Owned<()>>,
    generation: u64,
}

impl SurveySession {
    fn grid(&self, node: &str) -> SurveyGrid {
        SurveyGrid {
            node: node.to_owned(),
            frequency_hz: self.frequency_hz,
            offset_hz: self.wiring.settings.offset_hz,
            bandwidth_hz: self.wiring.settings.bandwidth_hz,
            recording: self.recording,
            cells: self.cells.clone(),
            dropped: self.dropped,
        }
    }

    fn update(
        &self,
        level_dbfs: Option<f32>,
        target_hz: Option<f64>,
        cell: Option<SurveyCell>,
        stopped: Option<SurveyStop>,
    ) -> SurveyUpdate {
        SurveyUpdate {
            level_dbfs,
            target_hz,
            recording: self.recording,
            cells: u32::try_from(self.cells.len()).unwrap_or(u32::MAX),
            dropped: self.dropped,
            cell,
            stopped,
        }
    }

    fn listening(&self) -> bool {
        self.task.as_ref().is_some_and(|task| !task.is_finished())
    }

    fn stop(&mut self) {
        self.task = None;
        self.generation = self.generation.wrapping_add(1);
    }

    fn listen(&mut self, state: &AppState, node: &str) -> Result<(), EngineError> {
        self.stop();
        let Some(radio) = self.wiring.radio else {
            return Ok(());
        };
        let spectrum = state
            .engine
            .subscribe_spectrum(radio.device_set, radio.stream)?;
        let (app, node, generation) = (state.clone(), node.to_owned(), self.generation);
        let listen = move || {
            watch(
                app.clone(),
                node.clone(),
                spectrum.resubscribe(),
                generation,
            )
        };
        self.task = Some(state.supervisor.task("survey", Restart::OnPanic, listen));
        Ok(())
    }

    fn step(
        &mut self,
        snapshot: &SpectrumSnapshot,
        fix: Option<&PositionFix>,
        now: Instant,
    ) -> Option<SurveyUpdate> {
        let settings = self.wiring.settings;
        let target_hz = snapshot.center_hz + settings.offset_hz as f64;
        let level = measure_dbfs(
            snapshot.center_hz,
            f64::from(snapshot.span_hz),
            &snapshot.db,
            target_hz,
            settings.bandwidth_hz as f64,
        );
        if self.recording
            && self
                .frequency_hz
                .is_some_and(|frequency| frequency.round() != target_hz.round())
        {
            self.recording = false;
            return Some(self.update(level, Some(target_hz), None, Some(SurveyStop::Retuned)));
        }
        if self.recording
            && snapshot.span_hz > 0.0
            && !spans(snapshot.center_hz, f64::from(snapshot.span_hz), target_hz)
        {
            self.recording = false;
            return Some(self.update(None, Some(target_hz), None, Some(SurveyStop::OutOfSpan)));
        }
        if self.recording
            && let (Some(level_dbfs), Some(fix)) = (level, fix)
            && self.last_fix.as_deref() != Some(fix.time.as_str())
        {
            let merged = merge(
                &mut self.cells,
                SurveyCell {
                    latitude: fix.latitude,
                    longitude: fix.longitude,
                    frequency_hz: target_hz,
                    level_dbfs,
                    measured_at: fix.time.clone(),
                    observations: 1,
                    accuracy_m: fix.accuracy_m,
                },
            );
            if matches!(merged, Merged::Evicted(_)) {
                self.dropped = self.dropped.saturating_add(1);
            }
            self.frequency_hz.get_or_insert(target_hz);
            self.last_fix = Some(fix.time.clone());
            self.level_at = Some(now);
            let cell = self.cells.get(merged.index()).cloned();
            return Some(self.update(level, Some(target_hz), cell, None));
        }
        if self
            .level_at
            .is_some_and(|at| now.duration_since(at) < LEVEL_INTERVAL)
        {
            return None;
        }
        self.level_at = Some(now);
        Some(self.update(level, Some(target_hz), None, None))
    }
}

#[derive(Default)]
pub(crate) struct SurveyHub {
    sessions: Mutex<HashMap<String, SurveySession>>,
}

impl SurveyHub {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, SurveySession>> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn grid(&self, node: &str) -> Option<SurveyGrid> {
        self.lock().get(node).map(|session| session.grid(node))
    }

    pub(crate) fn cells(&self, node: &str) -> u32 {
        self.lock().get(node).map_or(0, |session| {
            u32::try_from(session.cells.len()).unwrap_or(u32::MAX)
        })
    }

    pub(crate) fn recording(&self, node: &str) -> bool {
        self.lock()
            .get(node)
            .is_some_and(|session| session.recording)
    }

    pub(crate) fn act(
        &self,
        state: &AppState,
        node: &str,
        action: SurveyAction,
    ) -> Result<SurveyGrid, AppError> {
        let (grid, update) = {
            let mut sessions = self.lock();
            let session = sessions
                .get_mut(node)
                .ok_or_else(|| SurveyRefusal::Missing(node.to_owned()))?;
            match action {
                SurveyAction::Start => {
                    if session.wiring.radio.is_none() {
                        return Err(SurveyRefusal::NoRadio.into());
                    }
                    if session.wiring.position_node.is_none() {
                        return Err(SurveyRefusal::NoPosition.into());
                    }
                    if !session.listening() {
                        session.listen(state, node)?;
                    }
                    session.recording = true;
                }
                SurveyAction::Stop => session.recording = false,
                SurveyAction::Clear => {
                    session.cells.clear();
                    session.dropped = 0;
                    session.frequency_hz = None;
                    session.last_fix = None;
                }
            }
            (session.grid(node), session.update(None, None, None, None))
        };
        emit(state, node, update);
        if action != SurveyAction::Clear {
            remember(state, node, grid.recording)?;
        }
        Ok(grid)
    }

    fn apply(&self, state: &AppState, wanted: HashMap<String, Wiring>, refusals: &mut Refusals) {
        let mut changed = Vec::new();
        {
            let mut sessions = self.lock();
            sessions.retain(|node, session| {
                let keep = wanted.contains_key(node);
                if !keep {
                    session.stop();
                }
                keep
            });
            for (node, wiring) in wanted {
                let session = sessions.entry(node.clone()).or_default();
                let mut reason = if !wiring.iq_wired || wiring.position_node.is_none() {
                    Some(SurveyStop::Unwired)
                } else if wiring.radio.is_none() {
                    Some(SurveyStop::RadioGone)
                } else {
                    None
                };
                let retuned = session.wiring.radio != wiring.radio;
                let wanted = wiring.settings.recording;
                session.wiring = wiring;
                if (retuned || !session.listening())
                    && refusals
                        .outcome([&node], session.listen(state, &node))
                        .is_none()
                {
                    reason = reason.or(Some(SurveyStop::RadioGone));
                }
                if let Some(reason) = reason
                    && session.recording
                {
                    session.recording = false;
                    changed.push((node.clone(), session.update(None, None, None, Some(reason))));
                }
                if reason.is_none() && wanted && !session.recording {
                    session.recording = true;
                    changed.push((node.clone(), session.update(None, None, None, None)));
                }
            }
        }
        for (node, update) in changed {
            emit(state, &node, update);
        }
    }

    fn sample(
        &self,
        node: &str,
        generation: u64,
        snapshot: &SpectrumSnapshot,
        fix_of: impl FnOnce(&str) -> Option<PositionFix>,
        now: Instant,
    ) -> Option<SurveyUpdate> {
        let mut sessions = self.lock();
        let session = sessions
            .get_mut(node)
            .filter(|session| session.generation == generation)?;
        let fix = session.wiring.position_node.as_deref().and_then(fix_of);
        session.step(snapshot, fix.as_ref(), now)
    }

    fn radio_gone(&self, node: &str, generation: u64) -> Option<SurveyUpdate> {
        let mut sessions = self.lock();
        let session = sessions
            .get_mut(node)
            .filter(|session| session.generation == generation)?;
        session.recording = false;
        Some(session.update(None, None, None, Some(SurveyStop::RadioGone)))
    }
}

fn emit(state: &AppState, node: &str, update: SurveyUpdate) {
    state.engine.emit_event(ServerEvent::SurveyUpdate {
        node: node.to_owned(),
        update: Box::new(update),
    });
}

async fn watch(
    state: AppState,
    node: String,
    mut spectrum: broadcast::Receiver<SpectrumSnapshot>,
    generation: u64,
) {
    loop {
        match spectrum.recv().await {
            Ok(snapshot) => {
                let update = state.survey.sample(
                    &node,
                    generation,
                    &snapshot,
                    |position| state.gps.fix(position),
                    Instant::now(),
                );
                if let Some(update) = update {
                    let gave_up = update
                        .stopped
                        .is_some_and(sdrmm_wire::SurveyStop::ends_the_run);
                    emit(&state, &node, update);
                    if gave_up {
                        forget(&state, &node).await;
                    }
                }
            }
            Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => {
                gone(&state, &node, generation);
                return;
            }
        }
    }
}

/// Keeps whether the survey records in its node, so it records again after a restart.
fn remember(state: &AppState, node: &str, recording: bool) -> Result<(), AppError> {
    crate::remember::edit_node(state, node, None, |body| match body {
        NodeBody::SignalMap(settings) if settings.recording != recording => {
            settings.recording = recording;
            true
        }
        _ => false,
    })
}

/// A retune or a target out of view ends the run for good, so a restart does not take it up.
async fn forget(state: &AppState, node: &str) {
    let (app, at) = (state.clone(), node.to_owned());
    let kept = tokio::task::spawn_blocking(move || remember(&app, &at, false)).await;
    match kept {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::warn!(?error, node, "could not keep a survey stopped"),
        Err(error) => tracing::error!(%error, node, "keeping a survey stopped failed"),
    }
}

fn gone(state: &AppState, node: &str, generation: u64) {
    if let Some(update) = state.survey.radio_gone(node, generation) {
        emit(state, node, update);
    }
}

fn wirings(resolved: &Resolved) -> HashMap<String, Wiring> {
    resolved
        .graph
        .nodes
        .iter()
        .filter_map(|node| {
            let NodeBody::SignalMap(settings) = &node.body else {
                return None;
            };
            let iq = resolved.patch.first_feed(&node.id, IQ_PORT);
            let wiring = Wiring {
                settings: *settings,
                iq_wired: iq.is_some(),
                radio: iq
                    .and_then(|feed| feed.tap.as_ref()?.lane())
                    .map(|(device_set, stream)| Radio { device_set, stream }),
                position_node: resolved
                    .patch
                    .first_feed(&node.id, POSITION_PORT)
                    .map(|feed| feed.source.clone()),
            };
            Some((node.id.clone(), wiring))
        })
        .collect()
}

/// Keeps a listener on every survey's radio, and says on the node why one cannot hear it.
pub(crate) const FOLLOWER: Follower = Follower::new(
    Part {
        name: "surveys",
        source: ProblemSource::Survey,
    },
    |_| {
        Some(Arc::new(|state: &AppState, refusals: &mut Refusals| {
            let wanted = wirings(&state.resolved.current());
            state.survey.apply(state, wanted, refusals);
        }))
    },
);
