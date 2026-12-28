use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

use sdrmm_dsp::{audio::voice_time, filter::decim::RealDecimator, filter::fir::design_lowpass};
use sdrmm_engine::{Engine, PcmBlock, PcmPayload};
use sdrmm_wire::{
    AudioFrom, AudioRoute, DecodedRecord, DecoderEvent, DvFrame, DvFrameKind, EventOrigin,
    StateSnapshot, TrunkSystemStatus,
};

use super::{CallBinding, bindings::CallNames};
use super::{Calls, DECIMATION, MAX_CALL_SAMPLES, NewCall, RETENTION, STORED_RATE_HZ, wav};
use sdrmm_wire::CallGate;

const ANTIALIAS_TAPS: usize = 96;
const IDLE_TIMEOUT: Duration = Duration::from_millis(900);
/// How much of the other timeslot a call may get before it counts as covered: what is still in
/// flight of the call before it is not its own loss.
const COVERED_FRAMES: usize = 48_000 / 5;
const COVERED: &str = "the other timeslot was playing";
pub(super) const SQUELCH_HOLD_FRAMES: usize = 48_000 * 3 / 2;

pub(super) type Bindings = HashMap<(u32, u32), Vec<CallBinding>>;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CallKey {
    node: String,
    device_set: u32,
    channel: u32,
    slot: Option<u8>,
    keep_audio: bool,
}

impl CallKey {
    fn of(binding: &CallBinding, slot: Option<u8>) -> Self {
        Self {
            node: binding.node.clone(),
            device_set: binding.device_set,
            channel: binding.channel,
            slot,
            keep_audio: binding.keep_audio,
        }
    }

    fn on(&self, device_set: u32, channel: u32) -> bool {
        self.device_set == device_set && self.channel == channel
    }

    fn hears(&self, slot: Option<u8>) -> bool {
        self.slot.is_none() || slot.is_none() || self.slot == slot
    }
}

struct ActiveCall {
    mode: String,
    freq_hz: f64,
    frame: Option<DvFrame>,
    /// Whether voice of this call was heard here, rather than only a header naming its talker.
    voiced: bool,
    started_at: jiff::Timestamp,
    heard_at: jiff::Timestamp,
    last_activity: Instant,
    quiet_frames: usize,
    audio: CallAudio,
    audio_error: Option<String>,
}

impl ActiveCall {
    fn new(
        mode: String,
        freq_hz: f64,
        frame: Option<DvFrame>,
        started_at: jiff::Timestamp,
        taps: &[f32],
    ) -> Self {
        Self {
            mode,
            freq_hz,
            frame,
            voiced: false,
            started_at,
            heard_at: started_at,
            last_activity: Instant::now(),
            quiet_frames: 0,
            audio: CallAudio::new(taps),
            audio_error: None,
        }
    }

    fn continued(&self, taps: &[f32]) -> Self {
        Self {
            voiced: self.voiced,
            ..Self::new(
                self.mode.clone(),
                self.freq_hz,
                self.frame.clone(),
                jiff::Timestamp::now(),
                taps,
            )
        }
    }

    /// Whether this channel only heard the call announced. A trunked system tells every channel
    /// who is talking and where, so a header alone is news of a call, not a call of one's own:
    /// voice heard here, or audio, makes it this channel's.
    fn announced_only(&self) -> bool {
        self.frame.is_some() && !self.voiced && !self.encrypted() && self.audio.samples.is_empty()
    }

    fn encrypted(&self) -> bool {
        self.frame
            .as_ref()
            .is_some_and(|frame| frame.encrypted == Some(true))
    }

    fn heard(&mut self) {
        self.heard_at = jiff::Timestamp::now();
        self.last_activity = Instant::now();
    }

    fn into_new_call(self, key: &CallKey) -> (NewCall, Option<axum::body::Bytes>) {
        let keeps = key.keep_audio && !self.encrypted();
        let covered = keeps && self.audio.covered >= COVERED_FRAMES;
        let spoke = self.audio.samples.iter().any(|&sample| sample != 0);
        let audio = (keeps && !self.audio.samples.is_empty() && (spoke || !covered))
            .then(|| wav(&self.audio.samples));
        let voice_ms = audio.as_ref().and_then(|_| voice_in(&self.audio.samples));
        let duration_ms = self
            .heard_at
            .duration_since(self.started_at)
            .as_millis()
            .max(0) as u64;
        let call = NewCall {
            node: key.node.clone(),
            started_at: format!("{:.9}", self.started_at),
            ended_at: format!("{:.9}", self.heard_at),
            duration_ms,
            device_set: key.device_set,
            channel: key.channel,
            freq_hz: self.freq_hz,
            mode: self.mode,
            frame: self.frame,
            audio_error: self
                .audio_error
                .or_else(|| covered.then(|| COVERED.to_owned())),
            talkgroup_name: None,
            source_name: None,
            destination_name: None,
            voice_ms,
        };
        (call, audio)
    }
}

/// How much speech a kept clip carries. A clip nobody could measure carries no answer, so the
/// call goes out unjudged rather than as one of no voice at all.
fn voice_in(samples: &[i16]) -> Option<u64> {
    let pcm: Vec<f32> = samples
        .iter()
        .map(|&sample| f32::from(sample) / 32_768.0)
        .collect();
    match voice_time::voice_ms(&pcm, STORED_RATE_HZ) {
        Ok(spoken) => Some(spoken),
        Err(error) => {
            tracing::warn!(%error, "a clip went unmeasured for speech");
            None
        }
    }
}

struct CallAudio {
    decimator: RealDecimator,
    scratch: Vec<f32>,
    samples: Vec<i16>,
    /// Frames that carried the other timeslot's voice.
    covered: usize,
}

impl CallAudio {
    fn new(taps: &[f32]) -> Self {
        Self {
            decimator: RealDecimator::new(taps, DECIMATION),
            scratch: Vec::new(),
            samples: Vec::new(),
            covered: 0,
        }
    }

    fn push_block(&mut self, block: &PcmBlock) {
        match &block.payload {
            PcmPayload::Samples(samples) => self.push_samples(block.channels, samples),
            PcmPayload::Silence(frames) => self.push_silence(*frames),
        }
    }

    /// Keeps the call's clock running over a block that is another timeslot's.
    fn push_covered(&mut self, block: &PcmBlock) {
        match &block.payload {
            PcmPayload::Samples(samples) => {
                let frames = samples.len() / usize::from(block.channels.max(1));
                self.covered += frames;
                self.push_silence(frames);
            }
            PcmPayload::Silence(frames) => self.push_silence(*frames),
        }
    }

    fn push_samples(&mut self, channels: u8, samples: &[f32]) {
        let channels = usize::from(channels.max(1));
        if channels == 1 {
            self.push(samples);
        } else {
            let mono: Vec<f32> = samples.iter().step_by(channels).copied().collect();
            self.push(&mono);
        }
    }

    fn push_silence(&mut self, frames: usize) {
        if frames > 0 {
            self.push(&vec![0.0; frames]);
        }
    }

    fn push(&mut self, input: &[f32]) {
        self.scratch.clear();
        self.decimator.process(input, &mut self.scratch);
        let room = MAX_CALL_SAMPLES.saturating_sub(self.samples.len());
        self.samples.extend(
            self.scratch
                .iter()
                .take(room)
                .map(|sample| (sample.clamp(-1.0, 1.0) * 32_767.0) as i16),
        );
    }

    fn full(&self) -> bool {
        self.samples.len() >= MAX_CALL_SAMPLES
    }
}

pub(super) struct Tracker {
    calls: Arc<Calls>,
    engine: Weak<Engine>,
    taps: Vec<f32>,
    bindings: Bindings,
    names: CallNames,
    tunings: HashMap<(u32, u32), f64>,
    active: HashMap<CallKey, ActiveCall>,
}

impl Tracker {
    pub(super) fn new(calls: Arc<Calls>, engine: Weak<Engine>) -> Self {
        Self {
            calls,
            engine,
            taps: design_lowpass(ANTIALIAS_TAPS, 0.5 / DECIMATION as f64),
            bindings: HashMap::new(),
            names: HashMap::new(),
            tunings: HashMap::new(),
            active: HashMap::new(),
        }
    }

    /// Where the audio of every bound channel is taken from: through the Audio FX chain of the
    /// node that keeps the clip, while that chain is on, so a kept clip carries what the
    /// operator hears.
    pub(super) fn sources(&self) -> HashSet<AudioRoute> {
        self.bindings
            .values()
            .flatten()
            .filter(|binding| hears_audio(binding))
            .map(route_of)
            .collect()
    }

    /// The nodes a route's audio reaches: those on its channel whose clips pass the same chain.
    fn served(&self, source: (u32, u32), fx: Option<&str>) -> HashSet<String> {
        self.bindings
            .get(&source)
            .into_iter()
            .flatten()
            .filter(|binding| binding.fx.as_deref() == fx)
            .map(|binding| binding.node.clone())
            .collect()
    }

    /// Whether a call is open.
    pub(super) fn open(&self) -> bool {
        !self.active.is_empty()
    }

    pub(super) fn rename(&mut self, names: CallNames) {
        self.names = names;
    }

    /// The name the call's trunk node gives one of its radios, picked from the call's frame.
    fn named_party(
        &self,
        call: &NewCall,
        party: impl Fn(&DvFrame) -> Option<u32>,
    ) -> Option<String> {
        self.radio_name(&call.node, party(call.frame.as_ref()?)?)
    }

    /// The name the call's trunk node gives the talkgroup it went to.
    fn talkgroup_name(&self, call: &NewCall) -> Option<String> {
        let frame = call.frame.as_ref()?;
        if frame.group_call == Some(false) {
            return None;
        }
        let talkgroup = frame.destination?;
        Some(
            self.names
                .get(&call.node)?
                .talkgroups
                .name_of(talkgroup)?
                .to_owned(),
        )
    }

    /// The name the call's trunk node gives a radio that was heard on it.
    fn radio_name(&self, node: &str, radio: u32) -> Option<String> {
        let names = &self.names.get(node)?.radios;
        Some(sdrmm_wire::trunk::name_of_radio(names, radio)?.to_owned())
    }

    pub(super) fn rebind(&mut self, bindings: Bindings) {
        self.bindings = bindings;
        let unbound: Vec<CallKey> = self
            .active
            .keys()
            .filter(|key| {
                !self
                    .bindings
                    .get(&(key.device_set, key.channel))
                    .is_some_and(|bound| bound.iter().any(|binding| binding.node == key.node))
            })
            .cloned()
            .collect();
        for key in unbound {
            self.finish(&key);
        }
    }

    /// Ends every open call on a channel that moved. A call is one frequency, and a scanner goes
    /// from one busy frequency straight to the next without the squelch closing between them.
    pub(super) fn follow_tuning(&mut self, live: &StateSnapshot) {
        let tuned: HashMap<(u32, u32), f64> = live
            .device_sets
            .iter()
            .flat_map(|set| {
                set.channels
                    .iter()
                    .map(move |info| ((set.id, info.id), info.settings.frequency_hz))
            })
            .filter(|(source, _)| self.bindings.contains_key(source))
            .collect();
        let moved: Vec<CallKey> = self
            .active
            .keys()
            .filter(|key| {
                let source = (key.device_set, key.channel);
                matches!(
                    (self.tunings.get(&source), tuned.get(&source)),
                    (Some(before), Some(now)) if before != now
                )
            })
            .cloned()
            .collect();
        self.tunings = tuned;
        for key in moved {
            self.finish(&key);
        }
    }

    pub(super) fn record(&mut self, record: &DecodedRecord) {
        let Some(frame) = record.event.read::<DvFrame>() else {
            return;
        };
        let frame = &frame;
        let Some(origin) = &record.origin else {
            return;
        };
        let Some(bound) = self.bindings.get(&(record.device_set, record.channel)) else {
            return;
        };
        let keys: Vec<CallKey> = bound
            .iter()
            .filter(|binding| binding.gate == CallGate::Frames && binding.node == origin.node)
            .map(|binding| CallKey::of(binding, frame.slot))
            .collect();
        let named = self.named_by_grant(&keys, &origin.node, record, frame);
        let frame = named.as_ref().unwrap_or(frame);
        let scrubbed = zeroless(frame);
        let frame = scrubbed.as_ref().unwrap_or(frame);
        for key in keys {
            match frame.kind {
                DvFrameKind::Header | DvFrameKind::Voice
                    if frame.source.is_some() || frame.destination.is_some() =>
                {
                    self.frame(&key, record, frame);
                }
                DvFrameKind::Terminator => self.finish(&key),
                _ => {}
            }
        }
    }

    fn named_by_grant(
        &self,
        keys: &[CallKey],
        node: &str,
        record: &DecodedRecord,
        frame: &DvFrame,
    ) -> Option<DvFrame> {
        let opening = keys.iter().any(|key| !self.active.contains_key(key));
        let speaking = matches!(frame.kind, DvFrameKind::Header | DvFrameKind::Voice);
        let anonymous = frame.source.is_none() && frame.destination.is_none();
        if !(opening && speaking && anonymous) {
            return None;
        }
        let engine = self.engine.upgrade()?;
        granted(&engine.trunk_systems(), node, record, frame)
    }

    fn frame(&mut self, key: &CallKey, record: &DecodedRecord, frame: &DvFrame) {
        if self.repeating(key) {
            self.active.remove(key);
            return;
        }
        if self.active.get(key).is_some_and(|call| {
            call.frame
                .as_ref()
                .is_some_and(|current| !same_call(current, frame))
        }) {
            self.finish(key);
        }
        let taps = &self.taps;
        let call = self.active.entry(key.clone()).or_insert_with(|| {
            ActiveCall::new(
                frame.mode.clone(),
                record.freq_hz,
                Some(frame.clone()),
                record.at.parse().unwrap_or_else(|_| jiff::Timestamp::now()),
                taps,
            )
        });
        if let Some(current) = &mut call.frame {
            merge_frame(current, frame);
        }
        call.voiced |= frame.kind == DvFrameKind::Voice;
        call.heard();
        if call.encrypted() {
            call.audio.samples.clear();
        }
    }

    /// Whether the trunk that owns this channel hears the same call on another of its channels.
    /// The trunk picks which channel carries a repeated call and hushes the rest, so a call
    /// belongs to one channel however many repeaters put it on the air.
    fn repeating(&self, key: &CallKey) -> bool {
        self.engine.upgrade().is_some_and(|engine| {
            engine
                .repeating_channels()
                .contains(&(key.device_set, key.channel))
        })
    }

    pub(super) fn pcm(&mut self, route: &AudioRoute, block: &PcmBlock) {
        let Some(source) = channel_of(route) else {
            return;
        };
        let Some(bound) = self.bindings.get(&source) else {
            return;
        };
        let squelched: Vec<CallKey> = bound
            .iter()
            .filter(|binding| binding.fx == route.fx && binding.gate == CallGate::Squelch)
            .map(|binding| CallKey::of(binding, None))
            .collect();
        let framed: HashSet<String> = bound
            .iter()
            .filter(|binding| binding.fx == route.fx && binding.gate == CallGate::Frames)
            .map(|binding| binding.node.clone())
            .collect();
        for key in &squelched {
            self.squelched_pcm(key, block);
        }
        if !framed.is_empty() {
            self.framed_pcm(source, &framed, block);
        }
    }

    fn framed_pcm(&mut self, source: (u32, u32), nodes: &HashSet<String>, block: &PcmBlock) {
        let (device_set, channel) = source;
        let mut full = Vec::new();
        for (key, call) in &mut self.active {
            if !key.on(device_set, channel) || !nodes.contains(&key.node) || call.frame.is_none() {
                continue;
            }
            let hears = key.hears(block.slot);
            if hears {
                call.last_activity = Instant::now();
            }
            if call.encrypted() {
                continue;
            }
            if hears {
                call.audio.push_block(block);
            } else {
                call.audio.push_covered(block);
            }
            if call.audio.full() {
                full.push(key.clone());
            }
        }
        for key in full {
            self.roll_over(&key);
        }
    }

    fn squelched_pcm(&mut self, key: &CallKey, block: &PcmBlock) {
        match &block.payload {
            PcmPayload::Samples(samples) => {
                if !self.active.contains_key(key) {
                    let Some((mode, freq_hz)) = self.tuning(key.device_set, key.channel) else {
                        return;
                    };
                    let call =
                        ActiveCall::new(mode, freq_hz, None, jiff::Timestamp::now(), &self.taps);
                    self.active.insert(key.clone(), call);
                }
                let Some(call) = self.active.get_mut(key) else {
                    return;
                };
                call.audio
                    .push_silence(std::mem::take(&mut call.quiet_frames));
                call.audio.push_samples(block.channels, samples);
                call.heard();
                if call.audio.full() {
                    self.roll_over(key);
                }
            }
            PcmPayload::Silence(frames) => {
                let Some(call) = self.active.get_mut(key) else {
                    return;
                };
                call.last_activity = Instant::now();
                call.quiet_frames += frames;
                if call.quiet_frames >= SQUELCH_HOLD_FRAMES {
                    self.finish(key);
                }
            }
        }
    }

    fn tuning(&self, device_set: u32, channel: u32) -> Option<(String, f64)> {
        let engine = self.engine.upgrade()?;
        let snapshot = engine.snapshot();
        let info = snapshot
            .device_sets
            .iter()
            .find(|set| set.id == device_set)?
            .channels
            .iter()
            .find(|info| info.id == channel)?;
        Some((
            info.settings.params.type_id().to_owned(),
            info.settings.frequency_hz,
        ))
    }

    pub(super) fn audio_error(&mut self, route: &AudioRoute, error: &str) {
        let Some(source) = channel_of(route) else {
            return;
        };
        let served = self.served(source, route.fx.as_deref());
        for (key, call) in &mut self.active {
            if key.on(source.0, source.1) && served.contains(&key.node) {
                call.audio_error.get_or_insert_with(|| error.to_owned());
            }
        }
    }

    pub(super) fn lost(&mut self, error: &str) {
        for call in self.active.values_mut() {
            call.audio_error.get_or_insert_with(|| error.to_owned());
        }
    }

    pub(super) fn expire_idle(&mut self) {
        let idle: Vec<CallKey> = self
            .active
            .iter()
            .filter(|(_, call)| call.last_activity.elapsed() >= IDLE_TIMEOUT)
            .map(|(key, _)| key.clone())
            .collect();
        for key in idle {
            self.finish(&key);
        }
    }

    pub(super) fn finish_all(&mut self) {
        let keys: Vec<CallKey> = self.active.keys().cloned().collect();
        for key in keys {
            self.finish(&key);
        }
    }

    fn roll_over(&mut self, key: &CallKey) {
        let Some(call) = self.active.get(key) else {
            return;
        };
        let next = call.continued(&self.taps);
        self.finish(key);
        self.active.insert(key.clone(), next);
    }

    fn finish(&mut self, key: &CallKey) {
        let Some(call) = self.active.remove(key) else {
            return;
        };
        if call.announced_only() || self.repeating(key) {
            return;
        }
        let Some(engine) = self.engine.upgrade() else {
            return;
        };
        let (mut new, audio) = call.into_new_call(key);
        new.talkgroup_name = self.talkgroup_name(&new);
        new.source_name = self.named_party(&new, |frame| frame.source);
        new.destination_name = self.named_party(&new, |frame| {
            frame
                .destination
                .filter(|_| frame.group_call == Some(false))
        });
        let (call, _) = self.calls.push(new, audio, RETENTION);
        engine.publish_decoded(DecodedRecord {
            origin: Some(EventOrigin {
                node: call.node.clone(),
                transmission: 0,
            }),
            sinks: Vec::new(),
            callsign: None,
            device_set: key.device_set,
            channel: key.channel,
            at: call.ended_at.clone(),
            freq_hz: call.freq_hz,
            event: DecoderEvent::of(&call),
            view: None,
        });
    }

    #[cfg(test)]
    fn active(&self) -> usize {
        self.active.len()
    }
}

/// The frame without its null ids, where it carries one. Radio zero is no radio: a frame that
/// arrives before its link control decoded names nobody, rather than naming a radio of its own.
fn zeroless(frame: &DvFrame) -> Option<DvFrame> {
    (frame.source == Some(0) || frame.destination == Some(0)).then(|| DvFrame {
        source: frame.source.filter(|&id| id != 0),
        destination: frame.destination.filter(|&id| id != 0),
        ..frame.clone()
    })
}

/// The channel a route takes its audio from, where it takes it from one.
fn channel_of(route: &AudioRoute) -> Option<(u32, u32)> {
    match route.from {
        AudioFrom::Channel {
            device_set,
            channel,
        } => Some((device_set, channel)),
        AudioFrom::Voice { .. } => None,
    }
}

fn route_of(binding: &CallBinding) -> AudioRoute {
    AudioRoute {
        from: AudioFrom::Channel {
            device_set: binding.device_set,
            channel: binding.channel,
        },
        fx: binding.fx.clone(),
    }
}

fn hears_audio(binding: &CallBinding) -> bool {
    binding.keep_audio || binding.gate == CallGate::Squelch
}

fn same_call(current: &DvFrame, incoming: &DvFrame) -> bool {
    fn agrees<T: PartialEq>(current: Option<T>, incoming: Option<T>) -> bool {
        match (current, incoming) {
            (Some(current), Some(incoming)) => current == incoming,
            _ => true,
        }
    }
    agrees(current.slot, incoming.slot)
        && agrees(current.source, incoming.source)
        && agrees(current.destination, incoming.destination)
}

fn merge_frame(current: &mut DvFrame, incoming: &DvFrame) {
    current.slot = incoming.slot.or(current.slot);
    current.color_code = incoming.color_code.or(current.color_code);
    current.source = incoming.source.or(current.source);
    current.destination = incoming.destination.or(current.destination);
    current.group_call = incoming.group_call.or(current.group_call);
    current.encrypted = incoming.encrypted.or(current.encrypted);
    current.emergency = incoming.emergency.or(current.emergency);
    current.algorithm_id = incoming.algorithm_id.or(current.algorithm_id);
    current.key_id = incoming.key_id.or(current.key_id);
    if incoming.talker_alias.is_some() {
        current.talker_alias.clone_from(&incoming.talker_alias);
    }
}

/// `frame` named after the call the trunk granted its traffic channel to, when the frame
/// carries no identity of its own: a late entry whose link control never decoded.
pub(super) fn granted(
    systems: &[TrunkSystemStatus],
    node: &str,
    record: &DecodedRecord,
    frame: &DvFrame,
) -> Option<DvFrame> {
    if frame.source.is_some() || frame.destination.is_some() {
        return None;
    }
    let follower = systems
        .iter()
        .find(|system| system.node == node)?
        .followers
        .iter()
        .find(|follower| {
            follower.device_set == record.device_set
                && follower.channel == record.channel
                && frame.slot.is_none_or(|slot| Some(slot) == follower.slot)
        })?;
    Some(DvFrame {
        slot: frame.slot.or(follower.slot),
        destination: Some(follower.destination?),
        source: follower.source,
        group_call: follower.group_call.or(frame.group_call),
        ..frame.clone()
    })
}

#[cfg(test)]
mod tests;
