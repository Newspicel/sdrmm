//! de Bruijn sequences: one cycle of `alphabet^order` symbols holds every word of `order`
//! symbols exactly once, so a receiver that matches the last `order` symbols it heard meets
//! every code it could accept in the shortest possible stream.

/// The longest word a [`DeBruijn`] streams every instance of.
pub const MAX_ORDER: usize = 32;

/// Why a de Bruijn sequence cannot be made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeBruijnError {
    /// The alphabet needs at least one symbol.
    NoSymbols,
    /// The order is outside `1..=MAX_ORDER`.
    Order(usize),
}

impl std::fmt::Display for DeBruijnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoSymbols => f.write_str("a de Bruijn alphabet needs at least one symbol"),
            Self::Order(order) => write!(f, "a de Bruijn order is 1..={MAX_ORDER}, got {order}"),
        }
    }
}

impl std::error::Error for DeBruijnError {}

/// Streams the lexicographically least de Bruijn sequence B(k, n) one symbol at a time.
///
/// It joins, in order, the Lyndon words whose length divides `n`, which Duval's algorithm
/// yields one after another (Fredricksen, Kessler and Maiorana, 1978). It holds one word of
/// at most [`MAX_ORDER`] symbols, so it never allocates.
#[derive(Clone, Debug)]
pub struct DeBruijn {
    alphabet: u8,
    order: usize,
    word: [u8; MAX_ORDER],
    len: usize,
    lyndon: usize,
    at: usize,
    started: bool,
    exhausted: bool,
    tail: usize,
}

impl DeBruijn {
    /// The cycle over `alphabet` symbols `0..alphabet` for words of `order` symbols.
    pub fn new(alphabet: u8, order: usize) -> Result<Self, DeBruijnError> {
        if alphabet == 0 {
            return Err(DeBruijnError::NoSymbols);
        }
        if !(1..=MAX_ORDER).contains(&order) {
            return Err(DeBruijnError::Order(order));
        }
        Ok(Self {
            alphabet,
            order,
            word: [0; MAX_ORDER],
            len: 0,
            lyndon: 0,
            at: 0,
            started: false,
            exhausted: false,
            tail: 0,
        })
    }

    /// Closes the cycle with its first `order - 1` symbols, so a stream that is heard once from
    /// its start, not round and round, still holds every word.
    #[must_use]
    pub const fn linear(mut self) -> Self {
        self.tail = self.order - 1;
        self
    }

    /// Symbols in one cycle, `alphabet^order`, or `None` past `u64`.
    #[must_use]
    pub fn cycle_len(&self) -> Option<u64> {
        u64::from(self.alphabet).checked_pow(u32::try_from(self.order).ok()?)
    }

    /// One step of Duval's algorithm: the next Lyndon word of at most `order` symbols.
    fn advance(&mut self) {
        if self.started {
            self.word[self.len - 1] += 1;
        } else {
            self.started = true;
            self.len = 1;
            self.word[0] = 0;
        }
        let lyndon = self.len;
        self.lyndon = if self.order.is_multiple_of(lyndon) {
            lyndon
        } else {
            0
        };
        self.at = 0;
        while self.len < self.order {
            self.word[self.len] = self.word[self.len - lyndon];
            self.len += 1;
        }
        while self.len > 0 && self.word[self.len - 1] == self.alphabet - 1 {
            self.len -= 1;
        }
        self.exhausted = self.len == 0;
    }
}

impl Iterator for DeBruijn {
    type Item = u8;

    fn next(&mut self) -> Option<u8> {
        loop {
            if self.at < self.lyndon {
                self.at += 1;
                return Some(self.word[self.at - 1]);
            }
            if self.exhausted {
                return self.tail.checked_sub(1).map(|left| {
                    self.tail = left;
                    0
                });
            }
            self.advance();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    fn cycle(alphabet: u8, order: usize) -> Vec<u8> {
        DeBruijn::new(alphabet, order).unwrap().collect()
    }

    fn words(sequence: &[u8], order: usize, cyclic: bool) -> Vec<Vec<u8>> {
        let mut stream = sequence.to_vec();
        if cyclic {
            stream.extend_from_slice(&sequence[..order - 1]);
        }
        stream.windows(order).map(<[u8]>::to_vec).collect()
    }

    #[test]
    fn known_small_sequences_come_out_in_order() {
        assert_eq!(cycle(2, 1), [0, 1]);
        assert_eq!(cycle(2, 3), [0, 0, 0, 1, 0, 1, 1, 1]);
        assert_eq!(cycle(3, 2), [0, 0, 1, 0, 2, 1, 1, 2, 2]);
        assert_eq!(cycle(1, 4), [0]);
    }

    #[test]
    fn one_cycle_is_alphabet_to_the_order_long_and_holds_every_word_once() {
        for (alphabet, order) in [(2, 1), (2, 4), (2, 10), (3, 5), (4, 4), (5, 3), (10, 2)] {
            let sequence = cycle(alphabet, order);
            let expected = DeBruijn::new(alphabet, order).unwrap().cycle_len().unwrap();
            assert_eq!(sequence.len() as u64, expected, "B({alphabet}, {order})");
            assert!(sequence.iter().all(|&symbol| symbol < alphabet));
            let seen = words(&sequence, order, true);
            let distinct: HashSet<_> = seen.iter().collect();
            assert_eq!(
                distinct.len(),
                seen.len(),
                "B({alphabet}, {order}) repeats a word"
            );
        }
    }

    #[test]
    fn the_linear_stream_holds_every_word_without_wrapping() {
        let (alphabet, order) = (2, 12);
        let stream: Vec<u8> = DeBruijn::new(alphabet, order).unwrap().linear().collect();
        assert_eq!(stream.len(), (1 << order) + order - 1);
        let distinct: HashSet<_> = words(&stream, order, false).into_iter().collect();
        assert_eq!(distinct.len(), 1 << order);
    }

    #[test]
    fn a_long_sequence_streams_without_allocating() {
        let mut sequence = DeBruijn::new(2, 16).unwrap();
        let mut count = 0u64;
        sdrmm_test_support::assert_no_alloc("de Bruijn stream", || {
            for _ in sequence.by_ref() {
                count += 1;
            }
        });
        assert_eq!(count, 1 << 16);
    }

    #[test]
    fn an_empty_alphabet_or_an_order_out_of_range_is_refused() {
        assert_eq!(DeBruijn::new(0, 3).err(), Some(DeBruijnError::NoSymbols));
        assert_eq!(DeBruijn::new(2, 0).err(), Some(DeBruijnError::Order(0)));
        assert_eq!(
            DeBruijn::new(2, MAX_ORDER + 1).err(),
            Some(DeBruijnError::Order(MAX_ORDER + 1))
        );
        assert_eq!(
            DeBruijn::new(2, MAX_ORDER).unwrap().cycle_len(),
            Some(1 << 32)
        );
    }
}
