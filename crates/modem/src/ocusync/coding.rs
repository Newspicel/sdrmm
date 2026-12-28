use sdrmm_dsp::coding::fec::turbo::{TurboCode, TurboDecoder, TurboRateMatch};
use sdrmm_dsp::{crc_msb_bits, pack_msb_slice};

use super::{CARRIERS, DATA_SYMBOLS};

pub const PAYLOAD_BYTES: usize = 173;
pub(super) const CHANNEL_BITS: usize = 2 * CARRIERS * DATA_SYMBOLS.len();
const BLOCK_BITS: usize = 8 * PAYLOAD_BYTES + CRC_BITS;
const CRC_BITS: usize = 24;
const CRC_POLY: u32 = 0x86_4cfb;
const INTERLEAVER: (usize, usize) = (43, 88);
const SCRAMBLER_SEED: u32 = 0x1234_5678;
const SCRAMBLER_SKIP: usize = 1_600;
const ITERATIONS: usize = 8;

fn code() -> TurboCode {
    TurboCode::new(BLOCK_BITS, INTERLEAVER.0, INTERLEAVER.1)
}

/// The LTE Gold sequence (TS 36.211, 7.2).
fn scrambler() -> impl Iterator<Item = bool> {
    let mut first = 1u32;
    let mut second = SCRAMBLER_SEED;
    std::iter::repeat_with(move || {
        let bit = (first ^ second) & 1 == 1;
        let fed_first = (first >> 3 ^ first) & 1;
        let fed_second = (second >> 3 ^ second >> 2 ^ second >> 1 ^ second) & 1;
        first = first >> 1 | fed_first << 30;
        second = second >> 1 | fed_second << 30;
        bit
    })
    .skip(SCRAMBLER_SKIP)
}

fn crc(bits: impl IntoIterator<Item = bool>) -> u32 {
    crc_msb_bits(CRC_POLY, CRC_BITS as u32, 0, bits)
}

pub(super) fn encode(payload: &[u8; PAYLOAD_BYTES]) -> Vec<bool> {
    let code = code();
    let mut block: Vec<bool> = sdrmm_dsp::coding::bits::byte_bits(payload).collect();
    let check = crc(block.iter().copied());
    block.extend((0..CRC_BITS).rev().map(|bit| check >> bit & 1 == 1));
    TurboRateMatch::new(&code, CHANNEL_BITS)
        .select(&code.encode(&block))
        .into_iter()
        .zip(scrambler())
        .map(|(bit, mask)| bit != mask)
        .collect()
}

pub(super) struct Decoder {
    scrambler: Vec<bool>,
    matching: TurboRateMatch,
    turbo: TurboDecoder,
    coded: Vec<f32>,
    payload: [u8; PAYLOAD_BYTES],
}

impl Decoder {
    pub(super) fn new() -> Self {
        let code = code();
        Self {
            scrambler: scrambler().take(CHANNEL_BITS).collect(),
            matching: TurboRateMatch::new(&code, CHANNEL_BITS),
            coded: vec![0.0; code.coded()],
            turbo: TurboDecoder::new(code),
            payload: [0; PAYLOAD_BYTES],
        }
    }

    /// The payload once its checksum holds. Descrambles `soft` in place; positive means one.
    pub(super) fn decode(&mut self, soft: &mut [f32]) -> Option<&[u8; PAYLOAD_BYTES]> {
        for (value, &flip) in soft.iter_mut().zip(&self.scrambler) {
            if flip {
                *value = -*value;
            }
        }
        self.matching.combine(soft, &mut self.coded);
        let payload = &mut self.payload;
        self.turbo
            .decode(&self.coded, ITERATIONS, |bits| {
                let sound = crc(bits.iter().copied()) == 0 && bits.contains(&true);
                if sound {
                    payload.fill(0);
                    pack_msb_slice(&bits[..8 * PAYLOAD_BYTES], payload);
                }
                sound
            })
            .then_some(&self.payload)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The worked example of the public v3 specification, whose coded bits have the SHA-256
    /// `8a70e028f3fe6f2bda8cea2ae6b3ec239d41619a390a8fe633b3f2f119c4355a`.
    const CODED_DIGEST: u64 = 9_708_595_388_952_864_237;
    const FIRST_MATCHED: &str = "00110011001100110011001100110011";
    const FIRST_SCRAMBLED: &str = "11100001110100101110110101001010";

    fn text(bits: impl IntoIterator<Item = bool>) -> String {
        bits.into_iter()
            .map(|bit| if bit { '1' } else { '0' })
            .collect()
    }

    fn counting() -> [u8; PAYLOAD_BYTES] {
        std::array::from_fn(|i| i as u8)
    }

    #[test]
    fn the_specification_example_encodes_bit_for_bit() {
        let payload = counting();
        assert_eq!(crc(sdrmm_dsp::coding::bits::byte_bits(&payload)), 0xb6_a038);
        let sent = encode(&payload);
        assert_eq!(sent.len(), CHANNEL_BITS);
        assert_eq!(text(sent[..32].iter().copied()), FIRST_SCRAMBLED);
        assert_eq!(
            text(sent.iter().zip(scrambler()).take(32).map(|(&a, b)| a != b)),
            FIRST_MATCHED
        );
        assert_eq!(
            sdrmm_dsp::fnv1a(&[&sdrmm_dsp::pack_msb(&sent)]),
            CODED_DIGEST
        );
    }

    #[test]
    fn a_block_with_a_third_of_its_bits_lost_decodes() {
        let payload = counting();
        let mut soft: Vec<f32> = encode(&payload)
            .iter()
            .enumerate()
            .map(|(i, &bit)| match (i % 3, bit) {
                (0, _) => 0.0,
                (_, true) => 1.0,
                (_, false) => -1.0,
            })
            .collect();
        assert_eq!(Decoder::new().decode(&mut soft), Some(&payload));
    }

    #[test]
    fn silence_is_no_payload() {
        assert_eq!(Decoder::new().decode(&mut vec![0.0; CHANNEL_BITS]), None);
    }
}
