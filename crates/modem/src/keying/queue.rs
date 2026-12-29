use std::{collections::VecDeque, fmt};

pub const MAX_QUEUE_S: f64 = 5.0;

/// How long a text mode's queue may run: one over of a slow mode outlasts the bound a voice
/// queue keeps.
pub const MAX_TEXT_S: f64 = 60.0;

/// A transmitter was handed more than it may hold: nothing of the offer was taken.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QueueFull {
    pub mode: &'static str,
    pub queued: usize,
    pub limit_s: f64,
}

impl fmt::Display for QueueFull {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} transmit queue holds at most {} s, {} items queued",
            self.mode, self.limit_s, self.queued
        )
    }
}

impl std::error::Error for QueueFull {}

/// What a modulator still has to send, bounded so a stalled radio cannot grow it without end.
pub struct TxQueue<T> {
    mode: &'static str,
    capacity: usize,
    limit_s: f64,
    items: VecDeque<T>,
}

impl<T> TxQueue<T> {
    #[must_use]
    pub fn new(mode: &'static str, rate: f64) -> Self {
        Self::lasting(mode, rate, MAX_QUEUE_S)
    }

    /// A queue of `rate` items a second that holds `limit_s` seconds of them.
    #[must_use]
    pub fn lasting(mode: &'static str, rate: f64, limit_s: f64) -> Self {
        Self {
            mode,
            capacity: (limit_s * rate) as usize,
            limit_s,
            items: VecDeque::new(),
        }
    }

    pub fn accept(&self, n: usize) -> Result<(), QueueFull> {
        if self.items.len() + n <= self.capacity {
            return Ok(());
        }
        Err(QueueFull {
            mode: self.mode,
            queued: self.items.len(),
            limit_s: self.limit_s,
        })
    }

    pub fn push(&mut self, item: T) {
        self.items.push_back(item);
    }

    pub fn extend(&mut self, items: impl IntoIterator<Item = T>) {
        self.items.extend(items);
    }

    pub fn pop(&mut self) -> Option<T> {
        self.items.pop_front()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_queue_refuses_a_backlog_past_the_bound_without_taking_any_of_it() {
        let mut queue = TxQueue::new("test", 10.0);
        let capacity = (MAX_QUEUE_S * 10.0) as usize;
        assert!(queue.accept(capacity).is_ok());
        queue.extend(std::iter::repeat_n(1u8, capacity));
        let full = queue.accept(1).expect_err("over the bound");
        assert_eq!(full.queued, capacity);
        assert!(
            full.to_string()
                .contains("test transmit queue holds at most 5 s")
        );
        assert_eq!(queue.pop(), Some(1));
    }

    #[test]
    fn a_lasting_queue_names_its_own_bound() {
        let queue: TxQueue<u8> = TxQueue::lasting("text", 2.0, MAX_TEXT_S);
        assert!(queue.accept(120).is_ok());
        let full = queue.accept(121).expect_err("over the bound");
        assert!(full.to_string().contains("at most 60 s"), "{full}");
    }
}
