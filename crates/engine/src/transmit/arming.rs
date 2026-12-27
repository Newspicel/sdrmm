//! Transmitters asked for but not yet installed, so taking one off the air reaches it too.

struct Arming {
    id: u64,
    device_set: u32,
    node: String,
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
        self.last += 1;
        self.pending.push(Arming {
            id: self.last,
            device_set,
            node: node.to_owned(),
        });
        self.last
    }

    /// Whether arming `id` is still wanted.
    pub(super) fn holds(&self, id: u64) -> bool {
        self.pending.iter().any(|arming| arming.id == id)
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
