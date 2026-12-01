//! Parts of unfinished messages, in room held at construction.
//!
//! A [`Pending`](super::pending::Pending) table says which messages wait; this keeps what has
//! come of each, so a part that arrives allocates nothing. A full store refuses the new part and
//! says so: the caller counts the loss and ends that message short. A message that leaves its
//! table gives its room back with [`Parts::release`].

/// One unfinished message's claim on a [`Parts`] store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PartsId(u64);

#[derive(Clone, Copy)]
struct Run {
    owner: PartsId,
    order: u32,
    start: usize,
    len: usize,
}

/// The parts of every waiting message, each filed under its message and its place in it.
pub struct Parts {
    bytes: Vec<u8>,
    runs: Vec<Run>,
    room: usize,
    most: usize,
    opened: u64,
}

impl Parts {
    /// A store of up to `parts` parts and `bytes` bytes over all its messages.
    #[must_use]
    pub fn holding(bytes: usize, parts: usize) -> Self {
        Self {
            bytes: Vec::with_capacity(bytes),
            runs: Vec::with_capacity(parts),
            room: bytes,
            most: parts,
            opened: 0,
        }
    }

    /// A claim for a new message. It takes no room until a part is filed.
    pub fn open(&mut self) -> PartsId {
        self.opened += 1;
        PartsId(self.opened)
    }

    /// Files `bytes` as part `order` of `owner`, in place of one already there. False when the
    /// store has no room for it: nothing changed, and the loss is the caller's to count.
    #[must_use]
    pub fn file(&mut self, owner: PartsId, order: u32, bytes: &[u8]) -> bool {
        let old = self.position(owner, order);
        let freed = old.map_or(0, |index| self.runs[index].len);
        let full = old.is_none() && self.runs.len() >= self.most;
        if full || self.bytes.len() - freed + bytes.len() > self.room {
            return false;
        }
        if let Some(index) = old {
            self.remove(index);
        }
        self.runs.push(Run {
            owner,
            order,
            start: self.bytes.len(),
            len: bytes.len(),
        });
        self.bytes.extend_from_slice(bytes);
        true
    }

    #[must_use]
    pub fn has(&self, owner: PartsId, order: u32) -> bool {
        self.position(owner, order).is_some()
    }

    /// How many parts `owner` has.
    #[must_use]
    pub fn count(&self, owner: PartsId) -> usize {
        self.owned(owner).count()
    }

    /// How many bytes the parts of `owner` come to.
    #[must_use]
    pub fn len_of(&self, owner: PartsId) -> usize {
        self.owned(owner).map(|run| run.len).sum()
    }

    /// The parts of `owner` with their places, lowest place first.
    pub fn of(&self, owner: PartsId) -> impl Iterator<Item = (u32, &[u8])> {
        let mut after = None;
        std::iter::from_fn(move || {
            let next = self
                .owned(owner)
                .filter(|run| after.is_none_or(|after| run.order > after))
                .min_by_key(|run| run.order)?;
            after = Some(next.order);
            Some((next.order, &self.bytes[next.start..next.start + next.len]))
        })
    }

    /// Appends the parts of `owner` to `out`, lowest place first.
    pub fn join_into(&self, owner: PartsId, out: &mut Vec<u8>) {
        for (_, part) in self.of(owner) {
            out.extend_from_slice(part);
        }
    }

    /// The parts of `owner` as one run of bytes, lowest place first.
    #[must_use]
    pub fn joined(&self, owner: PartsId) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.len_of(owner));
        self.join_into(owner, &mut out);
        out
    }

    /// The parts of `owner` as one text, lowest place first. Parts filed from text join back
    /// into that text; any other bytes are read as UTF-8 with what is not replaced.
    #[must_use]
    pub fn text(&self, owner: PartsId) -> String {
        String::from_utf8(self.joined(owner))
            .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
    }

    /// Gives back the room of `owner`, whose message left its table.
    pub fn release(&mut self, owner: PartsId) {
        let mut end = 0;
        for run in &mut self.runs {
            if run.owner == owner {
                continue;
            }
            self.bytes.copy_within(run.start..run.start + run.len, end);
            run.start = end;
            end += run.len;
        }
        self.bytes.truncate(end);
        self.runs.retain(|run| run.owner != owner);
    }

    /// Bytes filed, of the [`Self::room`] held.
    #[must_use]
    pub fn used(&self) -> usize {
        self.bytes.len()
    }

    #[must_use]
    pub fn room(&self) -> usize {
        self.room
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.runs.is_empty()
    }

    fn owned(&self, owner: PartsId) -> impl Iterator<Item = &Run> {
        self.runs.iter().filter(move |run| run.owner == owner)
    }

    fn position(&self, owner: PartsId, order: u32) -> Option<usize> {
        self.runs
            .iter()
            .position(|run| run.owner == owner && run.order == order)
    }

    fn remove(&mut self, index: usize) {
        let gone = self.runs.remove(index);
        self.bytes.drain(gone.start..gone.start + gone.len);
        for run in &mut self.runs[index..] {
            run.start -= gone.len;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn joined(parts: &Parts, owner: PartsId) -> Vec<u8> {
        parts.joined(owner)
    }

    #[test]
    fn parts_come_back_in_their_places_however_they_came() {
        let mut parts = Parts::holding(64, 8);
        let (a, b) = (parts.open(), parts.open());
        assert!(parts.file(a, 2, b"C"));
        assert!(parts.file(b, 0, b"xy"));
        assert!(parts.file(a, 0, b"A"));
        assert!(parts.file(a, 1, b"B"));
        assert_eq!(joined(&parts, a), b"ABC");
        assert_eq!(joined(&parts, b), b"xy");
        assert_eq!(parts.text(a), "ABC");
        assert_eq!(parts.count(a), 3);
        assert_eq!(parts.len_of(a), 3);
        assert!(parts.has(a, 1) && !parts.has(b, 1));
        let places: Vec<u32> = parts.of(a).map(|(place, _)| place).collect();
        assert_eq!(places, [0, 1, 2]);
    }

    #[test]
    fn a_part_filed_again_takes_the_place_of_the_first() {
        let mut parts = Parts::holding(8, 2);
        let (a, b) = (parts.open(), parts.open());
        assert!(parts.file(a, 0, b"old"));
        assert!(parts.file(b, 0, b"keep"));
        assert!(parts.file(a, 0, b"new!"));
        assert_eq!(joined(&parts, a), b"new!");
        assert_eq!(joined(&parts, b), b"keep");
        assert_eq!(parts.used(), 8);
    }

    #[test]
    fn a_full_store_refuses_the_part_and_keeps_what_it_has() {
        let mut parts = Parts::holding(4, 2);
        let a = parts.open();
        assert!(parts.file(a, 0, b"abc"));
        assert!(!parts.file(a, 1, b"de"), "no room for two more bytes");
        assert!(!parts.file(a, 0, b"abcde"), "nor for a longer first part");
        assert!(parts.file(a, 1, b"d"));
        assert!(!parts.file(a, 2, b""), "no third part");
        assert_eq!(joined(&parts, a), b"abcd");
    }

    #[test]
    fn a_message_that_leaves_gives_its_room_back() {
        let mut parts = Parts::holding(6, 3);
        let (a, b) = (parts.open(), parts.open());
        assert!(parts.file(a, 0, b"aa"));
        assert!(parts.file(b, 0, b"bb"));
        assert!(parts.file(a, 1, b"AA"));
        parts.release(a);
        assert_eq!(parts.used(), 2);
        assert_eq!(joined(&parts, b), b"bb");
        let c = parts.open();
        assert!(parts.file(c, 0, b"cccc"));
        parts.release(b);
        parts.release(c);
        assert!(parts.is_empty());
        assert_eq!(parts.used(), 0);
    }
}
