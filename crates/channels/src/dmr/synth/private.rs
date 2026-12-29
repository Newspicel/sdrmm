use num_complex::Complex;

use super::{Call, DT_PI_HEADER, Keyed, bits, data_burst, superframe, terminator, voice_header};
use crate::dmr::{
    PI_HEADER_MASK,
    air::{FRAMES_PER_BURST, pi_header, socket, with_crc},
    privacy::{CipherKey, CipherNotice, Encipher, FRAME_BYTES, HYTERA, MOTOROLA},
};

const FRAMES_PER_SUPERFRAME: usize = 18;

/// How a synthesized call hides its voice.
pub enum Privacy {
    MotorolaBasic(u16),
    /// ARC4 or AES, as the key's length says. Each superframe carries the next one's MI for late
    /// entry; `pi_header` false leaves the header out, so that is all a receiver gets.
    Keyed {
        key_id: u8,
        key: String,
        mi: u32,
        pi_header: bool,
    },
    Vendor {
        cipher: VendorCipher,
        key_id: u8,
        key: String,
        mi: u64,
    },
}

/// The enhanced ciphers makers signal in their own way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VendorCipher {
    HyteraEnhanced,
    KirisunAdvanced,
    KirisunUniversal,
}

impl VendorCipher {
    fn notice(self, call: &Call, key_id: u8, mi: u64) -> CipherNotice {
        match self {
            Self::HyteraEnhanced => CipherNotice {
                vendor: HYTERA,
                algorithm: 2,
                key_id,
                mi,
            },
            Self::KirisunAdvanced => CipherNotice::kirisun(0x36, call.destination, mi as u32),
            Self::KirisunUniversal => CipherNotice::kirisun(0x37, call.destination, mi as u32),
        }
    }
}

/// The PI header `notice` is read from.
fn vendor_header(call: &Call, notice: &CipherNotice) -> Vec<bool> {
    let CipherNotice {
        vendor,
        algorithm,
        key_id,
        mi,
    } = *notice;
    let [.., a, b, c, d, e] = mi.to_be_bytes();
    let [_, to @ ..] = call.destination.to_be_bytes();
    let octets = if vendor == HYTERA {
        let body = [algorithm, vendor, key_id, a, b, c, d, e, 0];
        let sum = body.iter().fold(0u8, |sum, octet| sum.wrapping_sub(*octet));
        [algorithm, vendor, key_id, a, b, c, d, e, 0, sum]
    } else {
        const PRIVATE: u8 = 0x40;
        [algorithm, vendor, PRIVATE, b, c, d, e, to[0], to[1], to[2]]
    };
    let head = octets
        .iter()
        .flat_map(|octet| bits(u64::from(*octet), 8))
        .collect();
    with_crc(head, PI_HEADER_MASK)
}

/// An encrypted voice call of whole superframes. `frames` are natural-order AMBE+2 frames, 18 per
/// superframe, enciphered the way the radios do it.
#[must_use]
pub fn private_transmission(
    call: &Call,
    privacy: &Privacy,
    frames: &[[u8; FRAME_BYTES]],
    rate: f64,
) -> Vec<Complex<f32>> {
    let call = Call {
        encrypted: true,
        ..*call
    };
    let maker = match privacy {
        Privacy::Vendor { cipher, .. } => cipher.notice(&call, 0, 0).vendor,
        _ => MOTOROLA,
    };
    let lc = call.vendor_link_control(maker);
    let mut tx = Keyed::default();
    tx.burst(&voice_header(call.color_code, &lc));
    let mut cipher = match privacy {
        Privacy::MotorolaBasic(key) => Encipher::Basic(*key),
        Privacy::Keyed {
            key_id,
            key,
            mi,
            pi_header: sent,
        } => {
            let key = cipher_key(key);
            if *sent {
                let header = pi_header(&call, key.air_algorithm(), *key_id, *mi);
                tx.burst(&data_burst(call.color_code, DT_PI_HEADER, &header));
            }
            Encipher::keyed(key, *mi)
        }
        Privacy::Vendor {
            cipher,
            key_id,
            key,
            mi,
        } => {
            let notice = cipher.notice(&call, *key_id, *mi);
            let header = vendor_header(&call, &notice);
            tx.burst(&data_burst(call.color_code, DT_PI_HEADER, &header));
            Encipher::noticed(&notice, &[(*key_id, cipher_key(key))])
                .unwrap_or_else(|| panic!("{key:?} does not fit {cipher:?}"))
        }
    };
    let enciphered: Vec<_> = frames.iter().map(|frame| cipher.frame(*frame)).collect();
    for frames in enciphered.as_chunks::<FRAMES_PER_SUPERFRAME>().0 {
        let bursts = frames.as_chunks::<FRAMES_PER_BURST>().0;
        let voice = std::array::from_fn(|index| socket(&bursts[index]));
        for burst in superframe(call.color_code, &lc, &voice) {
            tx.burst(&burst);
        }
    }
    tx.burst(&terminator(call.color_code, &lc));
    tx.modulate(rate)
}

fn cipher_key(hex: &str) -> CipherKey {
    CipherKey::parse(hex).unwrap_or_else(|| panic!("{hex:?} is no ARC4 or AES key"))
}
