use std::collections::{HashMap, HashSet};

use sdrmm_wire::{
    AtlasMode, AtlasPhase, BandSweep, Change, Emitter, EmitterChange, EmitterState, MAX_EMITTERS,
    Modulation, Transmission, TransmissionState,
    atlas::{CHANGE_ROUNDS, CONFIRM_ROUNDS, LEVEL_CHANGE_DB, WIDTH_CHANGE},
};
use serde::{Deserialize, Serialize};

use super::panorama::Panorama;

/// How close to an emitter's centre a sighting joins it, however narrow the emitter. A
/// carrier's measured centre moves by more than its own width.
const MATCH_FLOOR_HZ: f64 = 2_000.0;
/// How far one sighting moves what is kept of an emitter towards what it measured.
const SMOOTH: f64 = 0.25;
/// Rounds in a row a sighting never seen twice is missed before it is dropped.
const FORGET_UNCONFIRMED: u32 = 10;
const KHZ: f64 = 1_000.0;

/// What an emitter was when it became known, which is what a watch compares it against.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Known {
    bandwidth_hz: f64,
    snr_db: f32,
    /// Its protocol, once a decoder confirmed one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    protocol: Option<String>,
}

/// One emitter and what the atlas keeps beside what it shows of it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Entry {
    pub(super) emitter: Emitter,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base: Option<Known>,
    #[serde(default)]
    told_new: bool,
    #[serde(default)]
    told_gone: bool,
    #[serde(default)]
    width_off: u32,
    #[serde(default)]
    level_off: u32,
    /// Transmissions of it that started and have not ended.
    #[serde(skip)]
    open: HashSet<u64>,
    /// Sighted in the round being taken.
    #[serde(skip)]
    seen: bool,
}

/// What of an atlas the store keeps.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Saved {
    rounds: u64,
    next_id: u64,
    entries: Vec<Entry>,
}

/// How far an atlas set to take one round has come.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Once {
    /// The round under way began before it looked, so it waits for the next.
    #[default]
    Waiting,
    Taking,
    Held,
}

/// The round one monitor is in, and what it swept of it so far.
#[derive(Debug, Default)]
struct Lap {
    round: u64,
    swept: Vec<(f64, f64)>,
}

/// One atlas: every emitter it was shown, the panorama, and where it stands in its rounds.
#[derive(Debug, Default)]
pub(super) struct Book {
    mode: AtlasMode,
    entries: Vec<Entry>,
    next_id: u64,
    rounds: u64,
    /// The round under way of each monitor wired in.
    laps: HashMap<String, Lap>,
    once: Once,
    full: bool,
    panorama: Panorama,
    band: Option<(f64, f64)>,
    revision: u64,
    sweeps: u64,
}

impl Book {
    pub(super) fn new(mode: AtlasMode) -> Self {
        Self {
            mode,
            next_id: 1,
            ..Self::default()
        }
    }

    pub(super) fn restored(mode: AtlasMode, saved: Saved) -> Self {
        Self {
            rounds: saved.rounds,
            next_id: saved.next_id.max(1),
            entries: saved.entries,
            ..Self::new(mode)
        }
    }

    pub(super) fn saved(&self) -> Saved {
        Saved {
            rounds: self.rounds,
            next_id: self.next_id,
            entries: self.entries.clone(),
        }
    }

    pub(super) const fn mode(&self) -> AtlasMode {
        self.mode
    }

    pub(super) const fn revision(&self) -> u64 {
        self.revision
    }

    pub(super) const fn sweeps(&self) -> u64 {
        self.sweeps
    }

    pub(super) const fn rounds(&self) -> u64 {
        self.rounds
    }

    /// The band the monitors wired in sweep.
    pub(super) const fn band(&self) -> Option<(f64, f64)> {
        self.band
    }

    pub(super) const fn panorama(&self) -> &Panorama {
        &self.panorama
    }

    /// Whether an emitter was left out because the atlas holds as many as it may.
    pub(super) const fn full(&self) -> bool {
        self.full
    }

    /// A changed mode starts again from the next round: a round taken once is taken anew.
    pub(super) fn set_mode(&mut self, mode: AtlasMode) {
        if self.mode != mode {
            self.mode = mode;
            self.once = Once::Waiting;
            for lap in self.laps.values_mut() {
                lap.swept.clear();
            }
            self.revision += 1;
        }
    }

    pub(super) fn phase(&self) -> AtlasPhase {
        match (self.mode, self.once) {
            (AtlasMode::Once, Once::Held) => AtlasPhase::Held,
            _ if self.laps.is_empty() => AtlasPhase::Waiting,
            (AtlasMode::Once, _) => AtlasPhase::Sweeping,
            (AtlasMode::Learn, _) => AtlasPhase::Learning,
            (AtlasMode::Watch, _) => AtlasPhase::Watching,
        }
    }

    /// Whether what arrives now is taken in: not once the one round is held, nor before it began.
    fn takes(&self) -> bool {
        self.mode != AtlasMode::Once || self.once == Once::Taking
    }

    pub(super) fn emitters(&self) -> Vec<Emitter> {
        let mut emitters: Vec<Emitter> = self
            .entries
            .iter()
            .map(|entry| entry.emitter.clone())
            .collect();
        emitters.sort_by(|a, b| a.frequency_hz.total_cmp(&b.frequency_hz));
        emitters
    }

    pub(super) fn count(&self, state: EmitterState) -> u32 {
        let held = self
            .entries
            .iter()
            .filter(|entry| entry.emitter.state == state)
            .count();
        u32::try_from(held).unwrap_or(u32::MAX)
    }

    pub(super) fn len(&self) -> u32 {
        u32::try_from(self.entries.len()).unwrap_or(u32::MAX)
    }

    /// Takes one stretch of a sweep by the monitor `source`. A stretch of a new round closes
    /// the round before it, which is when emitters are found new, gone, back or changed.
    pub(super) fn sweep(&mut self, source: &str, sweep: &BandSweep) -> Vec<EmitterChange> {
        let turned = self
            .laps
            .get(source)
            .is_some_and(|lap| lap.round != sweep.round);
        let changes = if turned {
            self.turn(source)
        } else {
            Vec::new()
        };
        let takes = self.takes();
        let lap = self.laps.entry(source.to_owned()).or_default();
        lap.round = sweep.round;
        if takes {
            lap.swept.push((sweep.first_hz, sweep.last_hz()));
            self.panorama.fold(sweep, self.rounds + 1);
            let (low, high) = self.band.unwrap_or((sweep.start_hz, sweep.stop_hz));
            self.band = Some((low.min(sweep.start_hz), high.max(sweep.stop_hz)));
            self.sweeps += 1;
        }
        changes
    }

    /// The round `source` had under way is over.
    fn turn(&mut self, source: &str) -> Vec<EmitterChange> {
        let swept = self
            .laps
            .get_mut(source)
            .map_or_default(|lap| std::mem::take(&mut lap.swept));
        match (self.mode, self.once) {
            (AtlasMode::Once, Once::Waiting) => {
                self.once = Once::Taking;
                Vec::new()
            }
            (AtlasMode::Once, Once::Held) => Vec::new(),
            (AtlasMode::Once, Once::Taking) => {
                self.once = Once::Held;
                self.close(&swept)
            }
            _ => self.close(&swept),
        }
    }

    /// Counts a round for every emitter it swept past. One it did not reach keeps its sighting
    /// for the round that does.
    fn close(&mut self, swept: &[(f64, f64)]) -> Vec<EmitterChange> {
        self.rounds += 1;
        let mut changes = Vec::new();
        let mode = self.mode;
        for entry in &mut self.entries {
            let hz = entry.emitter.frequency_hz;
            if !swept.iter().any(|(low, high)| (*low..*high).contains(&hz)) {
                continue;
            }
            let seen = std::mem::take(&mut entry.seen) || !entry.open.is_empty();
            entry.count(seen);
            entry.settle(mode, seen, &mut changes);
        }
        self.entries.retain(|entry| {
            entry.emitter.state != EmitterState::Seen || entry.emitter.missed < FORGET_UNCONFIRMED
        });
        self.revision += 1;
        changes
    }

    /// Takes a transmission a monitor identified as a sighting of the emitter on its frequency.
    pub(super) fn sight(&mut self, heard: &Transmission, at: &str) {
        let signal = &heard.signal;
        let hz = signal.frequency_hz;
        if !self.takes()
            || heard.state == TransmissionState::Problem
            || !signal.modulation.is_signal()
            || !hz.is_finite()
            || hz <= 0.0
        {
            return;
        }
        let Some(entry) = self.entry_at(hz, at) else {
            return;
        };
        entry.take(heard, at);
    }

    /// The emitter whose band holds `hz`, the nearest of several, or a new one.
    fn entry_at(&mut self, hz: f64, at: &str) -> Option<&mut Entry> {
        let off = |entry: &Entry| (entry.emitter.frequency_hz - hz).abs();
        let nearest = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                off(entry) <= (entry.emitter.bandwidth_hz / 2.0).max(MATCH_FLOOR_HZ)
            })
            .min_by(|a, b| off(a.1).total_cmp(&off(b.1)))
            .map(|(index, _)| index);
        if let Some(index) = nearest {
            return self.entries.get_mut(index);
        }
        if self.entries.len() >= MAX_EMITTERS {
            self.full = true;
            return None;
        }
        self.entries.push(Entry {
            emitter: Emitter {
                id: self.next_id,
                frequency_hz: hz,
                first_seen: at.to_owned(),
                ..Emitter::default()
            },
            ..Entry::default()
        });
        self.next_id += 1;
        self.revision += 1;
        self.entries.last_mut()
    }

    /// Events were lost on the way in, the end of a transmission perhaps among them, so none
    /// counts as still running.
    pub(super) fn lost(&mut self) {
        for entry in &mut self.entries {
            entry.open.clear();
        }
    }

    pub(super) fn know(&mut self, id: u64) -> bool {
        let Some(entry) = self.entries.iter_mut().find(|entry| entry.emitter.id == id) else {
            return false;
        };
        entry.know();
        if entry.emitter.state == EmitterState::New {
            entry.emitter.state = EmitterState::Known;
        }
        self.revision += 1;
        true
    }

    pub(super) fn forget(&mut self, id: u64) -> bool {
        let before = self.entries.len();
        self.entries.retain(|entry| entry.emitter.id != id);
        self.full = false;
        self.revision += 1;
        self.entries.len() < before
    }

    pub(super) fn clear(&mut self) {
        *self = Self {
            revision: self.revision + 1,
            ..Self::new(self.mode)
        };
    }
}

impl Entry {
    fn take(&mut self, heard: &Transmission, at: &str) {
        let signal = &heard.signal;
        let emitter = &mut self.emitter;
        let fresh = emitter.last_seen.is_empty();
        let towards = |kept: f64, measured: f64| {
            if fresh || !measured.is_finite() {
                measured
            } else {
                kept + (measured - kept) * SMOOTH
            }
        };
        emitter.frequency_hz = towards(emitter.frequency_hz, signal.frequency_hz);
        emitter.bandwidth_hz = towards(emitter.bandwidth_hz, signal.bandwidth_hz).max(0.0);
        emitter.snr_db = towards(f64::from(emitter.snr_db), f64::from(signal.snr_db)) as f32;
        if signal.modulation != Modulation::Unknown || !emitter.modulation.is_signal() {
            emitter.modulation = signal.modulation;
        }
        let (protocol, confirmed) = protocol_of(heard);
        if let Some(protocol) = protocol
            && (confirmed || !emitter.confirmed)
        {
            emitter.protocol = Some(protocol);
            emitter.confirmed = confirmed;
        }
        emitter.label = emitter.name();
        at.clone_into(&mut emitter.last_seen);
        self.seen = true;
        match heard.state {
            TransmissionState::Started | TransmissionState::Continued => {
                self.open.insert(heard.id);
            }
            TransmissionState::Completed | TransmissionState::Interrupted => {
                self.open.remove(&heard.id);
            }
            TransmissionState::Problem => {}
        }
    }

    fn count(&mut self, seen: bool) {
        let emitter = &mut self.emitter;
        emitter.rounds_looked = emitter.rounds_looked.saturating_add(1);
        if seen {
            emitter.rounds_seen = emitter.rounds_seen.saturating_add(1);
            emitter.missed = 0;
        } else {
            emitter.missed = emitter.missed.saturating_add(1);
        }
    }

    fn now(&self) -> Known {
        Known {
            bandwidth_hz: self.emitter.bandwidth_hz,
            snr_db: self.emitter.snr_db,
            protocol: self
                .emitter
                .protocol
                .clone()
                .filter(|_| self.emitter.confirmed),
        }
    }

    fn know(&mut self) {
        self.emitter.known = true;
        self.base = Some(self.now());
        (self.width_off, self.level_off) = (0, 0);
    }

    fn tell(&self, change: Change, detail: Option<String>) -> EmitterChange {
        EmitterChange {
            change,
            emitter: self.emitter.clone(),
            detail,
        }
    }

    /// Where the emitter stands after a round that looked for it, and what a watch tells of it.
    fn settle(&mut self, mode: AtlasMode, seen: bool, changes: &mut Vec<EmitterChange>) {
        let watch = mode == AtlasMode::Watch;
        if self.emitter.rounds_seen < CONFIRM_ROUNDS {
            self.emitter.state = EmitterState::Seen;
            return;
        }
        if !self.emitter.known {
            if !watch {
                self.know();
            } else if !std::mem::replace(&mut self.told_new, true) {
                self.emitter.state = EmitterState::New;
                changes.push(self.tell(Change::New, None));
            }
        }
        let known = self.emitter.known;
        if seen {
            self.emitter.state = if known {
                EmitterState::Known
            } else {
                EmitterState::New
            };
            if std::mem::take(&mut self.told_gone) && watch && known {
                changes.push(self.tell(Change::Back, None));
            }
            if known && watch {
                self.compare(changes);
            } else if known {
                self.base = Some(self.now());
            }
        } else if self.emitter.missed >= self.emitter.gone_after() {
            self.emitter.state = EmitterState::Gone;
            if !std::mem::replace(&mut self.told_gone, true) && watch && known {
                changes.push(self.tell(Change::Gone, None));
            }
        } else {
            self.emitter.state = EmitterState::Quiet;
        }
    }

    /// Tells where the emitter is no longer what it was known as, then knows it as it is.
    fn compare(&mut self, changes: &mut Vec<EmitterChange>) {
        let now = self.now();
        let mut base = self.base.take().unwrap_or_else(|| now.clone());
        match (&base.protocol, &now.protocol) {
            (Some(was), Some(is)) if was != is => {
                changes.push(self.tell(Change::Changed, Some(format!("{was} to {is}"))));
                base.protocol.clone_from(&now.protocol);
            }
            (None, Some(_)) => base.protocol.clone_from(&now.protocol),
            _ => {}
        }
        let wider = now.bandwidth_hz / base.bandwidth_hz;
        self.width_off = if wider > WIDTH_CHANGE || wider < 1.0 / WIDTH_CHANGE {
            self.width_off + 1
        } else {
            0
        };
        if self.width_off >= CHANGE_ROUNDS {
            let detail = format!(
                "{:.1} kHz to {:.1} kHz",
                base.bandwidth_hz / KHZ,
                now.bandwidth_hz / KHZ
            );
            changes.push(self.tell(Change::Changed, Some(detail)));
            base.bandwidth_hz = now.bandwidth_hz;
            self.width_off = 0;
        }
        self.level_off = if (now.snr_db - base.snr_db).abs() >= LEVEL_CHANGE_DB {
            self.level_off + 1
        } else {
            0
        };
        if self.level_off >= CHANGE_ROUNDS {
            let detail = format!("{:.0} dB to {:.0} dB", base.snr_db, now.snr_db);
            changes.push(self.tell(Change::Changed, Some(detail)));
            base.snr_db = now.snr_db;
            self.level_off = 0;
        }
        self.base = Some(base);
    }
}

/// What a transmission was read as: the decoder that read it, else the best match, and whether
/// either is confirmed.
fn protocol_of(heard: &Transmission) -> (Option<String>, bool) {
    match &heard.decoder {
        Some(decoder) => (Some(decoder.to_uppercase()), heard.decoder_confirmed),
        None => heard.signal.best().map_or((None, false), |best| {
            (Some(best.name.clone()), best.confirmed)
        }),
    }
}
