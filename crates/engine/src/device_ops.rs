use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Instant,
};

use sdrmm_device::DeviceError;
use sdrmm_wire::{
    AgcSetting, BackendReach, Capabilities, DeviceSetStatus, DeviceSettings, GainKind, GainValue,
    RadioUse, ServerEvent, StateScope, StreamScope, StreamSettings, Tuning,
};

use crate::{
    ChannelMedia, DEFAULT_CENTER_HZ, DeviceSetState, Engine, EngineError, FaultGate, Inner,
    RatePatchGuard, RebuildEntry, dc_block, fault_kind, hotplug, ids_of, lock_runtime, nodes_of,
    planning::{Span, plan_center, validate_streams},
    reattach::{OTHER_RATE, Takeover},
    refusal,
    runtime::{CaptureRuntime, DeviceRuntime, SpectrumTap, ring_capacity, spectrum_size},
    sample_rate_of,
    scanner::sweep::rebuild_channels,
    transmit::ChannelFeeds,
};

struct Claim<'a> {
    engine: &'a Engine,
    device_id: String,
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        self.engine.lock().opening.remove(&self.device_id);
    }
}

/// One attempt to open a faulted set again. Another thread that wants the same waits it out, and
/// nobody opens the radio beside it, even once its set is gone.
struct Attempt<'a> {
    engine: &'a Engine,
    ds: u32,
    device_id: String,
    settings: DeviceSettings,
    receive: bool,
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        let mut inner = self.engine.lock();
        inner.opening.remove(&self.device_id);
        if let Some(state) = inner.device_sets.get_mut(&self.ds) {
            state.reopen.end();
        }
    }
}

fn opened_as(inner: &Inner, device_id: &str) -> Option<u32> {
    inner
        .device_sets
        .iter()
        .find(|(_, set)| set.info.id() == device_id)
        .map(|(ds, _)| *ds)
}

#[derive(Default)]
struct SinkPoll {
    grown: Vec<(u32, u64, u64, bool)>,
    recording: Vec<(u32, String)>,
    audio: Vec<(u32, u32, String)>,
    baseband: Vec<(u32, u32, String)>,
    export: Vec<(u32, String)>,
    history: Vec<(u32, String)>,
    changed: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FrontEnd {
    gains: Vec<GainValue>,
    agc: Option<AgcSetting>,
    streams: Vec<(u32, Vec<GainValue>, Option<AgcSetting>)>,
}

pub(crate) fn front_end(settings: &DeviceSettings) -> FrontEnd {
    FrontEnd {
        gains: settings.gains.clone(),
        agc: settings.agc.clone(),
        streams: settings
            .streams
            .iter()
            .map(|stream| (stream.stream, stream.gains.clone(), stream.agc.clone()))
            .collect(),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LaneSetup {
    pub(crate) tuned: (Option<f64>, Option<Tuning>),
    pub(crate) front_end: FrontEnd,
}

pub(crate) fn lane_setup(settings: &DeviceSettings, stream: u32, scope: StreamScope) -> LaneSetup {
    let lane = settings.for_stream(stream, &scope);
    LaneSetup {
        tuned: (lane.center_hz, lane.tuning),
        front_end: front_end(&lane),
    }
}

/// The settings without the transmit gain. An array holds what its lanes receive with; how
/// hard the radio sends stays the operator's.
fn receive_side(settings: &DeviceSettings, capabilities: &Capabilities) -> DeviceSettings {
    let sends = |gain: &GainValue| {
        capabilities
            .gains
            .iter()
            .any(|stage| stage.kind == GainKind::Tx && stage.name == gain.stage)
    };
    let mut settings = settings.clone();
    settings.gains.retain(|gain| !sends(gain));
    for stream in &mut settings.streams {
        stream.gains.retain(|gain| !sends(gain));
    }
    settings
}

fn reached(
    settings: &DeviceSettings,
    delta: &DeviceSettings,
    stream: u32,
    scope: StreamScope,
) -> LaneSetup {
    let mut lane = settings.for_stream(stream, &scope);
    lane.merge_from(&delta.for_stream(stream, &scope));
    lane_setup(&lane, stream, scope)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Locks {
    Refuse,
    Ignore,
}

struct LaneChange {
    setup: bool,
    tuned: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Patched {
    pub(crate) rate_changed: bool,
    pub(crate) capabilities_changed: bool,
    /// Why the transmitter stayed off after the restart the patch took.
    pub(crate) disarmed: Option<String>,
}

/// How often a patch first follows another client before it goes ahead.
const FOLLOWS_PER_PATCH: usize = 2;

fn take_the_wheel(mut delta: DeviceSettings) -> DeviceSettings {
    if delta.center_hz.is_some() && delta.tuning.is_none() {
        delta.tuning = Some(Tuning::Manual);
    }
    for stream in &mut delta.streams {
        if stream.center_hz.is_some() && stream.tuning.is_none() {
            stream.tuning = Some(Tuning::Manual);
        }
    }
    delta
}

impl Engine {
    pub(crate) fn hotplug_tick(
        &self,
        known: &mut Option<Vec<String>>,
        missing_once: &mut HashSet<u32>,
        gate: &mut hotplug::ProbeGate,
        woken: bool,
    ) -> bool {
        self.report_sinks(self.poll_sinks());
        self.read_agc_gains();
        self.read_readouts();
        self.follow_moved();
        self.follow_retuned();
        self.probe_bus(known, missing_once, gate, woken)
    }

    pub(crate) fn sink_tick(&self) {
        self.report_sinks(self.poll_sinks());
        self.read_readouts();
        self.follow_moved();
        self.follow_retuned();
    }

    /// Opens every faulted radio again whose wait is over, whether or not the USB bus changed.
    pub(crate) fn reopen_tick(&self, now: Instant) {
        let due: Vec<u32> = self
            .lock()
            .device_sets
            .iter()
            .filter(|(_, state)| state.status == DeviceSetStatus::Error && state.reopen.is_due(now))
            .map(|(id, _)| *id)
            .collect();
        for ds in due {
            self.reconnect(ds);
        }
    }

    /// Opens every radio again that a hand that is not ours moved, so its new centre and rate
    /// reach the lanes and its channels are rebuilt on them.
    fn follow_moved(&self) {
        let running: Vec<(u32, Arc<DeviceRuntime>)> = self
            .lock()
            .device_sets
            .iter()
            .filter(|(_, state)| state.status == DeviceSetStatus::Running)
            .map(|(id, state)| (*id, state.runtime.clone()))
            .collect();
        for (ds, runtime) in running {
            if !lock_runtime(&runtime).moved() {
                continue;
            }
            tracing::info!(ds, "the radio moved; opening it again where it is now");
            self.stand_down_moved(ds);
            self.reconnect(ds);
        }
    }

    /// Takes over where another client of a shared radio put it, without a word to the radio.
    fn follow_retuned(&self) {
        let running: Vec<u32> = self
            .lock()
            .device_sets
            .iter()
            .filter(|(_, state)| state.status == DeviceSetStatus::Running)
            .map(|(id, _)| *id)
            .collect();
        for ds in running {
            self.follow_outside(ds);
            self.tell_arrays_owed(ds);
        }
    }

    fn retuned_outside(&self, ds: u32) -> Option<DeviceSettings> {
        let runtime = self.runtime_of(ds)?;
        lock_runtime(&runtime).retuned()
    }

    fn follow_outside(&self, ds: u32) {
        if self.retuned_outside(ds).is_none() {
            return;
        }
        if let Some(runtime) = self.runtime_of(ds) {
            let _patching = runtime.patching();
            self.take_over(ds);
        }
    }

    /// Takes over where another client put the radio, with its patches held. True if it did.
    /// Whoever moved the radio has the wheel, so auto tuning stands back instead of fighting.
    fn take_over(&self, ds: u32) -> bool {
        let Some(retuned) = self.retuned_outside(ds) else {
            return false;
        };
        tracing::info!(
            ds,
            center_hz = ?retuned.center_hz,
            sample_rate = ?retuned.sample_rate,
            "another client moved the radio"
        );
        if retuned.sample_rate.is_some() {
            let mut inner = self.lock();
            if inner.holds_iq_sinks(ds) {
                inner.forfeit(ds, OTHER_RATE);
            }
        }
        let delta = DeviceSettings {
            tuning: retuned.center_hz.map(|_| Tuning::Manual),
            ..DeviceSettings::default()
        };
        match self.patch_held(ds, delta) {
            Ok(patched) => {
                if let Some(reason) = &patched.disarmed {
                    tracing::warn!(ds, %reason, "the transmitter did not follow the moved radio");
                }
                if let Some(state) = self.lock().device_sets.get_mut(&ds) {
                    state.arrays_owed.rate_changed |= patched.rate_changed;
                    state.arrays_owed.capabilities_changed |= patched.capabilities_changed;
                }
                true
            }
            Err(error) => {
                tracing::warn!(ds, %error, "could not follow the radio to where it was moved");
                false
            }
        }
    }

    /// Tells the arrays what a move by another client changed. An array edit that met the move
    /// holds the arrays' lock, so they hear of it here, after.
    fn tell_arrays_owed(&self, ds: u32) {
        let owed = self
            .lock()
            .device_sets
            .get_mut(&ds)
            .map_or_default(|state| std::mem::take(&mut state.arrays_owed));
        self.tell_arrays(ds, &owed);
    }

    fn tell_arrays(&self, ds: u32, patched: &Patched) {
        if patched.rate_changed {
            self.arrays_rate_changed(ds);
        }
        if patched.capabilities_changed {
            self.arrays_capabilities_changed(ds);
        }
    }

    fn read_readouts(&self) {
        let running: Vec<(u32, Arc<DeviceRuntime>)> = self
            .lock()
            .device_sets
            .iter()
            .filter(|(_, state)| state.status == DeviceSetStatus::Running)
            .map(|(id, state)| (*id, state.runtime.clone()))
            .collect();
        for (device_set, runtime) in running {
            let readouts = lock_runtime(&runtime).readouts();
            match readouts {
                Ok(readouts) if readouts.is_empty() => {}
                Ok(readouts) => self.emit(ServerEvent::DeviceReadouts {
                    device_set,
                    readouts,
                }),
                Err(error) => {
                    tracing::warn!(ds = device_set, %error, "reading the radio's readouts failed");
                }
            }
        }
    }

    fn read_agc_gains(&self) {
        let running: Vec<(u32, bool, Arc<DeviceRuntime>)> = self
            .lock()
            .device_sets
            .iter()
            .filter(|(_, state)| state.status == DeviceSetStatus::Running)
            .map(|(id, state)| (*id, state.runs_agc(), state.runtime.clone()))
            .collect();
        for (ds, agc, runtime) in running {
            let gains = if agc {
                let read_back = lock_runtime(&runtime).agc_gains();
                match read_back {
                    Ok(gains) => gains,
                    Err(error) => {
                        tracing::warn!(ds, %error, "reading back the AGC gain failed");
                        Vec::new()
                    }
                }
            } else {
                Vec::new()
            };
            let changed = self.lock().device_sets.get_mut(&ds).is_some_and(|state| {
                let changed = state.agc_gains != gains;
                state.agc_gains = gains;
                changed
            });
            if changed {
                self.emit(ServerEvent::StateChanged {
                    scope: StateScope::DeviceSet(ds),
                });
            }
        }
    }

    fn poll_sinks(&self) -> SinkPoll {
        let mut inner = self.lock();
        let mut grown: Vec<(u32, u64, u64, bool)> = Vec::new();
        let mut rec_faults: Vec<(u32, String)> = Vec::new();
        let mut audio_rec_faults: Vec<(u32, u32, String)> = Vec::new();
        let mut export_faults: Vec<(u32, String)> = Vec::new();
        let mut baseband_faults: Vec<(u32, u32, String)> = Vec::new();
        let mut history_faults: Vec<(u32, String)> = Vec::new();
        let mut changed: Vec<u32> = Vec::new();
        for (id, s) in &mut inner.device_sets {
            let now = s.overruns_live();
            let delta = now.saturating_sub(s.overruns_seen);
            s.overruns_seen = now;
            let mut dirty = delta > 0;
            let loss = s.loss_since_poll(delta, Instant::now());
            let began = s.loss.is_none() && loss.is_some();
            if loss != s.loss {
                s.loss = loss;
                dirty = true;
            }
            dirty |= s.counters_moved();
            let clipping = s.take_clipping();
            if clipping != s.clipping {
                s.clipping = clipping;
                dirty = true;
            }
            if delta > 0 {
                grown.push((*id, delta, s.take_worst_stall_ms(), began));
            }
            if let Some(rec) = &mut s.recording {
                let samples = rec.take.shared.samples();
                if samples != rec.samples_seen {
                    rec.samples_seen = samples;
                    dirty = true;
                }
                if let Some(error) = rec.take.shared.error()
                    && !rec.error_seen
                {
                    rec.error_seen = true;
                    rec_faults.push((*id, error));
                    dirty = true;
                }
            }
            for (ch, recording) in &mut s.audio_recordings {
                let frames = recording.take.shared.frames();
                if frames != recording.frames_seen {
                    recording.frames_seen = frames;
                    dirty = true;
                }
                if let Some(error) = recording.take.shared.error()
                    && !recording.error_seen
                {
                    recording.error_seen = true;
                    audio_rec_faults.push((*id, ch.channel, error));
                    dirty = true;
                }
            }
            for (ch, recording) in &mut s.baseband_recordings {
                let samples = recording.take.shared.samples();
                if samples != recording.samples_seen {
                    recording.samples_seen = samples;
                    dirty = true;
                }
                if let Some(error) = recording.take.shared.error()
                    && !recording.error_seen
                {
                    recording.error_seen = true;
                    baseband_faults.push((*id, *ch, error));
                    dirty = true;
                }
            }
            for (ch, export) in &mut s.channel_exports {
                let clients = export.shared.clients();
                if clients != export.clients_seen {
                    export.clients_seen = clients;
                    dirty = true;
                }
                let samples = export.shared.samples();
                if samples != export.samples_seen {
                    export.samples_seen = samples;
                    dirty = true;
                }
                if let Some(error) = export.shared.error()
                    && !export.error_seen
                {
                    export.error_seen = true;
                    baseband_faults.push((*id, *ch, error));
                    dirty = true;
                }
            }
            if let Some(history) = &mut s.pre_roll {
                let held = history.handle.shared().held();
                if held != history.held_seen {
                    history.held_seen = held;
                    dirty = true;
                }
                if let Some(error) = history.handle.shared().error()
                    && !history.error_seen
                {
                    history.error_seen = true;
                    history_faults.push((*id, error));
                    dirty = true;
                }
                if history.capture.is_some() && !history.handle.shared().capturing() {
                    history.capture = None;
                    dirty = true;
                }
            }
            if let Some(export) = &mut s.network_export {
                let clients = export.shared.clients();
                if clients != export.clients_seen {
                    export.clients_seen = clients;
                    dirty = true;
                }
                let samples = export.shared.samples();
                if samples != export.samples_seen {
                    export.samples_seen = samples;
                    dirty = true;
                }
                if let Some(error) = export.shared.error()
                    && !export.error_seen
                {
                    export.error_seen = true;
                    export_faults.push((*id, error));
                    dirty = true;
                }
            }
            if s.transmit
                .as_mut()
                .is_some_and(crate::transmit::TransmitState::changed)
            {
                dirty = true;
            }
            if dirty {
                changed.push(*id);
            }
        }
        if !changed.is_empty() {
            inner.revision += 1;
        }
        SinkPoll {
            grown,
            recording: rec_faults,
            audio: audio_rec_faults,
            baseband: baseband_faults,
            export: export_faults,
            history: history_faults,
            changed,
        }
    }

    fn report_sinks(&self, poll: SinkPoll) {
        for (ds, dropped, stalled_ms, began) in poll.grown {
            if began {
                tracing::warn!(
                    ds,
                    dropped,
                    stalled_ms,
                    "capture loss: reported device gaps, full queues, or stale samples"
                );
            } else {
                tracing::debug!(ds, dropped, stalled_ms, "capture loss continues");
            }
        }
        for (ds, error) in poll.recording {
            tracing::warn!(ds, error = %error, "recording fault");
        }
        for (ds, channel, error) in poll.audio {
            tracing::warn!(ds, channel, error = %error, "audio recording fault");
        }
        for (ds, error) in poll.export {
            tracing::warn!(ds, error = %error, "network export fault");
        }
        for (ds, channel, error) in poll.baseband {
            tracing::warn!(ds, channel, error = %error, "channel baseband sink fault");
        }
        for (ds, error) in poll.history {
            tracing::warn!(ds, error = %error, "time machine fault");
        }
        for ds in poll.changed {
            self.emit(ServerEvent::StateChanged {
                scope: StateScope::DeviceSet(ds),
            });
        }
    }

    fn probe_bus(
        &self,
        known: &mut Option<Vec<String>>,
        missing_once: &mut HashSet<u32>,
        gate: &mut hotplug::ProbeGate,
        woken: bool,
    ) -> bool {
        let recheck = (!missing_once.is_empty()).then_some(hotplug::Probe::Recheck);
        let Some(reason) = gate
            .should_probe(sdrmm_device::usb::fingerprint(), woken)
            .or(recheck)
        else {
            return false;
        };
        if reason == hotplug::Probe::BusChanged {
            self.lock_discovery().expire();
        }

        let mut probed = self.registry.probe_all();
        let mut ids = ids_of(&probed);
        if self.wants_a_deeper_look(&ids) {
            probed = self.registry.probe_all_deep();
            ids = ids_of(&probed);
        }
        self.lock_discovery().note(probed);

        let (absent, returned): (HashSet<u32>, Vec<u32>) = {
            let inner = self.lock();
            let absent = inner
                .device_sets
                .iter()
                .filter(|(_, s)| {
                    s.status == DeviceSetStatus::Running && !ids.contains(&s.info.id())
                })
                .map(|(id, _)| *id)
                .collect();
            let returned = inner
                .device_sets
                .iter()
                .filter(|(_, s)| {
                    s.status == DeviceSetStatus::Error
                        && !s.reopen.refused()
                        && ids.contains(&s.info.id())
                })
                .map(|(id, _)| *id)
                .collect();
            (absent, returned)
        };
        for ds in absent.intersection(missing_once) {
            self.mark_device_fault(
                *ds,
                DeviceError::Io("device disappeared from probe".to_string()),
            );
        }
        *missing_once = absent;
        for ds in returned {
            self.reconnect(ds);
        }

        let changed = known.as_ref().is_some_and(|prev| *prev != ids);
        *known = Some(ids);
        if changed || reason == hotplug::Probe::BusChanged {
            self.emit(ServerEvent::StateChanged {
                scope: StateScope::Devices,
            });
        }
        changed
    }

    fn wants_a_deeper_look(&self, ids: &[String]) -> bool {
        let inner = self.lock();
        inner.device_sets.values().any(|s| match s.status {
            DeviceSetStatus::Running => !ids.contains(&s.info.id()),
            DeviceSetStatus::Error => true,
            DeviceSetStatus::Idle => false,
        })
    }

    fn attempt(&self, ds: u32) -> Option<Attempt<'_>> {
        let mut inner = self.lock();
        let inner = &mut *inner;
        let state = inner
            .device_sets
            .get_mut(&ds)
            .filter(|state| state.status == DeviceSetStatus::Error)?;
        if !state.reopen.begin() {
            return None;
        }
        let device_id = state.info.id();
        inner.opening.insert(device_id.clone());
        Some(Attempt {
            engine: self,
            ds,
            device_id,
            settings: state.settings.clone(),
            receive: state.radio_use.receives(),
        })
    }

    fn renewed_taps(&self, ds: u32) -> Vec<SpectrumTap> {
        let lost = self
            .lock()
            .device_sets
            .get(&ds)
            .map(|state| state.runtime.clone());
        lost.map_or_default(|runtime| {
            let taps = lock_runtime(&runtime).taps();
            taps.iter().map(SpectrumTap::renewed).collect()
        })
    }

    pub(crate) fn reconnect(&self, ds: u32) {
        let Some(attempt) = self.attempt(ds) else {
            return;
        };
        let stored_settings = &attempt.settings;

        let opened = self
            .registry
            .open(&attempt.device_id)
            .and_then(|(info, mut device)| {
                device.apply(&stored_settings.to_hardware())?;
                Ok((info, device))
            });
        let (info, device) = match opened {
            Ok(opened) => opened,
            Err(e) => {
                self.note_reconnect_failure(ds, &e);
                return;
            }
        };
        let capabilities = device.capabilities().shifted_by(stored_settings.offset());
        let playback = device.playback();
        let mut settings = stored_settings.clone();
        settings.merge_from(&DeviceSettings::from_hardware(
            device.settings().clone(),
            stored_settings.offset_hz,
        ));
        let blocking = dc_block(&capabilities, &settings);
        let gate = Arc::new(Mutex::new(FaultGate::Pending(None)));
        let fault_tx = self.fault_tx.clone();
        let handler_gate = gate.clone();
        let runtime = match CaptureRuntime::start_with_taps(
            device,
            &settings,
            blocking,
            &self.renewed_taps(ds),
            attempt.receive,
            move |err| {
                let mut gate = handler_gate
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                match &mut *gate {
                    FaultGate::Pending(slot) => *slot = Some(err),
                    FaultGate::Armed => {
                        let _ = fault_tx.send((ds, err));
                    }
                }
            },
        ) {
            Ok(runtime) => runtime,
            Err(e) => {
                self.note_reconnect_failure(ds, &e);
                return;
            }
        };
        let takeover = Takeover::of(runtime);

        let (old_runtime, feeds, early_fault) = {
            let mut inner = self.lock();
            let returning = inner
                .device_sets
                .get_mut(&ds)
                .filter(|state| state.status == DeviceSetStatus::Error);
            let Some(state) = returning else {
                drop(inner);
                takeover.abandon();
                return;
            };
            let gate_was = std::mem::replace(
                &mut *gate
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
                FaultGate::Armed,
            );
            let early_fault = match gate_was {
                FaultGate::Pending(slot) => slot,
                FaultGate::Armed => None,
            };
            let rate_kept = sample_rate_of(&settings) == sample_rate_of(&state.settings);
            let old_runtime = state.adopt(takeover);
            state.info = info;
            state.capabilities = capabilities;
            state.settings = settings;
            state.status = DeviceSetStatus::Running;
            state.error = None;
            state.fault = None;
            state.refused = None;
            state.playback = playback;
            state.reopen.returned(Instant::now());
            state.count_outage();
            let feeds = if rate_kept {
                inner.resume(ds)
            } else {
                inner.forfeit(ds, OTHER_RATE);
                ChannelFeeds::default()
            };
            inner.revision += 1;
            (old_runtime, feeds, early_fault)
        };
        lock_runtime(&old_runtime).stop();
        drop(old_runtime);

        self.arrays_after_reconnect(ds);
        rebuild_channels(self, ds, feeds);
        if let Some(err) = early_fault {
            tracing::warn!(ds, error = %err, "reconnected capture died immediately");
            self.mark_device_fault(ds, err);
            return;
        }
        tracing::info!(ds, device = %attempt.device_id, "device set reconnected");
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::DeviceSet(ds),
        });
    }

    /// Schedules the next attempt and shows why this one failed. A radio that is simply not there
    /// keeps the fault that took it down, and one on this machine is next tried when the bus
    /// changes: looking for it wakes vendor modules other radios may be streaming through.
    fn note_reconnect_failure(&self, ds: u32, error: &DeviceError) {
        let refused = matches!(error, DeviceError::Refused(_));
        let absent = matches!(error, DeviceError::NotFound(_));
        let message = format!("not reopenable: {error}");
        let changed = {
            let mut inner = self.lock();
            let Some(state) = inner.device_sets.get_mut(&ds) else {
                return;
            };
            let local = self
                .registry
                .spec(state.info.driver)
                .is_some_and(|spec| spec.reach == BackendReach::Local);
            if absent && local {
                state.reopen.absent(Instant::now());
            } else {
                state.reopen.failed(refused, Instant::now());
            }
            let shown = absent || state.error.as_deref() == Some(&message);
            if state.status != DeviceSetStatus::Error || shown {
                false
            } else {
                state.error = Some(message);
                inner.revision += 1;
                true
            }
        };
        if changed {
            self.emit(ServerEvent::StateChanged {
                scope: StateScope::DeviceSet(ds),
            });
        }
    }

    /// Opens a radio for whatever it can do, as a patch-free caller wants it.
    pub fn create_device_set(&self, device_id: &str) -> Result<u32, EngineError> {
        self.open_device_set(device_id, RadioUse::Both)
    }

    /// Opens a radio for `radio_use`, narrowed to what the radio can do.
    pub fn open_device_set(
        &self,
        device_id: &str,
        radio_use: RadioUse,
    ) -> Result<u32, EngineError> {
        let _claim = self.claim(device_id)?;
        let (info, device) = self.registry.open(device_id)?;
        let resolved = info.id();
        let _same_radio_other_spelling = (resolved != device_id)
            .then(|| self.claim(&resolved))
            .transpose()?;
        self.create_opened_set(info, device, radio_use)
    }

    fn claim(&self, device_id: &str) -> Result<Claim<'_>, EngineError> {
        let mut inner = self.lock();
        if let Some(ds) = opened_as(&inner, device_id) {
            return Err(EngineError::DeviceAlreadyOpen(device_id.to_owned(), ds));
        }
        if !inner.opening.insert(device_id.to_owned()) {
            return Err(EngineError::DeviceOpening(device_id.to_owned()));
        }
        drop(inner);
        Ok(Claim {
            engine: self,
            device_id: device_id.to_owned(),
        })
    }

    pub(crate) fn create_opened_set(
        &self,
        info: sdrmm_wire::DeviceInfo,
        device: Box<dyn sdrmm_device::SdrDevice>,
        radio_use: RadioUse,
    ) -> Result<u32, EngineError> {
        if let Err(already) = self.refuse_reopen(&info.id()) {
            drop(device);
            return Err(already);
        }
        let capabilities = device.capabilities().clone();
        let radio_use = radio_use.within(capabilities.duplex);
        let settings = DeviceSettings {
            tuning: Some(Tuning::default()),
            ..device.settings().clone()
        };
        let playback = device.playback();

        let id = {
            let mut inner = self.lock();
            let id = inner.next_ds_id;
            inner.next_ds_id += 1;
            inner.creating.insert(id);
            id
        };
        let fault_tx = self.fault_tx.clone();
        let started = CaptureRuntime::start(
            device,
            &settings,
            dc_block(&capabilities, &settings),
            radio_use.receives(),
            move |err| {
                let _ = fault_tx.send((id, err));
            },
        );
        let runtime = match started {
            Ok(runtime) => runtime,
            Err(e) => {
                let mut inner = self.lock();
                inner.creating.remove(&id);
                inner.pending_faults.remove(&id);
                return Err(e.into());
            }
        };

        let cmd_txs = runtime.command_senders();
        let overruns = runtime.overruns_counters();
        let stalls = runtime.stall_counters();
        let clip_meters = runtime.clip_meters();
        let pending = {
            let mut inner = self.lock();
            inner.creating.remove(&id);
            let pending = inner.pending_faults.remove(&id);
            inner.device_sets.insert(
                id,
                DeviceSetState {
                    info,
                    capabilities,
                    settings,
                    status: if pending.is_some() {
                        DeviceSetStatus::Error
                    } else {
                        DeviceSetStatus::Running
                    },
                    channels: Vec::new(),
                    media: HashMap::new(),
                    next_channel_id: 1,
                    error: pending.as_ref().map(ToString::to_string),
                    fault: pending.as_ref().map(fault_kind),
                    refused: None,
                    recording: None,
                    audio_recordings: HashMap::new(),
                    baseband_recordings: HashMap::new(),
                    channel_exports: HashMap::new(),
                    network_export: None,
                    transmit: None,
                    beam_left: None,
                    front_end: Arc::default(),
                    arrays_owed: Patched::default(),
                    pre_roll: None,
                    scanners: HashMap::new(),
                    hunts: HashMap::new(),
                    rate_patches: 0,
                    cmd_txs,
                    overruns,
                    overruns_retired: 0,
                    overruns_seen: 0,
                    overruns_polled: None,
                    loss: None,
                    down_since: None,
                    reopen: hotplug::Reopen::default(),
                    stalls,
                    clip_meters,
                    clipping: Vec::new(),
                    agc_gains: Vec::new(),
                    playback,
                    runtime: Arc::new(DeviceRuntime::new(runtime)),
                    held: BTreeMap::new(),
                    locked: BTreeSet::new(),
                    virtual_lanes: BTreeMap::new(),
                    radio_use,
                },
            );
            inner.revision += 1;
            pending
        };
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::All,
        });
        if let Some(err) = pending {
            self.mark_device_fault(id, err);
        }
        Ok(id)
    }

    pub fn write_serial(
        &self,
        device_id: &str,
        serial: Option<&str>,
    ) -> Result<String, EngineError> {
        self.refuse_reopen(device_id)?;
        Ok(self.registry.write_serial(device_id, serial)?)
    }

    pub(crate) fn refuse_reopen(&self, device_id: &str) -> Result<(), EngineError> {
        let opened = opened_as(&self.lock(), device_id);
        match opened {
            Some(ds) => Err(EngineError::DeviceAlreadyOpen(device_id.to_owned(), ds)),
            None => Ok(()),
        }
    }

    pub fn remove_device_set(&self, ds: u32) -> Result<(), EngineError> {
        let removed = {
            let mut inner = self.lock();
            let removed = inner.device_sets.remove(&ds);
            if let Some(set) = &removed {
                self.forget_faces(nodes_of(&set.channels));
                inner.forfeit_feeds(ds, None);
                inner.revision += 1;
            }
            removed
        };
        let removed = removed.ok_or(EngineError::DeviceSetNotFound(ds))?;
        self.arrays_lanes_lost(ds);
        let finalized = self.teardown_set(ds, removed);
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::All,
        });
        if finalized {
            self.emit(ServerEvent::StateChanged {
                scope: StateScope::Recordings,
            });
        }
        Ok(())
    }

    pub fn shutdown(&self) {
        self.shutdown_arrays();
        let removed: Vec<(u32, DeviceSetState)> = {
            let mut inner = self.lock();
            if inner.device_sets.is_empty() {
                return;
            }
            inner.revision += 1;
            self.face_statuses().clear();
            std::mem::take(&mut inner.device_sets).into_iter().collect()
        };
        let mut finalized = false;
        for (ds, set) in removed {
            finalized |= self.teardown_set(ds, set);
        }
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::All,
        });
        if finalized {
            self.emit(ServerEvent::StateChanged {
                scope: StateScope::Recordings,
            });
        }
    }

    pub fn patch_device(&self, ds: u32, delta: DeviceSettings) -> Result<(), EngineError> {
        self.patch_device_with(ds, delta, Locks::Refuse)
    }

    pub fn restore_device(&self, ds: u32, delta: DeviceSettings) -> Result<(), EngineError> {
        self.patch_device_with(ds, delta, Locks::Ignore)
    }

    pub fn step_device(&self, ds: u32, delta: DeviceSettings) -> Result<(), EngineError> {
        let delta = self.around_locks(ds, delta);
        self.patch_device_with(ds, delta, Locks::Refuse)
    }

    fn patch_device_with(
        &self,
        ds: u32,
        delta: DeviceSettings,
        locks: Locks,
    ) -> Result<(), EngineError> {
        if delta != DeviceSettings::default() {
            let delta = take_the_wheel(delta);
            self.refuse_held(ds, &delta, locks)?;
            self.patch_device_from(ds, delta)?;
        }
        self.settle_tuning(ds);
        Ok(())
    }

    fn around_locks(&self, ds: u32, mut delta: DeviceSettings) -> DeviceSettings {
        let inner = self.lock();
        let Some(state) = inner.device_sets.get(&ds) else {
            return delta;
        };
        if state.locked.is_empty() {
            return delta;
        }
        let scope = state.capabilities.per_stream;
        if !scope.tuning {
            delta.center_hz = None;
            delta.tuning = None;
            return delta;
        }
        for stream in &state.locked {
            let lane = state.settings.for_stream(*stream, &scope);
            delta.streams.retain(|held| held.stream != *stream);
            delta.streams.push(StreamSettings {
                stream: *stream,
                center_hz: lane.center_hz,
                tuning: lane.tuning,
                ..StreamSettings::default()
            });
        }
        delta
    }

    pub fn lock_lanes(&self, ds: u32, locked: BTreeSet<u32>) {
        let manual = {
            let mut inner = self.lock();
            let Some(state) = inner.device_sets.get_mut(&ds) else {
                return;
            };
            state.locked = locked;
            state.manual_for_locked()
        };
        if let Some(delta) = manual
            && let Err(error) = self.patch_device_from(ds, delta)
        {
            tracing::warn!(ds, %error, "a locked lane could not leave auto tuning");
        }
    }

    fn refuse_held(
        &self,
        ds: u32,
        delta: &DeviceSettings,
        locks: Locks,
    ) -> Result<(), EngineError> {
        let inner = self.lock();
        let Some(state) = inner.device_sets.get(&ds) else {
            return Ok(());
        };
        if state.held.is_empty() && (state.locked.is_empty() || locks == Locks::Ignore) {
            return Ok(());
        }
        let mut delta = delta.clone();
        state.settings.carry_offset(&mut delta);
        let delta = receive_side(&delta, &state.capabilities);
        let before = receive_side(&state.settings, &state.capabilities);
        let mut after = before.clone();
        after.merge_from(&delta);
        let scope = state.capabilities.per_stream;
        let change = |stream: u32| {
            let now = lane_setup(&before, stream, scope);
            let next = [
                lane_setup(&after, stream, scope),
                reached(&before, &delta, stream, scope),
            ];
            LaneChange {
                setup: next.iter().any(|lane| *lane != now),
                tuned: next.iter().any(|lane| lane.tuned != now.tuned),
            }
        };
        if let Some((_, array)) = state.held.iter().find(|(stream, _)| change(**stream).setup) {
            return Err(EngineError::Held {
                array: array.clone(),
            });
        }
        if locks == Locks::Refuse && state.locked.iter().any(|stream| change(*stream).tuned) {
            return Err(EngineError::Locked);
        }
        Ok(())
    }

    fn runtime_of(&self, ds: u32) -> Option<Arc<DeviceRuntime>> {
        self.lock()
            .device_sets
            .get(&ds)
            .map(|state| state.runtime.clone())
    }

    #[must_use]
    pub fn capabilities(&self, ds: u32) -> Option<Capabilities> {
        self.lock()
            .device_sets
            .get(&ds)
            .map(DeviceSetState::hardware_capabilities)
    }

    pub(crate) fn settle_tuning(&self, ds: u32) -> bool {
        self.settle_tuning_for(ds, None)
    }

    /// Settles the radio with a transmitter about to arm, which sends from `arming`.
    pub(crate) fn settle_tuning_for(&self, ds: u32, arming: Option<Span>) -> bool {
        if self.auto_center(ds, arming).is_none() {
            return false;
        }
        self.follow_outside(ds);
        let Some(delta) = self.auto_center(ds, arming) else {
            return false;
        };
        match self.patch_device_from(ds, delta) {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!(ds, error = %e, "auto tuning could not move the radio");
                false
            }
        }
    }

    fn auto_center(&self, ds: u32, arming: Option<Span>) -> Option<DeviceSettings> {
        let inner = self.lock();
        let state = inner.device_sets.get(&ds)?;
        if !state.tunes_freely() {
            return None;
        }
        let mut channels = state.channels.clone();
        channels.extend(state.scan_edges());
        plan_center(
            &state.capabilities,
            &state.settings,
            &channels,
            arming.or_else(|| state.sent_span(ds)),
        )
    }

    pub(crate) fn patch_device_from(
        &self,
        ds: u32,
        delta: DeviceSettings,
    ) -> Result<(), EngineError> {
        let patched = self.patch_device_quietly(ds, delta);
        self.tell_arrays_owed(ds);
        let patched = patched?;
        self.tell_arrays(ds, &patched);
        patched
            .disarmed
            .map_or(Ok(()), |reason| Err(EngineError::NotRearmed(reason)))
    }

    /// Patches the radio from where another client may have put it meanwhile, since the driver
    /// takes that over with the next settings applied.
    pub(crate) fn patch_device_quietly(
        &self,
        ds: u32,
        delta: DeviceSettings,
    ) -> Result<Patched, EngineError> {
        let mut follows = 0;
        loop {
            let runtime = self
                .runtime_of(ds)
                .ok_or(EngineError::DeviceSetNotFound(ds))?;
            let _patching = runtime.patching();
            if follows == FOLLOWS_PER_PATCH || !self.take_over(ds) {
                return self.patch_held(ds, delta);
            }
            follows += 1;
        }
    }

    /// Patches the radio while the caller holds its patches.
    fn patch_held(&self, ds: u32, mut delta: DeviceSettings) -> Result<Patched, EngineError> {
        let sweeping = self
            .runtime_of(ds)
            .ok_or(EngineError::DeviceSetNotFound(ds))?
            .sweeping();
        if sweeping {
            return Err(EngineError::Scan(
                "the radio is sweeping in firmware; stop the scan first".to_string(),
            ));
        }
        if delta.rx_inputs.is_some() && !self.arrays_on(ds).is_empty() {
            return Err(EngineError::Device(DeviceError::InUse(
                "an Array holds this radio's lanes; remove it first".to_string(),
            )));
        }
        let receivers_before = self.receivers_of(ds);
        let (runtime, hardware, _rate_guard) = {
            let mut inner = self.lock();
            let state = inner
                .device_sets
                .get_mut(&ds)
                .ok_or(EngineError::DeviceSetNotFound(ds))?;
            state.settings.carry_offset(&mut delta);
            let (hardware, rate_change) = state.validate_patch(&delta)?;
            let runtime = state.runtime.clone();
            let guard = rate_change.then(|| {
                state.rate_patches += 1;
                RatePatchGuard { engine: self, ds }
            });
            (runtime, hardware, guard)
        };
        let applied = runtime.apply(&hardware);
        self.note_refusal(ds, &hardware, applied.as_ref().err());
        let actual = applied?.map(|actual| DeviceSettings::from_hardware(actual, delta.offset_hz));
        let capabilities = lock_runtime(&runtime).capabilities();
        let (settings, blocking, mut patched, rebuilds, resized) = {
            let mut inner = self.lock();
            let state = inner
                .device_sets
                .get_mut(&ds)
                .ok_or(EngineError::DeviceSetNotFound(ds))?;
            let old_rate = sample_rate_of(&state.settings);
            let locked_by_export = state.network_export.is_some();
            let owner = if locked_by_export {
                Some(("exporting", "stop the export first"))
            } else if state.recording.is_some() {
                Some(("recording", "stop the recording first"))
            } else if state.pre_roll.is_some() {
                Some(("holding history", "disarm the time machine first"))
            } else {
                None
            };
            if let Some((owner, remedy)) = owner
                && delta.sample_rate.is_some_and(|r| r != old_rate)
            {
                drop(inner);
                let revert = DeviceSettings {
                    sample_rate: Some(old_rate),
                    ..DeviceSettings::default()
                };
                if let Err(e) = runtime.apply(&revert) {
                    let message = format!(
                        "sample rate is locked while {owner}, and reverting the device to \
                         {old_rate} Hz failed: {e}"
                    );
                    return Err(if locked_by_export {
                        EngineError::NetworkExport(message)
                    } else {
                        EngineError::Recording(message)
                    });
                }
                let message = format!("sample rate is locked while {owner}; {remedy}");
                return Err(if locked_by_export {
                    EngineError::NetworkExport(message)
                } else {
                    EngineError::Recording(message)
                });
            }
            state.settings.merge_from(&delta);
            if let Some(actual) = &actual {
                state.settings.merge_from(actual);
            }
            let export_center = state.network_export.as_ref().map(|export| {
                state
                    .settings
                    .for_stream(export.stream, &state.capabilities.per_stream)
                    .center_hz
                    .unwrap_or(DEFAULT_CENTER_HZ)
                    .round() as i64
            });
            if let (Some(export), Some(center_hz)) = (state.network_export.as_mut(), export_center)
            {
                export.center_hz = center_hz;
            }
            let history_center = state.pre_roll.as_ref().map(|history| {
                state
                    .settings
                    .for_stream(history.stream, &state.capabilities.per_stream)
                    .center_hz
                    .unwrap_or(DEFAULT_CENTER_HZ)
                    .round() as i64
            });
            if let (Some(history), Some(center_hz)) = (state.pre_roll.as_mut(), history_center) {
                history.center_hz = center_hz;
            }
            let rate = sample_rate_of(&state.settings);
            let resized = ring_capacity(rate) != ring_capacity(old_rate)
                || spectrum_size(rate) != spectrum_size(old_rate);
            let rebuilds: Vec<RebuildEntry> = if rate == old_rate || resized {
                Vec::new()
            } else {
                state
                    .channels
                    .iter()
                    .filter_map(|c| {
                        state.media.get(&c.id).map(|m| RebuildEntry {
                            id: c.id,
                            stream: c.stream,
                            settings: c.settings.clone(),
                            sinks: m.sinks.clone(),
                        })
                    })
                    .collect()
            };
            let old_capabilities = state.capabilities.clone();
            if let Some(current) = capabilities.filter(|_| Arc::ptr_eq(&state.runtime, &runtime)) {
                state.capabilities = current.shifted_by(state.settings.offset());
            }
            let settings = state.settings.clone();
            let blocking = dc_block(&state.capabilities, &settings);
            let patched = Patched {
                rate_changed: rate != old_rate,
                capabilities_changed: state.capabilities != old_capabilities,
                disarmed: None,
            };
            inner.revision += 1;
            inner.transmitters_follow(ds);
            (settings, blocking, patched, rebuilds, resized)
        };
        lock_runtime(&runtime).set_meta(&settings, blocking);
        let mut dead: Vec<ChannelMedia> = Vec::new();
        for rebuild in rebuilds {
            self.rebuild_channel(ds, rebuild, &mut dead, None);
        }
        for handle in dead {
            handle.shutdown();
        }
        if resized || self.receivers_of(ds) != receivers_before {
            match self.restart_lanes(ds) {
                Ok(()) => {}
                Err(EngineError::NotRearmed(reason)) => {
                    tracing::warn!(ds, %reason, "the lanes restarted without their transmitter");
                    patched.disarmed = Some(reason);
                }
                Err(error) => tracing::warn!(ds, %error, "the lanes did not restart"),
            }
        }
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::DeviceSet(ds),
        });
        Ok(patched)
    }

    fn receivers_of(&self, ds: u32) -> Option<(u32, Option<Vec<u32>>)> {
        self.lock().device_sets.get(&ds).map(|state| {
            (
                state.capabilities.rx_streams,
                state.settings.rx_inputs.clone(),
            )
        })
    }

    fn note_refusal(&self, ds: u32, hardware: &DeviceSettings, error: Option<&DeviceError>) {
        let refused = error.map(|error| refusal::refused(hardware, error));
        {
            let mut inner = self.lock();
            let Some(state) = inner.device_sets.get_mut(&ds) else {
                return;
            };
            if state.refused == refused {
                return;
            }
            state.refused = refused;
            inner.revision += 1;
        }
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::DeviceSet(ds),
        });
    }
}

impl DeviceSetState {
    fn manual_for_locked(&self) -> Option<DeviceSettings> {
        let scope = self.capabilities.per_stream;
        let auto = |stream: &&u32| self.settings.for_stream(**stream, &scope).tunes_itself();
        if !scope.tuning {
            return self
                .locked
                .iter()
                .any(|stream| auto(&stream))
                .then(|| DeviceSettings {
                    tuning: Some(Tuning::Manual),
                    ..DeviceSettings::default()
                });
        }
        let streams: Vec<StreamSettings> = self
            .locked
            .iter()
            .filter(auto)
            .map(|stream| StreamSettings {
                stream: *stream,
                tuning: Some(Tuning::Manual),
                ..StreamSettings::default()
            })
            .collect();
        (!streams.is_empty()).then(|| DeviceSettings {
            streams,
            ..DeviceSettings::default()
        })
    }

    pub(crate) fn tunes_freely(&self) -> bool {
        self.recording.is_none() && !self.runtime.sweeping() && self.held.is_empty()
    }

    fn validate_patch(
        &self,
        delta: &DeviceSettings,
    ) -> Result<(DeviceSettings, bool), EngineError> {
        let hardware = delta.to_hardware();
        if let Some(inputs) = &delta.rx_inputs {
            self.validate_inputs(inputs)?;
        }
        validate_streams(&self.hardware_capabilities(), &hardware)?;
        let rate_change = delta
            .sample_rate
            .is_some_and(|rate| rate != sample_rate_of(&self.settings));
        if rate_change {
            self.validate_rate_change()?;
        }
        Ok((hardware, rate_change))
    }

    fn validate_inputs(&self, inputs: &[u32]) -> Result<(), EngineError> {
        if !self.capabilities.admits_rx_inputs(inputs) {
            return Err(EngineError::Device(DeviceError::Unsupported(format!(
                "this radio receives on {:?}, got inputs {inputs:?}",
                self.capabilities.rx_inputs
            ))));
        }
        let lanes = inputs.len() as u32;
        let busy = self
            .channels
            .iter()
            .map(|channel| channel.stream)
            .chain(self.recording.as_ref().map(|recording| recording.stream))
            .chain(self.network_export.as_ref().map(|export| export.stream))
            .chain(self.pre_roll.as_ref().map(|history| history.stream))
            .filter(|stream| *stream >= lanes)
            .min();
        match busy {
            Some(stream) => Err(EngineError::Device(DeviceError::InUse(format!(
                "iq{} is in use; unwire it first",
                stream + 1
            )))),
            None => Ok(()),
        }
    }

    fn validate_rate_change(&self) -> Result<(), EngineError> {
        if self.network_export.is_some() {
            return Err(EngineError::NetworkExport(
                "sample rate is locked while exporting; stop the export first".to_string(),
            ));
        }
        if self.recording.is_some() {
            return Err(EngineError::Recording(
                "sample rate is locked while recording; stop the recording first".to_string(),
            ));
        }
        if self.pre_roll.is_some() {
            return Err(EngineError::Recording(
                "sample rate is locked while the time machine holds history; disarm it first"
                    .to_string(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
