use std::{sync::Arc, time::Instant};

use sdrmm_wire::{
    DrawnFace, MAX_NODES, POINTER_BURST, POINTER_RATE_HZ, Pointer, ServerEvent, valid_author,
};
use tokio::sync::broadcast;

use super::{LIMIT_ERROR_EVERY, Outbox, Session, phone::RateBudget, text_event};
use crate::{
    presence::{Presence, PresenceEvent},
    supervise::{self, Owned},
};

const BAD_AUTHOR: &str = "Present needs a short author key";
const NOT_PRESENT: &str = "Send Present before Point";
const POINTER_TOO_BIG: &str = "Pointer names too many nodes";
const TOO_MANY_FACES: &str = "Too many drawn nodes in one report";
const POINTER_TOO_FAST: &str = "Pointer updates are limited to 30 Hz";
pub(super) const PRESENT_TOO_FAST: &str = "Present is limited to 1 Hz";
const PRESENT_BURST: f64 = 4.0;
const PRESENT_RATE_HZ: f64 = 1.0;

/// A session's place in the presence list, left on drop however the session ends.
pub(super) struct PeerLink {
    pub(super) id: u32,
    presence: Arc<Presence>,
    fallback: String,
    task: Option<Owned<()>>,
    budget: RateBudget,
    present_budget: RateBudget,
    presented: Option<(String, String)>,
    last_limit_error: Option<Instant>,
}

impl PeerLink {
    pub(super) fn new(presence: Arc<Presence>, fallback: String) -> Self {
        Self {
            id: presence.connect(),
            presence,
            fallback,
            task: None,
            budget: RateBudget::new(f64::from(POINTER_BURST), f64::from(POINTER_RATE_HZ)),
            present_budget: RateBudget::new(PRESENT_BURST, PRESENT_RATE_HZ),
            presented: None,
            last_limit_error: None,
        }
    }

    /// Whether a refusal for going too fast is due: a flood earns one a `LIMIT_ERROR_EVERY`.
    fn refusal_due(&mut self) -> bool {
        let now = Instant::now();
        let due = self
            .last_limit_error
            .is_none_or(|last| now.duration_since(last) >= LIMIT_ERROR_EVERY);
        if due {
            self.last_limit_error = Some(now);
        }
        due
    }
}

impl Drop for PeerLink {
    fn drop(&mut self) {
        self.presence.leave(self.id);
    }
}

impl Session {
    pub(super) fn present(&mut self, author: &str, name: &str) {
        if !valid_author(author) {
            self.send_error(BAD_AUTHOR);
            return;
        }
        let name = self.identity.user().map_or(name, |user| user.name.as_str());
        let unchanged = self
            .peer
            .presented
            .as_ref()
            .is_some_and(|(held_author, held_name)| held_author == author && held_name == name);
        if unchanged {
            return;
        }
        if !self.peer.present_budget.take() {
            if self.peer.refusal_due() {
                self.send_error(PRESENT_TOO_FAST);
            }
            return;
        }
        let presence = self.state.presence.clone();
        if self.peer.task.is_none() {
            self.peer.task = Some(spawn_presence(
                presence.subscribe(),
                self.out.clone(),
                self.peer.id,
                presence.clone(),
            ));
        }
        presence.present(self.peer.id, author, name, &self.peer.fallback);
        self.peer.presented = Some((author.to_owned(), name.to_owned()));
    }

    pub(super) fn drawn_faces(&self, workspace: i64, faces: Vec<DrawnFace>) {
        if faces.len() > MAX_NODES {
            self.send_error(TOO_MANY_FACES);
            return;
        }
        let resolved = self.state.resolved.current();
        if resolved.events.workspace == Some(workspace) {
            self.state.faces.report(workspace, &resolved.graph, faces);
        }
    }

    pub(super) fn point(&mut self, pointer: Pointer) {
        if !pointer.fits() {
            self.send_error(POINTER_TOO_BIG);
            return;
        }
        if !self.peer.budget.take() {
            if self.peer.refusal_due() {
                self.send_error(POINTER_TOO_FAST);
            }
            return;
        }
        if !self.state.presence.point(self.peer.id, pointer) {
            self.send_error(NOT_PRESENT);
        }
    }
}

fn spawn_presence(
    mut events: broadcast::Receiver<PresenceEvent>,
    out: Outbox,
    me: u32,
    presence: Arc<Presence>,
) -> Owned<()> {
    supervise::spawn("presence", async move {
        loop {
            let sent = match events.recv().await {
                Ok(PresenceEvent::Peers(peers)) => {
                    let listed = ServerEvent::Peers {
                        you: me,
                        peers: peers.to_vec(),
                    };
                    out.send(text_event(&listed))
                }
                Ok(PresenceEvent::Pointer { peer, pointer }) if peer != me => {
                    let moved = ServerEvent::PeerPointer {
                        peer,
                        pointer: (*pointer).clone(),
                    };
                    out.send_pointer(peer, text_event(&moved))
                }
                Ok(PresenceEvent::Pointer { .. }) => Ok(()),
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    let listed = ServerEvent::Peers {
                        you: me,
                        peers: presence.peers().to_vec(),
                    };
                    out.send(text_event(&listed))
                }
                Err(broadcast::error::RecvError::Closed) => break,
            };
            if sent.is_err() {
                break;
            }
        }
    })
}
