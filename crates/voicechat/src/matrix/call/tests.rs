use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::json;
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::homeserver::{Homeserver, Restart};
use super::media::Media;
use super::people::Me;
use super::wire::{Dial, Role, Wire, WireEvent};
use super::*;
use crate::link::{self, Link};
use crate::matrix::e2ee::keys::Outgoing;
use crate::matrix::focus::LiveKitGrant;
use crate::matrix::livekit::peer::OpusOut;
use crate::matrix::membership::{Focus, StateEntry};
use crate::opus::Encoder;
use crate::{FRAME, LinkState, Talker};

const ROOM: &str = "!room:x.org";
const FOCUS: &str = "https://lk.x.org";
const ALICE: &str = "@alice:x.org";
const ALICE_ID: &str = "@alice:x.org:ALICE";
const PATIENCE: Duration = Duration::from_secs(5);

fn me() -> Me {
    Me {
        user: "@bot:x.org".into(),
        device: "BOT".into(),
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn member_state(user: &str, device: &str) -> CallState {
    CallState {
        entry: (
            "org.matrix.msc3401.call.member".into(),
            format!("_{user}_{device}_m.call"),
            json!({
                "application": "m.call",
                "call_id": "",
                "scope": "m.room",
                "device_id": device,
                "created_ts": now_ms() - 1000,
                "expires": 14_400_000,
                "focus_active": {"type": "livekit", "focus_selection": "multi_sfu"},
                "foci_preferred": [{"type": "livekit", "livekit_service_url": FOCUS}],
            }),
        ),
        sender: user.into(),
        sent_ms: now_ms() - 1000,
    }
}

fn left_state(user: &str, device: &str) -> CallState {
    let mut state = member_state(user, device);
    state.entry.2 = json!({});
    state
}

#[derive(Debug, Clone, PartialEq)]
enum Sent {
    State(StateEntry),
    Delayed(StateEntry),
    Restart(String),
    Cancel(String),
    Keys(Vec<(String, String)>, EncryptionKeys),
}

#[derive(Default)]
struct Server {
    encrypted: bool,
    delayed: bool,
    states: Vec<CallState>,
    sent: Mutex<Vec<Sent>>,
    /// Answers to restarts, in turn; Ok once used up unless `restarts_fail`.
    restarts: Mutex<VecDeque<Restart>>,
    restarts_fail: bool,
    /// Key sends that fail before one goes through.
    keys_fail: Mutex<usize>,
}

impl Server {
    fn log(&self, sent: Sent) {
        self.sent.lock().unwrap().push(sent);
    }

    fn sent(&self) -> Vec<Sent> {
        self.sent.lock().unwrap().clone()
    }

    fn count(&self, wanted: impl Fn(&Sent) -> bool) -> usize {
        self.sent().iter().filter(|sent| wanted(sent)).count()
    }

    fn joins(&self) -> usize {
        self.count(|sent| matches!(sent, Sent::State(entry) if entry.2 != json!({})))
    }

    fn delays(&self) -> usize {
        self.count(|sent| matches!(sent, Sent::Delayed(_)))
    }

    fn restarts_of(&self, id: &str) -> usize {
        self.count(|sent| *sent == Sent::Restart(id.into()))
    }

    fn keys_sent(&self) -> Vec<(Vec<(String, String)>, EncryptionKeys)> {
        self.sent()
            .into_iter()
            .filter_map(|sent| match sent {
                Sent::Keys(to, content) => Some((to, content)),
                _ => None,
            })
            .collect()
    }
}

#[async_trait]
impl Homeserver for Server {
    fn room_id(&self) -> String {
        ROOM.into()
    }

    async fn foci(&self) -> Result<Vec<Focus>, String> {
        Ok(vec![Focus {
            service_url: FOCUS.into(),
        }])
    }

    async fn encrypted(&self) -> Result<bool, String> {
        Ok(self.encrypted)
    }

    fn owned_state_keys(&self) -> bool {
        false
    }

    async fn delayed_events(&self) -> bool {
        self.delayed
    }

    async fn call_states(&self) -> Result<Vec<CallState>, String> {
        Ok(self.states.clone())
    }

    async fn put_state(&self, entry: &StateEntry) -> Result<(), String> {
        self.log(Sent::State(entry.clone()));
        Ok(())
    }

    async fn put_delayed(&self, entry: &StateEntry, delay: Duration) -> Result<String, String> {
        assert_eq!(delay, Duration::from_secs(8));
        self.log(Sent::Delayed(entry.clone()));
        Ok(format!("delay-{}", self.delays()))
    }

    async fn restart_delayed(&self, id: &str) -> Result<(), Restart> {
        self.log(Sent::Restart(id.into()));
        if self.restarts_fail {
            return Err(Restart::Failed("busy".into()));
        }
        self.restarts
            .lock()
            .unwrap()
            .pop_front()
            .map_or(Ok(()), Err)
    }

    async fn cancel_delayed(&self, id: &str) -> Result<(), String> {
        self.log(Sent::Cancel(id.into()));
        Ok(())
    }

    async fn send_keys(
        &self,
        to: &[(String, String)],
        content: &EncryptionKeys,
    ) -> Result<Vec<(String, String)>, String> {
        self.log(Sent::Keys(to.to_vec(), content.clone()));
        let mut fail = self.keys_fail.lock().unwrap();
        if *fail == 0 {
            return Ok(Vec::new());
        }
        *fail -= 1;
        if fail.is_multiple_of(2) {
            Err("busy".into())
        } else {
            Ok(to.to_vec())
        }
    }

    async fn display_name(&self, user: &str) -> Option<String> {
        (user == ALICE).then(|| "Alice".to_owned())
    }
}

struct FakeWire {
    heard: mpsc::UnboundedReceiver<WireEvent>,
    cut: mpsc::UnboundedReceiver<String>,
    said: mpsc::UnboundedSender<OpusOut>,
    left: Arc<AtomicBool>,
}

#[async_trait]
impl Wire for FakeWire {
    fn publish(&mut self, frame: OpusOut) {
        let _ = self.said.send(frame);
    }

    async fn next(&mut self) -> Result<WireEvent, String> {
        tokio::select! {
            Some(event) = self.heard.recv() => Ok(event),
            Some(reason) = self.cut.recv() => Err(reason),
            else => std::future::pending().await,
        }
    }

    fn dropped(&self) -> u64 {
        0
    }

    async fn leave(&mut self) {
        self.left.store(true, Ordering::SeqCst);
    }
}

/// The SFU end of a fake wire.
struct Far {
    hear: mpsc::UnboundedSender<WireEvent>,
    cut: mpsc::UnboundedSender<String>,
    said: mpsc::UnboundedReceiver<OpusOut>,
    left: Arc<AtomicBool>,
}

impl Far {
    fn say(&self, identity: &str, payload: Vec<u8>) {
        self.hear
            .send(WireEvent::Heard {
                identity: identity.into(),
                payload,
            })
            .unwrap();
    }
}

/// A wire whose mic peer is already up.
fn wire() -> (FakeWire, Far) {
    let (fake, far) = wire_down();
    far.hear.send(WireEvent::Up).unwrap();
    (fake, far)
}

/// A wire whose mic peer never comes up.
fn wire_down() -> (FakeWire, Far) {
    let (hear, heard) = mpsc::unbounded_channel();
    let (said_tx, said) = mpsc::unbounded_channel();
    let (cut, cut_rx) = mpsc::unbounded_channel();
    let left = Arc::new(AtomicBool::new(false));
    let fake = FakeWire {
        heard,
        cut: cut_rx,
        said: said_tx,
        left: Arc::clone(&left),
    };
    (
        fake,
        Far {
            hear,
            cut,
            said,
            left,
        },
    )
}

struct Dialer {
    wires: Mutex<VecDeque<Result<FakeWire, String>>>,
    roles: Mutex<Vec<Role>>,
}

#[async_trait]
impl Dial for Dialer {
    async fn grant(&self, focus: &Focus) -> Result<LiveKitGrant, String> {
        Ok(LiveKitGrant {
            url: focus.service_url.clone(),
            jwt: "token".into(),
        })
    }

    async fn connect(&self, _: &LiveKitGrant, role: Role) -> Result<Box<dyn Wire>, String> {
        self.roles.lock().unwrap().push(role);
        let next = self.wires.lock().unwrap().pop_front();
        match next {
            Some(Ok(wire)) => Ok(Box::new(wire)),
            Some(Err(reason)) => Err(reason),
            None => Err("No call server".into()),
        }
    }
}

struct Call {
    link: Link,
    server: Arc<Server>,
    far: Far,
    sync: broadcast::Sender<SyncEvent>,
    task: JoinHandle<Ended>,
}

fn start_with(
    server: Server,
    dialed: Result<FakeWire, String>,
) -> (
    Link,
    Arc<Server>,
    broadcast::Sender<SyncEvent>,
    JoinHandle<Ended>,
) {
    let (link, server, sync, task, _) = start_dialing(server, vec![dialed]);
    (link, server, sync, task)
}

type Started = (
    Link,
    Arc<Server>,
    broadcast::Sender<SyncEvent>,
    JoinHandle<Ended>,
    Arc<Dialer>,
);

fn start_dialing(server: Server, dials: Vec<Result<FakeWire, String>>) -> Started {
    let server = Arc::new(server);
    let (link, ends) = link::link();
    let (sync, events) = broadcast::channel(64);
    let dialer = Arc::new(Dialer {
        wires: Mutex::new(dials.into()),
        roles: Mutex::new(Vec::new()),
    });
    let (hs, dial) = (Arc::clone(&server), Arc::clone(&dialer));
    let task = tokio::spawn(async move {
        let mut ends = ends;
        run::run(&*hs, &*dial, me(), events, &mut ends).await
    });
    (link, server, sync, task, dialer)
}

impl Dialer {
    fn dialed(&self) -> usize {
        self.roles.lock().unwrap().len()
    }
}

async fn start(server: Server) -> Call {
    let (fake, far) = wire();
    let (mut link, server, sync, task) = start_with(server, Ok(fake));
    joined(&mut link).await;
    Call {
        link,
        server,
        far,
        sync,
        task,
    }
}

async fn joined(link: &mut Link) {
    timeout(
        PATIENCE,
        link.state.wait_for(|state| *state == LinkState::Joined),
    )
    .await
    .expect("joined in time")
    .expect("state lives");
}

fn tone() -> Vec<f32> {
    (0..FRAME).map(|i| 0.5 * (i as f32 * 0.13).sin()).collect()
}

/// Alice's end: her media and the key event she would send us.
fn alice() -> (Media, Outgoing, Link) {
    let (link, ends) = link::link();
    let mut media = Media::new(true, ends.inbox.ear(), Instant::now()).unwrap();
    let key = media.keys().unwrap().on_joined();
    (media, key, link)
}

fn key_event(key: &Outgoing) -> SyncEvent {
    SyncEvent::Key {
        sender: ALICE.into(),
        device: Some("ALICE".into()),
        content: EncryptionKeys::new(ROOM, ALICE_ID, "ALICE", key),
    }
}

async fn wait_until(done: impl FnMut() -> bool) {
    wait_within(PATIENCE, done).await;
}

async fn wait_within(patience: Duration, mut done: impl FnMut() -> bool) {
    timeout(patience, async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("in time");
}

#[tokio::test]
async fn a_clear_room_sends_frames_as_they_are() {
    let mut call = start(Server::default()).await;
    call.link.send.send(tone()).await.unwrap();
    let sent = timeout(PATIENCE, call.far.said.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        sent.payload,
        Encoder::new().unwrap().encode(&tone()).unwrap()
    );
}

#[tokio::test]
async fn an_encrypted_frame_opens_on_the_far_side() {
    let mut call = start(Server {
        encrypted: true,
        states: vec![member_state(ALICE, "ALICE")],
        ..Server::default()
    })
    .await;
    wait_until(|| !call.server.keys_sent().is_empty()).await;
    let (to, content) = call.server.keys_sent().remove(0);
    assert_eq!(to, [(ALICE.to_owned(), "ALICE".to_owned())]);
    assert_eq!(content.room_id, ROOM);
    assert_eq!(content.member.claimed_device_id, "BOT");

    call.link.send.send(tone()).await.unwrap();
    let sent = timeout(PATIENCE, call.far.said.recv())
        .await
        .unwrap()
        .unwrap();
    let clear = Encoder::new().unwrap().encode(&tone()).unwrap();
    assert_ne!(sent.payload, clear);

    let (mut alice, _, alice_link) = alice();
    let (index, material) = content.entry().unwrap();
    alice
        .keys()
        .unwrap()
        .receive("@bot:x.org:BOT", index, &material)
        .unwrap();
    let pcm = alice
        .incoming(FOCUS, "@bot:x.org:BOT", &sent.payload)
        .unwrap();
    assert_eq!(pcm.len(), FRAME);
    assert_eq!(alice_link.dropped(), 0);
}

#[tokio::test]
async fn audio_flows_once_the_key_arrives() {
    let mut call = start(Server {
        encrypted: true,
        states: vec![member_state(ALICE, "ALICE")],
        ..Server::default()
    })
    .await;
    let (mut alice, key, _alice_link) = alice();
    let mut frame = || alice.outgoing(&tone(), 960, Instant::now()).unwrap();

    call.far.say(ALICE_ID, frame());
    wait_until(|| call.link.dropped() == 1).await;
    assert!(call.link.heard.try_recv().is_err());

    call.sync.send(key_event(&key)).unwrap();
    let heard = timeout(PATIENCE, async {
        loop {
            call.far.say(ALICE_ID, frame());
            if let Ok(Some(heard)) =
                timeout(Duration::from_millis(50), call.link.heard.recv()).await
            {
                return heard;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        heard.talker,
        Talker {
            id: ALICE.into(),
            name: "Alice".into(),
            verified: true,
        }
    );
    assert_eq!(heard.pcm.len(), FRAME);
    assert!(call.link.dropped() >= 1);
}

#[tokio::test]
async fn an_unknown_identity_is_unverified() {
    let mut call = start(Server {
        states: vec![member_state(ALICE, "ALICE")],
        ..Server::default()
    })
    .await;
    let opus = Encoder::new().unwrap().encode(&tone()).unwrap();
    call.far.say("@mallory:x.org:EVIL", opus.clone());
    let heard = timeout(PATIENCE, call.link.heard.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(heard.talker.id, "@mallory:x.org:EVIL");
    assert!(!heard.talker.verified);

    call.far.say(ALICE_ID, opus.clone());
    let heard = timeout(PATIENCE, call.link.heard.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(heard.talker.id, ALICE);
    assert!(heard.talker.verified);

    call.far
        .hear
        .send(WireEvent::Left(ALICE_ID.into()))
        .unwrap();
    call.far.say(ALICE_ID, opus);
    let heard = timeout(PATIENCE, call.link.heard.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(heard.pcm.len(), FRAME);
}

#[tokio::test]
async fn a_key_from_another_device_is_unverified() {
    let mut call = start(Server {
        encrypted: true,
        states: vec![member_state(ALICE, "ALICE")],
        ..Server::default()
    })
    .await;
    let (mut alice, key, _alice_link) = alice();
    let SyncEvent::Key { content, .. } = key_event(&key) else {
        unreachable!()
    };
    call.sync
        .send(SyncEvent::Key {
            sender: ALICE.into(),
            device: Some("OTHER".into()),
            content,
        })
        .unwrap();
    let heard = timeout(PATIENCE, async {
        loop {
            call.far.say(
                ALICE_ID,
                alice.outgoing(&tone(), 960, Instant::now()).unwrap(),
            );
            if let Ok(Some(heard)) =
                timeout(Duration::from_millis(50), call.link.heard.recv()).await
            {
                return heard;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(heard.talker.id, ALICE);
    assert!(!heard.talker.verified);
}

#[tokio::test]
async fn a_member_leaving_rotates_our_key() {
    let bob = "@bob:y.org";
    let call = start(Server {
        encrypted: true,
        states: vec![member_state(ALICE, "ALICE"), member_state(bob, "BOB")],
        ..Server::default()
    })
    .await;
    wait_until(|| !call.server.keys_sent().is_empty()).await;
    let first = call.server.keys_sent()[0].1.entry().unwrap().0;
    call.sync
        .send(SyncEvent::Member {
            room: ROOM.into(),
            state: left_state(bob, "BOB"),
        })
        .unwrap();
    wait_until(|| call.server.keys_sent().len() == 2).await;
    let (to, content) = call.server.keys_sent().remove(1);
    assert_eq!(to, [(ALICE.to_owned(), "ALICE".to_owned())]);
    assert_eq!(content.entry().unwrap().0, first.wrapping_add(1));
}

#[tokio::test]
async fn leaving_sends_an_empty_membership() {
    let call = start(Server {
        delayed: true,
        ..Server::default()
    })
    .await;
    let Call {
        link,
        server,
        far,
        task,
        ..
    } = call;
    drop(link);
    let ended = timeout(PATIENCE, task).await.unwrap().unwrap();
    assert_eq!(ended, Ended::Released);
    assert!(far.left.load(Ordering::SeqCst));
    let sent = server.sent();
    let Sent::Delayed(leave) = &sent[0] else {
        panic!("{sent:?}")
    };
    assert_eq!(leave.2, json!({}));
    let Sent::State(join) = &sent[1] else {
        panic!("{sent:?}")
    };
    assert_eq!(join.1, leave.1);
    assert_eq!(join.2["device_id"], "BOT");
    assert!(sent.contains(&Sent::State(leave.clone())));
    assert_eq!(sent.last(), Some(&Sent::Cancel("delay-1".into())));
}

#[tokio::test]
async fn a_wire_that_cannot_connect_fails_the_link() {
    let (mut link, server, _sync, _task) =
        start_with(Server::default(), Err("No UDP route".into()));
    timeout(
        PATIENCE,
        link.state
            .wait_for(|state| *state == LinkState::Failed("No UDP route".into())),
    )
    .await
    .unwrap()
    .unwrap();
    wait_until(|| {
        server
            .sent()
            .iter()
            .any(|sent| matches!(sent, Sent::State(entry) if entry.2 == json!({})))
    })
    .await;
}

#[test]
fn both_key_event_types_are_heard() {
    let out = Outgoing {
        index: 2,
        material: [9; 16],
    };
    let content = serde_json::to_value(EncryptionKeys::new(ROOM, ALICE_ID, "ALICE", &out)).unwrap();
    for kind in ["io.element.call.encryption_keys", "m.rtc.encryption_key"] {
        let event = SyncEvent::key(kind, ALICE, Some("ALICE"), &content).unwrap();
        let SyncEvent::Key {
            sender,
            device,
            content,
        } = event
        else {
            panic!("not a key")
        };
        assert_eq!((sender.as_str(), device.as_deref()), (ALICE, Some("ALICE")));
        assert_eq!(content.entry(), Some((2, vec![9; 16])));
    }
    assert!(SyncEvent::key("m.room.message", ALICE, None, &content).is_none());
    assert!(SyncEvent::key("m.rtc.encryption_key", ALICE, None, &json!({})).is_none());
}

fn delayed(restarts: impl IntoIterator<Item = Restart>) -> Server {
    Server {
        delayed: true,
        restarts: Mutex::new(restarts.into_iter().collect()),
        ..Server::default()
    }
}

#[tokio::test(start_paused = true)]
async fn the_delayed_leave_restarts_every_five_seconds() {
    let call = start(delayed([])).await;
    let begun = tokio::time::Instant::now();
    wait_within(Duration::from_secs(60), || {
        call.server.restarts_of("delay-1") == 2
    })
    .await;
    assert!(begun.elapsed() >= Duration::from_secs(10));
    assert_eq!((call.server.delays(), call.server.joins()), (1, 1));
}

#[tokio::test(start_paused = true)]
async fn a_wire_that_never_comes_up_stays_connecting() {
    let (fake, _far) = wire_down();
    let (link, server, _sync, _task) = start_with(Server::default(), Ok(fake));
    wait_until(|| server.joins() == 1).await;
    tokio::time::sleep(Duration::from_secs(30)).await;
    assert_eq!(*link.state.borrow(), LinkState::Connecting);
}

#[tokio::test(start_paused = true)]
async fn a_failed_restart_retries_the_same_leave() {
    let call = start(delayed([Restart::Failed("busy".into())])).await;
    wait_within(Duration::from_secs(60), || {
        call.server.restarts_of("delay-1") == 3
    })
    .await;
    assert_eq!((call.server.delays(), call.server.joins()), (1, 1));
    assert!(
        !call
            .server
            .sent()
            .iter()
            .any(|sent| matches!(sent, Sent::Cancel(_)))
    );
    assert_eq!(*call.link.state.borrow(), LinkState::Joined);
}

#[tokio::test(start_paused = true)]
async fn a_lost_delayed_leave_is_scheduled_again() {
    let call = start(delayed([Restart::Gone])).await;
    wait_within(Duration::from_secs(60), || {
        call.server.restarts_of("delay-2") == 1
    })
    .await;
    assert_eq!((call.server.delays(), call.server.joins()), (2, 2));
    assert_eq!(*call.link.state.borrow(), LinkState::Joined);
}

#[tokio::test(start_paused = true)]
async fn a_leave_that_cannot_be_held_rejoins() {
    let (mut link, server, _sync, _task) = start_with(
        Server {
            delayed: true,
            restarts_fail: true,
            ..Server::default()
        },
        Ok(wire().0),
    );
    joined(&mut link).await;
    timeout(
        PATIENCE * 4,
        link.state
            .wait_for(|state| *state == LinkState::Failed("Membership lost".into())),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(server.restarts_of("delay-1") >= 2);
    assert!(server.sent().contains(&Sent::Cancel("delay-1".into())));
}

#[tokio::test(start_paused = true)]
async fn the_membership_is_extended_before_it_lapses() {
    let call = start(Server::default()).await;
    tokio::time::advance(Duration::from_hours(4)).await;
    wait_until(|| {
        call.server
            .count(|sent| matches!(sent, Sent::State(entry) if entry.2["expires"] == 28_800_000))
            == 1
    })
    .await;
    let joins: Vec<Sent> = call.server.sent();
    let Some(Sent::State(first)) = joins.first() else {
        panic!("{joins:?}")
    };
    let Some(Sent::State(extended)) = joins.last() else {
        panic!("{joins:?}")
    };
    assert_eq!(extended.1, first.1);
    assert_eq!(extended.2["created_ts"], first.2["created_ts"]);
}

const ELSEWHERE: &str = "https://lk.y.org";

fn member_on(user: &str, device: &str, focus: &str) -> CallState {
    let mut state = member_state(user, device);
    state.entry.2["foci_preferred"] = json!([{"type": "livekit", "livekit_service_url": focus}]);
    state
}

async fn talker_heard(link: &mut Link) -> Talker {
    timeout(PATIENCE, link.heard.recv())
        .await
        .unwrap()
        .unwrap()
        .talker
}

#[tokio::test]
async fn an_identity_on_a_focus_its_member_does_not_name_is_a_stand_in() {
    let mallory = "@mallory:y.org";
    let (own, far) = wire();
    let (theirs, their_far) = wire_down();
    let (mut link, _server, _sync, _task, _dialer) = start_dialing(
        Server {
            states: vec![
                member_state(ALICE, "ALICE"),
                member_on(mallory, "EVIL", ELSEWHERE),
            ],
            ..Server::default()
        },
        vec![Ok(own), Ok(theirs)],
    );
    joined(&mut link).await;
    let opus = Encoder::new().unwrap().encode(&tone()).unwrap();

    their_far.say(ALICE_ID, opus.clone());
    let forged = talker_heard(&mut link).await;
    assert_eq!(forged.id, ALICE_ID);
    assert!(!forged.verified);

    their_far.say("@mallory:y.org:EVIL", opus.clone());
    let honest = talker_heard(&mut link).await;
    assert_eq!(honest.id, mallory);
    assert!(honest.verified);

    far.say(ALICE_ID, opus);
    let alice = talker_heard(&mut link).await;
    assert_eq!(alice.id, ALICE);
    assert!(alice.verified);
}

#[tokio::test]
async fn a_member_who_names_another_focus_is_known_on_ours() {
    let (own, far) = wire();
    let (theirs, _their_far) = wire_down();
    let (mut link, _server, _sync, _task, _dialer) = start_dialing(
        Server {
            states: vec![member_on(ALICE, "ALICE", ELSEWHERE)],
            ..Server::default()
        },
        vec![Ok(own), Ok(theirs)],
    );
    joined(&mut link).await;
    far.say(ALICE_ID, Encoder::new().unwrap().encode(&tone()).unwrap());
    let alice = talker_heard(&mut link).await;
    assert_eq!(alice.id, ALICE);
    assert!(alice.verified);
}

#[tokio::test(start_paused = true)]
async fn a_focus_that_cannot_be_dialled_is_dialled_again() {
    let (own, _far) = wire();
    let (theirs, _their_far) = wire_down();
    let (mut link, _server, _sync, _task, dialer) = start_dialing(
        Server {
            states: vec![member_on(ALICE, "ALICE", ELSEWHERE)],
            ..Server::default()
        },
        vec![Ok(own), Err("down".into()), Err("down".into()), Ok(theirs)],
    );
    joined(&mut link).await;
    wait_within(Duration::from_secs(60), || dialer.dialed() == 4).await;
    tokio::time::sleep(Duration::from_secs(120)).await;
    assert_eq!(dialer.dialed(), 4);
    assert_eq!(*link.state.borrow(), LinkState::Joined);
}

#[tokio::test(start_paused = true)]
async fn a_lost_focus_is_dialled_again() {
    let (own, _far) = wire();
    let (first, first_far) = wire_down();
    let (second, _second_far) = wire_down();
    let (mut link, _server, _sync, _task, dialer) = start_dialing(
        Server {
            states: vec![member_on(ALICE, "ALICE", ELSEWHERE)],
            ..Server::default()
        },
        vec![Ok(own), Ok(first), Ok(second)],
    );
    joined(&mut link).await;
    wait_until(|| dialer.dialed() == 2).await;
    first_far.cut.send("gone".into()).unwrap();
    wait_within(Duration::from_secs(60), || dialer.dialed() == 3).await;
    assert!(first_far.left.load(Ordering::SeqCst));
    assert_eq!(*link.state.borrow(), LinkState::Joined);
}

#[tokio::test(start_paused = true)]
async fn a_media_key_that_misses_is_sent_again() {
    let call = start(Server {
        encrypted: true,
        states: vec![member_state(ALICE, "ALICE")],
        keys_fail: Mutex::new(3),
        ..Server::default()
    })
    .await;
    wait_within(Duration::from_secs(60), || {
        call.server.keys_sent().len() == 4
    })
    .await;
    tokio::time::sleep(Duration::from_secs(120)).await;
    let sent = call.server.keys_sent();
    assert_eq!(sent.len(), 4);
    assert!(
        sent.iter()
            .all(|(to, _)| *to == [(ALICE.to_owned(), "ALICE".to_owned())])
    );
    assert!(sent.windows(2).all(|pair| pair[0].1 == pair[1].1));
}

#[tokio::test(start_paused = true)]
async fn a_media_key_stops_once_its_member_leaves() {
    let call = start(Server {
        encrypted: true,
        states: vec![member_state(ALICE, "ALICE")],
        keys_fail: Mutex::new(usize::MAX),
        ..Server::default()
    })
    .await;
    wait_until(|| call.server.keys_sent().len() == 1).await;
    call.sync
        .send(SyncEvent::Member {
            room: ROOM.into(),
            state: left_state(ALICE, "ALICE"),
        })
        .unwrap();
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert!(call.server.keys_sent().len() <= 2);
}
