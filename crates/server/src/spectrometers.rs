use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use sdrmm_dsp::measure::radiometer::Integration;
use sdrmm_engine::{BackgroundSpectrum, SpectrumSnapshot};
use sdrmm_orbit::{Horizontal, lsr_correction_km_s, separation_deg};
use sdrmm_wire::{
    DecodedRecord, DecoderEvent, EventOrigin, IQ_PORT, NO_CHANNEL, NodeBody, POINTING_PORT,
    POSITION_PORT, ServerEvent, SkyReading, SpectrometerAction, SpectrometerParams,
    SpectrometerStatus, SpectrumTake,
};
use tokio::{
    sync::broadcast::error::RecvError,
    time::{Instant, MissedTickBehavior},
};

use self::reduce::{Band, Capture, Load, Loads, Look, preview};
use crate::{
    AppState,
    resolved::{self, Resolved},
    sky,
    supervise::{Owned, Panicked},
    survey::Radio,
};

mod fits;
mod reduce;
#[cfg(test)]
mod tests;

const TICK: Duration = Duration::from_secs(1);
const SLEW_TOLERANCES: f64 = 2.0;
const MIN_SLEW_DEG: f64 = 1.0;
const NOT_HEARD: &str = "No spectrum in the band";
const RADIO_GONE: &str = "Radio stopped";

pub(crate) enum SpectrometerRefusal {
    Missing(String),
    Empty,
}

/// The rotator that turns the antenna.
#[derive(Clone, Debug, PartialEq)]
struct Mount {
    node: String,
    tolerance_deg: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Wiring {
    settings: SpectrometerParams,
    wanted: bool,
    radio: Option<Radio>,
    position: Option<String>,
    mount: Option<Mount>,
}

impl Wiring {
    fn runs(&self) -> bool {
        self.wanted && self.radio.is_some() && self.settings.valid()
    }

    fn same_band(&self, other: &Self) -> bool {
        self.settings.offset_hz == other.settings.offset_hz
            && self.settings.bandwidth_hz == other.settings.bandwidth_hz
    }

    /// A change the running integration cannot carry on through.
    fn restarts(&self, next: &Self) -> bool {
        self.runs() != next.runs() || self.radio != next.radio || !self.same_band(next)
    }
}

#[derive(Default)]
struct Session {
    wiring: Wiring,
    status: SpectrometerStatus,
    running: Option<Capture>,
    finished: Option<Capture>,
    reference: Option<Load>,
    hot: Option<Load>,
    task: Option<Owned<()>>,
    generation: u64,
}

impl Session {
    fn loads(&self) -> Loads<'_> {
        Loads {
            reference: self.reference.as_ref(),
            hot: self.hot.as_ref(),
        }
    }

    /// The integration under way, or the last finished one between two of them.
    fn shown(&self) -> Option<&Capture> {
        self.running.as_ref().or(self.finished.as_ref())
    }

    fn view(&self) -> SpectrometerStatus {
        let shown = self.shown();
        let measured = shown.map(|capture| capture.measure(&self.wiring.settings, self.loads()));
        let fits = |load: &Option<Load>| {
            load.as_ref()
                .is_some_and(|load| shown.is_none_or(|capture| capture.band == load.band))
        };
        SpectrometerStatus {
            spectrum: measured
                .as_ref()
                .map(|measured| preview(&measured.spectrum)),
            reading: measured.as_ref().map(|measured| measured.reading),
            reference: fits(&self.reference),
            hot: fits(&self.hot),
            waiting: self.status.waiting.clone().or_else(|| {
                measured
                    .and_then(|measured| measured.waiting)
                    .map(str::to_owned)
            }),
            ..self.status.clone()
        }
        .with_readouts()
    }

    fn halt(&mut self) {
        self.task = None;
        self.generation = self.generation.wrapping_add(1);
        self.status.running = false;
        self.status.waiting = None;
    }

    fn load(&self) -> Result<Load, SpectrometerRefusal> {
        self.running
            .as_ref()
            .map(|capture| Load {
                band: capture.band,
                mean: capture.mean.clone(),
            })
            .ok_or(SpectrometerRefusal::Empty)
    }

    /// Starts the integration over. A spectrometer that is switched off or has no lane stops
    /// and keeps showing what it last integrated.
    fn restart(&mut self, state: &AppState, node: &str) {
        self.halt();
        let Some(radio) = self.wiring.radio.filter(|_| self.wiring.runs()) else {
            return;
        };
        self.running = None;
        self.status.running = true;
        self.status.error = None;
        let generation = self.generation;
        let work = run(
            state.clone(),
            node.to_owned(),
            radio,
            self.wiring.settings,
            generation,
        );
        let (app, crashed) = (state.clone(), node.to_owned());
        let crashed = move |panicked: &Panicked| {
            end(&app, &crashed, generation, Some(panicked.shown()));
        };
        self.task = Some(state.supervisor.task_once("spectrometer", work, crashed));
    }
}

#[derive(Default)]
pub(crate) struct SpectrometerHub {
    sessions: Mutex<HashMap<String, Session>>,
}

impl SpectrometerHub {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Session>> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn snapshot(&self) -> Vec<ServerEvent> {
        self.lock()
            .values()
            .map(|session| ServerEvent::SpectrometerUpdate {
                status: Box::new(session.view()),
            })
            .collect()
    }

    pub(crate) fn act(
        &self,
        state: &AppState,
        node: &str,
        action: SpectrometerAction,
    ) -> Result<(), SpectrometerRefusal> {
        let status = {
            let mut sessions = self.lock();
            let session = sessions
                .get_mut(node)
                .ok_or_else(|| SpectrometerRefusal::Missing(node.to_owned()))?;
            match action {
                SpectrometerAction::Clear => {
                    session.running = None;
                    session.finished = None;
                    session.status.readings = 0;
                    session.status.lost_frames = 0;
                    session.restart(state, node);
                }
                SpectrometerAction::Reference => {
                    session.reference = Some(session.load()?);
                    session.running = None;
                    session.restart(state, node);
                }
                SpectrometerAction::Hot => {
                    session.hot = Some(session.load()?);
                    session.running = None;
                    session.restart(state, node);
                }
                SpectrometerAction::Forget => {
                    session.reference = None;
                    session.hot = None;
                }
            }
            session.view()
        };
        emit(state, status);
        Ok(())
    }

    /// The spectrum of `node` as a FITS file: the one its face shows, or its last finished one.
    pub(crate) fn fits(
        &self,
        node: &str,
        take: SpectrumTake,
    ) -> Result<Vec<u8>, SpectrometerRefusal> {
        let sessions = self.lock();
        let session = sessions
            .get(node)
            .ok_or_else(|| SpectrometerRefusal::Missing(node.to_owned()))?;
        let capture = match take {
            SpectrumTake::Shown => session.shown(),
            SpectrumTake::Finished => session.finished.as_ref(),
        }
        .ok_or(SpectrometerRefusal::Empty)?;
        let measured = capture.measure(&session.wiring.settings, session.loads());
        fits::spectrum(capture, &measured).map_err(|_| SpectrometerRefusal::Empty)
    }

    /// Takes the wirings the patch asks for and names each session that changed, with whether
    /// its integration has to start over.
    fn apply(&self, wanted: HashMap<String, Wiring>) -> Vec<(String, bool)> {
        let mut sessions = self.lock();
        sessions.retain(|node, session| {
            let keep = wanted.contains_key(node);
            if !keep {
                session.halt();
            }
            keep
        });
        let mut changed = Vec::new();
        for (node, wiring) in wanted {
            let session = sessions.entry(node.clone()).or_default();
            let fresh = session.status.node != node;
            if session.wiring == wiring && !fresh {
                continue;
            }
            let restarts = fresh || session.wiring.restarts(&wiring);
            if !session.wiring.same_band(&wiring) {
                session.running = None;
                session.finished = None;
            }
            session.status.node.clone_from(&node);
            session.wiring = wiring;
            changed.push((node, restarts));
        }
        changed
    }

    fn restart(&self, state: &AppState, node: &str) {
        if let Some(session) = self.lock().get_mut(node) {
            session.restart(state, node);
        }
    }

    fn status(&self, node: &str) -> Option<SpectrometerStatus> {
        self.lock().get(node).map(Session::view)
    }

    fn during<T>(
        &self,
        node: &str,
        generation: u64,
        change: impl FnOnce(&mut Session) -> T,
    ) -> Option<T> {
        let mut sessions = self.lock();
        let session = sessions
            .get_mut(node)
            .filter(|session| session.generation == generation)?;
        Some(change(session))
    }

    fn wiring(&self, node: &str, generation: u64) -> Option<Wiring> {
        self.during(node, generation, |session| session.wiring.clone())
    }

    fn progress(
        &self,
        node: &str,
        generation: u64,
        capture: Option<Capture>,
    ) -> Option<SpectrometerStatus> {
        self.during(node, generation, |session| {
            session.status.waiting = capture.is_none().then(|| NOT_HEARD.to_owned());
            if capture.is_some() {
                session.running = capture;
            }
            session.view()
        })
    }

    fn finish(
        &self,
        node: &str,
        generation: u64,
        capture: Capture,
    ) -> Option<(SpectrometerStatus, SkyReading)> {
        self.during(node, generation, |session| {
            let reading = capture
                .measure(&session.wiring.settings, session.loads())
                .reading;
            session.status.waiting = None;
            session.status.readings += 1;
            session.finished = Some(capture);
            session.running = None;
            (session.view(), reading)
        })
    }

    fn lost(&self, node: &str, generation: u64, frames: u64) {
        self.during(node, generation, |session| {
            session.status.lost_frames = session.status.lost_frames.saturating_add(frames);
        });
    }

    fn ended(
        &self,
        node: &str,
        generation: u64,
        error: Option<String>,
    ) -> Option<SpectrometerStatus> {
        self.during(node, generation, |session| {
            session.task = None;
            session.status.running = false;
            session.status.waiting = None;
            session.status.error = error;
            session.view()
        })
    }
}

/// One integration as it grows.
struct Chunk {
    band: Band,
    power: Integration,
    since: Instant,
    started: jiff::Timestamp,
    origin: Option<Look>,
    middle: Option<Look>,
}

impl Chunk {
    fn new(band: Band) -> Self {
        Self {
            band,
            power: Integration::new(band.bins),
            since: Instant::now(),
            started: jiff::Timestamp::now(),
            origin: None,
            middle: None,
        }
    }

    fn seconds(&self) -> f64 {
        self.since.elapsed().as_secs_f64()
    }

    /// Keeps where the antenna looked when the integration began and at its middle, which is
    /// where its reading belongs on the sky.
    fn note(&mut self, now: Option<Look>, length_s: f64) {
        if self.origin.is_none() {
            self.origin = now;
        }
        if self.middle.is_none() && self.seconds() >= length_s / 2.0 {
            self.middle = now;
        }
    }

    /// The rotator turned the antenna elsewhere: it left both where it stood over the horizon
    /// and where it looked on the sky, which neither tracking nor a still dish does.
    fn slewed(&self, mount: Option<&Mount>, now: Option<&Look>) -> bool {
        let (Some(mount), Some(origin), Some(now)) = (mount, self.origin.as_ref(), now) else {
            return false;
        };
        let limit = (SLEW_TOLERANCES * mount.tolerance_deg).max(MIN_SLEW_DEG);
        let (from, to) = (origin.pointing, now.pointing);
        let horizon = separation_deg(
            (from.azimuth_deg, from.elevation_deg),
            (to.azimuth_deg, to.elevation_deg),
        );
        let sky = separation_deg((from.ra_deg, from.dec_deg), (to.ra_deg, to.dec_deg));
        horizon > limit && sky > limit
    }

    fn capture(&self, now: Option<Look>) -> Capture {
        Capture {
            band: self.band,
            mean: self.power.mean().into(),
            seconds: self.seconds(),
            started: self.started,
            look: self.middle.or(now),
        }
    }
}

/// Adds a frame to the integration, which starts over when the lane moved its band.
fn add(chunk: &mut Option<Chunk>, snapshot: &SpectrumSnapshot, settings: &SpectrometerParams) {
    let span_hz = f64::from(snapshot.span_hz);
    let Some(band) = Band::of(snapshot.center_hz, span_hz, snapshot.db.len(), settings) else {
        *chunk = None;
        return;
    };
    let current = match chunk {
        Some(current) if current.band == band => current,
        _ => chunk.insert(Chunk::new(band)),
    };
    current.power.add_db(&snapshot.db[band.range()]);
}

/// Where the antenna looks: where its rotator stands, or for a dish without one, where its
/// settings say it points. None without a fix, since the sky turns over a place.
fn look(state: &AppState, wiring: &Wiring, julian: f64) -> Option<Look> {
    let fix = state.gps.fix(wiring.position.as_deref()?)?;
    let site = sky::observer(&fix);
    let horizon = match &wiring.mount {
        Some(mount) => {
            let stands = state.rotators.status(&mount.node)?.position?;
            Horizontal {
                azimuth_deg: stands.azimuth_deg,
                elevation_deg: stands.elevation_deg,
            }
        }
        None => Horizontal {
            azimuth_deg: wiring.settings.azimuth_deg,
            elevation_deg: wiring.settings.elevation_deg,
        },
    };
    let target = horizon.equatorial(&site, julian);
    Some(Look {
        pointing: sky::pointing(horizon, target),
        lsr_km_s: lsr_correction_km_s(target, &site, julian),
        site,
    })
}

async fn run(
    state: AppState,
    node: String,
    radio: Radio,
    settings: SpectrometerParams,
    generation: u64,
) {
    let error = integrate(&state, &node, radio, &settings, generation)
        .await
        .err();
    end(&state, &node, generation, error);
}

fn end(state: &AppState, node: &str, generation: u64, error: Option<String>) {
    if let Some(status) = state.spectrometers.ended(node, generation, error) {
        emit(state, status);
    }
}

async fn subscribe(state: &AppState, radio: Radio) -> Result<BackgroundSpectrum, String> {
    let engine = state.engine.clone();
    tokio::task::spawn_blocking(move || {
        engine.subscribe_spectrum_background(radio.device_set, radio.stream)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

/// Integrates until the session moves on: every second it shows what it has, and each time an
/// integration is full it sends its reading and starts the next.
async fn integrate(
    state: &AppState,
    node: &str,
    radio: Radio,
    band: &SpectrometerParams,
    generation: u64,
) -> Result<(), String> {
    let mut spectrum = subscribe(state, radio).await?;
    let mut clock = tokio::time::interval(TICK);
    clock.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut chunk: Option<Chunk> = None;
    loop {
        tokio::select! {
            frame = spectrum.recv() => match frame {
                Ok(snapshot) => add(&mut chunk, &snapshot, band),
                Err(RecvError::Lagged(frames)) => state.spectrometers.lost(node, generation, frames),
                Err(RecvError::Closed) => return Err(RADIO_GONE.to_owned()),
            },
            _ = clock.tick() => {
                if !beat(state, node, generation, &mut chunk) {
                    return Ok(());
                }
            }
        }
    }
}

/// One second of a running integration: false once the session moved on.
fn beat(state: &AppState, node: &str, generation: u64, chunk: &mut Option<Chunk>) -> bool {
    let Some(wiring) = state.spectrometers.wiring(node, generation) else {
        return false;
    };
    let length_s = f64::from(wiring.settings.integration_s);
    let now = look(state, &wiring, sky::julian_now());
    let heard = chunk.as_mut().filter(|chunk| chunk.power.frames() > 0);
    let Some(current) = heard else {
        return show(state, state.spectrometers.progress(node, generation, None));
    };
    if current.slewed(wiring.mount.as_ref(), now.as_ref()) {
        *chunk = None;
        return true;
    }
    current.note(now, length_s);
    let capture = current.capture(now);
    if capture.seconds < length_s {
        return show(
            state,
            state
                .spectrometers
                .progress(node, generation, Some(capture)),
        );
    }
    *chunk = None;
    let Some((status, reading)) = state.spectrometers.finish(node, generation, capture) else {
        return false;
    };
    state.engine.publish_decoded(record(node, &reading));
    emit(state, status);
    true
}

fn show(state: &AppState, status: Option<SpectrometerStatus>) -> bool {
    status.map(|status| emit(state, status)).is_some()
}

fn record(node: &str, reading: &SkyReading) -> DecodedRecord {
    DecodedRecord {
        origin: Some(EventOrigin {
            node: node.to_owned(),
            transmission: 0,
        }),
        device_set: 0,
        channel: NO_CHANNEL,
        at: format!("{:.9}", jiff::Timestamp::now()),
        freq_hz: reading.frequency_hz,
        event: DecoderEvent::of(reading),
        sinks: Vec::new(),
        view: None,
        callsign: None,
    }
}

fn emit(state: &AppState, status: SpectrometerStatus) {
    state.engine.emit_event(ServerEvent::SpectrometerUpdate {
        status: Box::new(status),
    });
}

fn mount_of(resolved: &Resolved, node: &str) -> Option<Mount> {
    let feed = resolved.patch.first_feed(node, POINTING_PORT)?;
    match &resolved.graph.node(&feed.source)?.body {
        NodeBody::Rotator(rotator) => Some(Mount {
            node: feed.source.clone(),
            tolerance_deg: rotator.tolerance_deg,
        }),
        _ => None,
    }
}

fn wirings(resolved: &Resolved) -> HashMap<String, Wiring> {
    resolved
        .graph
        .nodes
        .iter()
        .filter_map(|node| {
            let NodeBody::Spectrometer(spectrometer) = &node.body else {
                return None;
            };
            let radio = resolved
                .patch
                .first_feed(&node.id, IQ_PORT)
                .and_then(|feed| feed.tap.as_ref()?.lane())
                .map(|(device_set, stream)| Radio { device_set, stream });
            let wiring = Wiring {
                settings: spectrometer.settings,
                wanted: spectrometer.running,
                radio,
                position: resolved
                    .patch
                    .first_feed(&node.id, POSITION_PORT)
                    .map(|feed| feed.source.clone()),
                mount: mount_of(resolved, &node.id),
            };
            Some((node.id.clone(), wiring))
        })
        .collect()
}

pub(crate) fn follow(state: &AppState) {
    resolved::track(state, "spectrometers", |state| {
        let wanted = wirings(&state.resolved.current());
        for (node, restarts) in state.spectrometers.apply(wanted) {
            if restarts {
                state.spectrometers.restart(state, &node);
            }
            if let Some(status) = state.spectrometers.status(&node) {
                emit(state, status);
            }
        }
    });
}
