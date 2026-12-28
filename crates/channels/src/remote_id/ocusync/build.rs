use sdrmm_crypto::{Aes, Sm2PrivateKey, ctr, sha256, sm2_wrap};
use sdrmm_modem::ocusync::PAYLOAD_BYTES;

use super::packet::{FLIGHT, PURPOSE, checksum};

const HANDOVER: u8 = 0x13;
const PADDING: usize = 7;
const VERSION: u8 = 2;
/// Serial, position, speed, pilot and home all given.
const ALL_VALID: u16 = 0x1FF7;

/// What a drone says of itself; positions are latitude and longitude.
#[derive(Clone, Copy, Debug)]
pub struct Flight<'a> {
    pub serial: &'a str,
    pub drone: (f64, f64),
    pub pilot: (f64, f64),
    pub home: (f64, f64),
    pub altitude_m: i16,
    pub height_dm: i16,
    pub velocity_cms: [i16; 3],
    pub yaw_cdeg: i16,
    pub time_ms: u64,
    pub product: u8,
    pub identity: &'a str,
}

fn raw(degrees: f64) -> [u8; 4] {
    ((degrees.to_radians() * 1e7).round() as i32).to_le_bytes()
}

fn padded(text: &str, len: usize) -> Vec<u8> {
    let mut bytes = text.as_bytes().to_vec();
    bytes.resize(len, 0);
    bytes
}

/// A packet in the slot one burst carries.
#[must_use]
pub fn slot(content: &[u8]) -> [u8; PAYLOAD_BYTES] {
    let mut packet = vec![content.len() as u8];
    packet.extend_from_slice(content);
    packet.extend(checksum(&packet).to_le_bytes());
    let mut slot = [0; PAYLOAD_BYTES];
    slot[..packet.len()].copy_from_slice(&packet);
    slot
}

#[must_use]
pub fn flight(sequence: u16, of: &Flight<'_>) -> Vec<u8> {
    let mut out = vec![FLIGHT, VERSION];
    out.extend(sequence.to_le_bytes());
    out.extend(ALL_VALID.to_le_bytes());
    out.extend(padded(of.serial, 16));
    out.extend(raw(of.drone.1));
    out.extend(raw(of.drone.0));
    for value in [of.altitude_m, of.height_dm]
        .into_iter()
        .chain(of.velocity_cms)
        .chain([of.yaw_cdeg])
    {
        out.extend(value.to_le_bytes());
    }
    out.extend(of.time_ms.to_le_bytes());
    out.extend(raw(of.pilot.0));
    out.extend(raw(of.pilot.1));
    out.extend(raw(of.home.1));
    out.extend(raw(of.home.0));
    out.extend([of.product, of.identity.len() as u8]);
    out.extend(padded(of.identity, 20));
    out
}

#[must_use]
pub fn purpose(serial: &str, text: &str) -> Vec<u8> {
    let mut out = vec![PURPOSE];
    out.extend(padded(serial, 16));
    out.extend([0xCC, 0xAA, 3, text.len() as u8]);
    out.extend(padded(text, 120));
    out
}

fn crypt(key: &[u8; 16], nonce: [u8; 8], plain: &[u8], out: &mut Vec<u8>) -> Option<()> {
    let mut counter = [0; 16];
    counter[..8].copy_from_slice(&nonce);
    let mut data = plain.to_vec();
    ctr(&Aes::new(key)?, &counter, &mut data);
    out.extend(nonce);
    out.extend((data.len() as u16).to_le_bytes());
    out.append(&mut data);
    out.extend([0; PADDING]);
    Some(())
}

/// `plain` as a newer drone sends it. Nothing when the key is refused.
#[must_use]
pub fn sealed(key: &[u8; 16], nonce: [u8; 8], plain: &[u8]) -> Option<Vec<u8>> {
    let mut out = vec![*plain.first()?];
    out.extend(b"INFP");
    out.extend(&sha256(&[key])[..4]);
    crypt(key, nonce, plain, &mut out)?;
    Some(out)
}

/// The session key wrapped for `receiver`, with the serial and position sealed under it.
#[must_use]
pub fn handover(
    key: &[u8; 16],
    receiver: &[u8; 64],
    one_time: &Sm2PrivateKey,
    nonce: [u8; 8],
    of: &Flight<'_>,
) -> Option<Vec<u8>> {
    let wrapped = sm2_wrap(receiver, one_time, key)?;
    let mut plain = padded(of.serial, 16);
    plain.extend(raw(of.drone.1));
    plain.extend(raw(of.drone.0));
    plain.extend([1, 0, 0, 0, 0, 0, 0, 0]);
    let mut out = vec![HANDOVER];
    out.extend(b"CRYP");
    out.extend(&sha256(&[key])[..4]);
    out.extend(wrapped.point);
    out.extend(wrapped.digest);
    out.extend(wrapped.masked);
    crypt(key, nonce, &plain, &mut out)?;
    Some(out)
}
