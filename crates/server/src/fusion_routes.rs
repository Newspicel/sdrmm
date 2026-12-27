use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, MutexGuard, PoisonError},
};

use sdrmm_wire::{
    DecodedRecord, FixMethod, NodeBody, POSITION_PORT, PositionFix, ServerEvent,
    fusion::{BearingSource, DfBearing},
    present::BearingRay,
};
use tokio::sync::broadcast::{self, error::RecvError};

use crate::{
    AppState,
    decoded::Decoded,
    df_fusion,
    events::Routed,
    resolved::{self, Resolved},
    supervise::Restart,
};

/// The spread a ray that states none is given, the same as a bare DF bearing gets.
const UNSTATED_SIGMA_DEG: f32 = 10.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Guided {
    Triangulation(String),
    Hunt(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Table {
    triangulations: HashSet<String>,
    guides: HashMap<String, Vec<Guided>>,
}

impl Table {
    pub(crate) fn of(resolved: &Resolved) -> Self {
        let mut table = Self::default();
        for node in &resolved.graph.nodes {
            let guided = match &node.body {
                NodeBody::Triangulation(triangulation)
                    if triangulation.settings.method == FixMethod::Grid =>
                {
                    table.triangulations.insert(node.id.clone());
                    Guided::Triangulation(node.id.clone())
                }
                NodeBody::Hunt(_) => Guided::Hunt(node.id.clone()),
                _ => continue,
            };
            if let Some(feed) = resolved.patch.first_feed(&node.id, POSITION_PORT) {
                table
                    .guides
                    .entry(feed.source.clone())
                    .or_default()
                    .push(guided);
            }
        }
        table
    }

    pub(crate) fn is_triangulation(&self, node: &str) -> bool {
        self.triangulations.contains(node)
    }

    pub(crate) fn guided_by(&self, position: &str) -> &[Guided] {
        self.guides.get(position).map_or(&[], Vec::as_slice)
    }
}

fn routes(state: &AppState) -> MutexGuard<'_, Arc<Table>> {
    state
        .fusion
        .routes
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

fn table(state: &AppState) -> Arc<Table> {
    routes(state).clone()
}

/// Installs the table and queues every triangulation's current fix while holding the routes,
/// so a fix [`follow`] queues for a newer position always lands after these.
pub(crate) fn reconcile(state: &AppState, resolved: &Resolved) {
    let table = Arc::new(Table::of(resolved));
    let mut routes = routes(state);
    routes.clone_from(&table);
    let now_s = df_fusion::now_s();
    for triangulation in &table.triangulations {
        let fix = resolved
            .patch
            .first_feed(triangulation, POSITION_PORT)
            .and_then(|feed| state.gps.fix(&feed.source));
        df_fusion::guide(state, triangulation, fix, now_s);
    }
}

pub(crate) fn start(state: &AppState) {
    resolved::track(state, "bearing routes", |state| {
        reconcile(state, &state.resolved.current());
    });
    let routed = state.clone();
    state
        .supervisor
        .keep("bearing fusion", Restart::OnPanic, move || {
            run(
                routed.clone(),
                routed.decoded.subscribe(),
                routed.gps.subscribe(),
            )
        });
}

async fn run(
    state: AppState,
    mut records: broadcast::Receiver<Decoded>,
    mut positions: broadcast::Receiver<ServerEvent>,
) {
    loop {
        tokio::select! {
            record = records.recv() => match record {
                Ok(Decoded::Record(routed)) => deliver(&state, &routed),
                Ok(Decoded::Lost(count)) | Err(RecvError::Lagged(count)) => lost(&state, count),
                Ok(Decoded::End) | Err(RecvError::Closed) => break,
            },
            position = positions.recv() => match position {
                Ok(ServerEvent::PositionChanged { node, fix, .. }) => {
                    follow(&state, &node, fix.as_ref());
                }
                Ok(_) => {}
                Err(RecvError::Lagged(count)) => {
                    tracing::warn!(count, "positions skipped by bearing routes; guides read afresh");
                    reconcile(&state, &state.resolved.current());
                }
                Err(RecvError::Closed) => break,
            },
        }
    }
}

fn deliver(state: &AppState, routed: &Routed) {
    if routed.record.sinks.is_empty() {
        return;
    }
    let table = table(state);
    if !routed
        .record
        .sinks
        .iter()
        .any(|sink| table.is_triangulation(sink))
    {
        return;
    }
    let Some(bearing) = bearing_of(&routed.record) else {
        return;
    };
    let bearing = &bearing;
    let now_s = df_fusion::now_s();
    for sink in &routed.record.sinks {
        if table.is_triangulation(sink) {
            df_fusion::submit(
                state,
                sink,
                routed.record.device_set,
                bearing.clone(),
                now_s,
                routed.record.at.clone(),
            );
        }
    }
}

/// A DF bearing as it came, or any other bearing laid as a plain one from where it was seen.
fn bearing_of(record: &DecodedRecord) -> Option<DfBearing> {
    if let Some(bearing) = record.event.read::<DfBearing>() {
        return Some(bearing);
    }
    let (entity, ray) = if let Some(view) = &record.view {
        (view.entity.clone(), view.bearing)
    } else {
        let view = record.event.present();
        (view.entity, view.bearing)
    };
    let node = record
        .origin
        .as_ref()
        .map_or_default(|origin| origin.node.clone());
    ray.map(|ray| laid_bearing(ray, entity, node))
}

fn laid_bearing(ray: BearingRay, station_id: Option<String>, node: String) -> DfBearing {
    DfBearing {
        bearing_deg: ray.true_deg,
        confidence: ray.confidence,
        lat: Some(ray.from.lat),
        lon: Some(ray.from.lon),
        station_id,
        node,
        sigma_deg: ray.sigma_deg.unwrap_or(UNSTATED_SIGMA_DEG),
        accuracy_m: None,
        heading_deg: None,
        heading_sigma_deg: None,
        relative_deg: None,
        mirror_deg: None,
        freq_hz: None,
        source: BearingSource::default(),
        moving: false,
        others: Vec::new(),
        likelihood: Vec::new(),
        snr_db: None,
    }
}

fn lost(state: &AppState, count: u64) {
    if state.fusion.count_lost(count) > 0 {
        state.engine.emit_event(ServerEvent::Error {
            message: format!("bearings lost: {count}"),
        });
    }
}

fn follow(state: &AppState, position: &str, fix: Option<&PositionFix>) {
    let now_s = df_fusion::now_s();
    let table = {
        let routes = routes(state);
        for guided in routes.guided_by(position) {
            if let Guided::Triangulation(node) = guided {
                df_fusion::guide(state, node, fix.cloned(), now_s);
            }
        }
        routes.clone()
    };
    let Some(fix) = fix else {
        return;
    };
    for guided in table.guided_by(position) {
        if let Guided::Hunt(node) = guided {
            pose_hunt(state, node, fix);
        }
    }
}

fn pose_hunt(state: &AppState, node: &str, fix: &PositionFix) {
    let received_ms = u64::try_from(jiff::Timestamp::now().as_millisecond()).unwrap_or(0);
    let snapshot = state.engine.snapshot();
    for set in &snapshot.device_sets {
        for hunt in set
            .hunts
            .iter()
            .filter(|hunt| hunt.settings.node.as_deref() == Some(node))
        {
            if let Err(error) =
                state
                    .engine
                    .hunt_pose(set.id, hunt.settings.channel, fix.clone(), received_ms)
            {
                tracing::debug!(%error, node, "hunt pose refused");
            }
        }
    }
}

#[cfg(test)]
mod tests;
