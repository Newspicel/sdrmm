use super::FFT;

/// The relative cyclic shift `M~` for `count` signalling bits (A/321 5.3.2). `bits` holds
/// `b0` in bit `count - 1`, as the fields are written most significant first.
#[must_use]
pub const fn relative_shift(bits: u16, count: u8) -> u16 {
    let mut shift = 0;
    let mut parity = 0;
    let mut k = 0;
    while k < count as u16 {
        parity ^= bits >> (count as u16 - 1 - k) & 1;
        shift |= parity << (10 - k);
        k += 1;
    }
    if count <= 10 {
        shift |= 1 << (10 - count);
    }
    shift
}

/// The signalling bits of a relative cyclic shift (A/321 Annex A): `b0 = m10`,
/// `b_i = m_(11-i) xor m_(10-i)`. The result holds `b0` in bit `count - 1`.
#[must_use]
pub const fn shift_bits(shift: u16, count: u8) -> u16 {
    let mut bits = 0;
    let mut i = 0;
    while i < count as u16 {
        let bit = if i == 0 {
            shift >> 10 & 1
        } else {
            (shift >> (11 - i) ^ shift >> (10 - i)) & 1
        };
        bits |= bit << (count as u16 - 1 - i);
        i += 1;
    }
    bits
}

/// The absolute cyclic shift `M_n = (M_(n-1) + M~_n) mod N_FFT` (A/321 5.3.3).
#[must_use]
pub const fn advance(previous: u16, relative: u16) -> u16 {
    (previous + relative) % FFT as u16
}
