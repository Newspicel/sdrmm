type Limbs = [u64; 4];

const P: Limbs = [
    0xffff_ffff_ffff_ffff,
    0xffff_ffff_0000_0000,
    0xffff_ffff_ffff_ffff,
    0xffff_fffe_ffff_ffff,
];
const P_MINUS_2: Limbs = [P[0] - 2, P[1], P[2], P[3]];
/// Two to the 256th, reduced.
const R: Limbs = subtract([0; 4], P).0;
const R_SQUARED: Limbs = {
    let mut value = R;
    let mut doublings = 0;
    while doublings < 256 {
        value = add_mod(value, value);
        doublings += 1;
    }
    value
};

const fn subtract(left: Limbs, right: Limbs) -> (Limbs, bool) {
    let mut out = [0; 4];
    let mut borrow = false;
    let mut i = 0;
    while i < 4 {
        let (partial, under) = left[i].overflowing_sub(right[i]);
        let (limb, under_again) = partial.overflowing_sub(borrow as u64);
        out[i] = limb;
        borrow = under || under_again;
        i += 1;
    }
    (out, borrow)
}

const fn add(left: Limbs, right: Limbs) -> (Limbs, bool) {
    let mut out = [0; 4];
    let mut carry = false;
    let mut i = 0;
    while i < 4 {
        let (partial, over) = left[i].overflowing_add(right[i]);
        let (limb, over_again) = partial.overflowing_add(carry as u64);
        out[i] = limb;
        carry = over || over_again;
        i += 1;
    }
    (out, carry)
}

const fn reduce_once(value: Limbs, carry: bool) -> Limbs {
    let (reduced, borrow) = subtract(value, P);
    if carry || !borrow { reduced } else { value }
}

const fn add_mod(left: Limbs, right: Limbs) -> Limbs {
    let (sum, carry) = add(left, right);
    reduce_once(sum, carry)
}

/// The Montgomery product. The lowest limb of the prime is minus one, so each round's quotient
/// is the lowest limb itself.
const fn multiply(left: Limbs, right: Limbs) -> Limbs {
    let mut total = [0u64; 6];
    let mut i = 0;
    while i < 4 {
        accumulate(&mut total, left, right[i]);
        let quotient = total[0];
        accumulate(&mut total, P, quotient);
        total = [total[1], total[2], total[3], total[4], total[5], 0];
        i += 1;
    }
    reduce_once([total[0], total[1], total[2], total[3]], total[4] != 0)
}

const fn accumulate(total: &mut [u64; 6], limbs: Limbs, by: u64) {
    let mut carry = 0u128;
    let mut i = 0;
    while i < 4 {
        carry += total[i] as u128 + limbs[i] as u128 * by as u128;
        total[i] = carry as u64;
        carry >>= 64;
        i += 1;
    }
    carry += total[4] as u128;
    total[4] = carry as u64;
    total[5] += (carry >> 64) as u64;
}

/// An element of the SM2 prime field, kept in Montgomery form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Field(Limbs);

impl Field {
    pub(super) const ZERO: Self = Self([0; 4]);
    pub(super) const ONE: Self = Self(R);

    pub(super) const fn from_limbs(limbs: Limbs) -> Self {
        Self(multiply(limbs, R_SQUARED))
    }

    pub(super) fn from_bytes(bytes: &[u8; 32]) -> Option<Self> {
        let mut limbs = [0; 4];
        for (limb, chunk) in limbs.iter_mut().rev().zip(bytes.as_chunks::<8>().0) {
            *limb = u64::from_be_bytes(*chunk);
        }
        subtract(limbs, P).1.then(|| Self::from_limbs(limbs))
    }

    pub(super) fn to_bytes(self) -> [u8; 32] {
        let limbs = multiply(self.0, [1, 0, 0, 0]);
        let mut bytes = [0; 32];
        for (chunk, limb) in bytes
            .as_chunks_mut::<8>()
            .0
            .iter_mut()
            .zip(limbs.iter().rev())
        {
            *chunk = limb.to_be_bytes();
        }
        bytes
    }

    pub(super) fn add(self, other: Self) -> Self {
        Self(add_mod(self.0, other.0))
    }

    pub(super) fn sub(self, other: Self) -> Self {
        let (difference, borrow) = subtract(self.0, other.0);
        Self(if borrow {
            add(difference, P).0
        } else {
            difference
        })
    }

    pub(super) fn double(self) -> Self {
        self.add(self)
    }

    pub(super) fn mul(self, other: Self) -> Self {
        Self(multiply(self.0, other.0))
    }

    pub(super) fn square(self) -> Self {
        self.mul(self)
    }

    pub(super) fn invert(self) -> Self {
        P_MINUS_2.iter().rev().fold(Self::ONE, |power, limb| {
            (0..64).rev().fold(power, |power, bit| {
                let squared = power.square();
                if limb >> bit & 1 == 1 {
                    squared.mul(self)
                } else {
                    squared
                }
            })
        })
    }
}
