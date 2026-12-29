//! The ciphers low-cost DMR radios took from Alexander Pukall: the MD2 II hash, the generator all
//! key schedules draw from, the PC4 and PC5 block ciphers and RC2 with drawn subkeys.

use crate::Rc4;

const SBOX: [u8; 256] = [
    13, 199, 11, 67, 237, 193, 164, 77, 115, 184, 141, 222, 73, 38, 147, 36, 150, 87, 21, 104, 12,
    61, 156, 101, 111, 145, 119, 22, 207, 35, 198, 37, 171, 167, 80, 30, 219, 28, 213, 121, 86, 29,
    214, 242, 6, 4, 89, 162, 110, 175, 19, 157, 3, 88, 234, 94, 144, 118, 159, 239, 100, 17, 182,
    173, 238, 68, 16, 79, 132, 54, 163, 52, 9, 58, 57, 55, 229, 192, 170, 226, 56, 231, 187, 158,
    70, 224, 233, 245, 26, 47, 32, 44, 247, 8, 251, 20, 197, 185, 109, 153, 204, 218, 93, 178, 212,
    137, 84, 174, 24, 120, 130, 149, 72, 180, 181, 208, 255, 189, 152, 18, 143, 176, 60, 249, 27,
    227, 128, 139, 243, 253, 59, 123, 172, 108, 211, 96, 138, 10, 215, 42, 225, 40, 81, 65, 90, 25,
    98, 126, 154, 64, 124, 116, 122, 5, 1, 168, 83, 190, 131, 191, 244, 240, 235, 177, 155, 228,
    125, 66, 43, 201, 248, 220, 129, 188, 230, 62, 75, 71, 78, 34, 31, 216, 254, 136, 91, 114, 106,
    46, 217, 196, 92, 151, 209, 133, 51, 236, 33, 252, 127, 179, 69, 7, 183, 105, 146, 97, 39, 15,
    205, 112, 200, 166, 223, 45, 48, 246, 186, 41, 148, 140, 107, 76, 85, 95, 194, 142, 50, 49,
    134, 23, 135, 169, 221, 210, 203, 63, 165, 82, 161, 202, 53, 14, 206, 232, 103, 102, 195, 117,
    250, 99, 0, 74, 160, 241, 2, 113,
];

/// MD2 widened to a block, and a digest, of `N` bytes.
struct Md2ii<const N: usize> {
    state: [[u8; N]; 3],
    sums: [u8; N],
    sum: u8,
    held: usize,
}

impl<const N: usize> Md2ii<N> {
    const fn new() -> Self {
        Self {
            state: [[0; N]; 3],
            sums: [0; N],
            sum: 0,
            held: 0,
        }
    }

    fn update(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            let at = self.held;
            self.state[1][at] = byte;
            self.state[2][at] = byte ^ self.state[0][at];
            self.sums[at] ^= SBOX[usize::from(byte ^ self.sum)];
            self.sum = self.sums[at];
            self.held += 1;
            if self.held == N {
                self.held = 0;
                self.mix();
            }
        }
    }

    fn mix(&mut self) {
        let mut last = 0u8;
        for round in 0..N + 2 {
            for byte in self.state.as_flattened_mut() {
                *byte ^= SBOX[usize::from(last)];
                last = *byte;
            }
            last = last.wrapping_add(round as u8);
        }
    }

    fn finish(mut self) -> [u8; N] {
        let left = N - self.held;
        self.update(&vec![left as u8; left]);
        self.update(&self.sums.clone());
        self.state[0]
    }
}

#[must_use]
pub fn md2ii<const N: usize>(parts: &[&[u8]]) -> [u8; N] {
    let mut hash = Md2ii::new();
    for part in parts {
        hash.update(part);
    }
    hash.finish()
}

const SEED: usize = 264;

/// RC4 crossed with the `SplitMix64` generator, by exclusive or and addition in turn.
struct Generator {
    rc4: Rc4,
    counter: u64,
    word: [u8; 8],
    taken: usize,
    add: bool,
}

impl Generator {
    fn new(key: &[u8], warm_up: usize) -> Self {
        let seed: [u8; SEED] = md2ii(&[key]);
        let mut rc4_key = [0; 256];
        rc4_key.copy_from_slice(&seed[..256]);
        let mut generator = Self {
            rc4: Rc4::keyed(&rc4_key),
            counter: seed[256..]
                .iter()
                .fold(0, |counter, byte| counter << 8 | u64::from(*byte)),
            word: [0; 8],
            taken: 0,
            add: false,
        };
        generator.skip(warm_up);
        generator
    }

    fn next(&mut self) -> u8 {
        let rc4 = self.rc4.next_byte();
        if self.taken == 0 {
            self.counter = self.counter.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.counter;
            z = (z ^ z >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ z >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
            self.word = (z ^ z >> 31).to_be_bytes();
        }
        let split = self.word[self.taken];
        self.taken = (self.taken + 1) % self.word.len();
        self.add = !self.add;
        if self.add {
            split ^ rc4
        } else {
            split.wrapping_add(rc4)
        }
    }

    fn skip(&mut self, count: usize) {
        for _ in 0..count {
            self.next();
        }
    }

    /// Drops 256 values and as many more as the next one says.
    fn gap(&mut self) {
        let count = usize::from(self.next()) + 256;
        self.skip(count);
    }

    /// The numbers below `N` in a drawn order.
    fn shuffled<const N: usize>(&mut self) -> [u8; N] {
        let mut order = std::array::from_fn(|index| index as u8);
        for last in (1..N).rev() {
            order.swap(usize::from(self.next()) % (last + 1), last);
        }
        order
    }

    fn after_gap<const N: usize>(&mut self) -> [u8; N] {
        self.gap();
        self.shuffled()
    }

    fn word(&mut self) -> u16 {
        u16::from_be_bytes([self.next(), self.next()])
    }
}

const ROUNDS: usize = 254;
type Half = [u8; 3];

/// The unbalanced-looking but plain Feistel network under PC4 and PC5: six cells of `width` bits,
/// three a side, 254 rounds.
struct Network {
    width: u32,
    /// One substitution a round, used over and over.
    boxes: Vec<[u8; 256]>,
    feedback: [u8; 256],
    turns: [u8; ROUNDS],
    inner: [Half; ROUNDS],
    outer: [Half; ROUNDS],
    table: [u8; 256],
    inverse: [u8; 256],
    wires: [[u8; 3]; 3],
}

impl Network {
    fn mask(&self) -> u8 {
        u8::MAX >> (u8::BITS - self.width)
    }

    fn round(&self, half: Half, round: usize) -> Half {
        let cells = &self.boxes[round % self.boxes.len()];
        self.wires.map(|wires| {
            let [a, b, c] = wires.map(|wire| cells[usize::from(half[usize::from(wire)])]);
            let mixed = a.wrapping_add(b) ^ c;
            mixed.wrapping_add(self.feedback[usize::from(mixed)]) & self.mask()
        })
    }

    /// Turns the three cells left as one word.
    fn turn(&self, half: Half, by: u32) -> Half {
        let bits = 3 * self.width;
        let word = half
            .iter()
            .fold(0u32, |word, cell| word << self.width | u32::from(*cell));
        let turned = word << by | word >> (bits - by);
        [2, 1, 0].map(|cell| (turned >> (cell * self.width)) as u8 & self.mask())
    }

    fn substitute(&self, half: Half, round: usize) -> Half {
        let (inner, outer) = (self.inner[round], self.outer[ROUNDS - 1 - round]);
        let mask = self.mask();
        let half = [
            half[0].wrapping_add(!outer[0]) & mask,
            (half[1] ^ !outer[1]) & mask,
            half[2].wrapping_add(!outer[2]) & mask,
        ];
        let half = self.turn(half, u32::from(self.turns[round]));
        [
            self.table[usize::from(half[0])] ^ inner[0],
            self.inverse[usize::from(half[1])].wrapping_sub(inner[1]) & mask,
            self.table[usize::from(half[2])] ^ inner[2],
        ]
    }

    fn restore(&self, half: Half, round: usize) -> Half {
        let (inner, outer) = (self.inner[round], self.outer[ROUNDS - 1 - round]);
        let mask = self.mask();
        let half = [
            self.inverse[usize::from(half[0] ^ inner[0])],
            self.table[usize::from(half[1].wrapping_add(inner[1]) & mask)],
            self.inverse[usize::from(half[2] ^ inner[2])],
        ];
        let half = self.turn(half, 3 * self.width - u32::from(self.turns[round]));
        [
            half[0].wrapping_sub(!outer[0]) & mask,
            (half[1] ^ !outer[1]) & mask,
            half[2].wrapping_sub(!outer[2]) & mask,
        ]
    }

    /// Enciphers six cells and gives the parity the network keeps of what passed through.
    fn encrypt(&self, cells: &mut [u8; 6]) -> bool {
        let mut parity = 0;
        let [mut left, mut right] = halves(*cells);
        for round in 0..ROUNDS {
            parity ^= right[0] ^ right[1] ^ right[2];
            right = self.substitute(right, round);
            if round + 1 < ROUNDS {
                let mixed = self.round(right, round);
                let mask = self.mask();
                let next = [
                    left[0].wrapping_sub(mixed[0]) & mask,
                    left[1] ^ mixed[1],
                    left[2].wrapping_sub(mixed[2]) & mask,
                ];
                left = std::mem::replace(&mut right, next);
            }
        }
        *cells = joined(right, left);
        parity & 1 == 1
    }

    fn decrypt(&self, cells: &mut [u8; 6]) -> bool {
        let mut parity = 0;
        let [mut left, mut right] = halves(*cells);
        for round in (0..ROUNDS).rev() {
            left = self.restore(left, round);
            parity ^= left[0] ^ left[1] ^ left[2];
            if round > 0 {
                let mixed = self.round(right, round - 1);
                let mask = self.mask();
                let next = [
                    left[0].wrapping_add(mixed[0]) & mask,
                    left[1] ^ mixed[1],
                    left[2].wrapping_add(mixed[2]) & mask,
                ];
                left = std::mem::replace(&mut right, next);
            }
        }
        *cells = joined(right, left);
        parity & 1 == 1
    }
}

fn halves([a, b, c, d, e, f]: [u8; 6]) -> [Half; 2] {
    [[a, b, c], [d, e, f]]
}

fn joined([a, b, c]: Half, [d, e, f]: Half) -> [u8; 6] {
    [a, b, c, d, e, f]
}

fn drawn_rounds(generator: &mut Generator, mask: u8) -> [Half; ROUNDS] {
    generator.gap();
    let mut rounds = [[0; 3]; ROUNDS];
    for cell in 0..3 {
        for round in &mut rounds {
            round[cell] = generator.next() & mask;
        }
    }
    rounds
}

fn drawn_turns(generator: &mut Generator, bits: u8) -> [u8; ROUNDS] {
    generator.gap();
    std::array::from_fn(|_| generator.next() % (bits - 1) + 1)
}

fn drawn_wires(generator: &mut Generator) -> [[u8; 3]; 3] {
    generator.gap();
    std::array::from_fn(|_| generator.after_gap())
}

fn padded<const N: usize>(cells: [u8; N]) -> [u8; 256] {
    let mut whole = [0; 256];
    whole[..N].copy_from_slice(&cells);
    whole
}

fn inverted<const N: usize>(table: [u8; N]) -> [u8; 256] {
    let mut inverse = [0; 256];
    for (index, value) in table.iter().enumerate() {
        inverse[usize::from(*value)] = index as u8;
    }
    inverse
}

/// The bits of one vocoder frame, first bit first.
pub type FrameBits = [bool; 49];
const BLOCK_BITS: usize = 48;

/// PC4: a 48-bit block cipher, and the way radios spread it over a 49-bit frame.
pub struct Pc4 {
    network: Network,
    clear_order: [u8; 49],
    air_order: [u8; 49],
}

impl Pc4 {
    #[must_use]
    pub fn new(key: &[u8]) -> Self {
        let generator = &mut Generator::new(key, 20_000);
        let boxes = (0..16).map(|_| generator.after_gap()).collect();
        let feedback = generator.after_gap();
        let clear_order = generator.after_gap();
        let turns = drawn_turns(generator, 24);
        let inner = drawn_rounds(generator, u8::MAX);
        let air_order = generator.after_gap();
        let table = generator.after_gap::<256>();
        let wires = drawn_wires(generator);
        Self {
            network: Network {
                width: 8,
                boxes,
                feedback,
                turns,
                inner,
                outer: drawn_rounds(generator, u8::MAX),
                table,
                inverse: inverted(table),
                wires,
            },
            clear_order,
            air_order,
        }
    }

    pub fn encrypt_block(&self, block: &mut [u8; 6]) {
        self.network.encrypt(block);
    }

    pub fn encrypt(&self, frame: &mut FrameBits) {
        let clear = *frame;
        let mut bits = self.clear_order.map(|place| clear[usize::from(place)]);
        let mut block = packed(&bits);
        bits[BLOCK_BITS] ^= self.network.encrypt(&mut block);
        unpack(block, &mut bits);
        for (place, bit) in self.air_order.iter().zip(bits) {
            frame[usize::from(*place)] = bit;
        }
    }

    pub fn decrypt(&self, frame: &mut FrameBits) {
        let air = *frame;
        let mut bits = self.air_order.map(|place| air[usize::from(place)]);
        let mut block = packed(&bits);
        bits[BLOCK_BITS] ^= self.network.decrypt(&mut block);
        unpack(block, &mut bits);
        for (place, bit) in self.clear_order.iter().zip(bits) {
            frame[usize::from(*place)] = bit;
        }
    }
}

const PC5_BITS: usize = 24;

/// PC5: a 24-bit block cipher over the head of a frame, a fixed mask over its tail.
pub struct Pc5 {
    network: Network,
    tail: [bool; 49 - PC5_BITS],
}

impl Pc5 {
    #[must_use]
    pub fn new(key: &[u8]) -> Self {
        const CELL: u8 = 0xF;
        let generator = &mut Generator::new(key, 23_000);
        let boxes = (0..253)
            .map(|_| padded(generator.after_gap::<16>()))
            .collect();
        let feedback = padded(generator.after_gap::<16>());
        let turns = drawn_turns(generator, 12);
        let inner = drawn_rounds(generator, CELL);
        let table = generator.after_gap::<16>();
        let wires = drawn_wires(generator);
        let outer = drawn_rounds(generator, CELL);
        generator.skip(1);
        Self {
            network: Network {
                width: 4,
                boxes,
                feedback,
                turns,
                inner,
                outer,
                table: padded(table),
                inverse: inverted(table),
                wires,
            },
            tail: std::array::from_fn(|_| generator.next() & 1 == 1),
        }
    }

    pub fn encrypt(&self, frame: &mut FrameBits) {
        self.over(frame, |cells| self.network.encrypt(cells));
    }

    pub fn decrypt(&self, frame: &mut FrameBits) {
        self.over(frame, |cells| self.network.decrypt(cells));
    }

    fn over(&self, frame: &mut FrameBits, cipher: impl Fn(&mut [u8; 6]) -> bool) {
        let (head, tail) = frame.split_at_mut(PC5_BITS);
        let mut cells = std::array::from_fn(|cell| number(&head[cell * 4..][..4]));
        cipher(&mut cells);
        for (bits, cell) in head.as_chunks_mut::<4>().0.iter_mut().zip(cells) {
            spell(cell, bits);
        }
        for (bit, mask) in tail.iter_mut().zip(self.tail) {
            *bit ^= mask;
        }
    }
}

fn number(bits: &[bool]) -> u8 {
    bits.iter()
        .fold(0, |number, bit| number << 1 | u8::from(*bit))
}

fn spell(number: u8, bits: &mut [bool]) {
    for (place, bit) in bits.iter_mut().rev().enumerate() {
        *bit = number >> place & 1 == 1;
    }
}

fn packed(bits: &FrameBits) -> [u8; 6] {
    std::array::from_fn(|byte| number(&bits[byte * 8..][..8]))
}

fn unpack(bytes: [u8; 6], bits: &mut FrameBits) {
    for (bits, byte) in bits.as_chunks_mut::<8>().0.iter_mut().zip(bytes) {
        spell(byte, bits);
    }
}

/// RC2 with 64 drawn subkeys, run a bit at a time in cipher feedback from the last bit of a
/// frame to its first.
pub struct Rc2Feedback {
    subkeys: [u16; 64],
    start: u64,
}

impl Rc2Feedback {
    #[must_use]
    pub fn new(key: &[u8]) -> Self {
        let generator = &mut Generator::new(key, 22_000);
        generator.gap();
        let subkeys = std::array::from_fn(|_| generator.word());
        generator.gap();
        Self {
            subkeys,
            start: (0..8).fold(0, |start, _| start << 8 | u64::from(generator.next())),
        }
    }

    pub fn encrypt(&self, frame: &mut FrameBits) {
        self.run(frame, |_, sent| sent);
    }

    pub fn decrypt(&self, frame: &mut FrameBits) {
        self.run(frame, |heard, _| heard);
    }

    fn run(&self, frame: &mut FrameBits, on_air: impl Fn(bool, bool) -> bool) {
        let mut state = self.start;
        for bit in frame.iter_mut().rev() {
            state = self.block(state);
            let before = *bit;
            *bit ^= state & 1 == 1;
            state = state.rotate_left(1) & !1 | u64::from(on_air(before, *bit));
        }
    }

    fn block(&self, block: u64) -> u64 {
        const TURNS: [u32; 4] = [1, 2, 3, 5];
        let bytes = block.to_be_bytes();
        let mut words: [u16; 4] =
            std::array::from_fn(|i| u16::from_le_bytes([bytes[2 * i], bytes[2 * i + 1]]));
        for (round, subkeys) in self.subkeys.as_chunks::<4>().0.iter().enumerate() {
            for (at, (turn, subkey)) in TURNS.into_iter().zip(subkeys).enumerate() {
                let [next, after, last] = [1, 2, 3].map(|step| words[(at + step) % 4]);
                words[at] = words[at]
                    .wrapping_add(next & !last)
                    .wrapping_add(after & last)
                    .wrapping_add(*subkey)
                    .rotate_left(turn);
            }
            if round == 4 || round == 10 {
                for at in 0..4 {
                    let pick = usize::from(words[(at + 3) % 4] & 63);
                    words[at] = words[at].wrapping_add(self.subkeys[pick]);
                }
            }
        }
        words
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .fold(0, |block, byte| block << 8 | u64::from(byte))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hex;

    const FRAME: &str = "1010101010101010101010101010101010101010101010101";

    fn bits(text: &str) -> FrameBits {
        let mut bits = [false; 49];
        for (bit, digit) in bits.iter_mut().zip(text.bytes()) {
            *bit = digit == b'1';
        }
        bits
    }

    fn reversed(key: &str) -> Vec<u8> {
        hex(key).expect("hex").into_iter().rev().collect()
    }

    fn check(clear: &str, encrypt: impl Fn(&mut FrameBits), decrypt: impl Fn(&mut FrameBits)) {
        let mut frame = bits(FRAME);
        decrypt(&mut frame);
        assert_eq!(frame, bits(clear));
        encrypt(&mut frame);
        assert_eq!(frame, bits(FRAME));
    }

    #[test]
    fn pc4_reads_and_writes_known_frames() {
        for (key, clear) in [
            (
                reversed("736B9A9C5645288B243AD5CB8701EF8A"),
                "1001100011110001111101001011001100111110001000101",
            ),
            (
                b"0123456789ABCDEFFEDCBA987654321011112222333344445555666677778888".to_vec(),
                "1011101011000001010000101111011100101110010000001",
            ),
        ] {
            let cipher = Pc4::new(&key);
            check(clear, |f| cipher.encrypt(f), |f| cipher.decrypt(f));
        }
    }

    #[test]
    fn pc5_reads_and_writes_known_frames() {
        for (key, clear) in [
            (
                reversed("0123456789ABCDEFFEDCBA9876543210"),
                "0110111111011011011100101111011110110100000100110",
            ),
            (
                b"000102030405060708090A0B0C0D0E0F101112131415161718191A1B1C1D1E1F".to_vec(),
                "1011101110110010100111001011000101011000011001111",
            ),
        ] {
            let cipher = Pc5::new(&key);
            check(clear, |f| cipher.encrypt(f), |f| cipher.decrypt(f));
        }
    }

    #[test]
    fn rc2_reads_and_writes_a_known_frame() {
        let cipher = Rc2Feedback::new(&reversed("736B9A9C5645288B243AD5CB8701EF8A"));
        check(
            "1101011111000001010101011000010100000011000100000",
            |f| cipher.encrypt(f),
            |f| cipher.decrypt(f),
        );
    }
}
