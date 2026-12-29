use std::{
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use sdrmm_device::{Latency, Stop, Supervised, SweepPlan};
use sdrmm_wire::{
    HeardSignal, PRIORITY_INTERVAL_MS, ScanMode, ScanSettings, ScanState, ScannerStatus,
    ServerEvent, StateScope,
};
use tokio::sync::broadcast::error::TryRecvError;

use crate::{
    Engine, EngineError,
    reattach::{AWAITING_RADIO, Outage},
    runtime::SpectrumSnapshot,
};

mod close_call;
mod floor;
mod hold;
mod live;
mod plan;
pub(crate) mod session;
mod settle;
pub(crate) mod sweep;
mod window;

use close_call::CloseCall;
pub(crate) use floor::NoiseFloor;
pub(crate) use plan::ScanPlan;
pub(crate) use settle::Settle;
use window::window_at;
pub(crate) use window::{ScanLane, Window};

const USABLE_SPAN_FRACTION: f64 = 0.8;
/// How long past its in-flight samples a radio may take to show a frame at its new tuning
/// before the target it was moved for counts as out of reach.
const WINDOW_WAIT: Duration = Duration::from_millis(500);
const SPECTRUM_TIMEOUT: Duration = Duration::from_secs(2);
const HOLD_POLL: Duration = Duration::from_millis(120);
const POLL: Duration = Duration::from_millis(4);
const UPDATE_INTERVAL: Duration = Duration::from_millis(200);
const PRIORITY_INTERVAL: Duration = Duration::from_millis(PRIORITY_INTERVAL_MS as u64);
/// How long a frequency the operator jumped to stays held while quiet, so a reply is not missed.
const JUMP_LINGER: Duration = Duration::from_secs(10);

pub(crate) struct ScannerState {
    /// The plan's lowest and highest target.
    edges: (f64, f64),
    window: Arc<Window>,
    release: Arc<AtomicBool>,
    /// The bits of the frequency to jump to, or zero for none.
    jump: Arc<AtomicU64>,
    status: Arc<Mutex<ScannerStatus>>,
    thread: Option<Supervised>,
}

impl ScannerState {
    pub(crate) fn status(&self) -> ScannerStatus {
        lock_status(&self.status).clone()
    }

    pub(crate) fn skip(&self) -> Result<ScannerStatus, EngineError> {
        let mut status = lock_status(&self.status);
        if status.state != ScanState::Holding {
            return Err(EngineError::Scan(
                "the scan is not holding on anything to skip".to_string(),
            ));
        }
        let hz = status.current_hz;
        if !status.settings.lockouts.contains(&hz) {
            status.settings.lockouts.push(hz);
        }
        self.release.store(true, Ordering::Release);
        Ok(status.clone())
    }

    pub(crate) fn jump(&self, hz: f64) -> Result<ScannerStatus, EngineError> {
        let status = lock_status(&self.status);
        if status.state == ScanState::Done {
            return Err(EngineError::Scan("the scan is done".to_string()));
        }
        let (low, high) = self.edges;
        if !(hz.is_finite() && hz > 0.0 && hz >= low - 1.0 && hz <= high + 1.0) {
            return Err(EngineError::Scan(format!("{hz} Hz is outside the scan")));
        }
        self.jump.store(hz.to_bits(), Ordering::Release);
        Ok(status.clone())
    }

    /// Shows at once that the scan waits for its radio; the scan takes it back when it runs
    /// again. A scan that ended keeps what it said.
    pub(crate) fn radio_down(&self) {
        let mut status = lock_status(&self.status);
        if status.state != ScanState::Done {
            status
                .error
                .get_or_insert_with(|| AWAITING_RADIO.to_owned());
        }
    }

    pub(crate) fn stop_and_join(mut self) -> ScannerStatus {
        if let Some(mut thread) = self.thread.take() {
            thread.stop_and_join();
        }
        self.status()
    }

    #[cfg(test)]
    pub(crate) const fn thread(&self) -> Option<&Supervised> {
        self.thread.as_ref()
    }
}

fn lock_status(status: &Mutex<ScannerStatus>) -> std::sync::MutexGuard<'_, ScannerStatus> {
    status
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Shows that `error` stopped the scan, whether it failed or its thread panicked.
fn failed(engine: &Weak<Engine>, ds: u32, status: &Mutex<ScannerStatus>, error: String) {
    tracing::warn!(ds, %error, "scan stopped");
    let shown = {
        let mut status = lock_status(status);
        status.error = Some(error);
        status.clone()
    };
    if let Some(engine) = engine.upgrade() {
        engine.emit(ServerEvent::ScannerUpdate {
            device_set: ds,
            status: Box::new(shown),
        });
        engine.emit(ServerEvent::StateChanged {
            scope: StateScope::DeviceSet(ds),
        });
    }
}

pub(crate) fn spawn(
    engine: &Arc<Engine>,
    ds: u32,
    plan: ScanPlan,
    settings: ScanSettings,
    decoder: u32,
    stream: u32,
) -> Result<ScannerState, EngineError> {
    let hardware = settings.hardware_sweep && engine.sweeps_in_firmware(ds);
    let window = Arc::new(Window::default());
    let bw_hz = settings
        .measure_bw_hz
        .ok_or_else(|| EngineError::Scan("a scan needs a measurement bandwidth".to_string()))?;
    let mut scan = Scan::new(Arc::downgrade(engine), ds, plan, settings, bw_hz);
    scan.decoder = decoder;
    scan.stream = stream;
    scan.hardware = hardware;
    scan.window = window.clone();
    lock_status(&scan.status).hardware_sweep = hardware;
    let edges = (
        scan.plan.targets.first().copied().unwrap_or_default(),
        scan.plan.targets.last().copied().unwrap_or_default(),
    );
    let (release, status, jump) = (scan.release.clone(), scan.status.clone(), scan.jump.clone());
    let (weak, shown) = (Arc::downgrade(engine), status.clone());
    let thread = Supervised::spawn(
        format!("sdrmm-scan-{ds}"),
        Latency::Ordinary,
        move |fault| failed(&weak, ds, &shown, fault),
        move |stop| {
            scan.stop = stop;
            scan.run();
        },
    )
    .map_err(|e| EngineError::Scan(format!("spawn scanner thread: {e}")))?;
    Ok(ScannerState {
        edges,
        window,
        release,
        jump,
        status,
        thread: Some(thread),
    })
}

struct Scan {
    engine: Weak<Engine>,
    ds: u32,
    plan: ScanPlan,
    settings: ScanSettings,
    decoder: u32,
    stream: u32,
    followed: Option<f64>,
    last_follow: Option<Instant>,
    bw_hz: f64,
    lane: ScanLane,
    settle: Settle,
    window: Arc<Window>,
    stop: Stop,
    release: Arc<AtomicBool>,
    jump: Arc<AtomicU64>,
    status: Arc<Mutex<ScannerStatus>>,
    last_update: Option<Instant>,
    round_started: Option<Instant>,
    hardware: bool,
    in_sweep: bool,
    close_call: CloseCall,
    floor: NoiseFloor,
    visited: Vec<f64>,
    found_new: bool,
    last_visit: Option<f64>,
    last_priority: Option<Instant>,
    done: bool,
    outage: Outage,
}

enum Halt {
    Stopped,
    /// The lane showed no spectrum for [`SPECTRUM_TIMEOUT`].
    Silent(String),
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Call {
    hz: f64,
    snr_db: f32,
}

impl Scan {
    fn new(
        engine: Weak<Engine>,
        ds: u32,
        plan: ScanPlan,
        settings: ScanSettings,
        bw_hz: f64,
    ) -> Self {
        let status = ScannerStatus {
            state: ScanState::Scanning,
            settings: settings.clone(),
            targets: plan.targets.len() as u32,
            first_hz: plan.targets.first().copied().unwrap_or_default(),
            last_hz: plan.targets.last().copied().unwrap_or_default(),
            current_hz: plan.targets.first().copied().unwrap_or_default(),
            current_snr_db: None,
            sweeps: 0,
            hits: 0,
            round_ms: None,
            hardware_sweep: false,
            live: false,
            heard: Vec::new(),
            error: None,
        };
        Self {
            engine,
            ds,
            plan,
            settings,
            decoder: 0,
            stream: 0,
            followed: None,
            last_follow: None,
            bw_hz,
            lane: ScanLane::new(0.0, None, 0),
            settle: Settle::new(0),
            window: Arc::default(),
            stop: Stop::default(),
            release: Arc::new(AtomicBool::new(false)),
            jump: Arc::new(AtomicU64::new(0)),
            status: Arc::new(Mutex::new(status)),
            last_update: None,
            round_started: None,
            hardware: false,
            in_sweep: false,
            close_call: CloseCall::default(),
            floor: NoiseFloor::default(),
            visited: Vec::new(),
            found_new: false,
            last_visit: None,
            last_priority: None,
            done: false,
            outage: Outage::default(),
        }
    }

    fn run(mut self) {
        self.sweep_forever();
        self.window.clear();
        self.receive_again();
        if let Some(engine) = self.engine.upgrade()
            && let Err(Halt::Failed(error)) = self.follow(&engine, true)
        {
            tracing::warn!(ds = self.ds, %error, "the decoder was not left where the scan stopped");
        }
        if self.done
            && let Some(engine) = self.engine.upgrade()
        {
            self.push_update(&engine, true);
            engine.emit(ServerEvent::StateChanged {
                scope: StateScope::DeviceSet(self.ds),
            });
        }
    }

    /// Puts the receive stream back if the scan left the radio sweeping in firmware.
    fn receive_again(&mut self) {
        if std::mem::take(&mut self.in_sweep)
            && let Some(engine) = self.engine.upgrade()
            && let Err(e) = sweep::leave(&engine, self.ds)
            && !matches!(e, EngineError::DeviceSetNotFound(_))
        {
            tracing::error!(ds = self.ds, error = %e, "could not put the receive stream back");
        }
    }

    fn sweep_forever(&mut self) {
        self.round_started = Some(Instant::now());
        loop {
            match self.round() {
                Err(halt) => {
                    if !self.outlast(halt) {
                        return;
                    }
                }
                Ok(()) if self.done => return self.finish(),
                Ok(()) => {}
            }
        }
    }

    /// Holds the engine only per round, so a scan that waits never keeps it alive.
    fn round(&mut self) -> Result<(), Halt> {
        let engine = self.engine.upgrade().ok_or(Halt::Stopped)?;
        self.lane = engine.scan_lane(self.ds).ok_or(Halt::Stopped)?;
        self.settle.set_in_flight(self.lane.in_flight);
        self.watch_live(&engine, self.lane.rate)?;
        if self.hardware {
            return self.firmware_pass(&engine, self.lane.rate);
        }
        if self.lane.clean_hz <= self.bw_hz {
            return Err(Halt::Failed(format!(
                "a {} Hz measurement bandwidth does not fit in a {} Hz device passband",
                self.bw_hz, self.lane.rate
            )));
        }
        self.pass(&engine)?;
        self.round_done();
        if self.settings.mode == ScanMode::All && !std::mem::take(&mut self.found_new) {
            self.done = true;
        }
        Ok(())
    }

    /// Carries the scan over a radio that went down or restarted under it: shows that it waits,
    /// waits for the radio and lets the scan go round again on the runtime that took over. A
    /// scan that failed on a radio that runs shows why until its lane speaks again: at once
    /// after a silence, else after the next outage. False when the scan is to end.
    fn outlast(&mut self, halt: Halt) -> bool {
        let (gave_up, quiet) = (
            !matches!(halt, Halt::Stopped),
            matches!(halt, Halt::Silent(_)),
        );
        let waits = !quiet && lock_status(&self.status).error.as_deref() == Some(AWAITING_RADIO);
        let caused = self
            .outage
            .caused(&self.engine, self.ds, &self.stop, gave_up, waits);
        match (caused, halt) {
            (None, _) => return false,
            (Some(false), Halt::Silent(error) | Halt::Failed(error)) => {
                self.window.clear();
                self.receive_again();
                failed(&self.engine, self.ds, &self.status, error);
                let lane = (self.ds, self.stream);
                if !self.outage.speaks(&self.engine, lane, &self.stop, quiet) {
                    return false;
                }
            }
            (Some(_), _) => {}
        }
        {
            let mut status = lock_status(&self.status);
            status.error = Some(AWAITING_RADIO.to_owned());
            status.state = ScanState::Scanning;
            status.current_snr_db = None;
        }
        self.window.clear();
        self.in_sweep = false;
        self.followed = None;
        if let Some(engine) = self.engine.upgrade() {
            self.push_update(&engine, true);
        }
        self.outage.wait(&self.engine, self.ds, &self.stop)
    }

    /// Reads the spectrum of `stream`. That it can says the scan runs again, if it waited.
    pub(super) fn subscribe(
        &mut self,
        engine: &Engine,
        stream: u32,
    ) -> Result<tokio::sync::broadcast::Receiver<SpectrumSnapshot>, Halt> {
        let rx = engine
            .subscribe_spectrum(self.ds, stream)
            .map_err(|e| Halt::Failed(e.to_string()))?;
        self.runs_again(engine);
        Ok(rx)
    }

    /// Takes back that the scan waits for its radio, now that it reads it again.
    fn runs_again(&mut self, engine: &Engine) {
        self.outage.over();
        let waited = lock_status(&self.status)
            .error
            .take_if(|error| error == AWAITING_RADIO)
            .is_some();
        if waited {
            self.push_update(engine, true);
            engine.emit(ServerEvent::StateChanged {
                scope: StateScope::DeviceSet(self.ds),
            });
        }
    }

    fn finish(&mut self) {
        let mut status = lock_status(&self.status);
        status.state = ScanState::Done;
        status.current_snr_db = None;
        if let Some(hz) = self.last_visit {
            status.current_hz = hz;
        }
    }

    /// One round over every target, a window at a time. Each window opens at the first target
    /// not yet read and spans as much of the radio's clean passband as the plan fills. A call
    /// leaves its window open, so the rest of it is read without moving the radio.
    fn pass(&mut self, engine: &Arc<Engine>) -> Result<(), Halt> {
        let mut rx = self.subscribe(engine, self.stream)?;
        let _pace = engine
            .claim_scan_pace(self.ds, self.stream)
            .map_err(|e| Halt::Failed(e.to_string()))?;
        let mut from = 0;
        let mut open = None;
        while from < self.plan.targets.len() {
            self.check_stop()?;
            if let Some(hz) = self.take_jump() {
                self.jump_to(engine, &mut rx, hz)?;
            }
            if self.priority_due() {
                self.check_priority(engine, &mut rx)?;
            }
            let (first, end) = window_at(
                open,
                &self.plan.targets,
                from,
                self.lane.clean_hz,
                self.bw_hz,
            );
            self.window
                .set(self.plan.targets[first], self.plan.targets[end]);
            let Some(frame) = self.park(engine, &mut rx, self.plan.targets[from])? else {
                from += 1;
                continue;
            };
            let reach = leading_within(&self.plan.targets[from..=end], &frame, self.bw_hz);
            let read = self.examine(engine, &mut rx, (from, reach), &frame)?;
            from += read;
            open = (read < reach).then_some((first, end));
        }
        self.window.clear();
        Ok(())
    }

    fn round_done(&mut self) {
        let now = Instant::now();
        let mut status = lock_status(&self.status);
        status.sweeps += 1;
        if let Some(started) = self.round_started {
            status.round_ms = Some(millis(now.duration_since(started)));
        }
        self.round_started = Some(now);
    }

    fn examine(
        &mut self,
        engine: &Arc<Engine>,
        rx: &mut tokio::sync::broadcast::Receiver<SpectrumSnapshot>,
        (from, reach): (usize, usize),
        frame: &SpectrumSnapshot,
    ) -> Result<usize, Halt> {
        if self.settings.mode == ScanMode::CloseCall {
            self.report(engine, self.plan.targets[from], f32::NEG_INFINITY)?;
            if let Some(call) = self.call_in(frame)
                && self.confirmed(rx, call)?
            {
                self.take(engine, rx, call)?;
            }
            return Ok(reach);
        }
        let targets: Vec<f64> = self.plan.targets[from..from + reach].to_vec();
        let mut snrs = vec![f32::NEG_INFINITY; targets.len()];
        self.measure_into(frame, &targets, &mut snrs);
        if self.settings.mode == ScanMode::All {
            self.report_all(engine, &targets, &snrs)?;
            for call in self.fresh_calls(&targets, &snrs) {
                if self.park(engine, rx, call.hz)?.is_none() {
                    self.visited.push(call.hz);
                    continue;
                }
                self.take(engine, rx, call)?;
            }
            return Ok(reach);
        }
        match self.first_call(engine, &targets, &snrs)? {
            Some((index, call)) => {
                if self.confirmed(rx, call)? {
                    self.take(engine, rx, call)?;
                }
                Ok(index + 1)
            }
            None => Ok(reach),
        }
    }

    /// Reads `call` again on the next clean frame, so one noisy frame never costs a hold.
    fn confirmed(
        &mut self,
        rx: &mut tokio::sync::broadcast::Receiver<SpectrumSnapshot>,
        call: Call,
    ) -> Result<bool, Halt> {
        let Some(frame) = self.fresh_frame(rx, call.hz)? else {
            return Ok(false);
        };
        let mut snr = [f32::NEG_INFINITY];
        self.measure_into(&frame, &[call.hz], &mut snr);
        Ok(snr[0] >= self.settings.margin_db)
    }

    fn park(
        &mut self,
        engine: &Arc<Engine>,
        rx: &mut tokio::sync::broadcast::Receiver<SpectrumSnapshot>,
        hz: f64,
    ) -> Result<Option<SpectrumSnapshot>, Halt> {
        if !engine
            .scan_reaches(self.ds, self.decoder, hz)
            .map_err(follow_failed)?
        {
            return Ok(None);
        }
        if !self.window.holds(hz) {
            self.window.clear();
        }
        self.steer(engine, rx, hz)?;
        lock_status(&self.status).current_hz = hz;
        self.fresh_frame(rx, hz)
    }

    /// Moves the decoder to `hz`. When the radio had to follow, frames from where it was stop
    /// counting.
    fn steer(
        &mut self,
        engine: &Engine,
        rx: &mut tokio::sync::broadcast::Receiver<SpectrumSnapshot>,
        hz: f64,
    ) -> Result<(), Halt> {
        let moved = engine
            .scan_tune_channel(self.ds, self.decoder, hz)
            .map_err(follow_failed)?;
        self.followed = Some(hz);
        if moved {
            self.settle.moved();
        }
        drain(rx);
        Ok(())
    }

    /// The first frame taken wholly at the radio's present tuning, or `None` once such a frame
    /// shows the radio does not hear `hz`.
    fn fresh_frame(
        &mut self,
        rx: &mut tokio::sync::broadcast::Receiver<SpectrumSnapshot>,
        hz: f64,
    ) -> Result<Option<SpectrumSnapshot>, Halt> {
        let start = Instant::now();
        let give_up = self.settle_time() + WINDOW_WAIT;
        let mut frames = 0usize;
        loop {
            self.check_stop()?;
            match rx.try_recv() {
                Ok(snapshot) => {
                    frames += 1;
                    if self.settle.clean(&snapshot) {
                        let heard =
                            leading_within(std::slice::from_ref(&hz), &snapshot, self.bw_hz) == 1;
                        return Ok(heard.then_some(snapshot));
                    }
                }
                Err(TryRecvError::Empty) => std::thread::sleep(POLL),
                Err(TryRecvError::Lagged(_)) => {}
                Err(TryRecvError::Closed) => return Err(Halt::Stopped),
            }
            if frames == 0 && start.elapsed() >= SPECTRUM_TIMEOUT {
                return Err(Halt::Silent(format!(
                    "the device produced no spectrum within {SPECTRUM_TIMEOUT:?}"
                )));
            }
            if frames > 0 && start.elapsed() >= give_up {
                return Ok(None);
            }
        }
    }

    fn settle_time(&self) -> Duration {
        if self.lane.rate > 0.0 {
            Duration::from_secs_f64(self.lane.in_flight as f64 / self.lane.rate)
        } else {
            Duration::ZERO
        }
    }

    fn firmware_pass(&mut self, engine: &Arc<Engine>, rate: f64) -> Result<(), Halt> {
        if !self.in_sweep {
            let plan = SweepPlan::new(sweep::bands(&self.plan.targets, rate, self.bw_hz), rate);
            if let Err(error) = sweep::enter(engine, self.ds, &plan) {
                tracing::warn!(ds = self.ds, %error, "no firmware sweep; retuning instead");
                self.hardware = false;
                lock_status(&self.status).hardware_sweep = false;
                self.push_update(engine, true);
                return Ok(());
            }
            self.in_sweep = true;
        }
        let mut rx = self.subscribe(engine, 0)?;
        let mut heard = Instant::now();
        let mut first_center = None;
        loop {
            self.check_stop()?;
            match rx.try_recv() {
                Ok(snapshot) => {
                    heard = Instant::now();
                    match first_center {
                        None => first_center = Some(snapshot.center_hz),
                        Some(start) if (snapshot.center_hz - start).abs() < 1.0 => {
                            self.round_done();
                            if self.settings.mode == ScanMode::All {
                                self.done = true;
                                return Ok(());
                            }
                        }
                        Some(_) => {}
                    }
                    if let Some(hz) = self.take_jump() {
                        let mut rx = self.leave_sweep(engine)?;
                        return self.jump_to(engine, &mut rx, hz);
                    }
                    if let Some(call) = self.read_block(engine, &snapshot) {
                        return self.hit(engine, call);
                    }
                    self.follow(engine, false)?;
                }
                Err(TryRecvError::Empty) => {
                    if heard.elapsed() >= SPECTRUM_TIMEOUT {
                        return Err(Halt::Silent(format!(
                            "the firmware sweep went quiet for {SPECTRUM_TIMEOUT:?}"
                        )));
                    }
                    std::thread::sleep(POLL);
                }
                Err(TryRecvError::Lagged(_)) => {}
                Err(TryRecvError::Closed) => return Err(Halt::Stopped),
            }
        }
    }

    fn read_block(&mut self, engine: &Arc<Engine>, snapshot: &SpectrumSnapshot) -> Option<Call> {
        let floor = self.floor.of(snapshot, self.lane.clean_hz)?;
        let targets = covered(&self.plan.targets, snapshot, self.bw_hz).to_vec();
        let snrs: Vec<f32> = targets
            .iter()
            .map(|&hz| {
                measure_mean(snapshot, hz, self.bw_hz).map_or(f32::NEG_INFINITY, |db| db - floor)
            })
            .collect();
        if let (Some(&hz), Some(&snr)) = (targets.last(), snrs.last()) {
            let mut status = lock_status(&self.status);
            status.current_hz = hz;
            status.current_snr_db = snr.is_finite().then_some(snr);
            drop(status);
            self.push_update(engine, false);
        }
        match self.settings.mode {
            ScanMode::All => self.fresh_calls(&targets, &snrs).into_iter().next(),
            ScanMode::CloseCall => self
                .priority_call(&targets, &snrs)
                .or_else(|| self.call_in(snapshot)),
            ScanMode::Targets => self
                .priority_call(&targets, &snrs)
                .or_else(|| self.busy_calls(&targets, &snrs).next()),
        }
    }

    fn call_in(&mut self, snapshot: &SpectrumSnapshot) -> Option<Call> {
        let peak =
            self.close_call
                .strongest(snapshot, self.settings.margin_db, self.lane.clean_hz)?;
        let snr_db = measure_mean(snapshot, peak.hz, self.bw_hz)? - peak.floor_db;
        if snr_db < self.settings.margin_db || self.locked_out(peak.hz) {
            return None;
        }
        Some(Call {
            hz: peak.hz,
            snr_db,
        })
    }

    fn busy_calls<'a>(
        &'a self,
        targets: &'a [f64],
        snrs: &'a [f32],
    ) -> impl Iterator<Item = Call> + 'a {
        targets
            .iter()
            .zip(snrs)
            .filter(|&(&hz, &snr)| snr >= self.settings.margin_db && !self.locked_out(hz))
            .map(|(&hz, &snr_db)| Call { hz, snr_db })
    }

    fn priority_call(&self, targets: &[f64], snrs: &[f32]) -> Option<Call> {
        if self.plan.priority.is_empty() {
            return None;
        }
        self.busy_calls(targets, snrs)
            .find(|call| self.plan.priority.contains(&call.hz))
    }

    fn fresh_calls(&self, targets: &[f64], snrs: &[f32]) -> Vec<Call> {
        local_peaks(targets, snrs, self.settings.margin_db, self.bw_hz)
            .into_iter()
            .map(|i| Call {
                hz: targets[i],
                snr_db: snrs[i],
            })
            .filter(|call| !self.locked_out(call.hz) && !self.visited_near(call.hz))
            .collect()
    }

    fn visited_near(&self, hz: f64) -> bool {
        self.visited
            .iter()
            .any(|&visited| (visited - hz).abs() < self.bw_hz)
    }

    fn locked_out(&self, hz: f64) -> bool {
        let half = self.bw_hz / 2.0;
        lock_status(&self.status)
            .settings
            .lockouts
            .iter()
            .any(|&locked| (locked - hz).abs() <= half)
    }

    fn note_hit(&self, call: Call) {
        let mut status = lock_status(&self.status);
        status.current_hz = call.hz;
        status.current_snr_db = Some(call.snr_db);
        status.hits += 1;
        status.note_heard(HeardSignal {
            hz: call.hz,
            snr_db: call.snr_db,
            at_ms: crate::hunt::unix_ms(),
        });
    }

    fn leave_sweep(
        &mut self,
        engine: &Arc<Engine>,
    ) -> Result<tokio::sync::broadcast::Receiver<SpectrumSnapshot>, Halt> {
        sweep::leave(engine, self.ds).map_err(|e| Halt::Failed(e.to_string()))?;
        self.in_sweep = false;
        self.subscribe(engine, self.stream)
    }

    fn take_jump(&self) -> Option<f64> {
        let bits = self.jump.swap(0, Ordering::AcqRel);
        (bits != 0).then(|| f64::from_bits(bits))
    }

    fn hit(&mut self, engine: &Arc<Engine>, call: Call) -> Result<(), Halt> {
        let mut rx = self.leave_sweep(engine)?;
        if self.park(engine, &mut rx, call.hz)?.is_none() {
            self.visited.push(call.hz);
            return Ok(());
        }
        self.take(engine, &mut rx, call)
    }

    fn report(&mut self, engine: &Engine, hz: f64, snr: f32) -> Result<(), Halt> {
        {
            let mut status = lock_status(&self.status);
            status.current_hz = hz;
            status.current_snr_db = snr.is_finite().then_some(snr);
        }
        self.push_update(engine, false);
        self.follow(engine, false)
    }

    fn report_all(&mut self, engine: &Engine, targets: &[f64], snrs: &[f32]) -> Result<(), Halt> {
        for (&hz, &snr) in targets.iter().zip(snrs) {
            self.check_stop()?;
            self.report(engine, hz, snr)?;
        }
        Ok(())
    }

    fn first_call(
        &mut self,
        engine: &Arc<Engine>,
        targets: &[f64],
        snrs: &[f32],
    ) -> Result<Option<(usize, Call)>, Halt> {
        for (index, (&hz, &snr_db)) in targets.iter().zip(snrs).enumerate() {
            self.check_stop()?;
            self.report(engine, hz, snr_db)?;
            if snr_db >= self.settings.margin_db && !self.locked_out(hz) {
                return Ok(Some((index, Call { hz, snr_db })));
            }
        }
        Ok(None)
    }

    fn check_stop(&self) -> Result<(), Halt> {
        if self.stop.requested() {
            return Err(Halt::Stopped);
        }
        Ok(())
    }

    fn follow(&mut self, engine: &Engine, force: bool) -> Result<(), Halt> {
        let now = Instant::now();
        if !force && self.last_follow.is_some_and(|t| now - t < UPDATE_INTERVAL) {
            return Ok(());
        }
        let hz = lock_status(&self.status).current_hz;
        self.tune(engine, hz)
    }

    /// Moves the decoder to `hz` unless it is there.
    fn tune(&mut self, engine: &Engine, hz: f64) -> Result<(), Halt> {
        if self.followed == Some(hz) {
            return Ok(());
        }
        self.last_follow = Some(Instant::now());
        engine
            .scan_tune_channel(self.ds, self.decoder, hz)
            .map_err(follow_failed)?;
        self.followed = Some(hz);
        Ok(())
    }

    fn push_update(&mut self, engine: &Engine, force: bool) {
        let now = Instant::now();
        if !force && self.last_update.is_some_and(|t| now - t < UPDATE_INTERVAL) {
            return;
        }
        self.last_update = Some(now);
        engine.emit(ServerEvent::ScannerUpdate {
            device_set: self.ds,
            status: Box::new(lock_status(&self.status).clone()),
        });
    }
}

fn millis(elapsed: Duration) -> u32 {
    u32::try_from(elapsed.as_millis()).unwrap_or(u32::MAX)
}

fn follow_failed(e: EngineError) -> Halt {
    match e {
        EngineError::DeviceSetNotFound(_) => Halt::Stopped,
        other => Halt::Failed(format!("the decoder could not follow the scan: {other}")),
    }
}

fn local_peaks(targets: &[f64], snrs: &[f32], margin_db: f32, bw_hz: f64) -> Vec<usize> {
    let mut peaks = Vec::new();
    let mut i = 0;
    while i < targets.len() {
        if snrs[i] < margin_db {
            i += 1;
            continue;
        }
        let mut best = i;
        let mut j = i + 1;
        while j < targets.len() && snrs[j] >= margin_db && targets[j] - targets[j - 1] < bw_hz {
            if snrs[j] > snrs[best] {
                best = j;
            }
            j += 1;
        }
        peaks.push(best);
        i = j;
    }
    peaks
}

fn window_edges(snapshot: &SpectrumSnapshot, bw_hz: f64) -> (f64, f64) {
    let half = f64::from(snapshot.span_hz) / 2.0 + bw_hz / 2.0;
    (snapshot.center_hz - half, snapshot.center_hz + half)
}

fn covered<'a>(targets: &'a [f64], snapshot: &SpectrumSnapshot, bw_hz: f64) -> &'a [f64] {
    let (low, high) = window_edges(snapshot, bw_hz);
    let first = targets.partition_point(|&hz| hz < low);
    let last = targets.partition_point(|&hz| hz <= high);
    &targets[first..last]
}

fn leading_within(targets: &[f64], snapshot: &SpectrumSnapshot, bw_hz: f64) -> usize {
    let (low, high) = window_edges(snapshot, bw_hz);
    if targets.first().is_none_or(|&hz| hz < low) {
        return 0;
    }
    targets.partition_point(|&hz| hz <= high)
}

fn drain(rx: &mut tokio::sync::broadcast::Receiver<SpectrumSnapshot>) {
    while !matches!(
        rx.try_recv(),
        Err(TryRecvError::Empty | TryRecvError::Closed)
    ) {}
}

fn slice_bins(
    snapshot: &SpectrumSnapshot,
    target: f64,
    bw_hz: f64,
) -> Option<impl Iterator<Item = f32> + '_> {
    let n = snapshot.db.len();
    if n == 0 || snapshot.span_hz <= 0.0 {
        return None;
    }
    let span = f64::from(snapshot.span_hz);
    let bin = |hz: f64| (hz - snapshot.center_hz) / span * n as f64 + n as f64 / 2.0;
    let lo = bin(target - bw_hz / 2.0).floor();
    let hi = bin(target + bw_hz / 2.0).ceil();
    if hi < 0.0 || lo > (n - 1) as f64 {
        return None;
    }
    let lo = (lo.max(0.0) as usize).min(n - 1);
    let hi = (hi.max(0.0) as usize).min(n - 1);
    let guard = snapshot.lo_guard();
    Some(
        (lo..=hi)
            .filter(move |i| !guard.as_ref().is_some_and(|g| g.contains(i)))
            .map(|i| snapshot.db[i]),
    )
}

pub(crate) fn measure_mean(snapshot: &SpectrumSnapshot, target: f64, bw_hz: f64) -> Option<f32> {
    let (sum, count) = slice_bins(snapshot, target, bw_hz)?
        .filter(|db| db.is_finite())
        .fold((0.0f64, 0usize), |(sum, count), db| {
            (sum + 10f64.powf(f64::from(db) / 10.0), count + 1)
        });
    (count > 0 && sum > 0.0).then(|| (10.0 * (sum / count as f64).log10()) as f32)
}

pub(crate) fn measure(snapshot: &SpectrumSnapshot, target: f64, bw_hz: f64) -> Option<f32> {
    let peak = slice_bins(snapshot, target, bw_hz)?.fold(f32::NEG_INFINITY, f32::max);
    peak.is_finite().then_some(peak)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(center_hz: f64, span_hz: f32, db: Vec<f32>) -> SpectrumSnapshot {
        SpectrumSnapshot {
            seq: 1,
            timestamp: 0,
            center_hz,
            span_hz,
            db: Arc::from(db),
        }
    }

    #[test]
    fn measure_finds_the_peak_and_refuses_out_of_span_targets() {
        let mut db = vec![-90.0f32; 1024];
        db[640] = -20.0;
        let snap = snapshot(100_000_000.0, 1_000_000.0, db);

        assert_eq!(measure(&snap, 100_125_000.0, 10_000.0), Some(-20.0));
        assert_eq!(measure(&snap, 100_300_000.0, 10_000.0), Some(-90.0));
        assert_eq!(measure(&snap, 101_000_000.0, 10_000.0), None);
        assert_eq!(measure(&snap, 99_000_000.0, 10_000.0), None);

        assert_eq!(measure(&snap, 100_100_000.0, 60_000.0), Some(-20.0));
    }

    #[test]
    fn the_mean_reads_a_wide_slice_as_its_power_not_its_loudest_bin() {
        let mut db = vec![-90.0f32; 1024];
        db[640] = -20.0;
        let snap = snapshot(100_000_000.0, 1_000_000.0, db);
        let mean = measure_mean(&snap, 100_125_000.0, 10_000.0).expect("a reading");
        assert!((-34.0..-30.0).contains(&mean), "read {mean} dB");
        assert_eq!(measure_mean(&snap, 100_300_000.0, 10_000.0), Some(-90.0));
        assert_eq!(measure_mean(&snap, 101_000_000.0, 10_000.0), None);
    }

    #[test]
    fn a_spike_at_the_lo_is_not_mistaken_for_a_target() {
        let mut db = vec![-90.0f32; 1024];
        db[512] = -20.0;
        let snap = snapshot(100_000_000.0, 1_000_000.0, db);

        assert_eq!(
            measure(&snap, 100_000_000.0, 10_000.0),
            Some(-90.0),
            "the front end's own spike read as a signal on the tuned frequency"
        );
    }

    fn listener() -> Scan {
        let plan = ScanPlan {
            targets: vec![100_000_000.0],
            priority: Vec::new(),
        };
        Scan::new(Weak::new(), 0, plan, ScanSettings::for_channel(1), 12_500.0)
    }

    #[test]
    fn a_locked_out_frequency_is_stepped_over_and_a_neighbour_within_the_slice_with_it() {
        let scan = listener();
        assert!(!scan.locked_out(100_000_000.0));
        lock_status(&scan.status)
            .settings
            .lockouts
            .push(100_000_000.0);
        assert!(scan.locked_out(100_000_000.0));
        assert!(scan.locked_out(100_005_000.0), "inside the measured slice");
        assert!(
            !scan.locked_out(100_025_000.0),
            "the next channel over is still scanned"
        );
    }

    #[test]
    fn skipping_is_only_offered_while_holding() {
        let scan = listener();
        let state = ScannerState {
            edges: (100_000_000.0, 100_000_000.0),
            window: Arc::default(),
            release: scan.release.clone(),
            jump: scan.jump.clone(),
            status: scan.status.clone(),
            thread: None,
        };
        assert!(state.skip().is_err(), "nothing to skip while sweeping");
        assert!(!scan.release.load(Ordering::Acquire));

        lock_status(&scan.status).state = ScanState::Holding;
        let status = state.skip().expect("a held frequency can be skipped");
        assert_eq!(status.settings.lockouts, vec![100_000_000.0]);
        assert!(scan.release.load(Ordering::Acquire), "the hold is released");
        let again = state.skip().expect("skipping twice is harmless");
        assert_eq!(again.settings.lockouts.len(), 1, "no duplicate entries");
    }

    #[test]
    fn a_jump_is_taken_only_inside_the_scan_and_only_once() {
        let scan = listener();
        let state = ScannerState {
            edges: (100_000_000.0, 100_100_000.0),
            window: Arc::default(),
            release: scan.release.clone(),
            jump: scan.jump.clone(),
            status: scan.status.clone(),
            thread: None,
        };
        assert!(state.jump(99_000_000.0).is_err(), "below the scan");
        assert!(state.jump(f64::NAN).is_err());
        assert_eq!(scan.take_jump(), None);
        state.jump(100_050_000.0).expect("inside the scan");
        assert_eq!(scan.take_jump(), Some(100_050_000.0));
        assert_eq!(scan.take_jump(), None, "a jump is taken once");
        lock_status(&scan.status).state = ScanState::Done;
        assert!(
            state.jump(100_050_000.0).is_err(),
            "a finished scan does not move"
        );
    }

    #[test]
    fn neighbours_lit_by_one_wide_signal_are_called_once_at_the_strongest() {
        let targets = [100.0e6, 100.1e6, 100.2e6, 100.5e6, 100.6e6];
        let snrs = [14.0, 30.0, 18.0, 20.0, 2.0];
        assert_eq!(local_peaks(&targets, &snrs, 12.0, 200_000.0), vec![1, 3]);
        assert_eq!(
            local_peaks(&targets, &snrs, 12.0, 50_000.0),
            vec![0, 1, 2, 3],
            "channels further apart than the slice stay separate"
        );
    }

    #[test]
    fn a_visited_frequency_is_not_called_again_nor_its_spill() {
        let mut scan = listener();
        scan.settings.mode = ScanMode::All;
        let targets = [100.0e6, 100.0125e6, 100.05e6];
        let snrs = [30.0, 0.0, 30.0];
        let first: Vec<f64> = scan
            .fresh_calls(&targets, &snrs)
            .iter()
            .map(|c| c.hz)
            .collect();
        assert_eq!(first, vec![100.0e6, 100.05e6]);
        scan.visited.push(100.0e6);
        let again: Vec<f64> = scan
            .fresh_calls(&[100.005e6, 100.05e6], &[30.0, 30.0])
            .iter()
            .map(|c| c.hz)
            .collect();
        assert_eq!(again, vec![100.05e6]);
    }

    #[test]
    fn a_busy_priority_frequency_wins_the_block() {
        let mut scan = listener();
        scan.plan.priority = vec![100.05e6];
        let call = scan
            .priority_call(&[100.0e6, 100.05e6], &[30.0, 13.0])
            .expect("a priority call");
        assert_eq!(call.hz, 100.05e6);
        assert_eq!(scan.priority_call(&[100.0e6, 100.05e6], &[30.0, 3.0]), None);
    }

    fn carrier_at_125_khz() -> SpectrumSnapshot {
        let mut db = vec![-90.0f32; 1024];
        db[640] = -20.0;
        snapshot(100_000_000.0, 1_000_000.0, db)
    }

    #[test]
    fn a_window_waits_past_its_deadline_for_the_first_frame() {
        let (tx, mut rx) = tokio::sync::broadcast::channel(8);
        let feeder = tx;
        let sender = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            let _ = feeder.send(carrier_at_125_khz());
        });

        let mut peak = f32::NEG_INFINITY;
        let listened = listener().listen(
            &mut rx,
            &[100_125_000.0],
            std::slice::from_mut(&mut peak),
            Duration::from_millis(20),
        );
        assert!(
            matches!(listened, Ok(())),
            "a late first frame must not fail the scan"
        );
        assert!(
            peak > 50.0,
            "the late frame must still be measured, read {peak}"
        );
        sender.join().expect("feeder");
    }

    #[test]
    fn a_silent_tap_fails_the_scan_once_the_timeout_passes() {
        let (_tx, mut rx) = tokio::sync::broadcast::channel::<SpectrumSnapshot>(8);
        let started = Instant::now();
        let mut peak = f32::NEG_INFINITY;
        let listened = listener().listen(
            &mut rx,
            &[100_000_000.0],
            std::slice::from_mut(&mut peak),
            Duration::from_millis(20),
        );
        let Err(Halt::Silent(error)) = listened else {
            panic!("a silent tap must fail the scan");
        };
        assert!(error.contains("no spectrum"), "unhelpful error: {error}");
        assert!(started.elapsed() >= SPECTRUM_TIMEOUT, "gave up early");
    }

    #[test]
    fn a_stop_beats_the_wait_for_a_frame() {
        let (_tx, mut rx) = tokio::sync::broadcast::channel::<SpectrumSnapshot>(8);
        let mut scan = listener();
        scan.stop.request();
        let started = Instant::now();
        let mut peak = f32::NEG_INFINITY;
        let listened = scan.listen(
            &mut rx,
            &[100_000_000.0],
            std::slice::from_mut(&mut peak),
            Duration::from_millis(20),
        );
        assert!(matches!(listened, Err(Halt::Stopped)));
        assert!(
            started.elapsed() < SPECTRUM_TIMEOUT,
            "waited out the timeout"
        );
    }
}
