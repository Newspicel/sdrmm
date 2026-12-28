const BLOCK: usize = 64;
const LENGTH_AT: usize = 56;
const IV: [u32; 8] = [
    0x7380_166f,
    0x4914_b2b9,
    0x1724_42d7,
    0xda8a_0600,
    0xa96f_30bc,
    0x1631_38aa,
    0xe38d_ee4d,
    0xb0fb_0e4e,
];

/// SM3 (GB/T 32905) of the parts, one after another.
#[must_use]
pub fn sm3(parts: &[&[u8]]) -> [u8; 32] {
    let mut state = IV;
    let mut block = [0u8; BLOCK];
    let mut filled = 0;
    let mut length = 0u64;
    for &byte in parts.iter().copied().flatten() {
        block[filled] = byte;
        filled += 1;
        length += 8;
        if filled == BLOCK {
            compress(&mut state, &block);
            filled = 0;
        }
    }
    block[filled] = 0x80;
    block[filled + 1..].fill(0);
    if filled >= LENGTH_AT {
        compress(&mut state, &block);
        block.fill(0);
    }
    block[LENGTH_AT..].copy_from_slice(&length.to_be_bytes());
    compress(&mut state, &block);
    let mut digest = [0u8; 32];
    for (out, word) in digest.as_chunks_mut::<4>().0.iter_mut().zip(state) {
        *out = word.to_be_bytes();
    }
    digest
}

fn compress(state: &mut [u32; 8], block: &[u8; BLOCK]) {
    let words = expand(block);
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    for j in 0..64 {
        let early = j < 16;
        let constant: u32 = if early { 0x79cc_4519 } else { 0x7a87_9d8a };
        let turned = a.rotate_left(12);
        let ss1 = turned
            .wrapping_add(e)
            .wrapping_add(constant.rotate_left(j as u32 % 32))
            .rotate_left(7);
        let (ff, gg) = if early {
            (a ^ b ^ c, e ^ f ^ g)
        } else {
            ((a & b) | (a & c) | (b & c), (e & f) | (!e & g))
        };
        let tt1 = ff
            .wrapping_add(d)
            .wrapping_add(ss1 ^ turned)
            .wrapping_add(words[j] ^ words[j + 4]);
        let tt2 = gg.wrapping_add(h).wrapping_add(ss1).wrapping_add(words[j]);
        (d, c, b, a) = (c, b.rotate_left(9), a, tt1);
        (h, g, f, e) = (
            g,
            f.rotate_left(19),
            e,
            tt2 ^ tt2.rotate_left(9) ^ tt2.rotate_left(17),
        );
    }
    for (slot, word) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
        *slot ^= word;
    }
}

fn expand(block: &[u8; BLOCK]) -> [u32; 68] {
    let mut words = [0u32; 68];
    for (word, bytes) in words.iter_mut().zip(block.as_chunks::<4>().0) {
        *word = u32::from_be_bytes(*bytes);
    }
    for j in 16..words.len() {
        let mixed = words[j - 16] ^ words[j - 9] ^ words[j - 3].rotate_left(15);
        words[j] = mixed
            ^ mixed.rotate_left(15)
            ^ mixed.rotate_left(23)
            ^ words[j - 13].rotate_left(7)
            ^ words[j - 6];
    }
    words
}

#[cfg(test)]
mod tests {
    use super::sm3;
    use crate::hex_string;

    #[test]
    fn the_standard_examples_hash() {
        assert_eq!(
            hex_string(&sm3(&[b"abc"])),
            "66c7f0f462eeedd9d1f2d46bdc10e4e24167c4875cf2f7a2297da02b8f4ba8e0"
        );
        assert_eq!(
            hex_string(&sm3(&[&b"abcd".repeat(15), b"abcd"])),
            "debe9ff92275b8a138604889c18e5a4d6fdb70e5387e5765293dcba39c0c5732"
        );
    }
}
