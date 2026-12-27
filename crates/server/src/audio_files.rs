//! Audio file nodes: each plays a file of the audio library onto its wires in real time.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use sdrmm_engine::Engine;
use sdrmm_wire::{
    AudioFileNode, AudioFileStatus, NodeBody, PatchGraph, PlaybackAction, PlaybackRequest,
    PlaybackStatus, ServerEvent, audio_file_valid,
};
use tokio::time::Instant;

use self::deck::{Deck, FRAME};
use crate::{
    AppState, resolved,
    supervise::{Owned, Panicked},
};

mod deck;
pub(crate) mod import;
#[cfg(test)]
mod tests;

const PART: &str = "audio file";
const FRAME_TIME: Duration = Duration::from_millis(20);
/// How often a playing file tells where it is.
const TELL: Duration = Duration::from_secs(1);
/// A stall longer than this is let go rather than caught up.
const MAX_BEHIND: Duration = Duration::from_secs(1);
const NO_FILE: &str = "Pick a file";
const CRASHED: &str = "Playback crashed";

const _: () = assert!(
    FRAME as u128 * 1_000 == sdrmm_decoder::AUDIO_RATE as u128 * FRAME_TIME.as_millis(),
    "a frame must last its time"
);

/// Where a file of the audio library lies, or None when no such file is there.
pub(crate) fn library_file(engine: &Engine, file: &str) -> Option<PathBuf> {
    if !audio_file_valid(file) {
        return None;
    }
    let path = engine.audio_recordings_dir()?.join(file);
    path.is_file().then_some(path)
}

/// One node: the file it has open and, while it plays, the task that plays it.
#[derive(Default)]
struct Session {
    file: Option<String>,
    looping: bool,
    deck: Option<Deck>,
    error: Option<String>,
    task: Option<Owned<()>>,
    generation: u64,
}

impl Session {
    fn load(&mut self, engine: &Engine) {
        self.halt();
        self.deck = None;
        self.error = None;
        let Some(file) = &self.file else {
            return;
        };
        let opened = library_file(engine, file)
            .ok_or_else(|| format!("{file} is not in the library"))
            .and_then(|path| Deck::open(&path).map_err(|error| error.to_string()));
        match opened {
            Ok(deck) => self.deck = Some(deck),
            Err(error) => self.error = Some(error),
        }
    }

    fn halt(&mut self) {
        self.task = None;
        self.generation = self.generation.wrapping_add(1);
        if let Some(deck) = &mut self.deck {
            deck.pause();
        }
    }

    fn fail(&mut self, error: String) {
        self.halt();
        self.error = Some(error);
    }

    fn view(&self, node: &str) -> AudioFileStatus {
        AudioFileStatus {
            node: node.to_owned(),
            playback: self.deck.as_ref().map(Deck::status),
            sample_rate: self.deck.as_ref().map_or(0, Deck::sample_rate),
            error: self.error.clone(),
        }
    }

    fn control(
        &mut self,
        state: &AppState,
        node: &str,
        request: &PlaybackRequest,
    ) -> Result<PlaybackStatus, String> {
        if self.deck.is_none() {
            self.load(&state.engine);
        }
        let Some(deck) = &mut self.deck else {
            return Err(self.error.clone().unwrap_or_else(|| NO_FILE.to_owned()));
        };
        let sought = match request.action {
            PlaybackAction::Play => deck.play(),
            PlaybackAction::Pause => {
                deck.pause();
                Ok(())
            }
            PlaybackAction::Stop => {
                deck.pause();
                deck.seek(0)
            }
            PlaybackAction::Seek => deck.seek(request.position_samples.unwrap_or(0)),
        };
        if let Err(error) = sought {
            self.fail(error.to_string());
            return Err(error.to_string());
        }
        let status = deck.status();
        self.error = None;
        if status.paused {
            self.halt();
        } else if self.task.as_ref().is_none_or(Owned::is_finished) {
            self.start(state, node);
        }
        Ok(status)
    }

    fn start(&mut self, state: &AppState, node: &str) {
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let work = play(state.clone(), node.to_owned(), generation);
        let (app, id) = (state.clone(), node.to_owned());
        let crashed = move |panicked: &Panicked| {
            app.audio_files.fail(&id, generation, panicked.shown());
            tell(&app, &id);
        };
        self.task = Some(state.supervisor.task_once(PART, work, crashed));
    }
}

#[derive(Default)]
pub(crate) struct AudioFileHub {
    sessions: Mutex<HashMap<String, Session>>,
}

impl AudioFileHub {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Session>> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn snapshot(&self) -> Vec<ServerEvent> {
        self.lock()
            .iter()
            .map(|(node, session)| update(session.view(node)))
            .collect()
    }

    fn status(&self, node: &str) -> Option<AudioFileStatus> {
        self.lock().get(node).map(|session| session.view(node))
    }

    /// Works the transport of `node`, or says why it cannot.
    pub(crate) fn act(
        &self,
        state: &AppState,
        node: &str,
        request: &PlaybackRequest,
    ) -> Result<PlaybackStatus, String> {
        let acted = self
            .lock()
            .get_mut(node)
            .ok_or_else(|| format!("{node} is not in the patch"))?
            .control(state, node, request);
        tell(state, node);
        acted
    }

    /// Takes the nodes the patch draws and names those whose status changed. A new file waits at
    /// its start; one that would not open is tried again.
    fn apply(&self, engine: &Engine, graph: &PatchGraph) -> Vec<String> {
        let wanted: HashMap<&str, &AudioFileNode> = graph
            .nodes
            .iter()
            .filter_map(|node| match &node.body {
                NodeBody::AudioFile(file) => Some((node.id.as_str(), file)),
                _ => None,
            })
            .collect();
        let mut sessions = self.lock();
        sessions.retain(|node, _| wanted.contains_key(node.as_str()));
        let mut changed = Vec::new();
        for (node, want) in wanted {
            let fresh = !sessions.contains_key(node);
            let session = sessions.entry(node.to_owned()).or_default();
            session.looping = want.looping;
            if fresh || session.file != want.file || session.error.is_some() {
                session.file.clone_from(&want.file);
                session.load(engine);
                changed.push(node.to_owned());
            }
        }
        changed
    }

    /// The next frame of the playing `node`: None once it paused, ended or moved on.
    fn frame(&self, node: &str, generation: u64) -> Option<Vec<f32>> {
        let mut sessions = self.lock();
        let session = sessions
            .get_mut(node)
            .filter(|session| session.generation == generation)?;
        let looping = session.looping;
        match session.deck.as_mut()?.next(looping) {
            Ok(frame) => frame,
            Err(error) => {
                session.fail(error.to_string());
                None
            }
        }
    }

    fn fail(&self, node: &str, generation: u64, error: String) {
        if let Some(session) = self
            .lock()
            .get_mut(node)
            .filter(|session| session.generation == generation)
        {
            session.fail(error);
        }
    }
}

/// Plays `node` a frame at a time until it pauses, ends or moves on.
async fn play(state: AppState, node: String, generation: u64) {
    let mut due = Instant::now();
    let mut told = due;
    loop {
        let (app, id) = (state.clone(), node.clone());
        let spoken = state
            .supervisor
            .step(PART, move || speak(&app, &id, generation))
            .await;
        match spoken {
            Some(true) => {}
            Some(false) => break,
            None => {
                state
                    .audio_files
                    .fail(&node, generation, CRASHED.to_owned());
                break;
            }
        }
        let now = Instant::now();
        if now.duration_since(told) >= TELL {
            told = now;
            tell(&state, &node);
        }
        due += FRAME_TIME;
        if now.saturating_duration_since(due) > MAX_BEHIND {
            due = now;
        }
        tokio::time::sleep_until(due).await;
    }
    tell(&state, &node);
}

/// Puts the next frame on the node's wires: false once there is none.
fn speak(state: &AppState, node: &str, generation: u64) -> bool {
    let Some(pcm) = state.audio_files.frame(node, generation) else {
        return false;
    };
    crate::encoders::say(state, node, &pcm);
    true
}

fn update(status: AudioFileStatus) -> ServerEvent {
    ServerEvent::AudioFileUpdate {
        status: Box::new(status),
    }
}

fn tell(state: &AppState, node: &str) {
    if let Some(status) = state.audio_files.status(node) {
        state.engine.emit_event(update(status));
    }
}

pub(crate) fn follow(state: &AppState) {
    resolved::track(state, "audio files", |state| {
        let current = state.resolved.current();
        for node in state.audio_files.apply(&state.engine, &current.graph) {
            tell(state, &node);
        }
    });
}
