use std::{
    collections::{HashMap, HashSet},
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use sdrmm_wire::{
    DecodedRecord, MAX_SKY_MAP_READINGS, NodeBody, ServerEvent, SkyMapAction, SkyMapParams,
    SkyMapStatus, SkyReading,
};
use tokio::sync::broadcast::{self, error::RecvError};

use crate::{
    AppState,
    decoded::Decoded,
    resolved::{self, Resolved},
    store::{SkyRow, Store},
    supervise::Restart,
};

mod fits;
#[cfg(test)]
mod tests;

pub(crate) const READINGS_PART: &str = "sky map readings";
const TICK: Duration = Duration::from_secs(2);
const MAX_UNSAVED: usize = 4_096;
const TRIM_EVERY: u64 = 256;

pub(crate) enum SkyMapRefusal {
    Missing(String),
    Failed(String),
}

/// The readings one sky map holds, newest last.
#[derive(Clone, Debug, Default, PartialEq)]
struct Chart {
    workspace: Option<i64>,
    settings: SkyMapParams,
    readings: Vec<SkyReading>,
    dropped: u64,
    trimmed: u64,
    error: Option<String>,
    stale: bool,
}

impl Chart {
    fn take(&mut self, reading: SkyReading) {
        self.readings.push(reading);
        let over = self.readings.len().saturating_sub(MAX_SKY_MAP_READINGS);
        self.readings.drain(..over);
        self.dropped += over as u64;
        self.stale = true;
    }

    fn status(&self, node: &str) -> SkyMapStatus {
        SkyMapStatus {
            dropped: self.dropped,
            error: self.error.clone(),
            ..SkyMapStatus::of(node, &self.settings, &self.readings)
        }
        .with_readouts()
    }
}

#[derive(Default)]
pub(crate) struct SkyMapHub {
    charts: Mutex<HashMap<String, Chart>>,
    unsaved: Mutex<Vec<SkyRow>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn update(status: SkyMapStatus) -> ServerEvent {
    ServerEvent::SkyMapUpdate {
        status: Box::new(status),
    }
}

impl SkyMapHub {
    pub(crate) fn snapshot(&self) -> Vec<ServerEvent> {
        locked(&self.charts)
            .iter()
            .map(|(node, chart)| update(chart.status(node)))
            .collect()
    }

    /// The map of `node` as a FITS image.
    pub(crate) fn fits(&self, node: &str) -> Result<Vec<u8>, SkyMapRefusal> {
        let charts = locked(&self.charts);
        let chart = charts
            .get(node)
            .ok_or_else(|| SkyMapRefusal::Missing(node.to_owned()))?;
        fits::map(&chart.settings, &chart.settings.chart(&chart.readings))
            .map_err(|error| SkyMapRefusal::Failed(error.to_string()))
    }

    /// Forgets the readings of `node`, in memory and in the store.
    pub(crate) fn act(
        &self,
        state: &AppState,
        node: &str,
        action: SkyMapAction,
    ) -> Result<(), SkyMapRefusal> {
        let SkyMapAction::Clear = action;
        let workspace = {
            let mut charts = locked(&self.charts);
            let chart = charts
                .get_mut(node)
                .ok_or_else(|| SkyMapRefusal::Missing(node.to_owned()))?;
            chart.readings.clear();
            chart.dropped = 0;
            chart.trimmed = 0;
            chart.stale = true;
            chart.workspace
        };
        locked(&self.unsaved).retain(|row| row.node != node);
        let cleared = workspace.map_or(Ok(()), |workspace| {
            state.store.clear_sky_readings(workspace, node)
        });
        let status = {
            let mut charts = locked(&self.charts);
            let chart = charts
                .get_mut(node)
                .ok_or_else(|| SkyMapRefusal::Missing(node.to_owned()))?;
            chart.error = cleared.err().map(|error| error.to_string());
            chart.stale = false;
            chart.status(node)
        };
        state.engine.emit_event(update(status));
        Ok(())
    }

    /// Gives a reading to every sky map it is wired into.
    fn observe(&self, record: &DecodedRecord) {
        let Some(reading) = record.event.read::<SkyReading>() else {
            return;
        };
        let mut charts = locked(&self.charts);
        let mut unsaved = locked(&self.unsaved);
        for sink in &record.sinks {
            let Some(chart) = charts.get_mut(sink) else {
                continue;
            };
            chart.take(reading);
            if let Some(workspace) = chart.workspace {
                unsaved.push(SkyRow {
                    workspace,
                    node: sink.clone(),
                    reading,
                });
            }
        }
    }

    /// Brings the maps in line with the patch, saves what came in and tells what changed.
    fn tend(&self, state: &AppState) -> Vec<SkyMapStatus> {
        let resolved = state.resolved.current();
        let wanted = wanted(&resolved);
        let workspace = resolved.patch.workspace;
        self.retire(&wanted, workspace);
        for (node, settings) in &wanted {
            self.open(&state.store, node, *settings, workspace);
        }
        self.save(&state.store);
        let mut charts = locked(&self.charts);
        charts
            .iter_mut()
            .filter_map(|(node, chart)| {
                std::mem::take(&mut chart.stale).then(|| chart.status(node))
            })
            .collect()
    }

    fn retire(&self, wanted: &HashMap<String, SkyMapParams>, workspace: Option<i64>) {
        locked(&self.charts)
            .retain(|node, chart| wanted.contains_key(node) && chart.workspace == workspace);
    }

    /// Takes up a map: a new one reads back what the store kept of it.
    fn open(&self, store: &Store, node: &str, settings: SkyMapParams, workspace: Option<i64>) {
        if let Some(chart) = locked(&self.charts).get_mut(node) {
            chart.stale |= chart.settings != settings;
            chart.settings = settings;
            return;
        }
        let kept = workspace.map_or(Ok((Vec::new(), 0)), |workspace| {
            store.sky_readings(workspace, node, MAX_SKY_MAP_READINGS)
        });
        let (readings, error) = match kept {
            Ok((readings, 0)) => (readings, None),
            Ok((readings, unreadable)) => (
                readings,
                Some(format!("{unreadable} stored readings are unreadable")),
            ),
            Err(error) => (Vec::new(), Some(error.to_string())),
        };
        let chart = Chart {
            workspace,
            settings,
            readings,
            error,
            stale: true,
            ..Chart::default()
        };
        locked(&self.charts).entry(node.to_owned()).or_insert(chart);
    }

    /// Writes what still waits, for a server about to stop.
    pub(crate) fn flush(&self, store: &Store) {
        self.save(store);
        let count = locked(&self.unsaved).len();
        if count > 0 {
            tracing::error!(count, "sky readings lost: the store refused them");
        }
    }

    /// Writes the readings that came in since the last save. What the store refuses waits for
    /// the next one, up to a limit, and shows on its map.
    fn save(&self, store: &Store) {
        let rows = std::mem::take(&mut *locked(&self.unsaved));
        let saved = store.insert_sky_readings(&rows);
        let failed = saved.as_ref().err().map(ToString::to_string);
        let touched: HashSet<&str> = rows.iter().map(|row| row.node.as_str()).collect();
        let mut charts = locked(&self.charts);
        for (node, chart) in charts.iter_mut() {
            if touched.contains(node.as_str()) && chart.error != failed {
                chart.error.clone_from(&failed);
                chart.stale = true;
            }
        }
        drop(touched);
        if saved.is_err() {
            let mut unsaved = locked(&self.unsaved);
            let mut waiting = rows;
            waiting.append(&mut unsaved);
            let over = waiting.len().saturating_sub(MAX_UNSAVED);
            if over > 0 {
                tracing::error!(count = over, "sky readings dropped: the store refuses them");
                waiting.drain(..over);
            }
            *unsaved = waiting;
            return;
        }
        for (node, chart) in charts.iter_mut() {
            let Some(workspace) = chart.workspace else {
                continue;
            };
            if chart.dropped >= chart.trimmed + TRIM_EVERY {
                match store.trim_sky_readings(workspace, node, MAX_SKY_MAP_READINGS) {
                    Ok(_) => chart.trimmed = chart.dropped,
                    Err(error) => {
                        chart.error = Some(error.to_string());
                        chart.stale = true;
                    }
                }
            }
        }
    }
}

fn wanted(resolved: &Resolved) -> HashMap<String, SkyMapParams> {
    resolved
        .graph
        .nodes
        .iter()
        .filter_map(|node| match &node.body {
            NodeBody::SkyMap(map) => Some((node.id.clone(), map.settings)),
            _ => None,
        })
        .collect()
}

/// Takes readings from the decoded feed, and tends the maps on a clock and at once on a patch
/// change, so a switched workspace never shows the maps of the one it left.
pub(crate) fn start(state: &AppState) {
    let fed = state.clone();
    state
        .supervisor
        .keep(READINGS_PART, Restart::OnPanic, move || {
            observe(fed.clone(), fed.decoded.subscribe())
        });
    resolved::track_every(state, "sky maps", TICK, |state| {
        for status in state.sky_maps.tend(state) {
            state.engine.emit_event(update(status));
        }
    });
}

async fn observe(state: AppState, mut records: broadcast::Receiver<Decoded>) {
    loop {
        match records.recv().await {
            Ok(Decoded::Record(routed)) if !routed.record.sinks.is_empty() => {
                state.sky_maps.observe(&routed.record);
            }
            Ok(Decoded::Record(_)) => {}
            Ok(Decoded::Lost(count)) | Err(RecvError::Lagged(count)) => {
                tracing::warn!(count, "sky maps missed readings");
            }
            Ok(Decoded::End) | Err(RecvError::Closed) => break,
        }
    }
}
