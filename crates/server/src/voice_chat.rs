//! Voice chat nodes: each joins one channel of a chat account and trades audio with the patch.

use std::{
    collections::{BTreeSet, HashMap, HashSet, hash_map::Entry},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use sdrmm_dsp::audio::mix::lane_of;
use sdrmm_engine::Engine;
use sdrmm_voicechat::{FRAME, Hold, Link, LinkState, RATE_HZ};
use sdrmm_wire::{
    AUDIO_PORT, Account, AccountKind, AccountService, AudioRoute, NodeBody, PatchGraph,
    ProblemSource, ResolvedPatch, ServerEvent, VoiceChatNode, audio::AUDIO_RATE_HZ,
};
use tokio::{
    runtime::Handle,
    sync::{mpsc, watch},
};

use crate::{
    AppState,
    problems::Refusals,
    resolved::{Follower, Part, Resolved, Step},
    supervise::{self, Owned},
};

mod from_channel;
mod gate;
mod status;
mod to_channel;

use crate::chat::{Links, Unjoined};
use from_channel::{Air, Said};
use status::Meters;
use to_channel::Feed;

const _: () = assert!(
    AUDIO_RATE_HZ == RATE_HZ,
    "channel audio must be at the chat's rate"
);

/// How often nodes pick up a channel that started late, and how often status goes out.
const RECHECK: Duration = Duration::from_secs(1);
/// How far a mixed source may fall behind before the mix stops waiting for it: three frames.
const MIX_LAG: usize = 3 * FRAME;
/// Channel blocks queued toward one node's mix before a wire waits.
const FEED_QUEUE: usize = 64;
/// How long a link that gave up stays shown before the node tries again.
const RETRY_FAILED: Duration = Duration::from_secs(15);
const CLASH: &str = "Another node is in this channel";

/// What a node's audio tasks follow while it stays in its channel.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Tuning {
    node: VoiceChatNode,
    /// The out port feeds a running encoder.
    keying: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct Want {
    account: Account,
    channel: String,
    routes: HashSet<AudioRoute>,
    tuning: Tuning,
}

struct ToChannelRun {
    feeds: mpsc::Sender<Feed>,
    _task: Owned<()>,
    wires: HashMap<AudioRoute, Owned<()>>,
}

/// A node in its voice channel.
struct Joined {
    account: String,
    channel: String,
    send: mpsc::Sender<Vec<f32>>,
    link: watch::Receiver<LinkState>,
    drops: Arc<AtomicU64>,
    seen_drops: u64,
    tuning: watch::Sender<Tuning>,
    meters: Arc<Meters>,
    from_channel: Owned<()>,
    to_channel: Option<ToChannelRun>,
    _watcher: Owned<()>,
    ended_at: Option<tokio::time::Instant>,
    /// Dropped with the node, so its seat is free for the next join in the same pass.
    _hold: Hold,
}

/// What a settle step needs from the server, so tests can stand in for it.
struct Ctx<'a> {
    engine: &'a Arc<Engine>,
    runtime: &'a Handle,
    sync_fx: &'a dyn Fn(),
    keying: &'a dyn Fn(&str) -> bool,
    air: &'a dyn Fn(&str) -> Air,
}

/// Every voice chat node of the active patch.
struct VoiceChats {
    links: Arc<dyn Links>,
    accounts: Vec<Account>,
    accounts_changed: bool,
    used: BTreeSet<String>,
    joined: HashMap<String, Joined>,
    /// Nodes whose account is signing in.
    waiting: HashSet<String>,
}

/// Settles every node when the patch moves, each second, and whenever a transmitter changes.
pub(crate) const FOLLOWER: Follower = Follower::new(
    Part {
        name: "voice chat",
        source: ProblemSource::VoiceChat,
    },
    start,
)
.every(RECHECK)
.woken_by(|state| state.encoders.subscribe_changes());

/// The chats and the account edits they have yet to take.
struct Following {
    chats: VoiceChats,
    accounts: watch::Receiver<u64>,
}

fn start(state: &AppState) -> Option<Step> {
    let Ok(runtime) = Handle::try_current() else {
        tracing::warn!("no runtime in context: voice chat will not follow the patch");
        return None;
    };
    let mut accounts = state.store.subscribe_accounts();
    accounts.mark_changed();
    let following = Mutex::new(Following {
        chats: VoiceChats::new(state.chat_sessions.clone()),
        accounts,
    });
    Some(Arc::new(
        move |state: &AppState, refusals: &mut Refusals| {
            let mut held = following.lock().unwrap_or_else(PoisonError::into_inner);
            let edited = held.accounts.has_changed().unwrap_or(false);
            held.accounts.mark_unchanged();
            let accounts = edited.then(|| state.store.accounts());
            held.chats.reconcile(state, &runtime, accounts, refusals);
        },
    ))
}

impl VoiceChats {
    fn new(links: Arc<dyn Links>) -> Self {
        Self {
            links,
            accounts: Vec::new(),
            accounts_changed: false,
            used: BTreeSet::new(),
            joined: HashMap::new(),
            waiting: HashSet::new(),
        }
    }

    fn reconcile(
        &mut self,
        state: &AppState,
        runtime: &Handle,
        accounts: Option<Result<Vec<Account>, crate::store::StoreError>>,
        refusals: &mut Refusals,
    ) {
        match accounts {
            Some(Ok(accounts)) => self.set_accounts(accounts),
            Some(Err(error)) => tracing::error!(%error, "could not read the accounts"),
            None => {}
        }
        let current = state.resolved.current();
        let engine = &state.engine;
        let keying = |node: &str| crate::encoders::feeds_encoder(engine, &current, node);
        let air = |node: &str| -> Air {
            let (state, node) = (state.clone(), node.to_owned());
            let lane = lane_of(&node);
            Arc::new(move |pcm: &[f32]| {
                let shaped = state.engine.shape_air(&node, pcm);
                crate::encoders::speak_as(&state, &node, lane, &shaped)
            })
        };
        let ctx = Ctx {
            engine,
            runtime,
            sync_fx: &|| crate::audio_fx::sync(state),
            keying: &keying,
            air: &air,
        };
        self.settle(&ctx, &current, refusals);
        for status in self.statuses(&current.graph, refusals) {
            engine.emit_event(ServerEvent::VoiceChatStatus(status));
        }
    }

    fn set_accounts(&mut self, accounts: Vec<Account>) {
        self.accounts = accounts;
        self.accounts_changed = true;
    }

    fn settle(&mut self, ctx: &Ctx<'_>, current: &Resolved, refusals: &mut Refusals) {
        let wanted = self.wanted(&current.graph, &current.patch, ctx.keying, refusals);
        self.joined.retain(|node, joined| {
            wanted.get(node).is_some_and(|want| joined.serves(want)) && !joined.spent()
        });
        self.settle_sessions(&wanted, &current.graph);
        let mut nodes: Vec<&String> = wanted.keys().collect();
        nodes.sort();
        self.waiting.clear();
        for node in nodes {
            let fault = match self.run(ctx, node, &wanted[node]) {
                Ok(joined) => joined.fault(),
                Err(Unjoined::Waiting) => {
                    self.waiting.insert(node.clone());
                    continue;
                }
                Err(Unjoined::Fault(text)) => Some(text),
            };
            let account = &wanted[node].account.id;
            if let Some(text) = fault.or_else(|| self.links.fault(account)) {
                refusals.refuse(node, text);
            }
        }
    }

    /// The nodes that should be in a channel now. A second node on a channel another node
    /// holds is a fault; the node already in it keeps it.
    fn wanted(
        &self,
        graph: &PatchGraph,
        patch: &ResolvedPatch,
        keying: &dyn Fn(&str) -> bool,
        refusals: &mut Refusals,
    ) -> HashMap<String, Want> {
        let mut nodes: Vec<(&str, &VoiceChatNode)> = graph
            .nodes
            .iter()
            .filter_map(|node| match &node.body {
                NodeBody::VoiceChat(chat) => Some((node.id.as_str(), chat)),
                _ => None,
            })
            .collect();
        nodes.sort_by_key(|(id, _)| !self.joined.contains_key(*id));
        let mut taken = HashSet::new();
        let mut wanted = HashMap::new();
        for (id, chat) in nodes {
            let Some(want) = self.want(graph, patch, id, chat, keying) else {
                continue;
            };
            if taken.insert((want.account.id.clone(), want.channel.clone())) {
                wanted.insert(id.to_owned(), want);
            } else {
                refusals.refuse(id, CLASH);
            }
        }
        wanted
    }

    /// None while the node has no known account, or no channel on a service without a
    /// default one: it stays idle. A node with no
    /// wire stays in its channel, so wiring it later does not rejoin.
    fn want(
        &self,
        graph: &PatchGraph,
        patch: &ResolvedPatch,
        id: &str,
        chat: &VoiceChatNode,
        keying: &dyn Fn(&str) -> bool,
    ) -> Option<Want> {
        let account = self
            .accounts
            .iter()
            .find(|account| account.id == chat.account)?;
        let channel = chat.channel.trim();
        if channel.is_empty() && !has_default_channel(&account.service) {
            return None;
        }
        let sends_out = !patch.reaches(id, AUDIO_PORT).is_empty();
        Some(Want {
            account: account.clone(),
            channel: channel.to_owned(),
            routes: routes(graph, patch, id),
            tuning: Tuning {
                node: chat.clone(),
                keying: sends_out && keying(id),
            },
        })
    }

    /// Hands the hub the accounts in use when they or their settings changed; links on a
    /// session it closed are gone and join again.
    fn settle_sessions(&mut self, wanted: &HashMap<String, Want>, graph: &PatchGraph) {
        let used: BTreeSet<String> = wanted
            .values()
            .map(|want| want.account.id.clone())
            .chain(posting_accounts(graph))
            .collect();
        if !self.accounts_changed && used == self.used {
            return;
        }
        self.accounts_changed = false;
        let accounts: Vec<Account> = self
            .accounts
            .iter()
            .filter(|account| used.contains(&account.id))
            .cloned()
            .collect();
        self.used = used;
        let closed = self.links.settle(&accounts);
        self.joined
            .retain(|_, joined| !closed.contains(&joined.account));
    }

    fn run(&mut self, ctx: &Ctx<'_>, node: &str, want: &Want) -> Result<&mut Joined, Unjoined> {
        let joined = match self.joined.entry(node.to_owned()) {
            Entry::Occupied(held) => held.into_mut(),
            Entry::Vacant(free) => {
                let link = self.links.join(&want.account, &want.channel)?;
                free.insert(Joined::open(ctx, node, want, link))
            }
        };
        joined.tuning.send_if_modified(|tuning| {
            let changed = *tuning != want.tuning;
            tuning.clone_from(&want.tuning);
            changed
        });
        joined.wire(ctx, &want.routes)?;
        joined.note_drops(node);
        Ok(joined)
    }

    fn statuses(
        &self,
        graph: &PatchGraph,
        refusals: &Refusals,
    ) -> Vec<sdrmm_wire::VoiceChatStatus> {
        graph
            .nodes
            .iter()
            .filter(|node| matches!(node.body, NodeBody::VoiceChat(_)))
            .map(|node| {
                if let Some(joined) = self.joined.get(&node.id) {
                    return joined.status(&node.id);
                }
                if self.waiting.contains(&node.id) {
                    return status::connecting(&node.id);
                }
                status::idle(&node.id, refusals.of(&node.id).map(str::to_owned))
            })
            .collect()
    }
}

impl Joined {
    fn open(ctx: &Ctx<'_>, node: &str, want: &Want, link: Link) -> Self {
        let meters = Arc::new(Meters::default());
        let (tuning, tuned) = watch::channel(want.tuning.clone());
        let Link {
            send,
            heard,
            state,
            drops,
            hold,
        } = link;
        let from_channel = supervise::spawn_on(
            ctx.runtime,
            "voice chat from channel",
            from_channel::run(
                heard,
                tuned,
                meters.clone(),
                ((ctx.air)(node), said(ctx.engine, node)),
            ),
        );
        let watcher = supervise::spawn_on(
            ctx.runtime,
            "voice chat status",
            status::watch(
                node.to_owned(),
                ctx.engine.clone(),
                state.clone(),
                meters.clone(),
            ),
        );
        Self {
            account: want.account.id.clone(),
            channel: want.channel.clone(),
            drops,
            send,
            link: state,
            seen_drops: 0,
            tuning,
            meters,
            from_channel,
            to_channel: None,
            _watcher: watcher,
            ended_at: None,
            _hold: hold,
        }
    }

    fn serves(&self, want: &Want) -> bool {
        self.account == want.account.id && self.channel == want.channel
    }

    /// The link is over: its session closed, or it gave up a while ago.
    fn spent(&mut self) -> bool {
        if !self.from_channel.is_finished() {
            return false;
        }
        if !matches!(*self.link.borrow(), LinkState::Failed(_)) {
            return true;
        }
        let ended = *self.ended_at.get_or_insert_with(tokio::time::Instant::now);
        ended.elapsed() >= RETRY_FAILED
    }

    fn fault(&self) -> Option<String> {
        match &*self.link.borrow() {
            LinkState::Failed(reason) => Some(reason.clone()),
            LinkState::Connecting | LinkState::Joined => None,
        }
    }

    fn status(&self, node: &str) -> sdrmm_wire::VoiceChatStatus {
        status::joined(
            node,
            &self.link.borrow(),
            self.from_channel.is_finished(),
            &self.meters,
        )
    }

    fn note_drops(&mut self, node: &str) {
        let dropped = self.drops.load(Ordering::Relaxed);
        if dropped > self.seen_drops {
            tracing::warn!(
                node,
                lost = dropped - self.seen_drops,
                total = dropped,
                "voice chat lost frames it heard"
            );
            self.seen_drops = dropped;
        }
    }

    /// Runs the chat direction while wired channels carry audio, one wire per route.
    fn wire(&mut self, ctx: &Ctx<'_>, routes: &HashSet<AudioRoute>) -> Result<(), String> {
        if routes.is_empty() {
            if self.to_channel.take().is_some() {
                self.meters.chat(None, false);
            }
            return Ok(());
        }
        let run = self.to_channel.get_or_insert_with(|| {
            let (feeds, fed) = mpsc::channel(FEED_QUEUE);
            let task = supervise::spawn_on(
                ctx.runtime,
                "voice chat to channel",
                to_channel::run(
                    fed,
                    self.send.clone(),
                    self.tuning.subscribe(),
                    self.meters.clone(),
                ),
            );
            ToChannelRun {
                feeds,
                _task: task,
                wires: HashMap::new(),
            }
        });
        run.wires.retain(|route, wire| {
            let kept = routes.contains(route) && !wire.is_finished();
            if !kept
                && run
                    .feeds
                    .try_send(Feed::Gone(crate::encoders::route_lane(route)))
                    .is_err()
            {
                tracing::debug!(?route, "voice chat mix forgets the wire on its own");
            }
            kept
        });
        for route in routes {
            if run.wires.contains_key(route) {
                continue;
            }
            let Some(pcm) = subscribe(ctx, route)? else {
                continue;
            };
            let lane = crate::encoders::route_lane(route);
            let wire = supervise::spawn_on(
                ctx.runtime,
                "voice chat wire",
                to_channel::forward(pcm, lane, run.feeds.clone()),
            );
            run.wires.insert(route.clone(), wire);
        }
        Ok(())
    }
}

/// Speaks what the chat says as the node's voice, for the wires on its audio out.
fn said(engine: &Arc<Engine>, node: &str) -> Said {
    let (engine, node) = (engine.clone(), node.to_owned());
    Arc::new(move |pcm: &[f32]| drop(engine.speak_voice(&node, pcm)))
}

/// The wired audio, or None while its channel is not running yet.
fn subscribe(
    ctx: &Ctx<'_>,
    route: &AudioRoute,
) -> Result<Option<tokio::sync::broadcast::Receiver<sdrmm_engine::PcmBlock>>, String> {
    if route.fx.is_some() {
        (ctx.sync_fx)();
    }
    match ctx.engine.subscribe_route_pcm(route) {
        Ok(pcm) => Ok(Some(pcm)),
        Err(error) if error.is_not_found() => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

/// A `TeamSpeak` server seats a client that names no channel in its default one; Discord has
/// no such channel.
/// The chat accounts the patch posts messages with, beside the channels its nodes sit in: a
/// session an output needs stays open whether or not a voice chat shares it.
fn posting_accounts(graph: &PatchGraph) -> impl Iterator<Item = String> + '_ {
    graph.nodes.iter().filter_map(|node| match &node.body {
        NodeBody::EventOutput(output) => output
            .target
            .account()
            .filter(|(_, kind)| *kind == AccountKind::Matrix)
            .map(|(id, _)| id.to_owned()),
        _ => None,
    })
}

fn has_default_channel(service: &AccountService) -> bool {
    matches!(service, AccountService::Teamspeak { .. })
}

fn routes(graph: &PatchGraph, patch: &ResolvedPatch, node: &str) -> HashSet<AudioRoute> {
    patch
        .feeds(node, AUDIO_PORT)
        .iter()
        .flat_map(|feed| feed.audio_routes(graph))
        .collect()
}

#[cfg(test)]
mod tests;
