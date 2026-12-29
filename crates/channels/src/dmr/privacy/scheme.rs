//! How a call's keystream comes out of a key and a message indicator, by vendor.

use sdrmm_crypto::{
    Rc4,
    pukall::{Pc4, md2ii},
};

use super::{
    ALGORITHM_BITS, ARC4_KEY_BYTES, CipherKey, FRAME_BITS, FRAME_BYTES, FRAMES_PER_SUPERFRAME,
};

pub(crate) const HYTERA: u8 = 0x68;
pub(crate) const KIRISUN: u8 = 0x0A;
const HYTERA_ENHANCED: u8 = 2;
const KIRISUN_ADVANCED: u8 = 0x36;
const KIRISUN_UNIVERSAL: u8 = 0x37;
const KIRISUN_KEY_BYTES: usize = 32;

/// What a call's signalling says about its cipher.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CipherNotice {
    pub(crate) vendor: u8,
    pub(crate) algorithm: u8,
    pub(crate) key_id: u8,
    pub(crate) mi: u64,
}

impl CipherNotice {
    /// Hytera's own layout, in a PI header or a link control, under its own checksum.
    pub(crate) fn hytera(octets: &[u8]) -> Option<Self> {
        let (sum, body) = octets.split_last()?;
        let &[algorithm, HYTERA, key_id, a, b, c, d, e, ..] = body else {
            return None;
        };
        let holds = body
            .iter()
            .fold(*sum, |sum, octet| sum.wrapping_add(*octet))
            == 0;
        holds.then_some(Self {
            vendor: HYTERA,
            algorithm,
            key_id,
            mi: u64::from_be_bytes([0, 0, 0, a, b, c, d, e]),
        })
    }

    /// Kirisun names no key: radios derive an ID from the algorithm and the called address.
    pub(crate) fn kirisun(algorithm: u8, destination: u32, mi: u32) -> Self {
        Self {
            vendor: KIRISUN,
            algorithm,
            key_id: algorithm.wrapping_mul(destination as u8),
            mi: u64::from(mi),
        }
    }

    pub(super) fn scheme(&self, keys: &[(u8, CipherKey)]) -> Option<Scheme> {
        let mut named = keys.iter().filter(|(id, _)| *id == self.key_id);
        match (self.vendor, self.algorithm) {
            (HYTERA, HYTERA_ENHANCED) => named
                .find_map(|(_, key)| key.raw().try_into().ok())
                .map(Scheme::HyteraEnhanced),
            (KIRISUN, KIRISUN_ADVANCED | KIRISUN_UNIVERSAL) => named
                .chain(keys)
                .find_map(|(_, key)| key.raw().try_into().ok())
                .map(|key| Scheme::Kirisun {
                    universal: self.algorithm == KIRISUN_UNIVERSAL,
                    key,
                }),
            (HYTERA | KIRISUN, _) => None,
            _ => named
                .map(|(_, key)| key)
                .find(|key| key.algorithm() == self.algorithm & ALGORITHM_BITS)
                .cloned()
                .map(Scheme::from),
        }
    }
}

#[derive(Clone)]
pub(crate) enum Scheme {
    Dmra(Box<CipherKey>),
    HyteraEnhanced([u8; ARC4_KEY_BYTES]),
    Kirisun {
        universal: bool,
        key: [u8; KIRISUN_KEY_BYTES],
    },
}

impl From<CipherKey> for Scheme {
    fn from(key: CipherKey) -> Self {
        Self::Dmra(Box::new(key))
    }
}

impl Scheme {
    pub(super) fn name(&self) -> &'static str {
        match self {
            Self::Dmra(key) => key.name(),
            Self::HyteraEnhanced(_) => "Hytera Enhanced",
            Self::Kirisun {
                universal: false, ..
            } => "Kirisun Advanced",
            Self::Kirisun {
                universal: true, ..
            } => "Kirisun Universal",
        }
    }

    /// Whether silence goes out enciphered. A receiver that skips clear silence reads it too.
    pub(super) fn masks_silence(&self) -> bool {
        matches!(self, Self::Dmra(key) if matches!(**key, CipherKey::Des(..)))
    }

    /// Whether voice frames carry the next message indicator the DMRA way.
    pub(super) fn has_late_entry(&self) -> bool {
        matches!(self, Self::Dmra(_))
    }

    pub(super) fn next_message_indicator(&self, mi: u64) -> u64 {
        match self {
            Self::Dmra(key) => key.next_message_indicator(mi as u32).into(),
            Self::HyteraEnhanced(_) => next_hytera(mi),
            Self::Kirisun { .. } => next_kirisun(mi as u32).into(),
        }
    }

    /// Bits of keystream one vocoder frame uses up.
    pub(super) fn stride(&self) -> usize {
        match self {
            Self::HyteraEnhanced(_) => FRAME_BITS,
            _ => FRAME_BYTES * 8,
        }
    }

    pub(super) fn apply(&self, mi: u64, octets: &mut [u8]) {
        match self {
            Self::Dmra(key) => key.apply(mi as u32, octets),
            Self::HyteraEnhanced(key) => hytera_enhanced(*key, mi, octets),
            Self::Kirisun { universal, key } => {
                let stream = if *universal {
                    kirisun_universal(key, mi as u32)
                } else {
                    kirisun_advanced(key, mi as u32)
                };
                for (octet, mask) in octets.iter_mut().zip(stream) {
                    *octet ^= mask;
                }
            }
        }
    }
}

/// RC4 from its first octet, with the key and message indicator laid over it.
pub(crate) fn hytera_enhanced(key: [u8; ARC4_KEY_BYTES], mi: u64, octets: &mut [u8]) {
    let [_, _, _, mi @ ..] = mi.to_be_bytes();
    let overlay: [u8; ARC4_KEY_BYTES] = std::array::from_fn(|i| key[i] ^ mi[i]);
    Rc4::keyed(&key).apply(octets);
    for (octet, mask) in octets.iter_mut().zip(overlay.into_iter().cycle()) {
        *octet ^= mask;
    }
}

fn next_hytera(mi: u64) -> u64 {
    const TAPS: [u8; ARC4_KEY_BYTES] = [0x12, 0x24, 0x48, 0x22, 0x14];
    let [_, _, _, octets @ ..] = mi.to_be_bytes();
    octets.into_iter().zip(TAPS).fold(0, |next, (octet, taps)| {
        let high = octet >> 7;
        next << 8 | u64::from((octet << 1) ^ (high * taps) | high)
    })
}

fn next_kirisun(mi: u32) -> u32 {
    const TAPS: u32 = 0xD459_C4F1;
    let mut lfsr = mi;
    let octets = [(); 4].map(|()| {
        (0..8).fold(0u8, |octet, place| {
            let high = lfsr >> 31;
            lfsr = (lfsr << 1) ^ (high * TAPS);
            octet | (high as u8) << place
        })
    });
    u32::from_be_bytes(octets)
}

type KirisunStream = [u8; FRAMES_PER_SUPERFRAME * FRAME_BYTES];

fn kirisun_advanced(key: &[u8; KIRISUN_KEY_BYTES], mi: u32) -> KirisunStream {
    let real: [u8; KIRISUN_KEY_BYTES] = md2ii(&[key]);
    let start: [u8; KIRISUN_KEY_BYTES] = md2ii(&[&mi.to_be_bytes(), &real]);
    let cipher = Pc4::new(key);
    let mut block = [0; 6];
    block.copy_from_slice(&start[..6]);
    let mut stream = [0; FRAMES_PER_SUPERFRAME * FRAME_BYTES];
    for frame in stream.as_chunks_mut::<FRAME_BYTES>().0 {
        cipher.encrypt_block(&mut block);
        frame[..6].copy_from_slice(&block);
        let first = block[0] >> 7;
        block = std::array::from_fn(|i| block[i] << 1 | block.get(i + 1).map_or(first, |b| b >> 7));
    }
    stream
}

/// Three 64-bit registers clocked by the majority of their middle bits.
struct Registers([u64; 3]);

impl Registers {
    const TAPS: [u64; 3] = [
        0xF206_DCBE_1006_1E29,
        0xD998_073E_C97A_B729,
        0xA8CF_BE5D_BEC7_C7F6,
    ];

    fn step(&mut self) {
        let middles = self.0.map(|register| register >> 31 & 1 == 1);
        let few = middles.iter().filter(|bit| **bit).count() < 2;
        for ((register, taps), middle) in self.0.iter_mut().zip(Self::TAPS).zip(middles) {
            if few != middle {
                *register = *register << 1 | u64::from((*register & taps).count_ones() & 1);
            }
        }
    }

    fn output(&mut self) -> u8 {
        (0..8).fold(0, |octet, _| {
            self.step();
            octet << 1
                | self
                    .0
                    .iter()
                    .fold(0, |bit, register| bit ^ (register >> 63) as u8)
        })
    }
}

fn kirisun_universal(key: &[u8; KIRISUN_KEY_BYTES], mi: u32) -> KirisunStream {
    const WARM_UP: usize = 384;
    let mi = mi.to_be_bytes();
    let real: [u8; KIRISUN_KEY_BYTES] = md2ii(&[key]);
    let frame = u64::from_be_bytes(md2ii(&[&mi, &real]));
    let seed: [u8; 24] = md2ii(&[&mi, &real]);
    let mut words = seed
        .as_chunks::<8>()
        .0
        .iter()
        .map(|word| u64::from_be_bytes(*word));
    let mut registers = Registers([(); 3].map(|()| words.next().unwrap_or_default()));
    for place in 0..u64::BITS {
        registers.step();
        for register in &mut registers.0 {
            *register ^= frame >> place & 1;
        }
    }
    for _ in 0..WARM_UP {
        registers.step();
    }
    std::array::from_fn(|_| registers.output())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kirisun_streams_match_known_ones() {
        assert_eq!(
            kirisun_universal(&[0x33; 32], 0x1122_3344)[..12],
            [
                0x53, 0xBB, 0xE9, 0x2A, 0xB4, 0x79, 0x45, 0x62, 0x16, 0xBA, 0xDB, 0xD6
            ]
        );
        let key =
            sdrmm_crypto::hex("DC1A7E9F9BF312DBF45010CEC5F7A53AC407D0BFA803617BE426A7254DA9390D")
                .and_then(|key| key.try_into().ok())
                .expect("key");
        assert_eq!(
            kirisun_advanced(&key, 0xA1B2_C3D4)[..20],
            [
                0x23, 0x87, 0x8D, 0xE2, 0xC6, 0x4A, 0x00, 0x84, 0x92, 0x3E, 0xE9, 0x93, 0x7C, 0x00,
                0x5E, 0xA2, 0xC1, 0x72, 0xE7, 0xFB
            ]
        );
    }

    #[test]
    fn a_hytera_notice_needs_its_checksum() {
        let mut octets = [2, HYTERA, 7, 1, 2, 3, 4, 5, 0, 0];
        octets[9] = octets.iter().fold(0u8, |sum, o| sum.wrapping_sub(*o));
        let notice = CipherNotice::hytera(&octets).expect("notice");
        assert_eq!((notice.key_id, notice.mi), (7, 0x01_0203_0405));
        octets[3] ^= 1;
        assert_eq!(CipherNotice::hytera(&octets), None);
    }

    #[test]
    fn indicators_step_on() {
        assert_eq!(next_hytera(0x80_0000_0001), 0x13_0000_0002);
        assert_eq!(next_kirisun(0), 0);
        assert_ne!(next_kirisun(1), 1);
    }
}
