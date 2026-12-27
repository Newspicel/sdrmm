//! Layer 2 for the synthetic transmitter: audio PDUs, their program service data, the
//! control word that frames them, and PIDS frames.

use sdrmm_dsp::coding::fec::rs256::{GF256_PRIMITIVE, ReedSolomon};

use crate::hd_radio::{
    frame::Shape,
    layout::PIDS_BITS,
    sis::{crc_ok, reorder},
};

pub const PCI_AUDIO: u32 = 0x38D8D3;
const HEADER_BYTES: usize = 96;
const PARITY: usize = 8;
const FIXED_HEADER: usize = 14;
const CRC_BITS: usize = 12;

/// One program's audio PDU: its packets whole, sixteen bit locations, the program number and
/// type in a header extension, then its service data.
pub struct Pdu<'a> {
    pub program: u8,
    pub program_type: u8,
    pub sequence: u8,
    pub psd: &'a [u8],
    pub packets: &'a [&'a [u8]],
}

impl Pdu<'_> {
    /// Its bytes, the first and the last packet marked as halves as `split` says.
    fn bytes(&self, split: (bool, bool)) -> Vec<u8> {
        let count = self.packets.len();
        let extension = [
            0x90 | self.program << 1,
            0x20 | self.program_type >> 7,
            self.program_type & 0x7f,
        ];
        let psd_end = FIXED_HEADER + 2 * count + extension.len() + self.psd.len() - 1;
        let mut header = vec![0u8; PARITY];
        header.extend([
            0,
            0,
            0,
            (self.sequence & 0x1f) << 3 | u8::from(split.1) << 2 | u8::from(split.0) << 1,
            (self.sequence >> 5) & 1 | (count as u8) << 1 | 0x80,
            u8::try_from(psd_end).expect("PSD ends in the first 256 bytes"),
        ]);
        let mut location = psd_end;
        for packet in self.packets {
            location += packet.len() + 1;
            header.extend(u16::try_from(location).expect("a location").to_le_bytes());
        }
        header.extend(extension);
        header.extend(self.psd);
        for packet in self.packets {
            header.extend(*packet);
            header.push(crc8_check(packet));
        }
        header
    }
}

/// The byte that brings a packet's CRC to zero.
fn crc8_check(packet: &[u8]) -> u8 {
    let crc = |bytes: &[u8]| {
        bytes.iter().fold(0xffu8, |crc, &byte| {
            (0..8).fold(crc ^ byte, |value, _| {
                if value & 0x80 != 0 {
                    value << 1 ^ 0x31
                } else {
                    value << 1
                }
            })
        })
    };
    let mut with = packet.to_vec();
    with.push(0);
    (0..=255u8)
        .find(|&check| {
            with[packet.len()] = check;
            crc(&with) == 0
        })
        .expect("a check byte")
}

/// A logical channel frame of `shape` carrying `pdus` back to back, zero after them, as the
/// decoder hands it over.
pub fn frame(shape: Shape, pci: u32, pdus: &[Pdu<'_>]) -> Vec<u8> {
    split_frame(shape, pci, pdus, (false, false))
}

/// As [`frame`], the first and the last packet of every PDU halves as `split` says.
pub fn split_frame(shape: Shape, pci: u32, pdus: &[Pdu<'_>], split: (bool, bool)) -> Vec<u8> {
    let mut bytes = Vec::new();
    for pdu in pdus {
        let start = bytes.len();
        bytes.extend(pdu.bytes(split));
        assert!(
            bytes.len() - start >= HEADER_BYTES,
            "a PDU fills its header codeword"
        );
        protect_header(&mut bytes[start..start + HEADER_BYTES]);
    }
    assert!(bytes.len() <= shape.pdu_bytes(), "{} bytes", bytes.len());
    bytes.resize(shape.pdu_bytes(), 0);
    bits(shape, pci, &bytes)
}

/// Writes the header codeword's parity, which it sends last byte first.
fn protect_header(header: &mut [u8]) {
    let rs = ReedSolomon::new(GF256_PRIMITIVE, 1, PARITY);
    let data: Vec<u8> = header[PARITY..].iter().rev().copied().collect();
    let mut codeword = Vec::new();
    rs.encode(&data, &mut codeword);
    for (i, &byte) in codeword.iter().enumerate() {
        header[HEADER_BYTES - 1 - i] = byte;
    }
}

fn bits(shape: Shape, pci: u32, bytes: &[u8]) -> Vec<u8> {
    let mut sent = vec![0u8; shape.bits];
    let mut taken = 0;
    let mut at = 0;
    for (i, bit) in sent.iter_mut().enumerate() {
        if shape.is_pci(i, taken) {
            *bit = (pci >> (23 - taken) & 1) as u8;
            taken += 1;
        } else {
            *bit = bytes[at / 8] >> (7 - at % 8) & 1;
            at += 1;
        }
    }
    (0..shape.bits)
        .map(|i| sent[(i & !7) + 7 - (i & 7)])
        .collect()
}

/// An HDLC framed PSD packet on `program`'s port naming its title in an ID3 tag.
pub fn psd(program: u8, title: &str) -> Vec<u8> {
    let port: u16 = if program == 0 {
        0x5100
    } else {
        0x5200 | u16::from(program)
    };
    let mut text = vec![0u8];
    text.extend(title.bytes());
    let mut tag = b"ID3\x03\x00\x00".to_vec();
    tag.extend([0, 0, 0, (text.len() + 10) as u8]);
    tag.extend(b"TIT2");
    tag.extend((text.len() as u32).to_be_bytes());
    tag.extend([0, 0]);
    tag.extend(text);
    let mut frame = vec![0x21];
    frame.extend(port.to_le_bytes());
    frame.extend([0, 0]);
    frame.extend(tag);
    let fcs = !fcs16(&frame);
    frame.extend(fcs.to_le_bytes());
    let mut out = vec![0x7e];
    for byte in frame {
        if byte == 0x7e || byte == 0x7d {
            out.extend([0x7d, byte ^ 0x20]);
        } else {
            out.push(byte);
        }
    }
    out.push(0x7e);
    out
}

fn fcs16(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0xffffu16, |fcs, &byte| {
        (0..8).fold(fcs ^ u16::from(byte), |value, _| {
            if value & 1 != 0 {
                value >> 1 ^ 0x8408
            } else {
                value >> 1
            }
        })
    })
}

/// A PIDS frame with the station ID and short name, CRC appended, as the decoder hands it over.
pub fn pids(call_sign: &str, facility: u32) -> [u8; PIDS_BITS] {
    let mut bits = vec![0u8, 1];
    let mut put = |value: u32, count: usize| {
        bits.extend((0..count).rev().map(|i| (value >> i & 1) as u8));
    };
    let char5 = |c: char| {
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZ ?-*$ "
            .iter()
            .position(|&b| char::from(b) == c)
    };
    put(1, 4);
    for c in call_sign.chars() {
        put(char5(c).expect("a SIS letter") as u32, 5);
    }
    put(1, 2);
    put(0, 4);
    for c in "US".chars() {
        put(char5(c).expect("a SIS letter") as u32, 5);
    }
    put(0, 3);
    put(facility, 19);
    bits.resize(PIDS_BITS - CRC_BITS, 0);
    let mut sent: [u8; PIDS_BITS] = std::array::from_fn(|i| bits.get(i).copied().unwrap_or(0));
    let crc = (0..1u16 << CRC_BITS)
        .find(|&crc| {
            for i in 0..CRC_BITS {
                sent[PIDS_BITS - CRC_BITS + i] = (crc >> (CRC_BITS - 1 - i) & 1) as u8;
            }
            crc_ok(&sent)
        })
        .expect("a CRC");
    for i in 0..CRC_BITS {
        sent[PIDS_BITS - CRC_BITS + i] = (crc >> (CRC_BITS - 1 - i) & 1) as u8;
    }
    reorder(&sent)
}
