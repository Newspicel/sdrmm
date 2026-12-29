//! The ciphers radios run without naming them on the air: the operator says which one it is.

use blip25_vocoder::halfrate::frame::{Frame, pack_natural, unpack_natural};
use sdrmm_crypto::{
    Aes,
    pukall::{FrameBits, Pc4, Pc5, Rc2Feedback},
};
use sdrmm_wire::labelled;
use serde::{Deserialize, Serialize};

use super::scheme::HYTERA;
use super::{FRAME_BITS, FRAME_BYTES, FRAMES_PER_BURST, FRAMES_PER_SUPERFRAME, SILENCE};

pub(crate) const KENWOOD: u8 = 0x20;
const AIR_BITS: usize = 72;
const SUPERFRAME_BITS: usize = FRAMES_PER_SUPERFRAME * FRAME_BITS;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DmrScrambler {
    #[default]
    Off,
    AnytoneBasic,
    BaofengAdvanced,
    ConnectSystems,
    HyteraBasic,
    Kenwood,
    RetevisAdvanced,
    TytBasic,
    TytAdvanced,
    TytEnhanced,
}

labelled! {
    DmrScrambler {
        Off => "Off",
        AnytoneBasic => "Anytone Basic": "4 hex digits",
        BaofengAdvanced => "Baofeng Advanced": "32 or 64 hex digits",
        ConnectSystems => "Connect Systems": "18 hex digits",
        HyteraBasic => "Hytera Basic": "10, 32 or 64 hex digits",
        Kenwood => "Kenwood": "0 to 32767",
        RetevisAdvanced => "Retevis Advanced": "32 or 64 hex digits",
        TytBasic => "TYT Basic": "4 hex digits, simplex only",
        TytAdvanced => "TYT Advanced": "32 or 64 hex digits",
        TytEnhanced => "TYT Enhanced": "32 hex digits",
    }
}

enum Engine {
    /// A mask over a superframe's vocoder bits.
    Stream(Box<[bool; SUPERFRAME_BITS]>),
    /// A mask over a burst's coded bits.
    Air(Box<[[bool; AIR_BITS]; FRAMES_PER_BURST]>),
    Pc4(Box<Pc4>),
    Pc5(Box<Pc5>),
    Rc2(Box<Rc2Feedback>),
}

/// One such cipher with its key.
pub(crate) struct Scrambler {
    kind: DmrScrambler,
    engine: Engine,
}

impl Scrambler {
    /// `None` without a cipher or a key, an error for a key the cipher cannot take.
    pub(crate) fn new(kind: DmrScrambler, key: &str) -> Result<Option<Self>, String> {
        let key = key.trim();
        if kind == DmrScrambler::Off || key.is_empty() {
            return Ok(None);
        }
        engine(kind, key)
            .map(|engine| Some(Self { kind, engine }))
            .ok_or_else(|| {
                let label = sdrmm_wire::SettingChoice::choice_label(kind);
                let wanted = sdrmm_wire::SettingChoice::choice_title(kind).unwrap_or_default();
                format!("a {label} key is {wanted}")
            })
    }

    pub(crate) fn name(&self) -> &'static str {
        sdrmm_wire::SettingChoice::choice_label(self.kind)
    }

    /// The feature set a call under this cipher is flagged with, for the brands that do.
    pub(crate) fn vendor(&self) -> Option<u8> {
        match self.kind {
            DmrScrambler::HyteraBasic => Some(HYTERA),
            DmrScrambler::Kenwood => Some(KENWOOD),
            _ => None,
        }
    }

    /// Whether a call flagged like this one is under the cipher.
    pub(crate) fn covers(&self, encrypted: bool, vendor: Option<u8>) -> bool {
        self.vendor()
            .is_none_or(|own| encrypted && vendor == Some(own))
    }

    /// Takes the cipher off a burst's `index`th vocoder frame as it was heard, soft.
    pub(crate) fn unmask(&self, index: usize, coded: &mut [i8; AIR_BITS]) {
        for (bit, _) in coded
            .iter_mut()
            .zip(self.air_mask(index).into_iter().flatten())
            .filter(|(_, mask)| **mask)
        {
            *bit = bit.saturating_neg();
        }
    }

    pub(crate) fn uncover(&self, position: usize, decoded: &mut Frame) {
        let mut octets = pack_natural(&decoded.info);
        self.reveal(position, &mut octets);
        decoded.info = unpack_natural(&octets);
    }

    /// What lies over the coded bits of a burst's `index`th vocoder frame.
    pub(crate) fn air_mask(&self, index: usize) -> Option<&[bool; AIR_BITS]> {
        match &self.engine {
            Engine::Air(masks) => masks.get(index),
            _ => None,
        }
    }

    /// Hides a frame, the `position`th of its superframe.
    pub(crate) fn hide(&self, position: usize, frame: &mut [u8; FRAME_BYTES]) {
        self.run(position, frame, true);
    }

    fn reveal(&self, position: usize, frame: &mut [u8; FRAME_BYTES]) {
        self.run(position, frame, false);
    }

    fn run(&self, position: usize, frame: &mut [u8; FRAME_BYTES], hide: bool) {
        let mut bits: FrameBits = std::array::from_fn(|i| bit(frame, i));
        if self.sent_clear(*frame, &bits) {
            return;
        }
        match &self.engine {
            Engine::Air(_) => return,
            Engine::Stream(stream) => {
                let at = position % FRAMES_PER_SUPERFRAME * FRAME_BITS;
                for (bit, mask) in bits.iter_mut().zip(&stream[at..]) {
                    *bit ^= mask;
                }
            }
            Engine::Pc4(cipher) if hide => cipher.encrypt(&mut bits),
            Engine::Pc4(cipher) => cipher.decrypt(&mut bits),
            Engine::Pc5(cipher) if hide => cipher.encrypt(&mut bits),
            Engine::Pc5(cipher) => cipher.decrypt(&mut bits),
            Engine::Rc2(cipher) if hide => cipher.encrypt(&mut bits),
            Engine::Rc2(cipher) => cipher.decrypt(&mut bits),
        }
        *frame = [0; FRAME_BYTES];
        for (index, _) in bits.iter().enumerate().filter(|(_, bit)| **bit) {
            frame[index / 8] |= 0x80 >> (index % 8);
        }
    }

    /// Radios leave silence alone, and all but Hytera any frame whose middle is empty.
    fn sent_clear(&self, frame: [u8; FRAME_BYTES], bits: &FrameBits) -> bool {
        const MIDDLE: std::ops::Range<usize> = 24..44;
        frame == SILENCE || self.kind != DmrScrambler::HyteraBasic && !bits[MIDDLE].contains(&true)
    }
}

fn bit(bytes: &[u8], index: usize) -> bool {
    bytes[index / 8] >> (7 - index % 8) & 1 == 1
}

fn engine(kind: DmrScrambler, key: &str) -> Option<Engine> {
    match kind {
        DmrScrambler::Off => None,
        DmrScrambler::AnytoneBasic => {
            const LAID_OVER: u16 = 0xF8F8;
            short_key(key).map(|key| repeated(&(key ^ LAID_OVER).to_be_bytes()))
        }
        DmrScrambler::HyteraBasic => sdrmm_crypto::hex(key)
            .filter(|key| matches!(key.len(), 5 | 16 | 32))
            .map(|key| repeated(&key)),
        DmrScrambler::Kenwood => kenwood(key),
        DmrScrambler::TytEnhanced => tyt_enhanced(key),
        DmrScrambler::TytBasic => short_key(key).map(|key| {
            Engine::Air(Box::new(std::array::from_fn(|frame| {
                std::array::from_fn(|i| key >> ((frame * AIR_BITS + i) % 16) & 1 == 1)
            })))
        }),
        DmrScrambler::ConnectSystems => {
            let key: [u8; AIR_BITS / 8] = sdrmm_crypto::hex(key)?.try_into().ok()?;
            let mask = std::array::from_fn(|i| key[i / 8] >> (i % 8) & 1 == 1);
            Some(Engine::Air(Box::new([mask; FRAMES_PER_BURST])))
        }
        DmrScrambler::TytAdvanced => {
            seed(&key.to_ascii_uppercase()).map(|seed| Engine::Pc4(Box::new(Pc4::new(&seed))))
        }
        DmrScrambler::RetevisAdvanced => seed(&key.to_ascii_uppercase())
            .map(|seed| Engine::Rc2(Box::new(Rc2Feedback::new(&seed)))),
        DmrScrambler::BaofengAdvanced => {
            seed(key).map(|seed| Engine::Pc5(Box::new(Pc5::new(&seed))))
        }
    }
}

fn short_key(key: &str) -> Option<u16> {
    let bytes = sdrmm_crypto::hex(key)?;
    bytes.try_into().ok().map(u16::from_be_bytes)
}

fn repeated(key: &[u8]) -> Engine {
    Engine::Stream(Box::new(std::array::from_fn(|i| {
        bit(key, i % (key.len() * 8))
    })))
}

fn kenwood(key: &str) -> Option<Engine> {
    const HIGHEST: u16 = 0x7FFF;
    let digits = key.bytes().all(|digit| digit.is_ascii_digit());
    let mut lfsr: u16 = key.parse().ok().filter(|key| digits && *key <= HIGHEST)?;
    Some(Engine::Stream(Box::new(std::array::from_fn(|_| {
        let out = lfsr & 1;
        lfsr = lfsr >> 1 | ((lfsr >> 1 ^ lfsr) & 1) << 14;
        out == 1
    }))))
}

/// One AES block under a key all radios share, started from the operator's, on every frame.
fn tyt_enhanced(key: &str) -> Option<Engine> {
    const SHARED: [u8; 16] = [
        0x6E, 0x02, 0x8D, 0x8A, 0xCA, 0xEB, 0x9B, 0xBE, 0x42, 0x72, 0xFB, 0x82, 0x64, 0x56, 0x31,
        0xFA,
    ];
    let mut block: [u8; 16] = sdrmm_crypto::hex(key)?.try_into().ok()?;
    block.reverse();
    Aes::new(&SHARED)?.encrypt(&mut block);
    Some(Engine::Stream(Box::new(std::array::from_fn(|i| {
        bit(&block, i % FRAME_BITS)
    }))))
}

/// The octets a block cipher's key schedule starts from: a short key's own, last first, or the
/// digits a long key is written with.
fn seed(key: &str) -> Option<Vec<u8>> {
    let octets = sdrmm_crypto::hex(key)?;
    match octets.len() {
        16 => Some(octets.into_iter().rev().collect()),
        32 => Some(key.as_bytes().to_vec()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use sdrmm_codec::voice::AMBE_3600_INTERLEAVE;

    use super::*;

    const FRAME: [u8; FRAME_BYTES] = [0xAA, 0xAA, 0xAA, 0xAA, 0xAA, 0xAA, 0x80];

    fn scrambler(kind: DmrScrambler, key: &str) -> Scrambler {
        Scrambler::new(kind, key)
            .expect("a good key")
            .expect("a key")
    }

    fn revealed(kind: DmrScrambler, key: &str, position: usize) -> String {
        let mut frame = FRAME;
        scrambler(kind, key).reveal(position, &mut frame);
        (0..FRAME_BITS)
            .map(|i| if bit(&frame, i) { '1' } else { '0' })
            .collect()
    }

    #[test]
    fn known_frames_are_revealed() {
        let key = "736B9A9C5645288B243AD5CB8701EF8A";
        for (kind, clear) in [
            (
                DmrScrambler::TytAdvanced,
                "1001100011110001111101001011001100111110001000101",
            ),
            (
                DmrScrambler::TytEnhanced,
                "1011001001101010000010100100011111101111000001100",
            ),
            (
                DmrScrambler::RetevisAdvanced,
                "1101011111000001010101011000010100000011000100000",
            ),
        ] {
            assert_eq!(revealed(kind, key, 5), clear, "{kind:?}");
        }
        let long = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
        assert_eq!(
            revealed(DmrScrambler::BaofengAdvanced, long, 0),
            "0101111010110000000010000110011111111110100100111"
        );
    }

    #[test]
    fn coded_bits_are_masked_as_known() {
        let masked = |mask: &[bool; AIR_BITS], clear: fn(usize, usize) -> bool| {
            let mut rows = [[false; 24]; 4];
            for (row, bits) in rows.iter_mut().enumerate() {
                for (column, bit) in bits.iter_mut().enumerate() {
                    *bit = clear(row, column);
                }
            }
            for ((row, column), mask) in AMBE_3600_INTERLEAVE.as_flattened().iter().zip(mask) {
                rows[usize::from(*row)][usize::from(*column)] ^= mask;
            }
            rows.map(|row| {
                row.map(|bit| if bit { '1' } else { '0' })
                    .iter()
                    .collect::<String>()
            })
        };
        let tyt = scrambler(DmrScrambler::TytBasic, "BEEF");
        let clear = |row: usize, column: usize| (row * 7 + column * 3 + 1) & 1 == 1;
        assert_eq!(
            masked(tyt.air_mask(0).expect("mask"), clear),
            [
                "010101110011001100110011",
                "101110111010101010101011",
                "010101110110101010101010",
                "101010101010100101010101",
            ]
        );
        assert_eq!(
            masked(tyt.air_mask(1).expect("mask"), clear),
            [
                "010101001100110011001100",
                "111011101110101010101011",
                "010111011100101010101010",
                "101010101010100101010101",
            ]
        );
        assert_eq!(tyt.air_mask(2), tyt.air_mask(0));
        let connect = scrambler(DmrScrambler::ConnectSystems, "112233445566778899");
        assert_eq!(
            masked(connect.air_mask(2).expect("mask"), |_, column| column & 1
                == 0)
            .concat(),
            "010110011001100110011001010100101010101101001010101010100100101010101010010110101010101010101010"
        );
    }

    #[test]
    fn what_is_hidden_is_revealed_at_its_place() {
        let long = "0123456789ABCDEF0123456789ABCDEF";
        for (kind, key) in [
            (DmrScrambler::AnytoneBasic, "1234"),
            (DmrScrambler::BaofengAdvanced, long),
            (DmrScrambler::HyteraBasic, "1234567890"),
            (DmrScrambler::HyteraBasic, long),
            (DmrScrambler::Kenwood, "12345"),
            (DmrScrambler::RetevisAdvanced, long),
            (DmrScrambler::TytAdvanced, long),
            (DmrScrambler::TytEnhanced, long),
        ] {
            let cipher = scrambler(kind, key);
            for position in 0..FRAMES_PER_SUPERFRAME {
                let mut frame = FRAME;
                cipher.hide(position, &mut frame);
                assert_ne!(frame, FRAME, "{kind:?}");
                cipher.reveal(position, &mut frame);
                assert_eq!(frame, FRAME, "{kind:?}");
            }
            let mut silence = SILENCE;
            cipher.hide(0, &mut silence);
            assert_eq!(silence, SILENCE);
        }
    }

    #[test]
    fn a_key_is_checked_once_there_is_one() {
        assert!(matches!(
            Scrambler::new(DmrScrambler::Kenwood, " "),
            Ok(None)
        ));
        assert!(matches!(Scrambler::new(DmrScrambler::Off, "zz"), Ok(None)));
        for (kind, key) in [
            (DmrScrambler::Kenwood, "32768"),
            (DmrScrambler::Kenwood, "+1"),
            (DmrScrambler::AnytoneBasic, "123"),
            (DmrScrambler::TytEnhanced, "1234"),
            (DmrScrambler::ConnectSystems, "1122"),
        ] {
            assert!(Scrambler::new(kind, key).is_err(), "{kind:?}");
        }
    }
}
