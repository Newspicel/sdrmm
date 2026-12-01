//! A bounded table of messages waiting for their missing parts.
//!
//! Every entry leaves exactly once: taken whole by its owner, or handed to the caller's `ended`
//! sink when it aged past its limit or was the oldest in a full table. Time is the caller's own
//! stream clock (samples, frames, units or seconds of signal), never the wall clock, so a replay
//! ages exactly as the live signal did.

use std::ops::{Deref, DerefMut, Sub};

/// Why an entry left the table without being taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    /// It waited longer than the table's age limit.
    Aged,
    /// The table was full and it was the oldest.
    Evicted,
}

/// A moment on the caller's stream clock.
pub trait Stamp: Copy + PartialOrd + Sub<Output = Self> {}

impl<T: Copy + PartialOrd + Sub<Output = T>> Stamp for T {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Since {
    Touched,
    Opened,
}

/// A moment and its place in the order of moments, so equal stamps still have an oldest.
#[derive(Clone, Copy)]
struct Mark<T> {
    at: T,
    order: u64,
}

struct Slot<K, V, T> {
    key: K,
    value: V,
    opened: Mark<T>,
    touched: Mark<T>,
}

/// At most `capacity` entries by key. A new key always gets in, pushing out the oldest; nothing
/// ever leaves unreported.
pub struct Pending<K, V, T = u64> {
    slots: Vec<Slot<K, V, T>>,
    capacity: usize,
    max_age: T,
    since: Since,
    latest: Option<T>,
    order: u64,
}

impl<K, V, T: Stamp> Pending<K, V, T> {
    /// A table whose entries end once they went `max_age` without a change.
    pub fn idle(capacity: usize, max_age: T) -> Self {
        Self::new(capacity, max_age, Since::Touched)
    }

    /// A table whose entries end `max_age` after they opened, however often they change.
    pub fn lifetime(capacity: usize, max_age: T) -> Self {
        Self::new(capacity, max_age, Since::Opened)
    }

    fn new(capacity: usize, max_age: T, since: Since) -> Self {
        let capacity = capacity.max(1);
        Self {
            slots: Vec::with_capacity(capacity),
            capacity,
            max_age,
            since,
            latest: None,
            order: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Hands every entry past its age to `ended`, oldest first.
    pub fn expire(&mut self, now: T, mut ended: impl FnMut(K, V, Ended)) {
        let now = self.clock(now);
        while let Some(index) = self.oldest(|table, slot| table.aged(slot, now)) {
            let slot = self.slots.swap_remove(index);
            ended(slot.key, slot.value, Ended::Aged);
        }
    }

    /// Opens a new entry, after ending what aged and, in a full table, the oldest. For keys
    /// matched by tolerance through [`Self::find`]; an exact key goes through [`Self::entry`].
    pub fn insert(
        &mut self,
        key: K,
        value: V,
        now: T,
        mut ended: impl FnMut(K, V, Ended),
    ) -> Held<'_, K, V, T> {
        self.expire(now, &mut ended);
        let now = self.clock(now);
        self.open(key, value, now, ended)
    }

    /// The first live entry `wanted` accepts, marked changed now.
    pub fn find(
        &mut self,
        now: T,
        mut wanted: impl FnMut(&K, &V) -> bool,
    ) -> Option<Held<'_, K, V, T>> {
        let now = self.clock(now);
        let index = self
            .slots
            .iter()
            .position(|slot| !self.aged(slot, now) && wanted(&slot.key, &slot.value))?;
        Some(self.touch(index, now))
    }

    /// Takes the first live entry `wanted` accepts.
    pub fn take_where(&mut self, mut wanted: impl FnMut(&K, &V) -> bool) -> Option<(K, V)> {
        let index = self
            .slots
            .iter()
            .position(|slot| self.live(slot) && wanted(&slot.key, &slot.value))?;
        let slot = self.slots.swap_remove(index);
        Some((slot.key, slot.value))
    }

    /// Takes every entry, oldest first, as when the signal they came from is gone.
    pub fn drain(&mut self) -> impl Iterator<Item = (K, V)> + '_ {
        self.slots.sort_unstable_by_key(|slot| slot.opened.order);
        self.slots.drain(..).map(|slot| (slot.key, slot.value))
    }

    fn open(
        &mut self,
        key: K,
        value: V,
        now: T,
        mut ended: impl FnMut(K, V, Ended),
    ) -> Held<'_, K, V, T> {
        if self.slots.len() >= self.capacity
            && let Some(index) = self.oldest(|_, _| true)
        {
            let slot = self.slots.swap_remove(index);
            ended(slot.key, slot.value, Ended::Evicted);
        }
        let mark = self.mark(now);
        self.slots.push(Slot {
            key,
            value,
            opened: mark,
            touched: mark,
        });
        Held {
            index: self.slots.len() - 1,
            table: self,
        }
    }

    fn touch(&mut self, index: usize, now: T) -> Held<'_, K, V, T> {
        let mark = self.mark(now);
        self.slots[index].touched = mark;
        Held { table: self, index }
    }

    /// Moves the clock to `now`, never back, so a stamp that runs backwards ages nothing early.
    fn clock(&mut self, now: T) -> T {
        let now = match self.latest {
            Some(latest) if now < latest => latest,
            _ => now,
        };
        self.latest = Some(now);
        now
    }

    fn mark(&mut self, at: T) -> Mark<T> {
        self.order += 1;
        Mark {
            at,
            order: self.order,
        }
    }

    fn age_mark(&self, slot: &Slot<K, V, T>) -> Mark<T> {
        match self.since {
            Since::Touched => slot.touched,
            Since::Opened => slot.opened,
        }
    }

    fn aged(&self, slot: &Slot<K, V, T>, now: T) -> bool {
        now - self.age_mark(slot).at > self.max_age
    }

    fn live(&self, slot: &Slot<K, V, T>) -> bool {
        self.latest.is_none_or(|now| !self.aged(slot, now))
    }

    fn oldest(&self, mut among: impl FnMut(&Self, &Slot<K, V, T>) -> bool) -> Option<usize> {
        self.slots
            .iter()
            .enumerate()
            .filter(|(_, slot)| among(self, slot))
            .min_by_key(|(_, slot)| self.age_mark(slot).order)
            .map(|(index, _)| index)
    }
}

impl<K: PartialEq, V, T: Stamp> Pending<K, V, T> {
    /// The entry for `key`, opened with `open` when there is none, marked changed now. Ends what
    /// aged first and, in a full table, the oldest, so a new key is never refused.
    pub fn entry(
        &mut self,
        key: K,
        now: T,
        open: impl FnOnce() -> V,
        mut ended: impl FnMut(K, V, Ended),
    ) -> Held<'_, K, V, T> {
        self.expire(now, &mut ended);
        let now = self.clock(now);
        match self.slots.iter().position(|slot| slot.key == key) {
            Some(index) => self.touch(index, now),
            None => self.open(key, open(), now, ended),
        }
    }

    /// The live entry for `key`, marked changed now.
    pub fn get(&mut self, key: &K, now: T) -> Option<Held<'_, K, V, T>> {
        self.find(now, |candidate, _| candidate == key)
    }

    /// The live entry for `key` as of `now`, left as it is.
    pub fn peek(&self, key: &K, now: T) -> Option<&V> {
        let now = match self.latest {
            Some(latest) if now < latest => latest,
            _ => now,
        };
        self.slots
            .iter()
            .find(|slot| slot.key == *key && !self.aged(slot, now))
            .map(|slot| &slot.value)
    }

    /// Takes the live entry for `key`.
    pub fn take(&mut self, key: &K) -> Option<V> {
        self.take_where(|candidate, _| candidate == key)
            .map(|(_, value)| value)
    }
}

/// One entry of a [`Pending`] table, to change or take.
pub struct Held<'a, K, V, T> {
    table: &'a mut Pending<K, V, T>,
    index: usize,
}

impl<'a, K, V, T> Held<'a, K, V, T> {
    pub fn key(&self) -> &K {
        &self.table.slots[self.index].key
    }

    /// The key itself, for one matched by tolerance that follows its signal, such as a carrier
    /// that drifts.
    pub fn key_mut(&mut self) -> &mut K {
        &mut self.table.slots[self.index].key
    }

    pub fn into_mut(self) -> &'a mut V {
        &mut self.table.slots[self.index].value
    }

    /// Takes the entry out of the table, complete.
    pub fn take(self) -> (K, V) {
        let slot = self.table.slots.swap_remove(self.index);
        (slot.key, slot.value)
    }
}

impl<K, V, T> Deref for Held<'_, K, V, T> {
    type Target = V;

    fn deref(&self) -> &V {
        &self.table.slots[self.index].value
    }
}

impl<K, V, T> DerefMut for Held<'_, K, V, T> {
    fn deref_mut(&mut self) -> &mut V {
        &mut self.table.slots[self.index].value
    }
}

#[cfg(test)]
mod tests;
