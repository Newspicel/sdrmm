use super::*;

const MAX_AGE: u64 = 5;
const CAPACITY: usize = 3;
const KEYS: u64 = 6;

/// A small xorshift, so the property runs the same sequences every time.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % sides
    }
}

/// What the table should hold: each open by its id, with its key, last change and order.
#[derive(Default)]
struct Model {
    open: Vec<Open>,
    order: u64,
    latest: u64,
    next_id: u64,
}

#[derive(Clone, Copy)]
struct Open {
    id: u64,
    key: u64,
    touched: u64,
    order: u64,
}

impl Model {
    fn clock(&mut self, now: u64) -> u64 {
        self.latest = self.latest.max(now);
        self.latest
    }

    fn touch(&mut self, id: u64) {
        self.order += 1;
        let (order, now) = (self.order, self.latest);
        if let Some(open) = self.open.iter_mut().find(|open| open.id == id) {
            open.touched = now;
            open.order = order;
        }
    }

    fn opened(&mut self, key: u64) -> u64 {
        self.order += 1;
        self.next_id += 1;
        self.open.push(Open {
            id: self.next_id,
            key,
            touched: self.latest,
            order: self.order,
        });
        self.next_id
    }

    fn leave(&mut self, id: u64) -> Open {
        let index = self.open.iter().position(|open| open.id == id);
        let Some(index) = index else {
            panic!("entry {id} left twice or never opened");
        };
        self.open.remove(index)
    }

    /// Checks one ending against the table as it stood: an aged entry really aged, an evicted
    /// one was the oldest of a full table.
    fn ended(&mut self, id: u64, why: Ended) {
        let oldest = self.open.iter().map(|open| open.order).min();
        let gone = self.leave(id);
        match why {
            Ended::Aged => assert!(self.latest - gone.touched > MAX_AGE, "aged early"),
            Ended::Evicted => {
                assert_eq!(Some(gone.order), oldest, "evicted one that was not oldest");
                assert_eq!(
                    self.open.len() + 1,
                    CAPACITY,
                    "evicted from a table not full"
                );
            }
        }
    }
}

type Ends = Vec<(u64, u64, Ended)>;

fn step(table: &mut Pending<u64, u64>, model: &mut Model, dice: &mut Dice, now: u64) {
    let key = dice.roll(KEYS);
    let mut ends: Ends = Vec::new();
    match dice.roll(5) {
        0 | 1 => {
            let id = model.next_id + 1;
            let held = table.entry(key, now, || id, |key, id, why| ends.push((key, id, why)));
            let found = *held;
            model.clock(now);
            for &(_, gone, why) in &ends {
                model.ended(gone, why);
            }
            if found == id {
                model.opened(key);
            } else {
                assert_eq!(
                    model.open.iter().find(|o| o.id == found).map(|o| o.key),
                    Some(key)
                );
                model.touch(found);
            }
        }
        2 => {
            let found = table.take(&key);
            let live = model
                .open
                .iter()
                .find(|open| open.key == key && model.latest - open.touched <= MAX_AGE)
                .map(|open| open.id);
            assert_eq!(found, live, "take saw a different entry");
            if let Some(id) = found {
                model.leave(id);
            }
        }
        3 => {
            table.expire(now, |key, id, why| ends.push((key, id, why)));
            model.clock(now);
            for &(_, gone, why) in &ends {
                assert_eq!(why, Ended::Aged);
                model.ended(gone, why);
            }
            let latest = model.latest;
            assert!(
                model
                    .open
                    .iter()
                    .all(|open| latest - open.touched <= MAX_AGE)
            );
        }
        _ => {
            if let Some(held) = table.get(&key, now) {
                let id = *held;
                model.clock(now);
                model.touch(id);
            } else {
                model.clock(now);
            }
        }
    }
    assert!(table.len() <= CAPACITY, "table grew past its capacity");
    assert_eq!(table.len(), model.open.len());
}

#[test]
fn every_entry_leaves_once_never_early_and_eviction_takes_the_oldest() {
    for seed in 1..=200 {
        let mut dice = Dice(0x9E37_79B9_7F4A_7C15 ^ seed);
        let mut table = Pending::idle(CAPACITY, MAX_AGE);
        let mut model = Model::default();
        let mut now = 0u64;
        for _ in 0..400 {
            now = match dice.roll(10) {
                0 => now.saturating_sub(3),
                _ => now + dice.roll(4),
            };
            step(&mut table, &mut model, &mut dice, now);
        }
        for (_, id) in table.drain() {
            model.leave(id);
        }
        assert!(model.open.is_empty(), "an entry never left");
    }
}

#[test]
fn a_full_table_never_refuses_a_new_key() {
    let mut table = Pending::idle(2, 100u64);
    let mut ended = Vec::new();
    for key in 0..9u16 {
        table.entry(
            key,
            u64::from(key),
            || key,
            |key, _, why| ended.push((key, why)),
        );
    }
    assert_eq!(table.take(&8), Some(8));
    assert_eq!(ended.len(), 7);
    assert!(ended.iter().all(|&(_, why)| why == Ended::Evicted));
    assert_eq!(
        ended.iter().map(|&(key, _)| key).collect::<Vec<_>>(),
        (0..7).collect::<Vec<_>>()
    );
}

#[test]
fn a_lifetime_table_ages_from_the_open_however_often_it_changes() {
    let mut table = Pending::lifetime(4, 10.0);
    let mut ended = Vec::new();
    table.entry("a", 0.0, || 1, |_, _, _| {});
    for now in [4.0, 8.0] {
        assert!(table.get(&"a", now).is_some());
    }
    table.expire(10.5, |key, _, why| ended.push((key, why)));
    assert_eq!(ended, [("a", Ended::Aged)]);
}

#[test]
fn an_idle_table_keeps_what_keeps_changing() {
    let mut table = Pending::idle(4, 10u32);
    table.entry('a', 0, || 1, |_, _, _| panic!("nothing ends"));
    for now in [8, 16, 24] {
        *table.get(&'a', now).expect("still waiting") += 1;
    }
    assert_eq!(table.peek(&'a', 34), Some(&4));
    assert_eq!(table.peek(&'a', 35), None);
}

#[test]
fn a_tolerance_key_follows_its_signal() {
    let mut table = Pending::idle(4, 1.0);
    table.insert(1000.0, "x", 0.0, |_, _, _| {});
    let mut held = table
        .find(0.5, |freq, _| (freq - 1_400.0f64).abs() < 500.0)
        .expect("near");
    *held.key_mut() = 1_400.0;
    assert_eq!(held.take(), (1_400.0, "x"));
    assert!(table.is_empty());
}
