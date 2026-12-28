mod field;
mod point;

use point::Point;

use crate::{sm3, xor_into};

const N: [u8; 32] = [
    0xff, 0xff, 0xff, 0xfe, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0x72, 0x03, 0xdf, 0x6b, 0x21, 0xc6, 0x05, 0x2b, 0x53, 0xbb, 0xf4, 0x09, 0x39, 0xd5, 0x41, 0x23,
];
const FIRST_KDF_BLOCK: [u8; 4] = 1u32.to_be_bytes();

/// A short secret wrapped by SM2 public-key encryption (GB/T 32918.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sm2Wrapped<const LEN: usize> {
    /// C1, the sender's one-time point as two big-endian coordinates.
    pub point: [u8; 64],
    /// C3, the digest that proves the unwrapped secret.
    pub digest: [u8; 32],
    /// C2, the masked secret.
    pub masked: [u8; LEN],
}

pub struct Sm2PrivateKey([u8; 32]);

impl Sm2PrivateKey {
    /// A big-endian scalar, refused when it is zero or not below the curve's order.
    #[must_use]
    pub fn new(scalar: [u8; 32]) -> Option<Self> {
        (scalar != [0; 32] && scalar < N).then_some(Self(scalar))
    }

    #[must_use]
    pub fn public_key(&self) -> Option<[u8; 64]> {
        Point::BASE.multiply(&self.0).encode()
    }

    /// The secret, or nothing when it was wrapped for another key or arrived damaged.
    #[must_use]
    pub fn unwrap<const LEN: usize>(&self, wrapped: &Sm2Wrapped<LEN>) -> Option<[u8; LEN]> {
        let shared = Point::decode(&wrapped.point)?.multiply(&self.0).encode()?;
        let secret = masked(&shared, wrapped.masked)?;
        (proof(&shared, &secret) == wrapped.digest).then_some(secret)
    }
}

/// Wraps `secret` for `public_key`. The one-time scalar must be random and never reused.
#[must_use]
pub fn sm2_wrap<const LEN: usize>(
    public_key: &[u8; 64],
    one_time: &Sm2PrivateKey,
    secret: &[u8; LEN],
) -> Option<Sm2Wrapped<LEN>> {
    let shared = Point::decode(public_key)?.multiply(&one_time.0).encode()?;
    Some(Sm2Wrapped {
        point: one_time.public_key()?,
        digest: proof(&shared, secret),
        masked: masked(&shared, *secret)?,
    })
}

/// The mask is one digest long, so a longer secret is refused.
fn masked<const LEN: usize>(shared: &[u8; 64], mut secret: [u8; LEN]) -> Option<[u8; LEN]> {
    let mask = sm3(&[shared, &FIRST_KDF_BLOCK]);
    xor_into(&mut secret, mask.get(..LEN)?);
    Some(secret)
}

fn proof(shared: &[u8; 64], secret: &[u8]) -> [u8; 32] {
    let (x, y) = shared.split_at(32);
    sm3(&[x, secret, y])
}

#[cfg(test)]
mod tests;
