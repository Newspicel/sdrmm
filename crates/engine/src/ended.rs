//! Takes the engine ended itself, kept until the part that asked for them takes how they ended.

use std::sync::{Mutex, MutexGuard, PoisonError};

use tokio::sync::watch;

use crate::{ChannelAudioRecording, Engine, NetworkExportState};

/// What a take recorded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Taken {
    /// A channel's baseband.
    ChannelBaseband { device_set: u32, channel: u32 },
    /// The baseband of the encoder node named.
    EncoderBaseband(String),
    /// Audio, for the recorder node named.
    Audio { recorder: String },
    /// A radio's IQ, for the recorder node that asked, if one did.
    Iq { recorder: Option<String> },
    /// What the network export node named sent.
    NetworkExport { node: String },
}

/// A take or export the engine ended itself, so no stop told how it ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndedTake {
    pub taken: Taken,
    pub fault: Option<String>,
}

/// With nobody taking them, the oldest ended take goes once this many wait.
const MOST_WAITING: usize = 256;

#[derive(Default)]
pub(crate) struct EndedTakes {
    held: Mutex<Vec<EndedTake>>,
    waiting: watch::Sender<bool>,
}

impl EndedTakes {
    fn keep(&self, take: EndedTake) {
        let mut held = self.lock();
        if held.len() >= MOST_WAITING {
            let lost = held.remove(0);
            tracing::warn!(?lost, "nobody took an ended take");
        }
        held.push(take);
        self.waiting.send_replace(true);
    }

    fn take(&self) -> Vec<EndedTake> {
        let mut held = self.lock();
        self.waiting.send_if_modified(|waiting| {
            *waiting = false;
            false
        });
        std::mem::take(&mut *held)
    }

    fn lock(&self) -> MutexGuard<'_, Vec<EndedTake>> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Engine {
    /// The takes the engine ended itself since the last call, oldest first.
    #[must_use]
    pub fn take_ended(&self) -> Vec<EndedTake> {
        self.ended.take()
    }

    /// True while an ended take waits for [`Engine::take_ended`]. Each new one notifies, and
    /// taking them does not.
    #[must_use]
    pub fn ended_waiting(&self) -> watch::Receiver<bool> {
        self.ended.waiting.subscribe()
    }

    /// Keeps how a take the engine ended itself came out.
    pub(crate) fn ended(&self, taken: Taken, fault: Option<String>) {
        if let Some(fault) = &fault {
            tracing::warn!(?taken, %fault, "a take the engine ended closed with a fault");
        }
        self.ended.keep(EndedTake { taken, fault });
    }

    /// Ends an audio take whose source went from under it.
    pub(crate) fn end_audio(&self, recording: ChannelAudioRecording) {
        let status = recording.join();
        self.ended(
            Taken::Audio {
                recorder: status.node,
            },
            status.error,
        );
    }

    /// Ends a network export whose source went from under it.
    pub(crate) fn end_export(&self, mut export: NetworkExportState) {
        export.join();
        self.ended(
            Taken::NetworkExport {
                node: export.node.clone(),
            },
            export.shared.error(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn take(channel: u32) -> EndedTake {
        EndedTake {
            taken: Taken::ChannelBaseband {
                device_set: 0,
                channel,
            },
            fault: None,
        }
    }

    #[test]
    fn each_ended_take_notifies_and_taking_them_does_not() {
        let ended = EndedTakes::default();
        let mut waiting = ended.waiting.subscribe();
        ended.keep(take(1));
        ended.keep(take(2));
        assert!(waiting.has_changed().expect("open"));
        assert!(*waiting.borrow_and_update());
        assert_eq!(ended.take(), [take(1), take(2)]);
        assert!(!waiting.has_changed().expect("open"), "taking notified");
        assert!(!*waiting.borrow());
        assert!(ended.take().is_empty());
        ended.keep(take(3));
        assert!(waiting.has_changed().expect("open"));
    }

    #[test]
    fn the_oldest_goes_once_too_many_wait() {
        let ended = EndedTakes::default();
        for channel in 0..=MOST_WAITING as u32 {
            ended.keep(take(channel));
        }
        let held = ended.take();
        assert_eq!(held.len(), MOST_WAITING);
        assert_eq!(held.first(), Some(&take(1)));
    }
}
