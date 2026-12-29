//! Encrypted packets: the header that names the cipher, and undoing it.

use super::{Content, Packet, SAP_IP_PACKET_DATA, SAP_UDP_IP_COMPRESSED, Shape};
use crate::dmr::privacy::{
    BASIC_KEYS, CipherKey, HYTERA, MOTOROLA, basic_key, basic_name, hytera_enhanced,
};

const HYTERA_BASIC: u8 = 1;
const HYTERA_ENHANCED: u8 = 2;
const VERTEX: u8 = 0x77;
const ENCRYPTED: u8 = 1;
const ALGORITHM_BASIC: u8 = 0;

/// What a proprietary header says about the cipher over its packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PacketCipher {
    pub(crate) vendor: u8,
    pub(crate) algorithm: u8,
    pub(crate) key_id: u8,
    pub(crate) mi: u64,
}

impl PacketCipher {
    pub(super) fn read(octets: &[u8; 10]) -> Option<Self> {
        let (algorithm, key_id, mi) = match octets[1] {
            MOTOROLA if octets[2] & 0xF == ENCRYPTED => (
                octets[2] >> 4 & 0b111,
                octets[3],
                u32::from_be_bytes([octets[6], octets[7], octets[8], octets[9]]).into(),
            ),
            HYTERA => (
                octets[2],
                octets[3],
                u64::from_be_bytes([
                    0, 0, 0, octets[4], octets[5], octets[6], octets[7], octets[8],
                ]),
            ),
            VERTEX => (octets[2], 0, 0),
            _ => return None,
        };
        Some(Self {
            vendor: octets[1],
            algorithm,
            key_id,
            mi,
        })
    }

    /// The header a packet of service `sap` under this cipher needs after its first.
    pub(crate) fn header(self, sap: u8) -> [u8; 10] {
        let mut octets = [0; 10];
        octets[0] = sap << 4 | super::FORMAT_PROPRIETARY;
        octets[1] = self.vendor;
        octets[2] = self.algorithm << 4 | ENCRYPTED;
        octets[3] = self.key_id;
        octets[6..].copy_from_slice(&(self.mi as u32).to_be_bytes());
        octets
    }
}

/// Basic Privacy on data: the 16-bit key over and over.
pub(crate) fn basic(octets: &mut [u8], key: u16) {
    for (octet, mask) in octets.iter_mut().zip(key.to_be_bytes().into_iter().cycle()) {
        *octet ^= mask;
    }
}

impl Packet {
    /// Takes the cipher off, where one of `keys` or a Basic key fits.
    pub(crate) fn decipher(&mut self, keys: &[(u8, CipherKey)]) {
        let Some(cipher) = self.cipher else {
            return;
        };
        if cipher.vendor == HYTERA {
            self.undo_hytera(cipher, keys);
        }
        if cipher.vendor != MOTOROLA {
            return;
        }
        let clear = self.clear_octets();
        if cipher.algorithm == ALGORITHM_BASIC {
            self.find_basic(clear);
            return;
        }
        let key = keys
            .iter()
            .find(|(id, key)| *id == cipher.key_id && key.algorithm() == cipher.algorithm);
        if let (Some((_, key)), Some(octets)) = (key, self.data.get_mut(clear..)) {
            key.undo(cipher.mi as u32, octets);
            self.undone = Some(key.name().to_owned());
        }
    }

    fn undo_hytera(&mut self, cipher: PacketCipher, keys: &[(u8, CipherKey)]) {
        let Some((_, key)) = keys.iter().find(|(id, _)| *id == cipher.key_id) else {
            return;
        };
        match (cipher.algorithm, key.raw().try_into()) {
            (HYTERA_BASIC, _) => {
                for (octet, mask) in self.data.iter_mut().zip(key.raw().iter().cycle()) {
                    *octet ^= mask;
                }
                self.undone = Some("Hytera Basic".to_owned());
            }
            (HYTERA_ENHANCED, Ok(key)) => {
                hytera_enhanced(key, cipher.mi, &mut self.data);
                self.undone = Some("Hytera Enhanced".to_owned());
            }
            _ => {}
        }
    }

    /// A Basic key shows in the octets every packet of its kind starts with.
    fn find_basic(&mut self, clear: usize) {
        let from_ip = self
            .data
            .first_chunk::<2>()
            .map(|head| u16::from_be_bytes(*head) ^ 0x4500);
        let found = (1..=BASIC_KEYS)
            .map(basic_key)
            .chain(from_ip)
            .find_map(|key| {
                let mut data = self.data.clone();
                basic(data.get_mut(clear..)?, key);
                self.makes_sense(&data).then_some((key, data))
            });
        if let Some((key, data)) = found {
            self.data = data;
            self.undone = Some(basic_name(key));
        }
    }

    fn makes_sense(&self, data: &[u8]) -> bool {
        const UTF16_LE_PREFIXES: [&[u8]; 3] = [&[0, 1], &[0, 0], &[1, 0]];
        let known = !matches!(
            self.read(data),
            Content::Octets(_) | Content::Datagram { .. }
        );
        match self.header.shape {
            Shape::Service if self.network => known,
            Shape::Service if self.header.sap == SAP_IP_PACKET_DATA => {
                super::service::ipv4_header_holds(data)
            }
            Shape::Service => known && self.header.sap == SAP_UDP_IP_COMPRESSED,
            Shape::Defined(_) => {
                known
                    && UTF16_LE_PREFIXES
                        .iter()
                        .any(|prefix| data.starts_with(prefix))
            }
            Shape::Raw | Shape::Unified(_) => false,
        }
    }
}
