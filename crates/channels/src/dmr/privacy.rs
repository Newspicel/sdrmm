mod late_entry;
mod scheme;
pub(crate) mod scrambler;
pub(crate) use late_entry::fragment as late_entry_fragment;
use late_entry::{Fragment, LateEntry};
use late_entry::{fragments as late_entry_fragments, with_fragment};
use scheme::Scheme;
pub(crate) use scheme::{CipherNotice, HYTERA, KIRISUN, hytera_enhanced};
use scrambler::Scrambler;

use blip25_vocoder::halfrate::frame::{Frame, pack_natural, unpack_natural};

use std::sync::Arc;

use sdrmm_crypto::{Aes, Des, Rc4};

pub(crate) const FRAME_BYTES: usize = 7;
const FRAME_BITS: usize = 49;
pub(crate) const ARC4_KEY_BYTES: usize = 5;
const FRAMES_PER_SUPERFRAME: usize = 18;
/// One more than a superframe uses, so its last frame can be read as a whole word.
const STREAM_BYTES: usize = FRAMES_PER_SUPERFRAME * FRAME_BYTES + 1;
const ARC4_DROP: usize = 256;
const AES_BLOCK: usize = 16;
const FRAMES_PER_BURST: usize = 3;
pub(crate) const MOTOROLA: u8 = 0x10;
const DMRA: u8 = 0x20;
const ALGORITHM_BITS: u8 = 0b111;
const ALGORITHM_ARC4: u8 = 1;
const ALGORITHM_DES: u8 = 2;
const ALGORITHM_AES_128: u8 = 4;
const ALGORITHM_AES_256: u8 = 5;
const MAX_KEYED_REPAIRS: u16 = 2;

/// The AMBE+2 frame a radio sends while nobody speaks, in natural bit order.
pub(crate) const SILENCE: [u8; FRAME_BYTES] = [0xF8, 0x01, 0xA9, 0x9F, 0x8C, 0xE0, 0x80];

/// Motorola Basic Privacy: one 16-bit key, masked and repeated over the first 48 bits of every
/// frame. The last bit stays clear.
pub(crate) fn basic_keystream(key: u16) -> [u8; FRAME_BYTES] {
    let stream = u64::from(key & 0xFF0F) << 32 | u64::from(key) << 16 | u64::from(key);
    let bytes = stream.to_be_bytes();
    [
        bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7], 0,
    ]
}

/// How many Basic keys a radio offers, numbered from 1.
pub(crate) const BASIC_KEYS: u8 = 255;

/// The 16 bits a radio masks with under key `number`: each bit of the number adds its own word,
/// but for one run of sixteen that radios keep apart.
pub(crate) fn basic_key(number: u8) -> u16 {
    const IRREGULAR_FROM: u8 = 208;
    const IRREGULAR: [u16; 16] = [
        0x84D0, 0x85DF, 0x8AD3, 0x8BDC, 0xB6D5, 0xB7DA, 0xB8D6, 0xB9D9, 0xD0DA, 0xD1D5, 0xDED9,
        0xDFD6, 0xE2DF, 0xE3D0, 0xECDC, 0xEDD3,
    ];
    const WORDS: [u16; 8] = [
        0x1F00, 0xE300, 0x2503, 0x4A05, 0x2618, 0x4B28, 0x2B49, 0x4D89,
    ];
    let irregular = number
        .checked_sub(IRREGULAR_FROM)
        .and_then(|index| IRREGULAR.get(usize::from(index)));
    if let Some(word) = irregular {
        return *word;
    }
    WORDS
        .iter()
        .enumerate()
        .filter(|(bit, _)| number >> bit & 1 == 1)
        .fold(0, |key, (_, word)| key ^ word)
}

/// A Basic key as an operator writes it: its number in the radio, or its 4 hex digits.
pub(crate) fn parse_basic_key(key: &str) -> Option<u16> {
    if key.len() == 4 && key.bytes().all(|digit| digit.is_ascii_hexdigit()) {
        return u16::from_str_radix(key, 16).ok();
    }
    key.bytes()
        .all(|digit| digit.is_ascii_digit())
        .then(|| key.parse().ok().filter(|number| *number > 0))
        .flatten()
        .map(basic_key)
}

pub(crate) fn basic_name(key: u16) -> String {
    (1..=BASIC_KEYS)
        .find(|number| basic_key(*number) == key)
        .map_or_else(
            || format!("Basic Privacy {key:04X}"),
            |number| format!("Basic Privacy {number}"),
        )
}

/// Motorola masks silence like speech, so a masked silence frame carries the key three times
/// over. The two copies that agree with the first are 32 bits of proof no speech frame forges.
fn basic_key_from_silence(cipher: [u8; FRAME_BYTES]) -> Option<u16> {
    let mask: [u8; FRAME_BYTES] = std::array::from_fn(|i| cipher[i] ^ SILENCE[i]);
    let high = u16::from_be_bytes([mask[0], mask[1]]);
    let middle = u16::from_be_bytes([mask[2], mask[3]]);
    let low = u16::from_be_bytes([mask[4], mask[5]]);
    let structured = low != 0 && middle == low && high == low & 0xFF0F && mask[6] & 0x80 == 0;
    structured.then_some(low)
}

/// The DMRA ARC4 message indicator of the next superframe: 32 steps of x^32 + x^4 + x^2 + 1.
pub(crate) fn next_message_indicator(mi: u32) -> u32 {
    (0..32).fold(mi, |lfsr, _| {
        let bit = (lfsr >> 31 ^ lfsr >> 3 ^ lfsr >> 1) & 1;
        lfsr << 1 | bit
    })
}

/// The DMRA AES IV: the message indicator, then 96 bits of x^32 + x^22 + x^2 + x + 1 run on it.
/// Its second word is the next superframe's message indicator.
pub(crate) fn aes_iv(mi: u32) -> [u8; AES_BLOCK] {
    let mut iv = [0; AES_BLOCK];
    iv[..4].copy_from_slice(&mi.to_be_bytes());
    let mut lfsr = mi;
    for position in 32..AES_BLOCK * 8 {
        let bit = (lfsr >> 31 ^ lfsr >> 21 ^ lfsr >> 1 ^ lfsr) & 1;
        lfsr = lfsr << 1 | bit;
        iv[position / 8] |= (bit as u8) << (7 - position % 8);
    }
    iv
}

/// An enhanced privacy key the operator holds, ready to run.
#[derive(Clone)]
pub(crate) enum CipherKey {
    Arc4([u8; ARC4_KEY_BYTES]),
    Des(Des, [u8; 8]),
    Aes128(Aes, [u8; 16]),
    Aes256(Aes, [u8; 32]),
}

impl CipherKey {
    /// Reads a key by its length: 10 hex digits for ARC4, 16 for DES, 32 or 64 for AES.
    pub(crate) fn parse(hex: &str) -> Option<Self> {
        let bytes = sdrmm_crypto::hex(hex)?;
        match bytes.len() {
            ARC4_KEY_BYTES => bytes.try_into().ok().map(Self::Arc4),
            8 => {
                let key = bytes.try_into().ok()?;
                Some(Self::Des(Des::new(key), key))
            }
            16 => Some(Self::Aes128(Aes::new(&bytes)?, bytes.try_into().ok()?)),
            32 => Some(Self::Aes256(Aes::new(&bytes)?, bytes.try_into().ok()?)),
            _ => None,
        }
    }

    /// The key as the operator entered it.
    pub(crate) fn raw(&self) -> &[u8] {
        match self {
            Self::Arc4(key) => key,
            Self::Des(_, key) => key,
            Self::Aes128(_, key) => key,
            Self::Aes256(_, key) => key,
        }
    }

    /// The algorithm as a PI header names it.
    pub(crate) fn air_algorithm(&self) -> u8 {
        DMRA | self.algorithm()
    }

    pub(crate) fn algorithm(&self) -> u8 {
        match self {
            Self::Arc4(_) => ALGORITHM_ARC4,
            Self::Des(..) => ALGORITHM_DES,
            Self::Aes128(..) => ALGORITHM_AES_128,
            Self::Aes256(..) => ALGORITHM_AES_256,
        }
    }

    pub(crate) fn name(&self) -> &'static str {
        match self {
            Self::Arc4(_) => "ARC4",
            Self::Des(..) => "DES",
            Self::Aes128(..) => "AES-128",
            Self::Aes256(..) => "AES-256",
        }
    }

    fn next_message_indicator(&self, mi: u32) -> u32 {
        match self {
            Self::Arc4(_) => next_message_indicator(mi),
            Self::Des(..) | Self::Aes128(..) | Self::Aes256(..) => {
                let iv = aes_iv(mi);
                u32::from_be_bytes([iv[4], iv[5], iv[6], iv[7]])
            }
        }
    }

    /// Takes the cipher off a packet. Without a message indicator AES ran on each block alone.
    pub(crate) fn undo(&self, mi: u32, octets: &mut [u8]) {
        match self {
            Self::Aes128(aes, _) | Self::Aes256(aes, _) if mi == 0 => {
                for block in octets.as_chunks_mut::<AES_BLOCK>().0 {
                    aes.decrypt(block);
                }
            }
            _ => self.apply(mi, octets),
        }
    }

    /// Runs the keystream of `mi` over `octets`. ARC4 drops its first 256 bytes, DES and
    /// AES in output feedback mode their first block.
    pub(crate) fn apply(&self, mi: u32, octets: &mut [u8]) {
        match self {
            Self::Arc4(key) => {
                let mut seed = [0; ARC4_KEY_BYTES + 4];
                seed[..ARC4_KEY_BYTES].copy_from_slice(key);
                seed[ARC4_KEY_BYTES..].copy_from_slice(&mi.to_be_bytes());
                let mut cipher = Rc4::keyed(&seed);
                cipher.skip(ARC4_DROP);
                cipher.apply(octets);
            }
            Self::Des(des, _) => {
                let [iv, _] = halves(aes_iv(mi));
                feedback(|block| des.encrypt(block), iv, octets);
            }
            Self::Aes128(aes, _) | Self::Aes256(aes, _) => {
                feedback(|block| aes.encrypt(block), aes_iv(mi), octets);
            }
        }
    }
}

fn halves(iv: [u8; AES_BLOCK]) -> [[u8; AES_BLOCK / 2]; 2] {
    std::array::from_fn(|half| std::array::from_fn(|i| iv[half * AES_BLOCK / 2 + i]))
}

/// Output feedback without its first block.
fn feedback<const N: usize>(encrypt: impl Fn(&mut [u8; N]), mut block: [u8; N], octets: &mut [u8]) {
    encrypt(&mut block);
    for chunk in octets.chunks_mut(N) {
        encrypt(&mut block);
        for (octet, mask) in chunk.iter_mut().zip(block) {
            *octet ^= mask;
        }
    }
}

/// The keystream of a keyed call, a superframe at a time, stepping its message indicator along.
pub(crate) struct Keystream {
    scheme: Scheme,
    mi: u64,
    stream: [u8; STREAM_BYTES],
}

impl Keystream {
    pub(crate) fn new(scheme: impl Into<Scheme>, mi: u64) -> Self {
        let mut keystream = Self {
            scheme: scheme.into(),
            mi,
            stream: [0; STREAM_BYTES],
        };
        keystream.scheme.apply(keystream.mi, &mut keystream.stream);
        keystream
    }

    pub(crate) fn next_superframe(&mut self) {
        self.mi = self.next_message_indicator();
        self.stream.fill(0);
        self.scheme.apply(self.mi, &mut self.stream);
    }

    /// The message indicator of the superframe after this one.
    fn next_message_indicator(&self) -> u64 {
        self.scheme.next_message_indicator(self.mi)
    }

    /// What this superframe spreads for late entry, for the ciphers that do.
    fn late_fragments(&self) -> Option<LateFragments> {
        self.scheme
            .has_late_entry()
            .then(|| late_entry_fragments(self.next_message_indicator() as u32))
    }

    /// The keystream of the `index`th vocoder frame of the current superframe.
    pub(crate) fn frame(&self, index: usize) -> [u8; FRAME_BYTES] {
        let at = index.min(FRAMES_PER_SUPERFRAME - 1) * self.scheme.stride();
        let word = std::array::from_fn(|i| self.stream[at / 8 + i]);
        let aligned = (u64::from_be_bytes(word) << (at % 8)).to_be_bytes();
        std::array::from_fn(|i| aligned[i])
    }
}

type LateFragments = [[u8; FRAMES_PER_BURST]; FRAMES_PER_SUPERFRAME / FRAMES_PER_BURST];

/// Hides a call's vocoder frames in the order they are sent.
pub(crate) enum Encipher {
    Clear,
    Basic(u16),
    Keyed {
        keystream: Box<Keystream>,
        /// What the superframe on the air spreads for late entry.
        fragments: Option<LateFragments>,
        position: usize,
    },
    Scrambled {
        scrambler: Arc<Scrambler>,
        position: usize,
    },
}

impl Encipher {
    pub(crate) fn keyed(key: CipherKey, mi: u32) -> Self {
        Self::under(Keystream::new(key, mi.into()))
    }

    /// The cipher `notice` names, where one of `keys` fits.
    #[cfg(any(test, feature = "synth"))]
    pub(crate) fn noticed(notice: &CipherNotice, keys: &[(u8, CipherKey)]) -> Option<Self> {
        let scheme = notice.scheme(keys)?;
        Some(Self::under(Keystream::new(scheme, notice.mi)))
    }

    fn under(keystream: Keystream) -> Self {
        Self::Keyed {
            fragments: keystream.late_fragments(),
            keystream: Box::new(keystream),
            position: 0,
        }
    }

    pub(crate) fn frame(&mut self, mut frame: [u8; FRAME_BYTES]) -> [u8; FRAME_BYTES] {
        match self {
            Self::Clear => {}
            Self::Basic(key) => xor(&mut frame, basic_keystream(*key)),
            Self::Keyed {
                keystream,
                fragments,
                position,
            } => {
                if *position == FRAMES_PER_SUPERFRAME {
                    keystream.next_superframe();
                    *fragments = keystream.late_fragments();
                    *position = 0;
                }
                let at = *position;
                *position += 1;
                if frame != SILENCE || keystream.scheme.masks_silence() {
                    xor(&mut frame, keystream.frame(at));
                    if let Some(fragments) = fragments {
                        let mut info = unpack_natural(&frame);
                        let fragment = fragments[at / FRAMES_PER_BURST][at % FRAMES_PER_BURST];
                        info[3] = with_fragment(info[3], fragment);
                        frame = pack_natural(&info);
                    }
                }
            }
            Self::Scrambled {
                scrambler,
                position,
            } => {
                scrambler.hide(*position, &mut frame);
                *position = (*position + 1) % FRAMES_PER_SUPERFRAME;
            }
        }
        frame
    }

    /// Hides a burst's coded frames, for the ciphers that work on those.
    pub(crate) fn socket(&self, coded: &mut [bool; 72 * FRAMES_PER_BURST]) {
        let Self::Scrambled { scrambler, .. } = self else {
            return;
        };
        for (index, frame) in coded.as_chunks_mut::<72>().0.iter_mut().enumerate() {
            for (bit, mask) in frame
                .iter_mut()
                .zip(scrambler.air_mask(index).into_iter().flatten())
            {
                *bit ^= mask;
            }
        }
    }
}

fn xor(bytes: &mut [u8; FRAME_BYTES], stream: [u8; FRAME_BYTES]) {
    for (byte, mask) in bytes.iter_mut().zip(stream) {
        *byte ^= mask;
    }
}

enum Cipher {
    Unknown,
    Basic(Option<u16>),
    Keyed,
    Locked,
    /// The PI header named a key the operator has not entered.
    Keyless,
}

/// What a slot knows about how its current call is enciphered, and the state to undo it.
pub(super) struct Privacy {
    cipher: Cipher,
    keystream: Option<Keystream>,
    last_position: Option<usize>,
    late: LateEntry,
    late_mi: Option<u32>,
    /// The keystream already stands on the next superframe's MI, so its start must not step it.
    fresh: bool,
    /// What a link control inside the voice said about the next superframe.
    announced: Option<Keystream>,
}

impl Privacy {
    pub(super) fn new() -> Self {
        Self {
            cipher: Cipher::Unknown,
            keystream: None,
            last_position: None,
            late: LateEntry::default(),
            late_mi: None,
            fresh: false,
            announced: None,
        }
    }

    pub(super) fn reset(&mut self) {
        self.cipher = Cipher::Unknown;
        self.last_position = None;
        self.late = LateEntry::default();
        self.late_mi = None;
        self.fresh = false;
        self.announced = None;
    }

    /// Link control without a PI header: Motorola's encrypted voice user is Basic Privacy.
    pub(super) fn link_control(&mut self, encrypted: bool, fid: Option<u8>) {
        if !encrypted {
            self.reset();
            return;
        }
        if matches!(self.cipher, Cipher::Unknown) {
            self.cipher = if fid == Some(MOTOROLA) {
                Cipher::Basic(None)
            } else {
                Cipher::Locked
            };
        }
    }

    /// Whether the signalling named the cipher, so nothing else can be over the call.
    pub(super) fn named(&self) -> bool {
        matches!(self.cipher, Cipher::Keyed | Cipher::Keyless)
    }

    /// Signalling inside the voice names the cipher of the superframe to come.
    pub(super) fn announce(&mut self, notice: &CipherNotice, keys: &[(u8, CipherKey)]) {
        self.announced = notice
            .scheme(keys)
            .map(|scheme| Keystream::new(scheme, notice.mi));
        if self.announced.is_none() {
            self.cipher = Cipher::Keyless;
        }
    }

    pub(super) fn pi_header(&mut self, notice: &CipherNotice, keys: &[(u8, CipherKey)]) {
        self.keystream = notice
            .scheme(keys)
            .map(|scheme| Keystream::new(scheme, notice.mi));
        self.announced = None;
        self.cipher = if self.keystream.is_some() {
            Cipher::Keyed
        } else {
            Cipher::Keyless
        };
        self.last_position = None;
        self.fresh = false;
    }

    /// A superframe's late-entry MI names the next one. A keyed call that drifted takes it; a call
    /// joined without its PI header starts once two in a row show the LFSR of exactly one key.
    fn late_entry(&mut self, mi: u32, keys: &[(u8, CipherKey)]) {
        let previous = self.late_mi.replace(mi);
        match (&self.cipher, &mut self.keystream) {
            (Cipher::Keyed, Some(keystream)) => {
                if keystream.scheme.has_late_entry()
                    && keystream.next_message_indicator() != u64::from(mi)
                {
                    *keystream = Keystream::new(keystream.scheme.clone(), mi.into());
                    self.fresh = true;
                }
            }
            (Cipher::Basic(None) | Cipher::Locked, _) => {
                let Some(previous) = previous else {
                    return;
                };
                let mut fitting = keys
                    .iter()
                    .filter(|(_, key)| key.next_message_indicator(previous) == mi);
                if let (Some((_, key)), None) = (fitting.next(), fitting.next()) {
                    self.keystream = Some(Keystream::new(key.clone(), mi.into()));
                    self.cipher = Cipher::Keyed;
                    self.fresh = true;
                }
            }
            _ => {}
        }
    }

    /// Undoes the cipher on one vocoder frame, `frame` of burst `burst` in its superframe.
    /// Returns whether the frame is fit to play.
    pub(super) fn decipher(
        &mut self,
        burst: usize,
        frame: usize,
        decoded: &mut Frame,
        fragment: Fragment,
        keys: &[(u8, CipherKey)],
    ) -> bool {
        let position = burst * FRAMES_PER_BURST + frame;
        let new_superframe = self.last_position.is_some_and(|last| position <= last);
        self.last_position = Some(position);
        let lost = decoded.errors[0] == u8::MAX;
        if !lost {
            self.late.push(burst, frame, fragment);
        }
        let playable = self.undo(position, new_superframe, decoded);
        if position == FRAMES_PER_SUPERFRAME - 1
            && let Some(mi) = self.late.take()
        {
            self.late_entry(mi, keys);
        }
        playable || lost
    }

    fn undo(&mut self, position: usize, new_superframe: bool, decoded: &mut Frame) -> bool {
        if new_superframe && let Some(announced) = self.announced.take() {
            self.keystream = Some(announced);
            self.cipher = Cipher::Keyed;
            self.fresh = true;
        }
        let lost = decoded.errors[0] == u8::MAX;
        let mut bytes = pack_natural(&decoded.info);
        let playable = match &mut self.cipher {
            Cipher::Basic(key) => {
                if !lost
                    && decoded.error_total() == 0
                    && let Some(found) = basic_key_from_silence(bytes)
                {
                    *key = Some(found);
                }
                if let Some(key) = key {
                    xor(&mut bytes, basic_keystream(*key));
                }
                key.is_some()
            }
            Cipher::Keyed => {
                let Some(keystream) = &mut self.keystream else {
                    return false;
                };
                if new_superframe && !std::mem::take(&mut self.fresh) {
                    keystream.next_superframe();
                }
                if bytes != SILENCE {
                    xor(&mut bytes, keystream.frame(position));
                }
                decoded.error_total() <= MAX_KEYED_REPAIRS
            }
            Cipher::Unknown | Cipher::Locked | Cipher::Keyless => false,
        };
        decoded.info = unpack_natural(&bytes);
        playable
    }

    /// Names the cipher once the slot is undoing it.
    pub(super) fn label(&self) -> Option<String> {
        match &self.cipher {
            Cipher::Basic(Some(key)) => Some(basic_name(*key)),
            Cipher::Keyed => self
                .keystream
                .as_ref()
                .map(|keystream| keystream.scheme.name().to_owned()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_basic_key_is_named_by_its_number_in_the_radio() {
        for (number, word) in [
            (1, 0x1F00),
            (3, 0xFC00),
            (56, 0x2735),
            (127, 0xD57F),
            (143, 0xDE8F),
            (159, 0xF897),
            (207, 0xF5C6),
            (208, 0x84D0),
            (223, 0xEDD3),
            (224, 0x2DE8),
            (255, 0x98F6),
        ] {
            assert_eq!(basic_key(number), word);
            assert_eq!(parse_basic_key(&number.to_string()), Some(word));
            assert_eq!(basic_name(word), format!("Basic Privacy {number}"));
        }
        assert_eq!(parse_basic_key("1F00"), Some(0x1F00));
        assert_eq!(basic_name(0x1234), "Basic Privacy 1234");
        for refused in ["", "0", "256", "+1", "12G4", "12345"] {
            assert_eq!(parse_basic_key(refused), None, "{refused}");
        }
    }

    fn notice(algorithm: u8, key_id: u8, mi: u32) -> CipherNotice {
        CipherNotice {
            vendor: MOTOROLA,
            algorithm,
            key_id,
            mi: mi.into(),
        }
    }

    #[test]
    fn a_hytera_call_joined_late_starts_with_the_superframe_its_signalling_names() {
        let notice = CipherNotice {
            vendor: HYTERA,
            algorithm: 2,
            key_id: 7,
            mi: 0x01_0203_0405,
        };
        let keys = [(7, key("1122334455"))];
        let speech = [0x35; FRAME_BYTES];
        let mut privacy = Privacy::new();
        privacy.link_control(true, Some(HYTERA));
        privacy.announce(&notice, &keys);
        assert!(!privacy.decipher(5, 2, &mut clean(speech), [0; 4], &keys));
        let mut sender = Keystream::new(notice.scheme(&keys).expect("scheme"), notice.mi);
        for _ in 0..2 {
            for position in 0..FRAMES_PER_SUPERFRAME {
                let mut frame = masked(speech, sender.frame(position));
                assert!(privacy.decipher(position / 3, position % 3, &mut frame, [0; 4], &keys));
                assert_eq!(frame.info, clean(speech).info, "frame {position}");
            }
            sender.next_superframe();
        }
        assert_eq!(privacy.label().as_deref(), Some("Hytera Enhanced"));
    }

    fn clean(bytes: [u8; FRAME_BYTES]) -> Frame {
        Frame {
            info: unpack_natural(&bytes),
            errors: [0; 4],
        }
    }

    fn masked(bytes: [u8; FRAME_BYTES], stream: [u8; FRAME_BYTES]) -> Frame {
        let mut bytes = bytes;
        xor(&mut bytes, stream);
        clean(bytes)
    }

    #[test]
    fn the_basic_keystream_repeats_the_key_under_its_mask() {
        assert_eq!(
            basic_keystream(0x1F2E),
            [0x1F, 0x0E, 0x1F, 0x2E, 0x1F, 0x2E, 0]
        );
    }

    #[test]
    fn a_masked_silence_frame_gives_up_the_basic_key() {
        let mut privacy = Privacy::new();
        privacy.link_control(true, Some(MOTOROLA));
        let mut frame = masked(SILENCE, basic_keystream(0xE300));
        assert!(privacy.decipher(0, 0, &mut frame, [0; 4], &[]));
        assert_eq!(pack_natural(&frame.info), SILENCE);
        assert_eq!(privacy.label().as_deref(), Some("Basic Privacy 2"));
    }

    #[test]
    fn basic_privacy_stays_muted_until_silence_shows_the_key() {
        let mut privacy = Privacy::new();
        privacy.link_control(true, Some(MOTOROLA));
        let speech = [0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0x80];
        let mut frame = masked(speech, basic_keystream(0x2503));
        assert!(!privacy.decipher(0, 0, &mut frame, [0; 4], &[]));
        assert_eq!(privacy.label(), None);
    }

    #[test]
    fn a_clear_silence_frame_is_not_mistaken_for_a_key() {
        assert_eq!(basic_key_from_silence(SILENCE), None);
    }

    #[test]
    fn only_motorola_link_control_implies_basic_privacy() {
        let mut privacy = Privacy::new();
        privacy.link_control(true, Some(0x68));
        let mut frame = masked(SILENCE, basic_keystream(0xE300));
        assert!(!privacy.decipher(0, 0, &mut frame, [0; 4], &[]));
    }

    #[test]
    fn the_message_indicator_steps_through_the_dmra_lfsr() {
        assert_eq!(next_message_indicator(0), 0);
        assert_eq!(next_message_indicator(1), 0x4514_5144);
        assert_eq!(next_message_indicator(0xDEAD_BEEF), 0xD65F_AFEB);
    }

    fn key(hex: &str) -> CipherKey {
        CipherKey::parse(hex).expect("key")
    }

    #[test]
    fn arc4_frames_follow_one_another_after_the_dropped_bytes() {
        let mut whole = Rc4::keyed(&[0x11, 0x22, 0x33, 0x44, 0x55, 0xDE, 0xAD, 0xBE, 0xEF]);
        whole.skip(ARC4_DROP + 2 * FRAME_BYTES);
        let mut expected = [0; FRAME_BYTES];
        whole.apply(&mut expected);
        let keystream = Keystream::new(key("1122334455"), 0xDEAD_BEEF);
        assert_eq!(keystream.frame(2), expected);
    }

    #[test]
    fn the_aes_iv_extends_the_message_indicator() {
        assert_eq!(
            aes_iv(0xDEAD_BEEF),
            [
                0xDE, 0xAD, 0xBE, 0xEF, 0x3B, 0x1E, 0xD8, 0x02, 0xB6, 0x93, 0xC3, 0xCD, 0x21, 0x7D,
                0x29, 0xD6
            ]
        );
    }

    #[test]
    fn aes_256_frames_run_in_output_feedback_after_one_dropped_block() {
        let keystream = Keystream::new(
            key("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f"),
            0xDEAD_BEEF,
        );
        assert_eq!(
            keystream.frame(0),
            [0x6E, 0x9B, 0x78, 0x1A, 0x6D, 0x68, 0xEE]
        );
        assert_eq!(
            keystream.frame(1),
            [0x91, 0x12, 0x22, 0x2F, 0x48, 0x2F, 0x61]
        );
        assert_eq!(
            keystream.frame(2),
            [0xD5, 0x1C, 0x99, 0xF3, 0xB3, 0x85, 0x55]
        );
    }

    #[test]
    fn aes_steps_to_the_message_indicator_inside_its_iv() {
        let mut keystream = Keystream::new(key(&"ab".repeat(16)), 0xDEAD_BEEF);
        keystream.next_superframe();
        assert_eq!(
            keystream.frame(0),
            Keystream::new(key(&"ab".repeat(16)), 0x3B1E_D802).frame(0)
        );
    }

    #[test]
    fn keys_are_read_by_their_length() {
        assert_eq!(key("1122334455").algorithm(), ALGORITHM_ARC4);
        assert_eq!(key("1122334455667788").algorithm(), ALGORITHM_DES);
        assert_eq!(key(&"00".repeat(16)).algorithm(), ALGORITHM_AES_128);
        assert_eq!(key(&"00".repeat(32)).algorithm(), ALGORITHM_AES_256);
        assert!(CipherKey::parse("11223344").is_none());
    }

    #[test]
    fn only_des_enciphers_silence() {
        for (hex, clear) in [("0102030405", true), ("0102030405060708", false)] {
            let mut cipher = Encipher::keyed(key(hex), 0x0102_0304);
            assert_eq!(cipher.frame(SILENCE) == SILENCE, clear, "{hex}");
        }
    }

    #[test]
    fn keyed_calls_send_silence_in_the_clear() {
        let mut privacy = Privacy::new();
        privacy.pi_header(&notice(0x21, 7, 0x0102_0304), &[(7, key("0102030405"))]);
        let mut frame = clean(SILENCE);
        assert!(privacy.decipher(0, 0, &mut frame, [0; 4], &[]));
        assert_eq!(pack_natural(&frame.info), SILENCE);
        assert_eq!(privacy.label().as_deref(), Some("ARC4"));
    }

    #[test]
    fn a_call_stays_locked_without_its_key_id_or_algorithm() {
        for (algorithm, key_id) in [(1, 9), (5, 7)] {
            let mut privacy = Privacy::new();
            privacy.pi_header(
                &notice(algorithm, key_id, 0x0102_0304),
                &[(7, key("0102030405"))],
            );
            let mut frame = clean(SILENCE);
            assert!(!privacy.decipher(0, 0, &mut frame, [0; 4], &[]));
            assert_eq!(privacy.label(), None);
        }
    }

    #[test]
    #[ignore = "needs KNOWN_KEY_SAMPLES=<known-key-mbe-samples checkout>"]
    fn known_key_samples_decipher() {
        use sdrmm_codec::voice::{
            AMBE_3600_INTERLEAVE, MbeDecoder, half_frame, half_rate_code_vectors,
        };
        use sdrmm_decoder::voice::Speaker;
        use sdrmm_decoder::{AUDIO_RATE, ChannelOutputs};
        use sdrmm_decoder_test_support::known_keys::{
            MIN_HALF_RATE_CORRELATION, Sample, correlation, samples,
        };
        use sdrmm_dsp::soft;

        /// Takes the first message indicator only, so every later superframe runs on the LFSR.
        /// `late` leaves out the PI header too, so the call starts from its late-entry MIs.
        fn decode(sample: &Sample, key_text: &str, late: bool) -> f64 {
            let key_id = sample.key_id.expect("key id") as u8;
            let keys = vec![(key_id, CipherKey::parse(key_text).expect("key"))];
            let mut privacy = Privacy::new();
            let mut vocoder = MbeDecoder::half_rate();
            let mut out = ChannelOutputs::default();
            let first = sample
                .frames
                .iter()
                .position(|frame| frame.mi.is_some())
                .expect("a message indicator");
            let mut start = None;
            for (index, frame) in sample.frames.iter().enumerate() {
                if late && start.is_none() && index % 18 == first % 18 {
                    privacy.link_control(true, Some(MOTOROLA));
                    start = Some(index);
                }
                if !late
                    && start.is_none()
                    && let (Some(algorithm), Some(mi)) = (frame.algorithm, frame.mi)
                {
                    privacy.link_control(true, Some(MOTOROLA));
                    privacy.pi_header(&notice(algorithm, key_id, mi as u32), &keys);
                    start = Some(index);
                }
                let bits: [bool; 72] =
                    std::array::from_fn(|i| frame.bytes[i / 8] >> (7 - i % 8) & 1 == 1);
                let mut decoded = half_frame(half_rate_code_vectors(&bits, &AMBE_3600_INTERLEAVE));
                let Some(start) = start else {
                    vocoder.mute(&mut Speaker(&mut out));
                    continue;
                };
                let position = (index - start) % 18;
                let fragment = late_entry_fragment(&bits.map(soft));
                if privacy.decipher(position / 3, position % 3, &mut decoded, fragment, &keys) {
                    vocoder.play_half(&decoded, &mut Speaker(&mut out));
                } else {
                    vocoder.mute(&mut Speaker(&mut out));
                }
            }
            correlation(sample, &out.audio_pcm, AUDIO_RATE as usize)
        }

        /// A call joined late stays muted for the two superframes its first MIs take.
        const MIN_LATE_CORRELATION: f64 = 0.45;

        let Some(all) = samples("dmr_") else {
            return;
        };
        assert!(!all.is_empty(), "no dmr samples");
        let mut failed = false;
        for sample in &all {
            let right = decode(sample, &sample.key, false);
            let late = decode(sample, &sample.key, true);
            let mut wrong = sample.key.clone();
            wrong.replace_range(
                wrong.len() - 1..,
                if wrong.ends_with('0') { "1" } else { "0" },
            );
            let wrong = decode(sample, &wrong, false);
            println!(
                "{}: right key {right:.3}, joined late {late:.3}, wrong key {wrong:.3}",
                sample.name
            );
            failed |= right <= MIN_HALF_RATE_CORRELATION || late <= MIN_LATE_CORRELATION;
        }
        assert!(!failed, "a sample did not decode");
    }
}
