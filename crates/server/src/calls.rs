use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant, SystemTime},
};

use axum::body::Bytes;
use sdrmm_engine::{Engine, PcmBlock};
use sdrmm_wire::{
    AudioRoute, DvFrame, EventAudio, ProblemSource, ServerEvent, StateScope, VoiceCall,
};
use tokio::{
    sync::{broadcast::error::RecvError, mpsc, watch},
    time::{MissedTickBehavior, interval},
};

use crate::{
    problems::ProblemBoard,
    resolved::Resolved,
    supervise::{self, Owned},
};

mod bindings;
mod tracker;

pub(crate) use bindings::CallBinding;

use tracker::Tracker;

const RETENTION: Duration = Duration::from_hours(24);

const RECONCILE_INTERVAL: Duration = Duration::from_secs(1);

const STORED_RATE_HZ: u32 = 8_000;
const DECIMATION: usize = 48_000 / STORED_RATE_HZ as usize;

const MAX_CALL_SECONDS: usize = 600;
const MAX_CALL_SAMPLES: usize = STORED_RATE_HZ as usize * MAX_CALL_SECONDS;
const MAX_STORED_CALLS: usize = 10_000;

const MAX_STORED_AUDIO_BYTES: usize = 64 * 1024 * 1024;

/// Where a clip lies under the recordings directory.
const CLIPS_DIR: &str = "calls";

/// The most disk the kept clips may take before the oldest give way.
const MAX_CLIP_BYTES: u64 = 512 * 1024 * 1024;

/// Where the clips of the calls a server hears are kept.
pub(crate) fn clips_dir(recordings_dir: &Path) -> PathBuf {
    recordings_dir.join(CLIPS_DIR)
}

#[derive(Default)]
pub(crate) struct Calls {
    inner: Mutex<StoredCalls>,
    dir: Option<PathBuf>,
}

#[derive(Default)]
struct StoredCalls {
    next_id: u64,
    calls: VecDeque<StoredCall>,
    audio_bytes: usize,
    clips: VecDeque<(u64, Bytes, Instant)>,
    kept: VecDeque<Kept>,
    kept_bytes: u64,
}

/// A clip lying in the clips directory.
struct Kept {
    id: u64,
    bytes: u64,
    at: SystemTime,
}

struct StoredCall {
    call: VoiceCall,
    audio: Option<Bytes>,
    expires: Instant,
}

pub(crate) struct NewCall {
    pub node: String,
    pub started_at: String,
    pub ended_at: String,
    pub duration_ms: u64,
    pub device_set: u32,
    pub channel: u32,
    pub freq_hz: f64,
    pub mode: String,
    pub frame: Option<DvFrame>,
    pub audio_error: Option<String>,
    pub talkgroup_name: Option<String>,
    pub source_name: Option<String>,
    pub destination_name: Option<String>,
    pub voice_ms: Option<u64>,
}

impl Calls {
    /// Keeps each clip in `dir`, so a call stays playable after the server that heard it ends.
    /// Ids carry on above the clips already lying there, so a link the log wrote before still
    /// points at the call that made it.
    pub(crate) fn keeping(dir: Option<PathBuf>) -> Self {
        let Some(dir) = dir else {
            return Self::default();
        };
        let kept = kept_clips(&dir);
        let calls = Self {
            inner: Mutex::default(),
            dir: Some(dir),
        };
        let mut inner = calls.lock();
        inner.next_id = kept.iter().map(|clip| clip.id).max().unwrap_or(0);
        inner.kept_bytes = kept.iter().map(|clip| clip.bytes).sum();
        inner.kept = kept.into();
        drop(inner);
        calls
    }

    #[cfg(test)]
    pub(crate) fn list(&self) -> Vec<VoiceCall> {
        let mut inner = self.lock();
        prune(&mut inner);
        inner.calls.iter().rev().map(|it| it.call.clone()).collect()
    }

    pub(crate) fn audio(&self, id: u64) -> Option<Bytes> {
        let mut inner = self.lock();
        prune(&mut inner);
        let held = inner
            .calls
            .iter()
            .find(|item| item.call.id == id)
            .and_then(|item| item.audio.clone())
            .or_else(|| {
                inner
                    .clips
                    .iter()
                    .find(|(key, _, _)| *key == id)
                    .map(|(_, bytes, _)| bytes.clone())
            });
        drop(inner);
        held.or_else(|| self.kept_clip(id))
    }

    /// Lays a clip down beside the recordings. It is in memory either way, so a directory that
    /// cannot be written costs the clip no more than the life of this server.
    fn keep_clip(&self, id: u64, audio: &Bytes) {
        let Some(dir) = &self.dir else {
            return;
        };
        let path = dir.join(format!("{id}.wav"));
        if let Err(e) = std::fs::create_dir_all(dir).and_then(|()| std::fs::write(&path, audio)) {
            tracing::warn!(path = %path.display(), %e, "a call clip stayed in memory only");
            return;
        }
        let bytes = audio.len() as u64;
        let mut inner = self.lock();
        inner.kept_bytes += bytes;
        inner.kept.push_back(Kept {
            id,
            bytes,
            at: SystemTime::now(),
        });
        let due = clips_due(&mut inner);
        drop(inner);
        self.drop_clips(&due);
    }

    /// The clip kept for this call, where one outlived the server that heard it.
    fn kept_clip(&self, id: u64) -> Option<Bytes> {
        let dir = self.dir.as_ref()?;
        std::fs::read(dir.join(format!("{id}.wav")))
            .ok()
            .map(Bytes::from)
    }

    fn drop_clips(&self, ids: &[u64]) {
        let Some(dir) = &self.dir else {
            return;
        };
        for id in ids {
            let path = dir.join(format!("{id}.wav"));
            if let Err(e) = std::fs::remove_file(&path) {
                tracing::warn!(path = %path.display(), %e, "a clip past its day stayed on disk");
            }
        }
    }

    pub(crate) fn store_clip(&self, samples: &[i16]) -> (EventAudio, bool) {
        let mut inner = self.lock();
        prune(&mut inner);
        inner.next_id += 1;
        let id = inner.next_id;
        let audio = wav(samples);
        inner.audio_bytes += audio.len();
        inner
            .clips
            .push_back((id, audio.clone(), Instant::now() + RETENTION));
        let evicted = evict_audio(&mut inner);
        drop(inner);
        self.keep_clip(id, &audio);
        (
            EventAudio {
                url: crate::rest::call_audio_path(id),
                media_type: "audio/wav".to_owned(),
            },
            evicted,
        )
    }

    pub(crate) fn event_audio(&self, audio: &EventAudio) -> Option<Bytes> {
        let id = audio
            .url
            .strip_prefix("/api/calls/")?
            .strip_suffix("/audio")?
            .parse()
            .ok()?;
        self.audio(id)
    }

    fn expire(&self) {
        let mut inner = self.lock();
        prune(&mut inner);
        let due = clips_due(&mut inner);
        drop(inner);
        self.drop_clips(&due);
    }

    fn push(&self, new: NewCall, audio: Option<Bytes>, retention: Duration) -> (VoiceCall, bool) {
        let mut inner = self.lock();
        prune(&mut inner);
        inner.next_id += 1;
        let frame = new.frame.unwrap_or_default();
        let call = VoiceCall {
            id: inner.next_id,
            node: new.node,
            started_at: new.started_at,
            ended_at: new.ended_at,
            duration_ms: new.duration_ms,
            device_set: new.device_set,
            channel: new.channel,
            freq_hz: new.freq_hz,
            mode: new.mode,
            slot: frame.slot,
            color_code: frame.color_code,
            source: frame.source,
            destination: frame.destination,
            group_call: frame.group_call,
            encrypted: frame.encrypted == Some(true),
            emergency: frame.emergency == Some(true),
            audio: audio.as_ref().map(|_| EventAudio {
                url: crate::rest::call_audio_path(inner.next_id),
                media_type: "audio/wav".to_owned(),
            }),
            audio_error: new.audio_error,
            talker_alias: frame.talker_alias,
            talkgroup_name: new.talkgroup_name,
            source_name: new.source_name,
            destination_name: new.destination_name,
            key_id: frame.key_id,
            transcript: None,
            voice_ms: new.voice_ms,
        };
        inner.audio_bytes += audio.as_ref().map_or(0, Bytes::len);
        let clip = audio.clone();
        inner.calls.push_back(StoredCall {
            call: call.clone(),
            audio,
            expires: Instant::now() + retention,
        });
        while inner.calls.len() > MAX_STORED_CALLS {
            let dropped = inner.calls.pop_front();
            inner.audio_bytes -= dropped
                .and_then(|item| item.audio)
                .as_ref()
                .map_or(0, Bytes::len);
        }
        let evicted = evict_audio(&mut inner);
        drop(inner);
        if let Some(audio) = clip {
            self.keep_clip(call.id, &audio);
        }
        (call, evicted)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, StoredCalls> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// The clips already lying in the directory, oldest first.
fn kept_clips(dir: &Path) -> Vec<Kept> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut kept: Vec<Kept> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension()? != "wav" {
                return None;
            }
            let about = entry.metadata().ok()?;
            Some(Kept {
                id: path.file_stem()?.to_str()?.parse().ok()?,
                bytes: about.len(),
                at: about.modified().ok()?,
            })
        })
        .collect();
    kept.sort_unstable_by_key(|clip| clip.id);
    kept
}

/// The clips that have outlived their day or the room set aside for them, oldest first.
fn clips_due(inner: &mut StoredCalls) -> Vec<u64> {
    let cutoff = SystemTime::now().checked_sub(RETENTION);
    let mut due = Vec::new();
    while let Some(oldest) = inner.kept.front() {
        let past = cutoff.is_some_and(|cutoff| oldest.at < cutoff);
        if !past && inner.kept_bytes <= MAX_CLIP_BYTES && inner.kept.len() <= MAX_STORED_CALLS {
            break;
        }
        let Some(gone) = inner.kept.pop_front() else {
            break;
        };
        inner.kept_bytes = inner.kept_bytes.saturating_sub(gone.bytes);
        due.push(gone.id);
    }
    due
}

fn prune(inner: &mut StoredCalls) {
    let now = Instant::now();
    let mut freed = 0;
    inner.calls.retain(|item| {
        let keep = item.expires > now;
        if !keep {
            freed += item.audio.as_ref().map_or(0, Bytes::len);
        }
        keep
    });
    inner.clips.retain(|(_, audio, expires)| {
        if *expires > now {
            true
        } else {
            freed += audio.len();
            false
        }
    });
    inner.audio_bytes -= freed;
}

fn evict_audio(inner: &mut StoredCalls) -> bool {
    let mut evicted = false;
    for item in &mut inner.calls {
        if inner.audio_bytes <= MAX_STORED_AUDIO_BYTES {
            break;
        }
        let Some(audio) = item.audio.take() else {
            continue;
        };
        inner.audio_bytes -= audio.len();
        item.call.audio = None;
        item.call
            .audio_error
            .get_or_insert_with(|| "audio evicted by the temporary buffer limit".to_owned());
        evicted = true;
    }
    while inner.audio_bytes > MAX_STORED_AUDIO_BYTES || inner.clips.len() > MAX_STORED_CALLS {
        let Some((_, audio, _)) = inner.clips.pop_front() else {
            break;
        };
        inner.audio_bytes -= audio.len();
        evicted = true;
    }
    evicted
}

enum Input {
    Pcm(AudioRoute, Box<PcmBlock>),
    AudioError(AudioRoute, String),
}

pub(crate) struct CallWatch {
    pub(crate) engine: Weak<Engine>,
    pub(crate) calls: Arc<Calls>,
    pub(crate) resolved: watch::Receiver<Arc<Resolved>>,
    pub(crate) problems: Arc<ProblemBoard>,
}

pub(crate) async fn run(watch: CallWatch) {
    let CallWatch {
        engine,
        calls,
        mut resolved,
        problems,
    } = watch;
    let Some(strong) = engine.upgrade() else {
        return;
    };
    let mut decoded = strong.subscribe_decoded();
    let mut events = strong.subscribe_events();
    drop(strong);
    let (input_tx, mut input_rx) = mpsc::channel(1024);
    let mut audio_tasks: HashMap<AudioRoute, Owned<()>> = HashMap::new();
    let mut tracker = Tracker::new(calls.clone(), engine.clone());
    let mut reconcile_tick = ticker(RECONCILE_INTERVAL);
    let mut idle_tick = ticker(Duration::from_millis(200));
    let mut rebind = true;
    loop {
        if rebind {
            rebind = false;
            let Some(strong) = engine.upgrade() else {
                break;
            };
            let current = resolved.borrow().clone();
            let live = strong.snapshot();
            let (bound, missing) = bindings::bindings(&current.patch, &current.graph, &live);
            problems.settle(
                &strong,
                ProblemSource::Calls,
                &missing.into_iter().collect(),
            );
            tracker.rebind(bound);
            tracker.follow_tuning(&live);
            tracker.rename(bindings::call_names(&current.graph));
            reconcile_audio(&strong, &input_tx, &tracker.sources(), &mut audio_tasks);
        }
        tokio::select! {
            received = decoded.recv() => match received {
                Ok(record) => tracker.record(&record),
                Err(RecvError::Lagged(count)) => {
                    tracker.lost(&format!("decoder event stream lost {count} record(s)"));
                }
                Err(RecvError::Closed) => break,
            },
            received = events.recv() => match received {
                Ok(ServerEvent::StateChanged {
                    scope: StateScope::All | StateScope::DeviceSet(_) | StateScope::Workspaces,
                }) => rebind = true,
                Ok(_) => {}
                Err(RecvError::Lagged(_)) => rebind = true,
                Err(RecvError::Closed) => break,
            },
            changed = resolved.changed() => match changed {
                Ok(()) => rebind = true,
                Err(_) => break,
            },
            input = input_rx.recv() => match input {
                Some(Input::Pcm(route, block)) => tracker.pcm(&route, &block),
                Some(Input::AudioError(route, error)) => {
                    tracker.audio_error(&route, &error);
                }
                None => break,
            },
            _ = reconcile_tick.tick() => {
                rebind = true;
                calls.expire();
            }
            _ = idle_tick.tick(), if tracker.open() => tracker.expire_idle(),
        }
    }
    drop(audio_tasks);
    tracker.finish_all();
}

fn ticker(period: Duration) -> tokio::time::Interval {
    let mut ticker = interval(period);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    ticker
}

fn reconcile_audio(
    engine: &Arc<Engine>,
    input_tx: &mpsc::Sender<Input>,
    wanted: &HashSet<AudioRoute>,
    tasks: &mut HashMap<AudioRoute, Owned<()>>,
) {
    tasks.retain(|route, _| wanted.contains(route));
    for route in wanted {
        if tasks.contains_key(route) {
            continue;
        }
        match engine.subscribe_route_pcm(route) {
            Ok(receiver) => {
                tasks.insert(
                    route.clone(),
                    spawn_audio(route.clone(), receiver, input_tx.clone()),
                );
            }
            Err(error) => {
                let _ = input_tx.try_send(Input::AudioError(route.clone(), error.to_string()));
            }
        }
    }
}

fn spawn_audio(
    route: AudioRoute,
    mut receiver: tokio::sync::broadcast::Receiver<PcmBlock>,
    input: mpsc::Sender<Input>,
) -> Owned<()> {
    supervise::spawn("call audio", async move {
        loop {
            let message = match receiver.recv().await {
                Ok(block) => Input::Pcm(route.clone(), Box::new(block)),
                Err(RecvError::Lagged(count)) => {
                    Input::AudioError(route.clone(), format!("audio stream lost {count} block(s)"))
                }
                Err(RecvError::Closed) => return,
            };
            if input.send(message).await.is_err() {
                return;
            }
        }
    })
}

fn wav(samples: &[i16]) -> Bytes {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&STORED_RATE_HZ.to_le_bytes());
    out.extend_from_slice(&(STORED_RATE_HZ * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    Bytes::from(out)
}

#[cfg(test)]
mod tests;
