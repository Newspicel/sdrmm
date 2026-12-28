use super::field::Field;

const B: Field = Field::from_limbs([
    0xddbc_bd41_4d94_0e93,
    0xf397_89f5_15ab_8f92,
    0x4d5a_9e4b_cf65_09a7,
    0x28e9_fa9e_9d9f_5e34,
]);

/// A point on the SM2 curve in Jacobian coordinates; `z` of zero is the point at infinity.
#[derive(Clone, Copy, Debug)]
pub(super) struct Point {
    x: Field,
    y: Field,
    z: Field,
}

impl Point {
    const INFINITY: Self = Self {
        x: Field::ONE,
        y: Field::ONE,
        z: Field::ZERO,
    };

    pub(super) const BASE: Self = Self {
        x: Field::from_limbs([
            0x715a_4589_334c_74c7,
            0x8fe3_0bbf_f266_0be1,
            0x5f99_0446_6a39_c994,
            0x32c4_ae2c_1f19_8119,
        ]),
        y: Field::from_limbs([
            0x02df_32e5_2139_f0a0,
            0xd0a9_877c_c62a_4740,
            0x59bd_cee3_6b69_2153,
            0xbc37_36a2_f4f6_779c,
        ]),
        z: Field::ONE,
    };

    /// Refuses coordinates off the curve.
    pub(super) fn decode(bytes: &[u8; 64]) -> Option<Self> {
        let ([x, y], []) = bytes.as_chunks::<32>() else {
            return None;
        };
        let (x, y) = (Field::from_bytes(x)?, Field::from_bytes(y)?);
        let three_x = x.double().add(x);
        let right = x.square().mul(x).sub(three_x).add(B);
        (y.square() == right).then_some(Self {
            x,
            y,
            z: Field::ONE,
        })
    }

    pub(super) fn encode(self) -> Option<[u8; 64]> {
        if self.z == Field::ZERO {
            return None;
        }
        let inverse = self.z.invert();
        let square = inverse.square();
        let mut bytes = [0; 64];
        bytes[..32].copy_from_slice(&self.x.mul(square).to_bytes());
        bytes[32..].copy_from_slice(&self.y.mul(square).mul(inverse).to_bytes());
        Some(bytes)
    }

    pub(super) fn multiply(self, scalar: &[u8; 32]) -> Self {
        scalar.iter().fold(Self::INFINITY, |total, byte| {
            (0..8).rev().fold(total, |total, bit| {
                let doubled = total.double();
                if byte >> bit & 1 == 1 {
                    doubled.add(self)
                } else {
                    doubled
                }
            })
        })
    }

    fn double(self) -> Self {
        let delta = self.z.square();
        let gamma = self.y.square();
        let beta = self.x.mul(gamma);
        let slope = self.x.sub(delta).mul(self.x.add(delta));
        let alpha = slope.double().add(slope);
        let four_beta = beta.double().double();
        let x = alpha.square().sub(four_beta.double());
        Self {
            x,
            y: alpha
                .mul(four_beta.sub(x))
                .sub(gamma.square().double().double().double()),
            z: self.y.add(self.z).square().sub(gamma).sub(delta),
        }
    }

    fn add(self, other: Self) -> Self {
        if self.z == Field::ZERO {
            return other;
        }
        if other.z == Field::ZERO {
            return self;
        }
        let (own, others) = (self.z.square(), other.z.square());
        let (u1, u2) = (self.x.mul(others), other.x.mul(own));
        let s1 = self.y.mul(others).mul(other.z);
        let s2 = other.y.mul(own).mul(self.z);
        let (run, rise) = (u2.sub(u1), s2.sub(s1));
        if run == Field::ZERO {
            return if rise == Field::ZERO {
                self.double()
            } else {
                Self::INFINITY
            };
        }
        let square = run.square();
        let cube = square.mul(run);
        let v = u1.mul(square);
        let x = rise.square().sub(cube).sub(v.double());
        Self {
            x,
            y: rise.mul(v.sub(x)).sub(s1.mul(cube)),
            z: self.z.mul(other.z).mul(run),
        }
    }
}
