use sdrmm_crypto::Sm2Wrapped;
use sdrmm_dsp::crc16_reflected;
use sdrmm_modem::ocusync::PAYLOAD_BYTES;

const CRC_POLY: u16 = 0x8408;
const CRC_INIT: u16 = 0x3692;
/// The length byte and the checksum around every packet.
const FRAMING: usize = 3;
const HANDOVER: &[u8; 4] = b"CRYP";
const SEALED: &[u8; 4] = b"INFP";
pub(super) const FLIGHT: u8 = 0x10;
pub(super) const PURPOSE: u8 = 0x11;

/// Encrypted data and what finds its key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Sealed<'a> {
    pub kind: u8,
    pub session: [u8; 4],
    pub nonce: [u8; 8],
    pub data: &'a [u8],
}

/// A session key wrapped for DJI's receivers, with the drone's serial sealed under it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Handover<'a> {
    pub wrapped: Sm2Wrapped<16>,
    pub sealed: Sealed<'a>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Packet<'a> {
    /// A type byte and its record in the clear.
    Plain(&'a [u8]),
    Sealed(Sealed<'a>),
    Handover(Handover<'a>),
}

pub(super) fn checksum(packet: &[u8]) -> u16 {
    crc16_reflected(CRC_POLY, CRC_INIT, packet)
}

pub(crate) fn read(payload: &[u8; PAYLOAD_BYTES]) -> Option<Packet<'_>> {
    let packet = payload.get(..usize::from(payload[0]) + FRAMING)?;
    let (body, check) = packet.split_last_chunk::<2>()?;
    if checksum(body) != u16::from_le_bytes(*check) {
        return None;
    }
    let content = &body[1..];
    match content.get(1..5)?.as_array()? {
        SEALED => sealed(content[0], &content[5..]).map(Packet::Sealed),
        HANDOVER => handover(content[0], &content[5..]).map(Packet::Handover),
        _ => Some(Packet::Plain(content)),
    }
}

fn sealed(kind: u8, rest: &[u8]) -> Option<Sealed<'_>> {
    let (&session, rest) = rest.split_first_chunk()?;
    counted(kind, session, rest)
}

fn counted(kind: u8, session: [u8; 4], rest: &[u8]) -> Option<Sealed<'_>> {
    let (&nonce, rest) = rest.split_first_chunk()?;
    let (&length, rest) = rest.split_first_chunk()?;
    Some(Sealed {
        kind,
        session,
        nonce,
        data: rest.get(..usize::from(u16::from_le_bytes(length)))?,
    })
}

fn handover(kind: u8, rest: &[u8]) -> Option<Handover<'_>> {
    let (&session, rest) = rest.split_first_chunk()?;
    let (&point, rest) = rest.split_first_chunk()?;
    let (&digest, rest) = rest.split_first_chunk()?;
    let (&masked, rest) = rest.split_first_chunk()?;
    Some(Handover {
        wrapped: Sm2Wrapped {
            point,
            digest,
            masked,
        },
        sealed: counted(kind, session, rest)?,
    })
}
