//! Transcriber nodes: each call or transmission they hear goes on with what was said in it.

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        mpsc::{self, Receiver, SyncSender, TrySendError},
    },
    time::Instant,
};

use axum::body::Bytes;
use sdrmm_device::schedule::{self, Latency};
use sdrmm_dsp::audio::{downmix::mono_mix, speech::to_model_rate};
use sdrmm_engine::Engine;
use sdrmm_wire::{
    DecodedRecord, EventOrigin, NodeBody, PatchGraph, ServerEvent, SpeechModel, TranscriberParams,
    TranscriberStatus,
};
use serde_json::Value;
use tokio::sync::{
    broadcast::{self, error::RecvError},
    watch,
};

use crate::{
    AppState, calls::Calls, decoded::Decoded, resolved::Resolved, speech_models::SpeechModels,
    supervise::Restart,
};

/// Clips waiting for the model; past this a clip goes on without its text and counts as dropped.
const QUEUE: usize = 32;
const MAX_THREADS: usize = 8;

struct Job {
    node: String,
    settings: TranscriberParams,
    record: DecodedRecord,
    clip: Option<Bytes>,
}

#[derive(Default)]
pub(crate) struct TranscriberHub {
    statuses: Mutex<HashMap<String, TranscriberStatus>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn announce(engine: &Engine, status: &TranscriberStatus) {
    engine.emit_event(ServerEvent::TranscriberUpdate {
        status: Box::new(status.clone()),
    });
}

impl TranscriberHub {
    pub(crate) fn snapshot(&self) -> Vec<ServerEvent> {
        locked(&self.statuses)
            .values()
            .map(|status| ServerEvent::TranscriberUpdate {
                status: Box::new(status.clone()),
            })
            .collect()
    }

    /// The transcriber nodes in `graph` and the settings each runs.
    fn follow(&self, engine: &Engine, graph: &PatchGraph) -> HashMap<String, TranscriberParams> {
        let nodes: HashMap<String, TranscriberParams> = graph
            .nodes
            .iter()
            .filter_map(|node| match &node.body {
                NodeBody::Transcriber(body) => Some((node.id.clone(), body.settings.clone())),
                _ => None,
            })
            .collect();
        let mut statuses = locked(&self.statuses);
        statuses.retain(|node, _| nodes.contains_key(node));
        for (node, settings) in &nodes {
            let status = statuses
                .entry(node.clone())
                .or_insert_with(|| TranscriberStatus {
                    node: node.clone(),
                    ..TranscriberStatus::default()
                });
            if status.readouts.is_empty()
                || status.model != settings.model
                || status.language != settings.language
            {
                status.model = settings.model;
                status.language = settings.language;
                *status = status.clone().with_readouts();
                announce(engine, status);
            }
        }
        nodes
    }

    /// The models the transcriber nodes name now.
    fn models(&self) -> HashSet<SpeechModel> {
        locked(&self.statuses)
            .values()
            .map(|status| status.model)
            .collect()
    }

    fn update(&self, engine: &Engine, node: &str, change: impl FnOnce(&mut TranscriberStatus)) {
        let mut statuses = locked(&self.statuses);
        if let Some(status) = statuses.get_mut(node) {
            change(status);
            *status = status.clone().with_readouts();
            announce(engine, status);
        }
    }
}

pub(crate) fn start(state: &AppState) {
    let (jobs, queue) = mpsc::sync_channel(QUEUE);
    let worker = Worker {
        engine: state.engine.clone(),
        hub: state.transcribers.clone(),
        models: state.speech.clone(),
    };
    let started = state
        .supervisor
        .thread("transcriber", Restart::OnPanic, move || worker.run(&queue));
    if let Err(error) = started {
        tracing::error!(%error, "transcriber thread did not start");
        return;
    }
    let fed = state.clone();
    state
        .supervisor
        .keep("transcriber feed", Restart::OnPanic, move || {
            let feed = Feed {
                engine: fed.engine.clone(),
                hub: fed.transcribers.clone(),
                models: fed.speech.clone(),
                calls: fed.calls.clone(),
                jobs: jobs.clone(),
                nodes: HashMap::new(),
            };
            feed.run(fed.decoded.subscribe(), fed.resolved.subscribe())
        });
}

struct Feed {
    engine: Arc<Engine>,
    hub: Arc<TranscriberHub>,
    models: Arc<SpeechModels>,
    calls: Arc<Calls>,
    jobs: SyncSender<Job>,
    nodes: HashMap<String, TranscriberParams>,
}

impl Feed {
    async fn run(
        mut self,
        mut records: broadcast::Receiver<Decoded>,
        mut changes: watch::Receiver<Arc<Resolved>>,
    ) {
        self.nodes = self
            .hub
            .follow(&self.engine, &changes.borrow_and_update().graph);
        loop {
            tokio::select! {
                changed = changes.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let resolved = changes.borrow_and_update().clone();
                    self.nodes = self.hub.follow(&self.engine, &resolved.graph);
                    self.models.keep_only(&self.hub.models());
                }
                record = records.recv() => match record {
                    Ok(Decoded::Record(routed)) => self.hear(&routed.record),
                    Ok(Decoded::Lost(_)) => {}
                    Err(RecvError::Lagged(count)) => {
                        tracing::warn!(count, "transcribers fell behind the decoded events");
                    }
                    Ok(Decoded::End) | Err(RecvError::Closed) => break,
                },
            }
        }
    }

    fn hear(&self, record: &DecodedRecord) {
        for sink in &record.sinks {
            let Some(settings) = self.nodes.get(sink) else {
                continue;
            };
            let clip = record
                .view
                .as_ref()
                .map_or_else(|| record.event.present().clip, |view| view.clip.clone())
                .and_then(|audio| self.calls.event_audio(&audio));
            let job = Job {
                node: sink.clone(),
                settings: settings.clone(),
                record: record.clone(),
                clip,
            };
            self.hub
                .update(&self.engine, sink, |status| status.queued += 1);
            match self.jobs.try_send(job) {
                Ok(()) => {}
                Err(TrySendError::Full(job) | TrySendError::Disconnected(job)) => {
                    self.hub.update(&self.engine, sink, |status| {
                        status.queued = status.queued.saturating_sub(1);
                        status.dropped += 1;
                    });
                    self.engine
                        .publish_decoded(passed_on(&job.node, job.record));
                }
            }
        }
    }
}

struct Worker {
    engine: Arc<Engine>,
    hub: Arc<TranscriberHub>,
    models: Arc<SpeechModels>,
}

impl Worker {
    /// Runs below the radio's threads. The shared pool of the matrix work starts from this
    /// thread, so on Linux it runs there too.
    fn run(&self, queue: &Receiver<Job>) {
        schedule::claim(Latency::Background);
        let threads = std::thread::available_parallelism()
            .map_or(1, |cores| cores.get() / 2)
            .clamp(1, MAX_THREADS);
        for job in queue {
            let started = Instant::now();
            let mut record = job.record;
            let outcome = job.clip.as_deref().map(|wav| {
                self.transcribe(&job.settings, wav, threads)
                    .map(|text| with_transcript(&mut record, text))
            });
            let took_ms = started.elapsed().as_millis() as u64;
            self.engine.publish_decoded(passed_on(&job.node, record));
            self.hub.update(&self.engine, &job.node, |status| {
                status.queued = status.queued.saturating_sub(1);
                match outcome {
                    Some(Ok(())) => {
                        status.done += 1;
                        status.took_ms = Some(took_ms);
                        status.error = None;
                    }
                    Some(Err(error)) => status.error = Some(error),
                    None => status.dropped += 1,
                }
            });
            self.models.keep_only(&self.hub.models());
        }
    }

    fn transcribe(
        &self,
        settings: &TranscriberParams,
        wav: &[u8],
        threads: usize,
    ) -> Result<String, String> {
        let recogniser = self.models.load(settings.model)?;
        let language = settings.language.code();
        if let Some(code) = language
            && !recogniser
                .languages()
                .iter()
                .any(|known| known.eq_ignore_ascii_case(code))
        {
            return Err(format!(
                "{} cannot be told a language, it tells {} itself",
                settings.model.label(),
                settings.language.label()
            ));
        }
        let (rate, pcm) = wav_pcm(wav)?;
        let pcm = to_model_rate(&pcm, rate).map_err(|error| error.to_string())?;
        recogniser
            .transcribe_in(&pcm, threads, language)
            .map_err(|error| error.to_string())
    }
}

/// The 16-bit PCM samples (downmixed to mono) and rate of a RIFF WAVE clip.
fn wav_pcm(wav: &[u8]) -> Result<(u32, Vec<f32>), String> {
    if wav.get(..4) != Some(&b"RIFF"[..]) || wav.get(8..12) != Some(&b"WAVE"[..]) {
        return Err("clip is not a WAV".to_owned());
    }
    let mut format = None;
    let mut at = 12;
    while at + 8 <= wav.len() {
        let id = &wav[at..at + 4];
        let len = u32::from_le_bytes(wav[at + 4..at + 8].try_into().unwrap_or([0; 4])) as usize;
        let Some(body) = wav.get(at + 8..at + 8 + len) else {
            return Err("clip WAV is truncated".to_owned());
        };
        if id == b"fmt " {
            let field = |off: usize| {
                body.get(off..off + 2)
                    .map(|b| u16::from_le_bytes([b[0], b[1]]))
            };
            let tag = field(0).ok_or_else(|| "clip is not a WAV".to_owned())?;
            let coding = if tag == 0xFFFE { field(24) } else { Some(tag) };
            if coding != Some(1) || field(14) != Some(16) {
                return Err("only 16-bit PCM WAV is supported".to_owned());
            }
            let channels = usize::from(field(2).ok_or_else(|| "clip is not a WAV".to_owned())?);
            let rate = body
                .get(4..8)
                .and_then(|bytes| bytes.try_into().ok())
                .map(u32::from_le_bytes)
                .ok_or_else(|| "clip is not a WAV".to_owned())?;
            if channels == 0 || rate == 0 {
                return Err("clip is not a WAV".to_owned());
            }
            format = Some((channels, rate));
        } else if id == b"data" {
            let (channels, rate) = format.ok_or_else(|| "clip is not a WAV".to_owned())?;
            let interleaved: Vec<f32> = body
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| f32::from(i16::from_le_bytes(*pair)) / 32_768.0)
                .collect();
            let pcm = if channels == 1 {
                interleaved
            } else {
                mono_mix(&interleaved, channels)
            };
            return Ok((rate, pcm));
        }
        at = at.saturating_add(8 + len + (len & 1));
    }
    Err("clip is not a WAV".to_owned())
}

/// Clip events all carry a `transcript`, so the text goes in without knowing the event's type.
fn with_transcript(record: &mut DecodedRecord, text: String) {
    if text.is_empty() {
        return;
    }
    let mut data = record.event.data();
    if let Value::Object(fields) = &mut data {
        fields.insert("transcript".to_owned(), Value::String(text));
        record.event.set_data(&data);
    }
}

fn passed_on(node: &str, record: DecodedRecord) -> DecodedRecord {
    DecodedRecord {
        origin: Some(EventOrigin {
            node: node.to_owned(),
            transmission: record
                .origin
                .as_ref()
                .map_or(0, |origin| origin.transmission),
        }),
        sinks: Vec::new(),
        view: None,
        ..record
    }
}

#[cfg(test)]
mod tests;
