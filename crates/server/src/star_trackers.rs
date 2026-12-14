use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use sdrmm_orbit::{Equatorial, Galactic, Observer, horizon_crossing, moon, sun};
use sdrmm_wire::{
    ControlAck, ControlCommand, NodeBody, POSITION_PORT, PositionFix, SatelliteLook, ServerEvent,
    SettingChoice, SkyTarget, SkyTrack, StarTrackerParams, StarTrackerStatus,
    position::WAITING_FOR_FIX,
};

use crate::{
    AppState,
    resolved::{self, Resolved},
    sky,
};

#[cfg(test)]
mod tests;

const TICK: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, PartialEq)]
struct Wiring {
    node: String,
    settings: StarTrackerParams,
    position: Option<String>,
}

#[derive(Default)]
pub(crate) struct StarTrackerHub {
    statuses: Mutex<HashMap<String, StarTrackerStatus>>,
}

impl StarTrackerHub {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, StarTrackerStatus>> {
        self.statuses.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn snapshot(&self) -> Vec<ServerEvent> {
        self.lock().values().cloned().map(update).collect()
    }

    fn steer(&self, state: &AppState) {
        let resolved = state.resolved.current();
        let julian = sky::julian_now();
        let statuses: HashMap<String, StarTrackerStatus> = wirings(&resolved)
            .iter()
            .map(|wiring| {
                let fix = wiring
                    .position
                    .as_deref()
                    .and_then(|source| state.gps.fix(source));
                let (status, sky) = track(wiring, fix.as_ref(), julian);
                let status = drive(state, &resolved, status, sky).with_readouts();
                (status.node.clone(), status)
            })
            .collect();
        for status in statuses.values() {
            state.engine.emit_event(update(status.clone()));
        }
        *self.lock() = statuses;
    }
}

fn update(status: StarTrackerStatus) -> ServerEvent {
    ServerEvent::StarTrackerUpdate {
        status: Box::new(status),
    }
}

fn drive(
    state: &AppState,
    resolved: &Resolved,
    mut status: StarTrackerStatus,
    sky: Option<SkyTrack>,
) -> StarTrackerStatus {
    let command = sky.map_or(ControlCommand::Release, ControlCommand::Point);
    let acks = state
        .control
        .deliver(&state.engine, &resolved.patch, &status.node, &command);
    if matches!(command, ControlCommand::Point(_)) {
        take_acks(&mut status, acks);
    }
    status
}

fn take_acks(status: &mut StarTrackerStatus, acks: Vec<ControlAck>) {
    for ack in acks {
        match ack.error {
            Some(error) => status.error = Some(format!("{}: {error}", ack.target)),
            None if ack.outranked => {}
            None => status.driving.push(ack.target),
        }
    }
}

/// Where the target stands on the J2000 sky. The Sun and the Moon move, and the Moon stands
/// close enough that the site shifts it.
fn target(settings: &StarTrackerParams, site: &Observer, julian: f64) -> Equatorial {
    if let Some((ra_deg, dec_deg)) = settings.target.j2000() {
        return Equatorial { ra_deg, dec_deg };
    }
    match settings.target {
        SkyTarget::Sun => sun(julian),
        SkyTarget::Moon => moon(site, julian),
        SkyTarget::Galactic => Galactic {
            longitude_deg: settings.longitude_deg,
            latitude_deg: settings.latitude_deg,
        }
        .equatorial(),
        _ => Equatorial {
            ra_deg: settings.ra_deg,
            dec_deg: settings.dec_deg,
        },
    }
}

/// The tracker's status and, while its target is up, where to point for it.
fn track(
    wiring: &Wiring,
    station: Option<&PositionFix>,
    julian: f64,
) -> (StarTrackerStatus, Option<SkyTrack>) {
    let name = wiring.settings.target.choice_label();
    let mut status = StarTrackerStatus {
        node: wiring.node.clone(),
        name: Some(name.to_owned()),
        ..StarTrackerStatus::default()
    };
    let Some(station) = station else {
        status.waiting = wiring.position.as_ref().map(|_| WAITING_FOR_FIX.to_owned());
        return (status, None);
    };
    let site = sky::observer(station);
    let at = |julian: f64| target(&wiring.settings, &site, julian);
    let pointing = sky::pointing_at(&site, at(julian), julian);
    status.visible = pointing.elevation_deg > 0.0;
    status.crossing = horizon_crossing(at, &site, julian)
        .and_then(sky::timestamp_of)
        .map(|crossing| crossing.to_string());
    status.pointing = Some(pointing);
    let sky = status.visible.then(|| SkyTrack {
        name: Some(name.to_owned()),
        look: SatelliteLook {
            azimuth_deg: pointing.azimuth_deg,
            elevation_deg: pointing.elevation_deg,
            range_km: 0.0,
            range_rate_km_s: 0.0,
        },
        visible: true,
        next_pass: None,
        pass_track: Vec::new(),
    });
    (status, sky)
}

fn wirings(resolved: &Resolved) -> Vec<Wiring> {
    resolved
        .graph
        .nodes
        .iter()
        .filter_map(|node| match &node.body {
            NodeBody::StarTracker(tracker) => Some(Wiring {
                node: node.id.clone(),
                settings: tracker.settings,
                position: resolved
                    .patch
                    .first_feed(&node.id, POSITION_PORT)
                    .map(|feed| feed.source.clone()),
            }),
            _ => None,
        })
        .collect()
}

/// Steers once a second, since the sky turns, and at once on a patch change.
pub(crate) fn start(state: &AppState) {
    resolved::track_every(state, "star trackers", TICK, |state| {
        state.star_trackers.steer(state);
    });
}
