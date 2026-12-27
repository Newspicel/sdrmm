//! Transmitters asked for but not yet installed, so taking one off the air reaches it too.

use super::TransmitRequest;

struct Arming {
    id: u64,
    device_set: u32,
    node: String,
    /// What comes back, for a transmitter off the air while its radio restarts.
    paused: Option<TransmitRequest>,
}

#[derive(Default)]
pub(crate) struct Armings {
    last: u64,
    pending: Vec<Arming>,
    closed: bool,
}

impl Armings {
    /// Registers `node` as arming on `device_set`, in place of what it armed on another radio.
    pub(super) fn begin(&mut self, device_set: u32, node: &str) -> u64 {
        self.pending
            .retain(|arming| arming.node != node || arming.device_set == device_set);
        self.push(device_set, node, None)
    }

    /// Registers `request` as about to come back on `device_set`, so what is asked of it
    /// meanwhile reaches it.
    pub(super) fn pause(&mut self, device_set: u32, request: TransmitRequest) -> u64 {
        let node = request.node.clone();
        self.push(device_set, &node, Some(request))
    }

    fn push(&mut self, device_set: u32, node: &str, paused: Option<TransmitRequest>) -> u64 {
        self.last += 1;
        self.pending.push(Arming {
            id: self.last,
            device_set,
            node: node.to_owned(),
            paused,
        });
        self.last
    }

    /// What paused arming `id` comes back as, while it is still wanted.
    pub(super) fn paused(&self, id: u64) -> Option<&TransmitRequest> {
        let arming = self.pending.iter().find(|arming| arming.id == id)?;
        arming.paused.as_ref()
    }

    /// What the paused transmitter of `device_set` comes back as.
    pub(super) fn paused_on(&mut self, device_set: u32) -> Option<&mut TransmitRequest> {
        self.pending
            .iter_mut()
            .filter(|arming| arming.device_set == device_set)
            .find_map(|arming| arming.paused.as_mut())
    }

    pub(super) fn all_paused(&self) -> impl Iterator<Item = (u32, &TransmitRequest)> {
        self.pending
            .iter()
            .filter_map(|arming| Some((arming.device_set, arming.paused.as_ref()?)))
    }

    /// Whether arming `id` is still wanted.
    pub(super) fn holds(&self, id: u64) -> bool {
        self.pending.iter().any(|arming| arming.id == id)
    }

    /// Whether paused arming `id` is still wanted and nothing else arms its node or its radio.
    pub(super) fn resumes(&self, id: u64) -> bool {
        let Some(paused) = self.pending.iter().find(|arming| arming.id == id) else {
            return false;
        };
        !self.pending.iter().any(|arming| {
            arming.id != id
                && (arming.node == paused.node || arming.device_set == paused.device_set)
        })
    }

    pub(super) fn end(&mut self, id: u64) {
        self.pending.retain(|arming| arming.id != id);
    }

    /// Calls off what arms on `device_set`, for `node` alone if named. True if anything did.
    pub(crate) fn call_off(&mut self, device_set: u32, node: Option<&str>) -> bool {
        let before = self.pending.len();
        self.pending.retain(|arming| {
            arming.device_set != device_set || node.is_some_and(|node| arming.node != node)
        });
        self.pending.len() != before
    }

    /// Calls off everything that arms and lets nothing arm from here on.
    pub(super) fn close(&mut self) {
        self.pending.clear();
        self.closed = true;
    }

    pub(super) const fn closed(&self) -> bool {
        self.closed
    }

    pub(crate) fn on(&self, device_set: u32) -> bool {
        self.pending
            .iter()
            .any(|arming| arming.device_set == device_set)
    }

    /// The radio `node` is arming on, once per request for it.
    pub(super) fn radios(&self, node: &str) -> impl Iterator<Item = u32> {
        self.pending
            .iter()
            .filter(move |arming| arming.node == node)
            .map(|arming| arming.device_set)
    }
}
