use num_complex::Complex32;

use super::{BootstrapError, HALF, ZC_LENGTH};

/// A bootstrap version: the major version picks the Zadoff-Chu root, the minor version the PN
/// seed (A/321 6.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Version {
    pub major: u8,
    pub minor: u8,
}

/// `r_init` by minor version (Table 6.1).
const SEEDS: [u16; 8] = [
    0x019D, 0x00ED, 0x01E8, 0x00E8, 0x00FB, 0x0021, 0x0054, 0x00EC,
];

impl Version {
    /// The version A/322 9.1.1 requires.
    pub const ATSC3: Self = Self { major: 0, minor: 0 };

    /// The Zadoff-Chu root `q`.
    #[must_use]
    pub const fn root(self) -> Option<u64> {
        if self.major == 0 { Some(137) } else { None }
    }

    /// The PN generator's initial state `r_init`.
    #[must_use]
    pub const fn seed(self) -> Option<u16> {
        if self.major == 0 && (self.minor as usize) < SEEDS.len() {
            Some(SEEDS[self.minor as usize])
        } else {
            None
        }
    }
}

/// The PN generator of A/321 5.2.2, `x^16 + x^15 + x^14 + x + 1`: it emits `r0`, shifts
/// right, and `r15` takes `r0 + r1 + r14 + r15`.
struct Pn {
    register: u16,
}

impl Pn {
    fn next(&mut self) -> bool {
        let r = self.register;
        let feedback = (r ^ r >> 1 ^ r >> 14 ^ r >> 15) & 1;
        self.register = r >> 1 | feedback << 15;
        r & 1 == 1
    }
}

/// The frequency-domain bootstrap symbols `s_n(k)` of A/321 5.2.3, before the last symbol's
/// inversion, for `k = -749..=749` at index `k + 749`.
#[derive(Clone, Debug, PartialEq)]
pub struct Spectrum {
    symbols: usize,
    values: Vec<Complex32>,
}

impl Spectrum {
    pub fn new(version: Version, symbols: usize) -> Result<Self, BootstrapError> {
        let (Some(root), Some(seed)) = (version.root(), version.seed()) else {
            return Err(BootstrapError::Version(version));
        };
        if symbols < 2 {
            return Err(BootstrapError::Symbols(symbols));
        }
        let zc = zadoff_chu(root);
        let mut pn = Pn { register: seed };
        let mut values = vec![Complex32::ZERO; symbols * ZC_LENGTH];
        for symbol in values.as_chunks_mut::<ZC_LENGTH>().0 {
            for j in 0..HALF {
                let sign = if pn.next() { -1.0 } else { 1.0 };
                symbol[j] = zc[j] * sign;
                symbol[2 * HALF - j] = zc[2 * HALF - j] * sign;
            }
        }
        Ok(Self { symbols, values })
    }

    /// `N_S`, the symbols including the synchronization symbol.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.symbols
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.symbols == 0
    }

    /// `s_n(k)` at index `k + 749`; DC is zero.
    #[must_use]
    pub fn symbol(&self, n: usize) -> Option<&[Complex32]> {
        self.values.get(n * ZC_LENGTH..(n + 1) * ZC_LENGTH)
    }
}

/// `z_q(k) = exp(-j pi q k (k + 1) / N_ZC)` with the phase reduced exactly before rounding.
fn zadoff_chu(root: u64) -> Vec<Complex32> {
    let n = ZC_LENGTH as u64;
    (0..n)
        .map(|k| {
            let turns = root * k * (k + 1) % (2 * n);
            let phase = -std::f64::consts::PI * turns as f64 / n as f64;
            Complex32::new(phase.cos() as f32, phase.sin() as f32)
        })
        .collect()
}
