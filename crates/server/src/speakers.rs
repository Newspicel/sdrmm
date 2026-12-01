use std::{
    collections::{HashMap, hash_map::Entry},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use sdrmm_audio_out::Output;
use sdrmm_engine::{Engine, PcmBlock};
use sdrmm_wire::{AUDIO_PORT, AudioRoute, NodeBody, PatchGraph, ProblemSource, ResolvedPatch};
use tokio::{runtime::Handle, sync::broadcast};

use crate::{
    AppState,
    problems::Refusals,
    resolved::{Follower, Part, Resolved, Step},
    supervise::{self, Owned},
};

mod feed;

/// How often a speaker picks up a channel that started late, or a card that came back.
const RECHECK: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, PartialEq)]
struct Wanted {
    device: Option<String>,
    /// Each wire's linear gain.
    routes: HashMap<AudioRoute, f32>,
}

/// One wire feeding the card, with a gain the fader turns while it plays.
struct Wire {
    task: Owned<()>,
    gain: Arc<AtomicU32>,
}

/// A card and the wires that play on it. The wires go first, before the card they feed.
struct Playing {
    wires: HashMap<AudioRoute, Wire>,
    device: Option<String>,
    output: Output,
}

impl Playing {
    fn open(device: Option<String>) -> Result<Self, String> {
        let output = Output::open(device.as_deref()).map_err(|error| error.to_string())?;
        Ok(Self {
            device,
            output,
            wires: HashMap::new(),
        })
    }

    fn unplug(&mut self, keep: impl Fn(&AudioRoute) -> bool) {
        self.wires
            .retain(|route, wire| keep(route) && !wire.task.is_finished());
    }
}

/// Speakers that play on the server's own sound card.
#[derive(Default)]
pub(crate) struct Speakers {
    playing: HashMap<String, Playing>,
}

pub(crate) const FOLLOWER: Follower = Follower::new(
    Part {
        name: "speakers",
        source: ProblemSource::Speaker,
    },
    start,
)
.every(RECHECK);

fn start(_: &AppState) -> Option<Step> {
    let runtime = Handle::try_current().ok()?;
    let speakers = Mutex::new(Speakers::default());
    Some(Arc::new(
        move |state: &AppState, refusals: &mut Refusals| {
            lock(&speakers).reconcile(state, &runtime, refusals);
        },
    ))
}

fn lock(speakers: &Mutex<Speakers>) -> std::sync::MutexGuard<'_, Speakers> {
    speakers.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Speakers {
    fn reconcile(&mut self, state: &AppState, runtime: &Handle, refusals: &mut Refusals) {
        let current = state.resolved.current();
        let sync_fx = || crate::audio_fx::sync(state);
        self.settle(&state.engine, &current, (&sync_fx, runtime), refusals);
    }

    fn settle(
        &mut self,
        engine: &Engine,
        current: &Resolved,
        (sync_fx, runtime): (&dyn Fn(), &Handle),
        refusals: &mut Refusals,
    ) {
        let wanted = wanted(&current.graph, &current.patch);
        self.playing.retain(|node, playing| {
            let fault = playing.output.fault();
            if let Some(text) = fault.clone() {
                refusals.refuse(node, text);
            }
            fault.is_none()
                && wanted
                    .get(node)
                    .is_some_and(|want| want.device == playing.device)
        });
        for (node, want) in wanted {
            if refusals.refuses(&node) {
                continue;
            }
            let played = self.play(engine, &node, want, sync_fx, runtime);
            refusals.outcome([&node], played);
        }
    }

    fn play(
        &mut self,
        engine: &Engine,
        node: &str,
        want: Wanted,
        sync_fx: &dyn Fn(),
        runtime: &Handle,
    ) -> Result<(), String> {
        let playing = match self.playing.entry(node.to_owned()) {
            Entry::Occupied(held) => held.into_mut(),
            Entry::Vacant(free) => free.insert(Playing::open(want.device)?),
        };
        playing.unplug(|route| want.routes.contains_key(route));
        for (route, gain) in want.routes {
            if let Some(wire) = playing.wires.get(&route) {
                wire.gain.store(gain.to_bits(), Ordering::Relaxed);
                continue;
            }
            let Some(pcm) = subscribe(engine, &route, sync_fx)? else {
                continue;
            };
            let voice = playing.output.voice().map_err(|error| error.to_string())?;
            let gain = Arc::new(AtomicU32::new(gain.to_bits()));
            let feed = feed::run(pcm, voice, playing.output.rate(), gain.clone());
            let task = supervise::spawn_on(runtime, "speaker wire", feed);
            playing.wires.insert(route, Wire { task, gain });
        }
        Ok(())
    }
}

/// The channel's audio, or None while the channel is not running yet.
fn subscribe(
    engine: &Engine,
    route: &AudioRoute,
    sync_fx: &dyn Fn(),
) -> Result<Option<broadcast::Receiver<PcmBlock>>, String> {
    if route.fx.is_some() {
        sync_fx();
    }
    match engine.subscribe_route_pcm(route) {
        Ok(pcm) => Ok(Some(pcm)),
        Err(error) if error.is_not_found() => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

fn wanted(graph: &PatchGraph, patch: &ResolvedPatch) -> HashMap<String, Wanted> {
    graph
        .nodes
        .iter()
        .filter_map(|node| {
            let NodeBody::Speaker(speaker) = &node.body else {
                return None;
            };
            let device = speaker.server_output()?.map(str::to_owned);
            let routes: HashMap<AudioRoute, f32> = patch
                .feeds(&node.id, AUDIO_PORT)
                .iter()
                .flat_map(|feed| {
                    let gain = speaker.gain(&feed.source);
                    feed.audio_routes(graph)
                        .into_iter()
                        .map(move |route| (route, gain))
                })
                .collect();
            (!routes.is_empty()).then(|| (node.id.clone(), Wanted { device, routes }))
        })
        .collect()
}

#[cfg(test)]
mod tests;
