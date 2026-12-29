use num_complex::Complex;

use super::{Call, DT_PI_HEADER, Keyed, data_burst, superframe, terminator, voice_header};
use crate::dmr::{
    air::{FRAMES_PER_BURST, pi_header, socket},
    privacy::{CipherKey, Encipher, FRAME_BYTES},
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
    let lc = call.motorola_link_control();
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
