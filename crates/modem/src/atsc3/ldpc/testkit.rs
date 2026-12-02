use sdrmm_modem_test_support::ber::rng::Rng;

use crate::atsc3::{CodeRate, FecFrame};

pub(crate) const PARITY_LONG: &[u8] =
    include_bytes!("../../../../../fixtures/atsc3/ldpc/parity_long.bin");
pub(crate) const PARITY_SHORT: &[u8] =
    include_bytes!("../../../../../fixtures/atsc3/ldpc/parity_short.bin");
pub(crate) const OUTER_LONG: &[u8] =
    include_bytes!("../../../../../fixtures/atsc3/ldpc/outer_long.bin");
pub(crate) const OUTER_SHORT: &[u8] =
    include_bytes!("../../../../../fixtures/atsc3/ldpc/outer_short.bin");

/// xorshift32 from `seed | 1`, one bit a step, as the fixture generator draws it.
pub(crate) fn message(len: usize, seed: u32) -> Vec<bool> {
    let mut state = seed | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state & 1 == 1
        })
        .collect()
}

pub(crate) fn unpack(bytes: &[u8]) -> Vec<bool> {
    bytes
        .iter()
        .flat_map(|&byte| (0..8).rev().map(move |shift| byte >> shift & 1 == 1))
        .collect()
}

/// The fixture seed of a code, its length plus its numerator.
pub(crate) fn seed(rate: CodeRate, frame: FecFrame) -> u32 {
    (frame.bits() + rate.fifteenths()) as u32
}

/// The gr-atsc3 references of a code: BCH parity, CRC and LDPC parity, each as bits.
pub(crate) struct Reference {
    pub bch: Vec<bool>,
    pub crc: Vec<bool>,
    pub ldpc: Vec<bool>,
}

pub(crate) fn reference(rate: CodeRate, frame: FecFrame) -> Reference {
    let (parity, outer, bch) = match frame {
        FecFrame::Long => (PARITY_LONG, OUTER_LONG, 24),
        FecFrame::Short => (PARITY_SHORT, OUTER_SHORT, 21),
    };
    let index = rate as usize;
    let ldpc_bytes = |rate: CodeRate| (frame.bits() - rate.information(frame)) / 8;
    let start: usize = CodeRate::ALL[..index]
        .iter()
        .map(|&rate| ldpc_bytes(rate))
        .sum();
    let outer = &outer[index * (bch + 4)..(index + 1) * (bch + 4)];
    Reference {
        bch: unpack(&outer[..bch]),
        crc: unpack(&outer[bch..]),
        ldpc: unpack(&parity[start..start + ldpc_bytes(rate)]),
    }
}

/// True log-likelihood ratios of `word` sent as BPSK at `snr_db` signal to noise per bit.
pub(crate) fn awgn(word: &[bool], snr_db: f64, rng: &mut Rng) -> Vec<f32> {
    let variance = 1.0 / (2.0 * 10f64.powf(snr_db / 10.0));
    word.iter()
        .map(|&bit| {
            let symbol = if bit { -1.0 } else { 1.0 };
            (2.0 * (symbol + variance.sqrt() * rng.normal()) / variance) as f32
        })
        .collect()
}

pub(crate) fn clean(word: &[bool], confidence: f32) -> Vec<f32> {
    word.iter()
        .map(|&bit| if bit { -confidence } else { confidence })
        .collect()
}
