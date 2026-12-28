//! Heavy work a decoder hands to a thread beside the DSP thread, its results back in order.

use std::{
    thread::{self, Thread},
    time::Duration,
};

use rtrb::{Consumer, Producer, PushError, RingBuffer};

use crate::helper;

/// How long the DSP thread sleeps between two looks for a free slot. It sleeps rather than
/// parks, for a park would take the wake its engine sends.
const LOOK_AGAIN: Duration = Duration::from_micros(100);

/// One kind of work and the state it carries from one slot to the next.
pub trait Work: Send + 'static {
    /// What goes in and what comes out, in storage used over and over.
    type Slot: Send + 'static;

    fn run(&mut self, slot: &mut Self::Slot);
}

struct Job<S> {
    slot: Box<S>,
    epoch: u32,
    finished: bool,
}

/// Runs a [`Work`] beside the DSP thread, or on it where a thread gains nothing. Results come
/// back in the order handed over. With every slot in use the DSP thread waits for the oldest,
/// so nothing is dropped here: falling behind shows as the samples the engine skips.
pub struct Offload<W: Work> {
    line: Line<W>,
}

enum Line<W: Work> {
    Here { work: Box<W>, slot: Box<W::Slot> },
    Beside(Beside<W::Slot>),
}

impl<W: Work> Offload<W> {
    /// `beside` asks for a thread, called `name`, with `slots` slots. Without it, or when no
    /// thread starts, each slot is worked where it is submitted.
    pub fn new(
        name: &str,
        beside: bool,
        work: W,
        slots: usize,
        slot: impl Fn() -> W::Slot,
    ) -> Self {
        let line = if beside {
            Beside::start(name, work, slots, &slot).map_or_else(
                |work| Line::Here {
                    work,
                    slot: Box::new(slot()),
                },
                Line::Beside,
            )
        } else {
            Line::Here {
                work: Box::new(work),
                slot: Box::new(slot()),
            }
        };
        Self { line }
    }

    /// Fills a slot and hands it over. `each` gets every result that is back, oldest first, or
    /// `None` for one lost to a panic, whose work state is then not to be trusted.
    pub fn submit(
        &mut self,
        fill: impl FnOnce(&mut W::Slot),
        mut each: impl FnMut(Option<&mut W::Slot>),
    ) {
        match &mut self.line {
            Line::Here { work, slot } => {
                fill(slot);
                work.run(slot);
                each(Some(slot));
            }
            Line::Beside(beside) => beside.submit(fill, &mut each),
        }
    }

    /// Hands every result that is back to `each`, waiting for none.
    pub fn collect(&mut self, mut each: impl FnMut(Option<&mut W::Slot>)) {
        if let Line::Beside(beside) = &mut self.line {
            while beside.take(&mut each) {}
        }
    }

    /// Waits for everything handed over, as the input ends.
    pub fn finish(&mut self, mut each: impl FnMut(Option<&mut W::Slot>)) {
        if let Line::Beside(beside) = &mut self.line {
            while beside.wanted > 0 {
                beside.wait(&mut each);
            }
        }
    }

    /// Forgets everything handed over and not yet back. Returns how many slots that was.
    pub fn discard(&mut self) -> usize {
        match &mut self.line {
            Line::Here { .. } => 0,
            Line::Beside(beside) => {
                beside.epoch = beside.epoch.wrapping_add(1);
                std::mem::take(&mut beside.wanted)
            }
        }
    }
}

struct Beside<S> {
    orders: Producer<Job<S>>,
    wake: Wake,
    done: Consumer<Job<S>>,
    free: Vec<Box<S>>,
    epoch: u32,
    /// Slots out of the current epoch.
    wanted: usize,
}

/// Wakes the thread once more as it goes, after the orders before it are gone, so it ends.
struct Wake(Thread);

impl Drop for Wake {
    fn drop(&mut self) {
        self.0.unpark();
    }
}

impl<S: Send + 'static> Beside<S> {
    /// Hands `work` back when no thread starts.
    fn start<W: Work<Slot = S>>(
        name: &str,
        work: W,
        slots: usize,
        slot: &impl Fn() -> S,
    ) -> Result<Self, Box<W>> {
        let slots = slots.max(1);
        let (orders, incoming) = RingBuffer::new(slots);
        let (outgoing, done) = RingBuffer::new(slots);
        let (mut hand, taken) = RingBuffer::new(1);
        let spawned = thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || serve::<W>(taken, incoming, outgoing));
        let work = Box::new(work);
        let Ok(handle) = spawned else {
            return Err(work);
        };
        if let Err(PushError::Full(work)) = hand.push(work) {
            return Err(work);
        }
        handle.thread().unpark();
        Ok(Self {
            orders,
            wake: Wake(handle.thread().clone()),
            done,
            free: (0..slots).map(|_| Box::new(slot())).collect(),
            epoch: 0,
            wanted: 0,
        })
    }

    fn submit(&mut self, fill: impl FnOnce(&mut S), each: &mut impl FnMut(Option<&mut S>)) {
        while self.take(each) {}
        while self.free.is_empty() && !self.done.is_abandoned() {
            self.wait(each);
        }
        let Some(mut slot) = self.free.pop() else {
            self.lose(each);
            each(None);
            return;
        };
        fill(&mut slot);
        let job = Job {
            slot,
            epoch: self.epoch,
            finished: false,
        };
        if let Err(PushError::Full(job)) = self.orders.push(job) {
            self.free.push(job.slot);
            each(None);
            return;
        }
        self.wanted += 1;
        self.wake.0.unpark();
    }

    /// Takes one slot back; false when none is.
    fn take(&mut self, each: &mut impl FnMut(Option<&mut S>)) -> bool {
        let Ok(mut job) = self.done.pop() else {
            return false;
        };
        if job.epoch == self.epoch {
            self.wanted -= 1;
            each(job.finished.then_some(&mut *job.slot));
        }
        self.free.push(job.slot);
        true
    }

    /// Waits for one slot to come back, or for the news that none will.
    fn wait(&mut self, each: &mut impl FnMut(Option<&mut S>)) {
        loop {
            let gone = self.done.is_abandoned();
            if self.take(each) {
                return;
            }
            if gone {
                self.lose(each);
                return;
            }
            thread::sleep(LOOK_AGAIN);
        }
    }

    fn lose(&mut self, each: &mut impl FnMut(Option<&mut S>)) {
        for _ in 0..std::mem::take(&mut self.wanted) {
            each(None);
        }
    }
}

/// Works slot after slot until the channel is gone. A panic marks its slot and is kept as the
/// thread's fault, and the thread serves on.
fn serve<W: Work>(
    mut taken: Consumer<Box<W>>,
    mut orders: Consumer<Job<W::Slot>>,
    mut done: Producer<Job<W::Slot>>,
) {
    let Some(mut work) = next(&mut taken) else {
        return;
    };
    while let Some(mut job) = next(&mut orders) {
        job.finished = helper::unit(|| work.run(&mut job.slot)).is_some();
        if done.push(job).is_err() {
            return;
        }
    }
}

/// Parks until something comes, or returns `None` once nothing can.
fn next<T>(queue: &mut Consumer<T>) -> Option<T> {
    loop {
        let gone = queue.is_abandoned();
        if let Ok(item) = queue.pop() {
            return Some(item);
        }
        if gone {
            return None;
        }
        thread::park();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sums what it was given, so a result tells whether the work ran in order.
    struct Sum(u64);

    #[derive(Default)]
    struct Item {
        add: u64,
        slow: bool,
        total: u64,
    }

    impl Work for Sum {
        type Slot = Item;

        fn run(&mut self, item: &mut Item) {
            assert!(item.add != u64::MAX, "a bad item");
            if item.slow {
                thread::sleep(Duration::from_millis(2));
            }
            self.0 += item.add;
            item.total = self.0;
        }
    }

    fn totals(beside: bool, items: u64, slow: bool) -> Vec<Option<u64>> {
        let mut line = Offload::new("offload-order", beside, Sum(0), 3, Item::default);
        let mut out = Vec::new();
        for add in 0..items {
            line.submit(
                |item| (item.add, item.slow) = (add, slow),
                |item| out.push(item.map(|item| item.total)),
            );
        }
        line.finish(|item| out.push(item.map(|item| item.total)));
        out
    }

    #[test]
    fn a_thread_gives_what_the_dsp_thread_would_in_the_same_order() {
        let here = totals(false, 200, false);
        assert_eq!(here.len(), 200);
        assert_eq!(totals(true, 200, false), here);
    }

    #[test]
    fn with_every_slot_in_use_the_caller_waits_and_loses_nothing() {
        assert_eq!(totals(true, 12, true), totals(false, 12, false));
    }

    #[test]
    fn a_panic_is_told_in_its_place_and_the_thread_works_on() {
        let mut line = Offload::new("offload-panic", true, Sum(0), 4, Item::default);
        let mut out = Vec::new();
        for add in [1, u64::MAX, 2] {
            line.submit(
                |item| item.add = add,
                |item| out.push(item.map(|item| item.total)),
            );
        }
        line.finish(|item| out.push(item.map(|item| item.total)));
        assert_eq!(out, [Some(1), None, Some(3)]);
        assert!(
            helper::faults()
                .iter()
                .any(|fault| fault.thread == "offload-panic")
        );
    }

    #[test]
    fn what_was_discarded_never_comes_back() {
        let mut line = Offload::new("offload-discard", true, Sum(0), 4, Item::default);
        let mut early = 0;
        for _ in 0..3 {
            line.submit(|item| (item.add, item.slow) = (1, true), |_| early += 1);
        }
        assert_eq!(line.discard() + early, 3);
        let mut out = Vec::new();
        line.submit(
            |item| (item.add, item.slow) = (10, false),
            |item| out.push(item.map(|item| item.total)),
        );
        line.finish(|item| out.push(item.map(|item| item.total)));
        assert_eq!(out, [Some(13)]);
    }

    #[test]
    fn the_thread_ends_with_its_channel() {
        struct Held(std::sync::Arc<()>);
        impl Work for Held {
            type Slot = ();
            fn run(&mut self, (): &mut ()) {
                assert!(std::sync::Arc::strong_count(&self.0) > 0);
            }
        }
        let held = std::sync::Arc::new(());
        let line = Offload::new("offload-end", true, Held(held.clone()), 1, || ());
        drop(line);
        for _ in 0..2_000 {
            if std::sync::Arc::strong_count(&held) == 1 {
                return;
            }
            thread::sleep(Duration::from_millis(1));
        }
        panic!("the thread still holds its work");
    }
}
