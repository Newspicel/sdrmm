/// The RC4 keystream generator. Keying sets up the whole state in place, so a voice path can rekey
/// every superframe without allocating.
#[derive(Clone)]
pub struct Rc4 {
    state: [u8; 256],
    i: u8,
    j: u8,
}

impl Rc4 {
    /// The keystream `key` starts, or `None` for an empty key.
    #[must_use]
    pub fn new(key: &[u8]) -> Option<Self> {
        let mut cipher = Self::unkeyed();
        cipher.rekey(key).then_some(cipher)
    }

    /// The keystream a fixed-size key starts; a key of no bytes does not compile.
    #[must_use]
    pub fn keyed<const N: usize>(key: &[u8; N]) -> Self {
        const { assert!(N > 0, "an RC4 key holds at least one byte") };
        let mut cipher = Self::unkeyed();
        cipher.schedule(key);
        cipher
    }

    /// Starts the keystream over from `key`; an empty key leaves the state as it was and
    /// gives `false`.
    #[must_use]
    pub fn rekey(&mut self, key: &[u8]) -> bool {
        if key.is_empty() {
            return false;
        }
        self.schedule(key);
        true
    }

    const fn unkeyed() -> Self {
        Self {
            state: [0; 256],
            i: 0,
            j: 0,
        }
    }

    fn schedule(&mut self, key: &[u8]) {
        for (slot, value) in self.state.iter_mut().zip(0u8..=255) {
            *slot = value;
        }
        let mut j = 0u8;
        for i in 0..256 {
            j = j
                .wrapping_add(self.state[i])
                .wrapping_add(key[i % key.len()]);
            self.state.swap(i, usize::from(j));
        }
        self.i = 0;
        self.j = 0;
    }

    pub fn next_byte(&mut self) -> u8 {
        self.i = self.i.wrapping_add(1);
        self.j = self.j.wrapping_add(self.state[usize::from(self.i)]);
        self.state.swap(usize::from(self.i), usize::from(self.j));
        let index = self.state[usize::from(self.i)].wrapping_add(self.state[usize::from(self.j)]);
        self.state[usize::from(index)]
    }

    pub fn skip(&mut self, count: usize) {
        for _ in 0..count {
            self.next_byte();
        }
    }

    pub fn apply(&mut self, data: &mut [u8]) {
        for byte in data {
            *byte ^= self.next_byte();
        }
    }
}
