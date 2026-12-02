//! The data randomizer of A/53 Part 2 5.2.1 (Figure 5.3): a 16-stage Galois register on
//! `x^16 + x^13 + x^12 + x^11 + x^7 + x^6 + x^3 + x + 1`, loaded with 0xF180 before each field
//! and shifted once per payload byte. Eight stages form the byte added onto the data.

use super::{DATA_SEGMENTS, PAYLOAD};

/// The register before the first byte of a field: stages `X^16 X^15 X^14 X^13 X^9 X^8` set,
/// stage `X^k` held in bit `k - 1`.
pub const SEED: u16 = 0xF180;
/// The coefficients below `x^16`, where the last stage feeds back.
const FEEDBACK: u16 = 0x38CB;
/// The stages `X^1 X^3 X^4 X^7 X^11 X^12 X^13 X^14` that form bits `D0` to `D7`.
const TAPS: [u16; 8] = [0, 2, 3, 6, 10, 11, 12, 13];
/// Payload bytes the randomizer covers in one field.
pub const FIELD_PAYLOAD: usize = DATA_SEGMENTS * PAYLOAD;

/// The randomizing bytes of a field, in transmission order of the packets' payload bytes.
pub static SEQUENCE: [u8; FIELD_PAYLOAD] = sequence();

#[must_use]
pub const fn step(register: u16) -> u16 {
    let shifted = register << 1;
    if register & 0x8000 != 0 {
        shifted ^ FEEDBACK
    } else {
        shifted
    }
}

/// The byte the register in state `register` adds, `D7` the most significant bit.
#[must_use]
pub const fn output(register: u16) -> u8 {
    let mut byte = 0u8;
    let mut bit = 0;
    while bit < TAPS.len() {
        byte |= (((register >> TAPS[bit]) & 1) as u8) << bit;
        bit += 1;
    }
    byte
}

#[allow(
    clippy::large_stack_arrays,
    reason = "evaluated at compile time into a static"
)]
const fn sequence() -> [u8; FIELD_PAYLOAD] {
    let mut bytes = [0u8; FIELD_PAYLOAD];
    let mut register = SEED;
    let mut index = 0;
    while index < FIELD_PAYLOAD {
        bytes[index] = output(register);
        register = step(register);
        index += 1;
    }
    bytes
}

/// XORs the randomizing bytes of packet `packet` (0 to 311 in its field) onto `payload`;
/// randomizing and derandomizing are the same.
pub fn apply(packet: usize, payload: &mut [u8]) {
    let start = packet * PAYLOAD;
    for (byte, mask) in payload.iter_mut().zip(&SEQUENCE[start..start + PAYLOAD]) {
        *byte ^= mask;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_register_is_maximal_length() {
        let mut register = step(SEED);
        let mut period = 1;
        while register != SEED {
            register = step(register);
            period += 1;
        }
        assert_eq!(period, 65_535);
    }

    #[test]
    fn the_first_byte_reads_the_seed() {
        assert_eq!(SEQUENCE[0], output(SEED));
        assert_eq!(output(SEED), 0b1100_0000);
    }

    #[test]
    fn applying_twice_restores_the_payload() {
        let mut payload = [0x5Au8; PAYLOAD];
        apply(311, &mut payload);
        assert_ne!(payload, [0x5A; PAYLOAD]);
        apply(311, &mut payload);
        assert_eq!(payload, [0x5A; PAYLOAD]);
    }
}
