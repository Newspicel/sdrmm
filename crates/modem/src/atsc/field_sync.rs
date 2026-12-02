//! The data field sync segment (A/53 Part 2 5.3.2, Figure 5.9): segment sync, PN511, three
//! PN63 with the middle one inverted on every other field, 24 VSB mode symbols, 92 reserved
//! symbols and the last 12 symbols of the segment before it.

use super::SEGMENT;

pub const PN511_LEN: usize = 511;
pub const PN63_LEN: usize = 63;
/// The VSB mode symbols of trellis coded 8-VSB (Table 5.3), first transmitted first.
pub const MODE_8VSB: u32 = 0b0000_1010_0101_1111_0101_1010;
pub const MODE_LEN: usize = 24;
pub const RESERVED_LEN: usize = 92;
pub const PRECODE_LEN: usize = 12;
/// Where the PN511 starts.
pub const PN511_AT: usize = 4;
/// Where each of the three PN63 starts.
pub const PN63_AT: [usize; 3] = [
    PN511_AT + PN511_LEN,
    PN511_AT + PN511_LEN + PN63_LEN,
    PN511_AT + PN511_LEN + 2 * PN63_LEN,
];
pub const MODE_AT: usize = PN511_AT + PN511_LEN + 3 * PN63_LEN;
pub const RESERVED_AT: usize = MODE_AT + MODE_LEN;
pub const PRECODE_AT: usize = SEGMENT - PRECODE_LEN;
/// Symbols every receiver knows in advance: everything before the reserved part.
pub const KNOWN: usize = RESERVED_AT;
/// Enhancement signalling symbols 83 to 92 of the reserved part (5.3.2.6).
const ENHANCEMENT_AT: usize = RESERVED_AT + 82;
const ENHANCEMENT_LEN: usize = 10;

pub static PN511: [bool; PN511_LEN] = sequence(9, 0b1101_1010, 0b0_1000_0000);
pub static PN63: [bool; PN63_LEN] = sequence(6, 0b10, 0b10_0111);

/// The output of a shift register of `stages` stages loaded with `seed` (first stage the most
/// significant bit), sending its last stage and feeding back the XOR of it and the stages whose
/// exponents `taps` marks, as Figure 5.10 draws it.
const fn sequence<const N: usize>(stages: u32, taps: u32, seed: u32) -> [bool; N] {
    let mut bits = [false; N];
    let mut register = seed;
    let mut index = 0;
    while index < N {
        let out = register & 1;
        let feedback = out ^ ((register & taps).count_ones() & 1);
        bits[index] = out == 1;
        register = (register >> 1) | feedback << (stages - 1);
        index += 1;
    }
    bits
}

const fn level(bit: bool) -> f32 {
    if bit { 5.0 } else { -5.0 }
}

/// The level of symbol `index` of a field sync whose middle PN63 is `inverted`, 0 from
/// [`KNOWN`] on.
#[must_use]
pub fn known(index: usize, inverted: bool) -> f32 {
    match index {
        0..PN511_AT => super::SEGMENT_SYNC[index],
        PN511_AT..MODE_AT => {
            let pn = index - PN511_AT;
            if pn < PN511_LEN {
                level(PN511[pn])
            } else {
                let pn = pn - PN511_LEN;
                level(PN63[pn % PN63_LEN] ^ (inverted && pn / PN63_LEN == 1))
            }
        }
        MODE_AT..KNOWN => level((MODE_8VSB >> (KNOWN - 1 - index)) & 1 == 1),
        _ => 0.0,
    }
}

/// Writes a field sync segment. The reserved part continues the PN63 and then signals no
/// enhancement (context 0), as 5.3.2.4 recommends; `precode` holds the last symbols of the
/// segment before.
pub fn write(inverted: bool, precode: &[f32; PRECODE_LEN], out: &mut [f32; SEGMENT]) {
    for (index, slot) in out[..KNOWN].iter_mut().enumerate() {
        *slot = known(index, inverted);
    }
    for (offset, slot) in out[RESERVED_AT..ENHANCEMENT_AT].iter_mut().enumerate() {
        *slot = level(PN63[(MODE_LEN + offset) % PN63_LEN]);
    }
    let zero = if inverted { 5.0 } else { -5.0 };
    out[ENHANCEMENT_AT..ENHANCEMENT_AT + ENHANCEMENT_LEN].fill(zero);
    out[PRECODE_AT..].copy_from_slice(precode);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A/53 Part 2 5.3.2.1, as printed.
    const PN511_TEXT: &str = "0000 0001 0111 1111 1100 1010 1010 1110 0110 0110 1000 1000 1001 1110 0001 1101 0111 1101 0011 0101 0011 1011 0011 1010 0100 0101 1000 1111 0010 0001 0100 0111 1100 1111 0101 0001 0100 1100 0011 0001 0000 0100 0011 1111 0000 0101 0100 0000 1100 1111 1110 1110 1010 1001 0110 0110 0011 0111 0111 1011 0100 1010 0100 1110 0111 0001 0111 0100 0011 0100 1111 1011 0001 0101 1011 1100 1101 1010 1110 1101 1001 0110 1101 1100 1001 0010 1110 0011 1001 0111 1010 0011 0101 1000 0100 1101 1111 0001 0010 1011 1100 0110 0101 0000 1000 1100 0001 1110 1111 1101 0110 1010 1100 1001 1001 0001 1101 1100 0010 1101 0000 0110 1100 0000 1001 0000 0001 110";
    /// A/53 Part 2 5.3.2.2, as printed.
    const PN63_TEXT: &str =
        "1110 0100 1011 0111 0110 0110 1010 1111 1100 0001 0000 1100 0101 0011 1101 000";

    fn bits(text: &str) -> Vec<bool> {
        text.chars()
            .filter(|c| !c.is_whitespace())
            .map(|c| c == '1')
            .collect()
    }

    #[test]
    fn the_generators_send_the_printed_sequences() {
        assert_eq!(PN511.to_vec(), bits(PN511_TEXT));
        assert_eq!(PN63.to_vec(), bits(PN63_TEXT));
    }

    #[test]
    fn the_segment_holds_its_parts_in_order() {
        let precode = [7.0; PRECODE_LEN];
        let mut odd = [0.0; SEGMENT];
        let mut even = [0.0; SEGMENT];
        write(false, &precode, &mut odd);
        write(true, &precode, &mut even);
        assert_eq!(odd[..4], super::super::SEGMENT_SYNC);
        assert_eq!(odd[4..7], [-5.0; 3]);
        assert_eq!(odd[PRECODE_AT..], precode);
        let differing: Vec<usize> = (0..SEGMENT).filter(|&i| odd[i] != even[i]).collect();
        assert_eq!(differing.len(), PN63_LEN + ENHANCEMENT_LEN);
        assert_eq!(differing[0], PN63_AT[1]);
        let mode: String = odd[MODE_AT..RESERVED_AT]
            .iter()
            .map(|&v| if v > 0.0 { '1' } else { '0' })
            .collect();
        assert_eq!(mode, "000010100101111101011010");
    }
}
