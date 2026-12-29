use std::{
    sync::{
        Arc, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use sdrmm_device::{Stop, SweepBand, SweepPlan};
use sdrmm_wire::{
    BandSweep, DecoderEvent, MAX_SWEEP_POINTS, SpectrumMonitorNode, StateScope, sweep_step_hz,
};
use tokio::sync::broadcast::{self, error::TryRecvError};

use super::{
    Attachment, MonitorOutput, NEXT_MONITOR, SharedOutput, deliver,
    reduce::{Reducer, clean_half},
};
use crate::{
    DeviceSetState, Engine,
    planning::Span,
    runtime::{BackgroundSpectrum, SpectrumSnapshot},
    scanner::{ScanLane, Settle, Window, sweep as firmware},
};

/// How much of the clean passband one window fills. The rest lets the radio stand a little off
/// the window's middle and still hold all of it.
const WINDOW_FILL: f64 = 0.9;
const MAX_WINDOWS: usize = 100_000;
const POLL: Duration = Duration::from_millis(4);
/// How long past the settle time a window may take to show a clean frame.
const WINDOW_WAIT: Duration = Duration::from_millis(500);
const SPECTRUM_TIMEOUT: Duration = Duration::from_secs(2);
/// The longest one firmware pass is read for, should the radio never come round.
const FIRMWARE_PASS: Duration = Duration::from_secs(20);
const RADIO_POLL: Duration = Duration::from_millis(100);
const SAME_HZ: f64 = 1.0;

/// Numbers every round of every monitor, so a monitor that starts again never repeats one.
static NEXT_ROUND: AtomicU64 = AtomicU64::new(1);

/// The window a sweeping monitor asks its lane to stand on.
pub(crate) struct SweepClaim {
    stream: u32,
    window: Arc<Window>,
}

impl DeviceSetState {
    /// For each sweeping monitor its stream and the centres from which the radio holds the
    /// window it reads, whole and clear of the roll-off. Auto tuning frames them like a decoder.
    pub(crate) fn swept_spans(&self) -> Vec<(u32, Span)> {
        let lane = ScanLane::new(
            crate::sample_rate_of(&self.settings),
            self.capabilities.clean_fraction,
            0,
        );
        self.sweeps
            .values()
            .filter_map(|claim| {
                let (low, high) = claim.window.edges()?;
                let slack = ((lane.clean_hz - (high - low)) / 2.0).max(0.0);
                let middle = f64::midpoint(low, high);
                Some((claim.stream, (middle - slack, middle + slack)))
            })
            .collect()
    }
}

impl Engine {
    fn claim_sweep(&self, ds: u32, id: u64, claim: SweepClaim) -> bool {
        self.lock()
            .device_sets
            .get_mut(&ds)
            .map(|state| state.sweeps.insert(id, claim))
            .is_some()
    }

    /// Gives the radio back to its decoders.
    fn release_sweep(&self, ds: u32, id: u64) {
        let held = self
            .lock()
            .device_sets
            .get_mut(&ds)
            .and_then(|state| state.sweeps.remove(&id))
            .is_some();
        if held && self.settle_tuning(ds) {
            self.emit_scope(StateScope::DeviceSet(ds));
        }
    }

    /// Whether a monitor may move the radio under `stream`: it follows its decoders and
    /// nothing holds it where it is. A firmware sweep holds it, but for the monitor that
    /// runs that sweep.
    fn sweep_follows(&self, ds: u32, stream: u32, in_firmware: bool) -> bool {
        self.lock().device_sets.get(&ds).is_some_and(|state| {
            state.follows_decoders(stream)
                && state.recording.is_none()
                && state.held.is_empty()
                && (in_firmware || !state.runtime.sweeping())
        })
    }

    fn radio_sweeps(&self, ds: u32) -> bool {
        self.lock()
            .device_sets
            .get(&ds)
            .is_some_and(|state| state.runtime.sweeping())
    }
}

enum Halt {
    Stopped,
    /// The lane let go of the monitor, so it has to be started again.
    Lost,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum How {
    Standing,
    Stepped,
    Firmware,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dwell {
    IfBusy,
    Always,
}

trait Frames {
    fn next(&mut self) -> Result<SpectrumSnapshot, TryRecvError>;
}

impl Frames for broadcast::Receiver<SpectrumSnapshot> {
    fn next(&mut self) -> Result<SpectrumSnapshot, TryRecvError> {
        self.try_recv()
    }
}

impl Frames for BackgroundSpectrum {
    fn next(&mut self) -> Result<SpectrumSnapshot, TryRecvError> {
        self.try_recv()
    }
}

/// Covers a monitor's band: reads the power across it, and where the band is wider than the
/// lane moves the radio over it a window at a time, holding each window that shows a signal so
/// the monitor can identify what is there.
pub(super) struct Sweeper {
    engine: Weak<Engine>,
    ds: u32,
    stream: u32,
    id: u64,
    settings: SpectrumMonitorNode,
    output: SharedOutput,
    tap: Attachment,
    window: Arc<Window>,
    claimed: bool,
    settle: Settle,
    reducer: Reducer,
    round: u64,
    firmware: bool,
    /// The radio sweeps in its firmware for this monitor, so the tap is off the lane.
    in_firmware: bool,
}

impl Sweeper {
    pub(super) fn new(
        engine: Weak<Engine>,
        (ds, stream): (u32, u32),
        settings: SpectrumMonitorNode,
        output: SharedOutput,
        tap: Attachment,
    ) -> Self {
        Self {
            engine,
            ds,
            stream,
            id: NEXT_MONITOR.fetch_add(1, Ordering::Relaxed),
            firmware: settings.hardware_sweep,
            settings,
            output,
            tap,
            window: Arc::new(Window::default()),
            claimed: false,
            settle: Settle::new(0),
            reducer: Reducer::default(),
            round: 0,
            in_firmware: false,
        }
    }

    pub(super) fn run(mut self, stop: &Stop) {
        while !stop.requested() && self.round(stop).is_ok() {}
        if let Some(engine) = self.engine.upgrade() {
            if self.in_firmware {
                let _ = self.leave_firmware(&engine);
            }
            self.unclaim(&engine);
        }
    }

    /// Holds the engine only per round, so a sweep that waits never keeps it alive.
    fn round(&mut self, stop: &Stop) -> Result<(), Halt> {
        let engine = self.engine.upgrade().ok_or(Halt::Stopped)?;
        if self.in_firmware && !engine.radio_sweeps(self.ds) {
            self.in_firmware = false;
            self.tap
                .attach(&engine, self.ds, self.stream)
                .map_err(|_| Halt::Lost)?;
        }
        self.check(stop)?;
        let Some(lane) = engine.scan_lane(self.ds) else {
            return wait(stop, RADIO_POLL);
        };
        self.settle.set_in_flight(lane.in_flight);
        self.round = NEXT_ROUND.fetch_add(1, Ordering::Relaxed);
        let band = self
            .settings
            .band()
            .filter(|_| engine.sweep_follows(self.ds, self.stream, self.in_firmware));
        if self.in_firmware && band.is_none() {
            self.leave_firmware(&engine)?;
        }
        let moved = match band {
            Some(band) => self.sweep(&engine, lane, band, stop)?,
            None => false,
        };
        if moved {
            return Ok(());
        }
        self.unclaim(&engine);
        self.stand(&engine, lane, stop)
    }

    fn check(&self, stop: &Stop) -> Result<(), Halt> {
        if stop.requested() {
            Err(Halt::Stopped)
        } else if self.in_firmware || self.tap.alive() {
            Ok(())
        } else {
            Err(Halt::Lost)
        }
    }

    /// One round over `band` with the radio moving. False when no part of it could be reached,
    /// as when decoders hold the radio elsewhere.
    fn sweep(
        &mut self,
        engine: &Arc<Engine>,
        lane: ScanLane,
        band: (f64, f64),
        stop: &Stop,
    ) -> Result<bool, Halt> {
        let windows = windows(band, lane.clean_hz);
        if self.firmware && engine.sweeps_in_firmware(self.ds) {
            match self.firmware_round(engine, lane, band, &windows, stop)? {
                Some(busy) => {
                    if !busy.is_empty() {
                        self.visit(engine, lane, band, &busy, Dwell::Always, stop)?;
                    }
                    return Ok(true);
                }
                None => self.firmware = false,
            }
        }
        self.visit(engine, lane, band, &windows, Dwell::IfBusy, stop)
    }

    /// Moves the radio over `windows` and reads each. A window is held for the dwell when it
    /// shows a signal, or always when a firmware pass already found one there. False when the
    /// radio reached none of them.
    fn visit(
        &mut self,
        engine: &Arc<Engine>,
        lane: ScanLane,
        band: (f64, f64),
        windows: &[(f64, f64)],
        dwell: Dwell,
        stop: &Stop,
    ) -> Result<bool, Halt> {
        let mut frames = engine
            .subscribe_spectrum(self.ds, self.stream)
            .map_err(|_| Halt::Lost)?;
        let _pace = engine
            .claim_scan_pace(self.ds, self.stream)
            .map_err(|_| Halt::Lost)?;
        self.claim(engine);
        let step_hz = sweep_step_hz(band.1 - band.0);
        let mut reached = false;
        for &window in windows {
            self.check(stop)?;
            self.window.set(window.0, window.1);
            if engine.settle_tuning(self.ds) {
                self.settle.moved();
                engine.emit_scope(StateScope::DeviceSet(self.ds));
            }
            drain(&mut frames);
            let Some(frame) = self.fresh_frame(&mut frames, window, lane, stop)? else {
                continue;
            };
            reached = true;
            self.reducer.open(window, step_hz);
            let busy = self.reducer.fold(&frame, lane.clean_hz);
            if busy || dwell == Dwell::Always {
                self.hold(&mut frames, lane, frame.center_hz, stop)?;
            }
            self.emit(band, How::Stepped);
        }
        Ok(reached)
    }

    /// The first frame taken wholly at the radio's present tuning, when it holds `window`.
    fn fresh_frame(
        &mut self,
        frames: &mut impl Frames,
        window: (f64, f64),
        lane: ScanLane,
        stop: &Stop,
    ) -> Result<Option<SpectrumSnapshot>, Halt> {
        let start = Instant::now();
        let give_up = settle_time(lane) + WINDOW_WAIT;
        let mut seen = 0usize;
        loop {
            self.check(stop)?;
            match frames.next() {
                Ok(frame) => {
                    seen += 1;
                    if self.settle.clean(&frame) {
                        return Ok(holds(&frame, lane.clean_hz, window).then_some(frame));
                    }
                }
                Err(TryRecvError::Empty) => wait(stop, POLL)?,
                Err(TryRecvError::Lagged(_)) => {}
                Err(TryRecvError::Closed) => return Err(Halt::Lost),
            }
            let waited = start.elapsed();
            if (seen == 0 && waited >= SPECTRUM_TIMEOUT) || (seen > 0 && waited >= give_up) {
                return Ok(None);
            }
        }
    }

    /// Folds every frame of the dwell into the open stretch, for as long as the radio stays
    /// where `center_hz` put it.
    fn hold(
        &mut self,
        frames: &mut impl Frames,
        lane: ScanLane,
        center_hz: f64,
        stop: &Stop,
    ) -> Result<(), Halt> {
        let until = Instant::now() + Duration::from_millis(u64::from(self.settings.dwell_ms));
        while Instant::now() < until {
            self.check(stop)?;
            match frames.next() {
                Ok(frame) if frame.center_hz == center_hz => {
                    if self.settle.clean(&frame) {
                        self.reducer.fold(&frame, lane.clean_hz);
                    }
                }
                Ok(_) => return Ok(()),
                Err(TryRecvError::Empty) => wait(stop, POLL)?,
                Err(TryRecvError::Lagged(_)) => {}
                Err(TryRecvError::Closed) => return Err(Halt::Lost),
            }
        }
        Ok(())
    }

    /// One round where the radio stands: what it shows of the band, or all it shows when no
    /// band is set, held for the dwell.
    fn stand(&mut self, engine: &Arc<Engine>, lane: ScanLane, stop: &Stop) -> Result<(), Halt> {
        let mut frames = engine
            .subscribe_spectrum_background(self.ds, self.stream)
            .map_err(|_| Halt::Lost)?;
        let Some(frame) = self.first_frame(&mut frames, stop)? else {
            return Ok(());
        };
        let half = clean_half(&frame, lane.clean_hz);
        let shown = (frame.center_hz - half, frame.center_hz + half);
        let band = self.settings.band().unwrap_or(shown);
        let stretch = (shown.0.max(band.0), shown.1.min(band.1));
        if stretch.0 >= stretch.1 {
            return wait(
                stop,
                Duration::from_millis(u64::from(self.settings.dwell_ms)),
            );
        }
        self.reducer.open(stretch, sweep_step_hz(band.1 - band.0));
        self.reducer.fold(&frame, lane.clean_hz);
        self.hold(&mut frames, lane, frame.center_hz, stop)?;
        self.emit(band, How::Standing);
        Ok(())
    }

    fn first_frame(
        &mut self,
        frames: &mut impl Frames,
        stop: &Stop,
    ) -> Result<Option<SpectrumSnapshot>, Halt> {
        let start = Instant::now();
        while start.elapsed() < SPECTRUM_TIMEOUT {
            self.check(stop)?;
            match frames.next() {
                Ok(frame) if self.settle.clean(&frame) => return Ok(Some(frame)),
                Ok(_) | Err(TryRecvError::Lagged(_)) => {}
                Err(TryRecvError::Empty) => wait(stop, POLL)?,
                Err(TryRecvError::Closed) => return Err(Halt::Lost),
            }
        }
        Ok(None)
    }

    /// One round with the radio sweeping the band in its firmware, sent as it ends. The
    /// windows that showed a signal, or `None` when the radio or the patch refused the sweep.
    /// A band that showed none leaves the radio sweeping for the next round.
    fn firmware_round(
        &mut self,
        engine: &Arc<Engine>,
        lane: ScanLane,
        band: (f64, f64),
        windows: &[(f64, f64)],
        stop: &Stop,
    ) -> Result<Option<Vec<(f64, f64)>>, Halt> {
        if !self.in_firmware {
            let plan = SweepPlan::new(
                vec![SweepBand {
                    start_hz: band.0,
                    stop_hz: band.1,
                }],
                lane.rate,
            );
            self.unclaim(engine);
            if let Err(error) = firmware::enter(engine, self.ds, &plan) {
                tracing::info!(ds = self.ds, %error, "no firmware sweep; stepping instead");
                return Ok(None);
            }
            self.in_firmware = true;
            engine.emit_scope(StateScope::DeviceSet(self.ds));
        }
        let read = self.read_firmware(engine, lane, band, windows, stop);
        if matches!(&read, Ok(busy) if busy.is_empty()) {
            return Ok(Some(Vec::new()));
        }
        self.leave_firmware(engine)?;
        read.map(Some)
    }

    /// Puts the receive stream back and the monitor back on its lane.
    fn leave_firmware(&mut self, engine: &Arc<Engine>) -> Result<(), Halt> {
        self.in_firmware = false;
        let left = firmware::leave(engine, self.ds);
        engine.emit_scope(StateScope::DeviceSet(self.ds));
        if let Err(error) = left {
            tracing::warn!(ds = self.ds, %error, "the radio did not come back from its sweep");
            return Err(Halt::Lost);
        }
        self.tap
            .attach(engine, self.ds, self.stream)
            .map_err(|_| Halt::Lost)
    }

    /// Reads whole passes of the firmware sweep until one shows a signal or the dwell is over,
    /// each bin at its peak, and sends them as one round.
    fn read_firmware(
        &mut self,
        engine: &Engine,
        lane: ScanLane,
        band: (f64, f64),
        windows: &[(f64, f64)],
        stop: &Stop,
    ) -> Result<Vec<(f64, f64)>, Halt> {
        let mut frames = engine
            .subscribe_spectrum(self.ds, 0)
            .map_err(|_| Halt::Lost)?;
        self.reducer.open(band, sweep_step_hz(band.1 - band.0));
        let dwell = Duration::from_millis(u64::from(self.settings.dwell_ms));
        let mut busy = vec![false; windows.len()];
        let (started, mut heard) = (Instant::now(), Instant::now());
        let (mut first, mut found) = (None, false);
        while started.elapsed() < FIRMWARE_PASS {
            if stop.requested() {
                return Err(Halt::Stopped);
            }
            match frames.try_recv() {
                Ok(frame) => {
                    heard = Instant::now();
                    let round =
                        first.is_some_and(|start: f64| (frame.center_hz - start).abs() < SAME_HZ);
                    if round && (found || started.elapsed() >= dwell) {
                        break;
                    }
                    first.get_or_insert(frame.center_hz);
                    let half = f64::from(frame.span_hz) / 2.0;
                    let stretch = (
                        band.0.max(frame.center_hz - half),
                        band.1.min(frame.center_hz + half),
                    );
                    if stretch.0 < stretch.1 && self.reducer.fold_whole(&frame, lane.clean_hz) {
                        mark(&mut busy, windows, stretch);
                        found = true;
                    }
                }
                Err(TryRecvError::Empty) => {
                    if heard.elapsed() >= SPECTRUM_TIMEOUT {
                        break;
                    }
                    wait(stop, POLL)?;
                }
                Err(TryRecvError::Lagged(_)) => {}
                Err(TryRecvError::Closed) => return Err(Halt::Lost),
            }
        }
        self.emit(band, How::Firmware);
        Ok(windows
            .iter()
            .zip(busy)
            .filter_map(|(window, busy)| busy.then_some(*window))
            .collect())
    }

    fn emit(&self, band: (f64, f64), how: How) {
        let Some(floor_db) = self.reducer.floor_db() else {
            return;
        };
        for (first_hz, db) in self.reducer.stretches(MAX_SWEEP_POINTS) {
            let sweep = BandSweep {
                round: self.round,
                start_hz: band.0,
                stop_hz: band.1,
                first_hz,
                step_hz: self.reducer.step_hz(),
                db,
                floor_db,
                firmware: how == How::Firmware,
                standing: how == How::Standing,
            };
            deliver(
                &self.output,
                MonitorOutput {
                    transmission: 0,
                    frequency_hz: f64::midpoint(first_hz, sweep.last_hz()),
                    event: DecoderEvent::of(&sweep),
                    audio: Vec::new(),
                },
            );
        }
    }

    fn claim(&mut self, engine: &Engine) {
        if !self.claimed {
            self.claimed = engine.claim_sweep(
                self.ds,
                self.id,
                SweepClaim {
                    stream: self.stream,
                    window: self.window.clone(),
                },
            );
        }
    }

    fn unclaim(&mut self, engine: &Engine) {
        if std::mem::take(&mut self.claimed) {
            self.window.clear();
            engine.release_sweep(self.ds, self.id);
        }
    }
}

fn wait(stop: &Stop, period: Duration) -> Result<(), Halt> {
    if stop.sleep(period) {
        Ok(())
    } else {
        Err(Halt::Stopped)
    }
}

fn drain(frames: &mut broadcast::Receiver<SpectrumSnapshot>) {
    while !matches!(
        frames.try_recv(),
        Err(TryRecvError::Empty | TryRecvError::Closed)
    ) {}
}

fn settle_time(lane: ScanLane) -> Duration {
    if lane.rate > 0.0 {
        Duration::from_secs_f64(lane.in_flight as f64 / lane.rate)
    } else {
        Duration::ZERO
    }
}

/// Whether the clean part of `frame` holds all of `window`.
fn holds(frame: &SpectrumSnapshot, clean_hz: f64, (low, high): (f64, f64)) -> bool {
    let half = clean_half(frame, clean_hz);
    low >= frame.center_hz - half - SAME_HZ && high <= frame.center_hz + half + SAME_HZ
}

/// `band` cut into windows the radio reads one at a time, low to high.
fn windows((start, stop): (f64, f64), clean_hz: f64) -> Vec<(f64, f64)> {
    let width = clean_hz * WINDOW_FILL;
    if !width.is_finite() || width <= 0.0 || stop <= start {
        return Vec::new();
    }
    let count = (((stop - start) / width).ceil() as usize).clamp(1, MAX_WINDOWS);
    (0..count)
        .map(|index| {
            let low = start + width * index as f64;
            (low, (low + width).min(stop))
        })
        .collect()
}

fn mark(busy: &mut [bool], windows: &[(f64, f64)], (low, high): (f64, f64)) {
    for (busy, window) in busy.iter_mut().zip(windows) {
        *busy |= window.0 < high && low < window.1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_band_is_tiled_low_to_high_without_a_gap() {
        let tiles = windows((88e6, 108e6), 2_000_000.0);
        assert_eq!(tiles.len(), 12);
        assert_eq!(tiles[0], (88e6, 89.8e6));
        assert_eq!(tiles[11].1, 108e6);
        for pair in tiles.windows(2) {
            assert_eq!(pair[0].1, pair[1].0);
        }
        assert!(
            tiles
                .iter()
                .all(|(low, high)| high - low <= 1_800_000.0 + 1e-6)
        );
    }

    #[test]
    fn a_band_narrower_than_a_window_is_one_window() {
        assert_eq!(windows((100e6, 100.5e6), 2_000_000.0), [(100e6, 100.5e6)]);
        assert!(windows((100e6, 100e6), 2_000_000.0).is_empty());
        assert!(windows((100e6, 101e6), 0.0).is_empty());
    }

    #[test]
    fn a_busy_stretch_marks_every_window_it_touches() {
        let tiles = windows((100e6, 106e6), 2_000_000.0);
        let mut busy = vec![false; tiles.len()];
        mark(&mut busy, &tiles, (101.7e6, 101.9e6));
        assert_eq!(busy, [true, true, false, false]);
    }
}
