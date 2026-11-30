/// Remainder of `word`, read as a polynomial over GF(2) of `code_bits` terms, divided by a
/// generator of degree `check_bits`: the check field of a systematic cyclic code.
pub(super) const fn remainder(word: u32, generator: u32, code_bits: u32, check_bits: u32) -> u32 {
    let mut rem = word & (u32::MAX >> (32 - code_bits));
    let mut shift = code_bits;
    while shift > check_bits {
        shift -= 1;
        if rem & (1 << shift) != 0 {
            rem ^= generator << (shift - check_bits);
        }
    }
    rem
}

#[cfg(test)]
mod tests {
    use super::*;

    const POCSAG: u32 = 0x769;

    #[test]
    fn a_full_32_bit_word_divides() {
        assert_eq!(remainder(1 << 31, POCSAG, 32, 10), 1);
        assert_eq!(
            remainder(u32::MAX, POCSAG, 32, 10),
            remainder(u32::MAX >> 1, POCSAG, 31, 10) ^ 1
        );
    }
}
