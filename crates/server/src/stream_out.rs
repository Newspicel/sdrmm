//! Stream out nodes: each encodes the pictures and sound wired into it as an MPEG transport
//! stream, served to players over HTTP or sent to one address over UDP or RTP.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak, mpsc},
    time::{Duration, Instant},
};

use axum::{
    body::{Body, Bytes},
    extract::{Path, State},
    http::header,
    response::{IntoResponse, Response},
};
use sdrmm_engine::{Engine, PcmBlock, VideoPacket};
use sdrmm_wire::{
    AUDIO_PORT, AudioRoute, ChannelAddr, NodeBody, PatchGraph, ResolvedPatch, ServerEvent,
    StreamOutNode, VIDEO_PORT,
};
use tokio::{
    runtime::Handle,
    sync::{
        Notify,
        broadcast::{self, error::RecvError},
    },
};

use crate::{
    AppState,
    resolved::Resolved,
    rest::AppError,
    supervise::{self, Owned, Restart, Supervisor, Thread},
};

mod encode;
mod send;
mod stream;

#[cfg(test)]
mod tests;

use encode::Input;
use stream::Stream;

/// How often a node picks up a channel that started late, and how often its status goes out.
const RECHECK: Duration = Duration::from_secs(1);
/// How long a node whose outlet failed keeps its error before it tries again.
const RETRY: Duration = Duration::from_secs(10);
/// Pictures and sound blocks waiting for the encoder before more are dropped.
const INPUT_QUEUE: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Wanted {
    settings: StreamOutNode,
    video: ChannelAddr,
    audio: Option<AudioRoute>,
}

/// One node's encoder and the wires feeding it.
struct Running {
    wanted: Wanted,
    stream: Arc<Stream>,
    input: mpsc::SyncSender<Input>,
    encoder: Option<Thread>,
    started: Instant,
    video: Option<Owned<()>>,
    audio: Option<Owned<()>>,
}

/// Every running Stream out node, by node id.
#[derive(Default)]
pub(crate) struct StreamHub {
    running: Mutex<HashMap<String, Running>>,
    started: Arc<Notify>,
}

impl StreamHub {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Running>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A new viewer of `node`'s HTTP stream and the stream it counts its drops on, or None when
    /// it serves none.
    fn watch(&self, node: &str) -> Option<(Weak<Stream>, broadcast::Receiver<Bytes>)> {
        self.lock()
            .get(node)
            .filter(|running| !running.wanted.settings.transport.sends())
            .map(|running| (Arc::downgrade(&running.stream), running.stream.watch()))
    }

    fn settle(&self, engine: &Engine, current: &Resolved, runtime: &Plant<'_>, sync_fx: &dyn Fn()) {
        let wanted = wanted(&current.graph, &current.patch);
        let mut running = self.lock();
        running.retain(|node, run| wanted.get(node).is_some_and(|want| *want == run.wanted));
        for (node, want) in wanted {
            let run = running
                .entry(node.clone())
                .or_insert_with(|| Running::start(node, want, runtime.supervisor));
            if run.retry_due() {
                *run = Running::launch(run.stream.clone(), run.wanted.clone(), runtime.supervisor);
            }
            if run.encoding() {
                run.plug(engine, runtime.runtime, sync_fx);
            }
        }
        if !running.is_empty() {
            self.started.notify_one();
        }
    }

    fn report(&self, engine: &Engine) {
        for run in self.lock().values() {
            engine.emit_event(ServerEvent::StreamOutStatus(
                run.stream.status(&run.wanted.settings),
            ));
        }
    }
}

/// Where a node's encoder and wires run.
struct Plant<'a> {
    runtime: &'a Handle,
    supervisor: &'a Supervisor,
}

impl Running {
    fn start(node: String, wanted: Wanted, supervisor: &Supervisor) -> Self {
        Self::launch(Arc::new(Stream::new(node)), wanted, supervisor)
    }

    /// Starts an encoder on `stream`, so a retry keeps the counters and the last error.
    fn launch(stream: Arc<Stream>, wanted: Wanted, supervisor: &Supervisor) -> Self {
        let (input, queue) = mpsc::sync_channel(INPUT_QUEUE);
        let worker = stream.clone();
        let settings = wanted.settings.clone();
        let with_audio = wanted.audio.is_some();
        let crashed = stream.clone();
        let encode = move || encode::run(&queue, &worker, &settings, with_audio);
        let encoder = supervisor.thread_or(
            "stream out encoder",
            Restart::Never,
            encode,
            move |panicked| crashed.fail(panicked.shown()),
        );
        let encoder = encoder
            .inspect_err(|error| stream.fail(format!("Encoder thread: {error}")))
            .ok();
        Self {
            wanted,
            stream,
            input,
            encoder,
            started: Instant::now(),
            video: None,
            audio: None,
        }
    }

    fn encoding(&self) -> bool {
        self.encoder
            .as_ref()
            .is_some_and(|encoder| !encoder.is_finished())
    }

    fn retry_due(&self) -> bool {
        !self.encoding() && self.started.elapsed() >= RETRY
    }

    /// Whether anything takes the stream now: always when it is sent, a viewer when it is served.
    fn watched(&self) -> bool {
        self.wanted.settings.transport.sends() || self.stream.viewers().receiver_count() > 0
    }

    /// Subscribes the wires whose channel runs now and were not subscribed yet. The picture wire
    /// is held only while someone watches, as a channel decodes pictures for whoever holds one.
    fn plug(&mut self, engine: &Engine, runtime: &Handle, sync_fx: &dyn Fn()) {
        if !self.watched() {
            self.video = None;
        } else if self.video.as_ref().is_none_or(Owned::is_finished) {
            let at = self.wanted.video;
            self.video = match engine.subscribe_video(at.device_set, at.channel) {
                Ok(rx) => {
                    let forward = forward_video(rx, self.input.clone(), self.stream.clone());
                    Some(supervise::spawn_on(runtime, "stream out video", forward))
                }
                Err(error) if error.is_not_found() => None,
                Err(error) => {
                    self.stream.fail(error.to_string());
                    None
                }
            };
        }
        let Some(route) = &self.wanted.audio else {
            return;
        };
        if self.audio.as_ref().is_none_or(Owned::is_finished) {
            if route.fx.is_some() {
                sync_fx();
            }
            self.audio = match engine.subscribe_route_pcm(route) {
                Ok(rx) => {
                    let forward = forward_audio(rx, self.input.clone(), self.stream.clone());
                    Some(supervise::spawn_on(runtime, "stream out audio", forward))
                }
                Err(error) if error.is_not_found() => None,
                Err(error) => {
                    self.stream.fail(error.to_string());
                    None
                }
            };
        }
    }
}

async fn forward_video(
    mut rx: broadcast::Receiver<VideoPacket>,
    input: mpsc::SyncSender<Input>,
    stream: Arc<Stream>,
) {
    loop {
        match rx.recv().await {
            Ok(packet) => {
                if !offer(&input, &stream, Input::Picture(packet.picture)) {
                    return;
                }
            }
            Err(RecvError::Lagged(count)) => stream.dropped(count),
            Err(RecvError::Closed) => return,
        }
    }
}

async fn forward_audio(
    mut rx: broadcast::Receiver<PcmBlock>,
    input: mpsc::SyncSender<Input>,
    stream: Arc<Stream>,
) {
    loop {
        match rx.recv().await {
            Ok(block) => {
                if !offer(&input, &stream, Input::Sound(block)) {
                    return;
                }
            }
            Err(RecvError::Lagged(count)) => stream.dropped(count),
            Err(RecvError::Closed) => return,
        }
    }
}

/// Queues `item` for the encoder, counting it as dropped when the encoder is behind. False
/// once the encoder has stopped.
fn offer(input: &mpsc::SyncSender<Input>, stream: &Stream, item: Input) -> bool {
    match input.try_send(item) {
        Ok(()) => true,
        Err(mpsc::TrySendError::Full(_)) => {
            stream.dropped(1);
            true
        }
        Err(mpsc::TrySendError::Disconnected(_)) => false,
    }
}

fn wanted(graph: &PatchGraph, patch: &ResolvedPatch) -> HashMap<String, Wanted> {
    graph
        .nodes
        .iter()
        .filter_map(|node| {
            let NodeBody::StreamOut(settings) = &node.body else {
                return None;
            };
            let video = first_channel(patch, &node.id, VIDEO_PORT)?;
            let audio = patch
                .feeds(&node.id, AUDIO_PORT)
                .iter()
                .find_map(|feed| feed.audio_routes(graph).into_iter().next());
            let want = Wanted {
                settings: settings.clone(),
                video,
                audio,
            };
            Some((node.id.clone(), want))
        })
        .collect()
}

/// The first channel the wires into `port` tap.
fn first_channel(patch: &ResolvedPatch, node: &str, port: &str) -> Option<ChannelAddr> {
    patch
        .feeds(node, port)
        .iter()
        .find_map(|feed| feed.tap.iter().flat_map(sdrmm_wire::Tap::channels).next())
}

pub(crate) fn follow(state: &AppState) {
    let Ok(runtime) = Handle::try_current() else {
        return;
    };
    let handle = runtime.clone();
    crate::resolved::track(state, "stream out", move |state| {
        settle(state, &handle);
    });
    let kept = state.clone();
    let streams = state.streams.clone();
    state.supervisor.every_while(
        "stream out status",
        RECHECK,
        state.streams.started.clone(),
        move || !streams.lock().is_empty(),
        move || {
            settle(&kept, &runtime);
            kept.streams.report(&kept.engine);
        },
    );
}

fn settle(state: &AppState, runtime: &Handle) {
    let current = state.resolved.current();
    let sync_fx = || crate::audio_fx::sync(state);
    let plant = Plant {
        runtime,
        supervisor: &state.supervisor,
    };
    state
        .streams
        .settle(&state.engine, &current, &plant, &sync_fx);
}

#[utoipa::path(
    get, path = "/api/streams/{node}",
    params(("node" = String, Path, description = "Stream out node id")),
    responses(
        (status = 200, description = "The node's live MPEG transport stream", content_type = "video/mp2t"),
        (status = 404, description = "The node serves no stream over HTTP", body = sdrmm_wire::ApiError),
    ),
)]
pub(crate) async fn serve(
    State(state): State<AppState>,
    Path(node): Path<String>,
) -> Result<Response, AppError> {
    let (stream, rx) = state
        .streams
        .watch(&node)
        .ok_or_else(|| AppError::not_found(format!("{node} serves no stream")))?;
    let (plugged, runtime) = (state.clone(), Handle::current());
    state
        .supervisor
        .step("stream out status", move || settle(&plugged, &runtime))
        .await;
    let body = Body::from_stream(viewer_chunks(stream, rx));
    let headers = [
        (header::CONTENT_TYPE, "video/mp2t"),
        (header::CACHE_CONTROL, "no-store"),
    ];
    Ok((headers, body).into_response())
}

/// A viewer's chunks, counting those it fell too far behind to get as dropped. The stream owns
/// the sender, so a viewer that kept it alive would never hear it end.
fn viewer_chunks(
    stream: Weak<Stream>,
    rx: broadcast::Receiver<Bytes>,
) -> impl futures::Stream<Item = Result<Bytes, std::convert::Infallible>> + Send + 'static {
    futures::stream::unfold((stream, rx), |(stream, mut rx)| async move {
        loop {
            match rx.recv().await {
                Ok(bytes) => return Some((Ok::<_, std::convert::Infallible>(bytes), (stream, rx))),
                Err(RecvError::Lagged(count)) => {
                    if let Some(stream) = stream.upgrade() {
                        stream.dropped(count);
                    }
                }
                Err(RecvError::Closed) => return None,
            }
        }
    })
}
