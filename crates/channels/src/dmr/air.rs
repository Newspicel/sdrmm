//! How a DMR transmission is laid out on the air, for the encoder and the test signals alike.

use std::sync::LazyLock;

use sdrmm_dsp::{Bptc128, Bptc196, CyclicCode, ParityCode, crc16_msb, pack_msb, rs129_parity};
use sdrmm_modem::synth::bits;

use super::{
    CACH_BITS, CSBK_MASK, DT_CSBK, DT_TERMINATOR_WITH_LC, DT_VOICE_LC_HEADER, LCSS_CONTINUATION,
    LCSS_FIRST, LCSS_LAST, PI_HEADER_MASK, TERMINATOR_LC_MASK, VOICE_LC_HEADER_MASK, crc8_dmr,
    privacy::{FRAME_BYTES, MOTOROLA, scrambler::KENWOOD},
};
use sdrmm_codec::voice::half_rate_air;

const DT_IDLE: u8 = 0x9;
const IDLE_MESSAGE: [u8; 12] = [
    0xFF, 0x83, 0xDF, 0x17, 0x32, 0x09, 0x4E, 0xD1, 0xE7, 0xCD, 0x8A, 0x91,
];
const SYNC_AT: usize = 108;
const SYNC_END: usize = 156;
const HEAD_BITS: usize = 98;
const FRAGMENT_BITS: usize = 32;
const SHORT_LC_FRAGMENT: usize = 17;
const LAST_BLOCK: u8 = 0x80;
const GROUP_VOICE: u64 = 8;
const PRIVATE_VOICE: u64 = 9;

pub(crate) const VOICE_BITS: usize = 216;
pub(crate) const FRAMES_PER_BURST: usize = 3;
pub(crate) const BURSTS_PER_SUPERFRAME: usize = 6;

/// Who sends a burst, which its sync pattern says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sender {
    Base,
    Mobile,
    /// A mobile on one timeslot of a direct channel that carries two.
    Direct(u8),
}

impl Sender {
    const fn syncs(self) -> (u64, u64) {
        match self {
            Self::Base => (0x755F_D7DF_75F7, 0xDFF5_7D75_DF5D),
            Self::Mobile => (0x7F7D_5DD5_7DFD, 0xD5D7_F77F_D757),
            Self::Direct(2) => (0x7DFF_D5F5_5D5F, 0xD755_7F5F_F7F5),
            Self::Direct(_) => (0x5D57_7F77_57FF, 0xF7FD_D5DD_FD55),
        }
    }

    /// `burst` with its sync, if it has one, as this sender sends it.
    pub(crate) fn sourced(self, mut burst: Vec<bool>) -> Vec<bool> {
        let (voice, data) = Self::Direct(1).syncs();
        let (own_voice, own_data) = self.syncs();
        let sync = &mut burst[SYNC_AT..SYNC_END];
        if *sync == bits(voice, 48) {
            sync.copy_from_slice(&bits(own_voice, 48));
        } else if *sync == bits(data, 48) {
            sync.copy_from_slice(&bits(own_data, 48));
        }
        burst
    }
}

pub struct Call {
    pub color_code: u8,
    pub group: bool,
    pub encrypted: bool,
    pub destination: u32,
    pub source: u32,
}

impl Default for Call {
    fn default() -> Self {
        Self {
            color_code: 1,
            group: true,
            encrypted: false,
            destination: 505,
            source: 2_621_001,
        }
    }
}

impl Call {
    #[must_use]
    pub fn link_control(&self) -> Vec<bool> {
        let flco = u64::from(!self.group) * 3;
        let mut lc = bits(flco, 8);
        lc.extend(bits(0, 8));
        lc.extend(bits(u64::from(self.encrypted) << 6, 8));
        lc.extend(bits(u64::from(self.destination), 24));
        lc.extend(bits(u64::from(self.source), 24));
        lc
    }

    /// The link control an enciphered call carries, under its maker's feature set. Kenwood also
    /// marks it protected.
    pub(crate) fn vendor_link_control(&self, vendor: u8) -> Vec<bool> {
        let mut lc = self.link_control();
        lc[0] = vendor == KENWOOD;
        lc[8..16].copy_from_slice(&bits(u64::from(vendor), 8));
        lc
    }
}

/// A block of `head` and the checksum its burst type masks.
pub(crate) fn with_crc(mut head: Vec<bool>, mask: u16) -> Vec<bool> {
    let crc = !crc16_msb(0x1021, 0, &pack_msb(&head)) ^ mask;
    head.extend(bits(u64::from(crc), 16));
    head
}

/// A single-block CSBK between two radios.
pub(crate) fn csbk_burst(
    color_code: u8,
    [opcode, fid, high, low]: [u8; 4],
    [first, second]: [u32; 2],
) -> Vec<bool> {
    let mut head = bits(
        u64::from(u32::from_be_bytes([LAST_BLOCK | opcode, fid, high, low])),
        32,
    );
    head.extend(bits(u64::from(first), 24));
    head.extend(bits(u64::from(second), 24));
    data_burst(color_code, DT_CSBK, &with_crc(head, CSBK_MASK))
}

pub(crate) fn pi_header(call: &Call, algorithm: u8, key_id: u8, mi: u32) -> Vec<bool> {
    let mut head = bits(u64::from(algorithm), 8);
    head.extend(bits(u64::from(MOTOROLA), 8));
    head.extend(bits(u64::from(key_id), 8));
    head.extend(bits(u64::from(mi), 32));
    head.extend(bits(u64::from(call.destination), 24));
    with_crc(head, PI_HEADER_MASK)
}

fn parity_lc(lc: &[bool], mask: [u8; 3]) -> Vec<bool> {
    let parity = rs129_parity(&pack_msb(lc));
    let mut out = lc.to_vec();
    for (byte, m) in parity.into_iter().zip(mask) {
        out.extend(bits(u64::from(byte ^ m), 8));
    }
    out
}

pub(crate) fn voice_header(color_code: u8, lc: &[bool]) -> Vec<bool> {
    data_burst(
        color_code,
        DT_VOICE_LC_HEADER,
        &parity_lc(lc, VOICE_LC_HEADER_MASK),
    )
}

pub(crate) fn terminator(color_code: u8, lc: &[bool]) -> Vec<bool> {
    data_burst(
        color_code,
        DT_TERMINATOR_WITH_LC,
        &parity_lc(lc, TERMINATOR_LC_MASK),
    )
}

/// The burst a base station fills a timeslot with when it has nothing to say on it.
pub(crate) fn idle_burst(color_code: u8) -> Vec<bool> {
    let message: Vec<bool> = IDLE_MESSAGE
        .iter()
        .flat_map(|&byte| bits(u64::from(byte), 8))
        .collect();
    data_burst(color_code, DT_IDLE, &message)
}

pub(crate) fn data_burst(color_code: u8, data_type: u8, payload: &[bool]) -> Vec<bool> {
    let mut block = [false; Bptc196::DATA_BITS];
    for (slot, &bit) in block.iter_mut().zip(payload) {
        *slot = bit;
    }
    coded_burst(color_code, data_type, &Bptc196::encode(&block))
}

/// 196 coded bits around the slot type and a data sync.
pub(crate) fn coded_burst(color_code: u8, data_type: u8, coded: &[bool]) -> Vec<bool> {
    let slot_type =
        CyclicCode::GOLAY_20_8.encode(u32::from(color_code) << 4 | u32::from(data_type));
    let mut burst = coded[..HEAD_BITS].to_vec();
    burst.extend(bits(slot_type >> 10, 10));
    burst.extend(bits(Sender::Direct(1).syncs().1, 48));
    burst.extend(bits(slot_type & 0x3FF, 10));
    burst.extend(&coded[HEAD_BITS..]);
    burst
}

pub(crate) fn voice_burst(
    color_code: u8,
    embedded: Option<(u8, Vec<bool>)>,
    vocoder: &[bool; VOICE_BITS],
) -> Vec<bool> {
    let mut burst = vocoder[..VOICE_BITS / 2].to_vec();
    match embedded {
        None => burst.extend(bits(Sender::Direct(1).syncs().0, 48)),
        Some((lcss, fragment)) => {
            let emb =
                CyclicCode::QR_16_7.encode(u32::from(color_code) << 3 | u32::from(lcss & 0b11));
            burst.extend(bits(emb >> 8, 8));
            burst.extend(fragment);
            burst.extend(bits(emb & 0xFF, 8));
        }
    }
    burst.extend(&vocoder[VOICE_BITS / 2..]);
    burst
}

/// The six bursts of a voice superframe share one link control, embedded in the middle four. The
/// last names the key of an enciphered call.
pub(crate) struct Embedded {
    lc: [bool; Bptc128::CODED_BITS],
    single: [bool; FRAGMENT_BITS],
}

impl Embedded {
    pub(crate) fn new(lc: &[bool]) -> Self {
        Self {
            lc: Bptc128::encode(&embedded_lc(lc)),
            single: [false; FRAGMENT_BITS],
        }
    }

    pub(crate) fn naming_key(self, algorithm: u8, key_id: u8) -> Self {
        let info = u16::from(key_id) << 3 | u16::from(algorithm & 0b111);
        Self {
            single: single_burst(info),
            ..self
        }
    }

    /// What burst `index` of the superframe carries where the first has its sync.
    pub(crate) fn signalling(&self, index: usize) -> Option<(u8, Vec<bool>)> {
        let lcss = match index {
            0 => return None,
            1 => LCSS_FIRST,
            2 | 3 => LCSS_CONTINUATION,
            4 => LCSS_LAST,
            _ => return Some((0, self.single.to_vec())),
        };
        let at = (index - 1) * FRAGMENT_BITS;
        Some((lcss as u8, self.lc[at..at + FRAGMENT_BITS].to_vec()))
    }
}

/// 11 bits as a Hamming (16,11) word sent twice, the copies interleaved half a word apart.
fn single_burst(info: u16) -> [bool; FRAGMENT_BITS] {
    const WORD: usize = FRAGMENT_BITS / 2;
    let mut word = [false; WORD];
    word[..11].copy_from_slice(&bits(u64::from(info), 11));
    ParityCode::HAMMING_16_11.encode(&mut word);
    std::array::from_fn(|i| word[(i / 2 + i % 2 * WORD / 2) % WORD])
}

fn embedded_lc(lc: &[bool]) -> [bool; Bptc128::DATA_BITS] {
    let checksum = pack_msb(lc).iter().map(|&b| u32::from(b)).sum::<u32>() % 31;
    let mut out = [false; Bptc128::DATA_BITS];
    let (mut read, mut check_bit) = (0, 0);
    for (i, slot) in out.iter_mut().enumerate() {
        if i >= 22 && i % 11 == 10 {
            *slot = checksum >> (4 - check_bit) & 1 == 1;
            check_bit += 1;
        } else {
            *slot = lc[read];
            read += 1;
        }
    }
    out
}

/// Three natural-order AMBE+2 frames as one voice burst carries them.
pub(crate) fn socket(frames: &[[u8; FRAME_BYTES]; FRAMES_PER_BURST]) -> [bool; VOICE_BITS] {
    let mut socket = [false; VOICE_BITS];
    for (slot, frame) in socket.as_chunks_mut::<72>().0.iter_mut().zip(frames) {
        *slot = half_rate_air(*frame);
    }
    socket
}

const ALIAS_FLCO: u64 = 4;
const ALIAS_BLOCKS: usize = 4;
const ALIAS_BLOCK_BITS: usize = 56;
const ALIAS_HEAD_BITS: usize = 7;
const SEVEN_BIT: u64 = 0;
const UTF_16: u64 = 3;
/// The most 7-bit characters an alias carries.
pub(crate) const MAX_ALIAS: usize = 31;
const MAX_WIDE_ALIAS: usize = 13;

/// The link controls that spell `alias`, or `None` when it does not fit. Even a short one takes
/// all of them: an `AnyTone` AT-D890UV shows no alias before it has every block.
pub(crate) fn alias_link_controls(alias: &str) -> Option<Vec<Vec<bool>>> {
    let units: Vec<u16> = alias.encode_utf16().collect();
    let (format, width, most) = if alias.is_ascii() {
        (SEVEN_BIT, 7, MAX_ALIAS)
    } else {
        (UTF_16, 16, MAX_WIDE_ALIAS)
    };
    if units.is_empty() || units.len() > most {
        return None;
    }
    let mut body = bits(format, 2);
    body.extend(bits(units.len() as u64, 5));
    body.resize(ALIAS_HEAD_BITS + usize::from(format != SEVEN_BIT), false);
    body.extend(units.iter().flat_map(|&unit| bits(u64::from(unit), width)));
    body.resize(ALIAS_BLOCKS * ALIAS_BLOCK_BITS, false);
    Some(
        (ALIAS_FLCO..)
            .zip(body.chunks(ALIAS_BLOCK_BITS))
            .map(|(flco, block)| [bits(flco, 8), bits(0, 8), block.to_vec()].concat())
            .collect(),
    )
}

/// The voice call a base station announces on one of its timeslots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Activity {
    pub(crate) group: bool,
    pub(crate) destination: u32,
}

/// The four CACH fragments that say what each timeslot carries.
pub(crate) fn activity_update(slots: [Option<Activity>; 2]) -> [Vec<bool>; 4] {
    let mut message = bits(1, 4);
    let kind = |slot: Option<Activity>| match slot {
        Some(Activity { group: true, .. }) => GROUP_VOICE,
        Some(_) => PRIVATE_VOICE,
        None => 0,
    };
    let hash = |slot: Option<Activity>| {
        slot.map_or(0, |slot| crc8_dmr(&bits(u64::from(slot.destination), 24)))
    };
    message.extend(slots.iter().flat_map(|&slot| bits(kind(slot), 4)));
    message.extend(
        slots
            .iter()
            .flat_map(|&slot| bits(u64::from(hash(slot)), 8)),
    );
    let crc = crc8_dmr(&message);
    message.extend(bits(u64::from(crc), 8));

    let mut matrix = [[false; SHORT_LC_FRAGMENT]; 4];
    for (row, info) in matrix.iter_mut().zip(message.as_chunks::<12>().0) {
        row[..12].copy_from_slice(info);
        ParityCode::HAMMING_17_12.encode(row);
    }
    for column in 0..SHORT_LC_FRAGMENT {
        matrix[3][column] = matrix[0][column] ^ matrix[1][column] ^ matrix[2][column];
    }
    let air: Vec<bool> = (0..SHORT_LC_FRAGMENT)
        .flat_map(|column| matrix.map(|row| row[column]))
        .collect();
    std::array::from_fn(|i| air[i * SHORT_LC_FRAGMENT..(i + 1) * SHORT_LC_FRAGMENT].to_vec())
}

/// The LCSS of each of a short link control's four fragments.
pub(crate) const SHORT_LC_LCSS: [u8; 4] = [
    LCSS_FIRST as u8,
    LCSS_CONTINUATION as u8,
    LCSS_CONTINUATION as u8,
    LCSS_LAST as u8,
];

/// Where the 24 bits of a CACH come from: the TACT, protected on its own, or the fragment.
static CACH_ORDER: LazyLock<[Result<usize, usize>; CACH_BITS]> = LazyLock::new(|| {
    const TACT: [usize; 7] = [0, 4, 8, 12, 14, 18, 22];
    let mut fragment = 0..;
    std::array::from_fn(|at| {
        TACT.iter()
            .position(|&place| place == at)
            .ok_or_else(|| fragment.next().unwrap_or_default())
    })
});

/// The CACH ahead of the burst on `slot`.
pub(crate) fn cach(slot: u8, lcss: u8, fragment: &[bool]) -> Vec<bool> {
    let mut tact = [
        true,
        slot == 2,
        lcss & 2 != 0,
        lcss & 1 != 0,
        false,
        false,
        false,
    ];
    ParityCode::HAMMING_7_4.encode(&mut tact);
    CACH_ORDER
        .iter()
        .map(|place| match *place {
            Ok(at) => tact[at],
            Err(at) => fragment.get(at).copied().unwrap_or(false),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As an `AnyTone` D890UV sends it under ARC4 key 137.
    #[test]
    fn the_last_burst_names_the_key_as_a_real_radio_does() {
        let named = Embedded::new(&Call::default().link_control()).naming_key(1, 137);
        assert_eq!(
            named.signalling(5),
            Some((0, bits(0b1000_0100_1101_0010_0100_1000_1110_0001, 32)))
        );
    }

    #[test]
    fn the_idle_burst_is_the_known_one_around_its_slot_type() {
        const BLANK_SLOT_TYPE: [u8; 33] = [
            0x53, 0xC2, 0x5E, 0xAB, 0xA8, 0x67, 0x1D, 0xC7, 0x38, 0x3B, 0xD9, 0x36, 0x00, 0x0D,
            0xFF, 0x57, 0xD7, 0x5D, 0xF5, 0xD0, 0x03, 0xF6, 0xE4, 0x65, 0x17, 0x1B, 0x48, 0xCA,
            0x6D, 0x4F, 0xC6, 0x10, 0xB4,
        ];
        let mut burst = Sender::Base.sourced(idle_burst(1));
        burst[HEAD_BITS..SYNC_AT].fill(false);
        burst[SYNC_END..SYNC_END + SYNC_AT - HEAD_BITS].fill(false);
        assert_eq!(pack_msb(&burst), BLANK_SLOT_TYPE);
    }

    #[test]
    fn an_alias_takes_only_what_its_blocks_hold() {
        assert_eq!(alias_link_controls("DL1ABC").map(|lcs| lcs.len()), Some(4));
        let longest = "x".repeat(MAX_ALIAS);
        assert_eq!(alias_link_controls(&longest).map(|lcs| lcs.len()), Some(4));
        assert!(alias_link_controls(&"x".repeat(MAX_ALIAS + 1)).is_none());
        assert!(alias_link_controls(&"ü".repeat(MAX_WIDE_ALIAS + 1)).is_none());
        assert!(alias_link_controls("").is_none());
    }
}
