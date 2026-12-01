use crate::gsm::GsmIdentity;

use crate::gsm::GsmIdentityKind;

const FILLER: u8 = 0xF;
/// Characters the longest mobile identity shows: nine octets of BCD (TS 24.008 10.5.1.4).
const MOST_CHARACTERS: usize = 17;
const HEX: &[u8; 16] = b"0123456789ABCDEF";

/// A mobile identity as read off the air, kept without heap until it is handed out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Identity {
    pub(crate) kind: GsmIdentityKind,
    characters: [u8; MOST_CHARACTERS],
    len: usize,
}

impl Identity {
    const fn new(kind: GsmIdentityKind) -> Self {
        Self {
            kind,
            characters: [0; MOST_CHARACTERS],
            len: 0,
        }
    }

    /// Adds the character of `nibble`, none past the longest identity.
    fn push(&mut self, nibble: u8) -> Option<()> {
        *self.characters.get_mut(self.len)? = *HEX.get(usize::from(nibble))?;
        self.len += 1;
        Some(())
    }

    fn push_digit(&mut self, nibble: u8) -> Option<()> {
        (nibble < 10).then_some(())?;
        self.push(nibble)
    }

    pub(crate) fn wire(&self) -> GsmIdentity {
        GsmIdentity {
            kind: self.kind,
            value: text(&self.characters[..self.len]),
        }
    }
}

fn text(characters: &[u8]) -> String {
    characters.iter().copied().map(char::from).collect()
}

pub(crate) fn mobile_identity(value: &[u8]) -> Option<Identity> {
    let (&first, rest) = value.split_first()?;
    let kind = match first & 7 {
        1 => GsmIdentityKind::Imsi,
        2 => GsmIdentityKind::Imei,
        3 => GsmIdentityKind::Imeisv,
        4 => GsmIdentityKind::Tmsi,
        _ => return None,
    };
    if kind == GsmIdentityKind::Tmsi {
        return tmsi(rest.get(..4)?);
    }
    let odd = first & 8 != 0;
    let mut identity = Identity::new(kind);
    identity.push_digit(first >> 4)?;
    for (k, &octet) in rest.iter().enumerate() {
        identity.push_digit(octet & 0xF)?;
        let last = k + 1 == rest.len();
        if last && !odd && octet >> 4 == FILLER {
            break;
        }
        identity.push_digit(octet >> 4)?;
    }
    Some(identity)
}

pub(crate) fn tmsi(octets: &[u8]) -> Option<Identity> {
    let octets: [u8; 4] = octets.try_into().ok()?;
    if octets == [0xFF; 4] {
        return None;
    }
    let mut identity = Identity::new(GsmIdentityKind::Tmsi);
    for octet in octets {
        identity.push(octet >> 4)?;
        identity.push(octet & 0xF)?;
    }
    Some(identity)
}

pub(crate) fn tagged_identity(octets: &[u8], tag: u8) -> Option<Identity> {
    match octets {
        [found, length, rest @ ..] if *found == tag => {
            mobile_identity(rest.get(..usize::from(*length))?)
        }
        _ => None,
    }
}

pub(crate) fn sized_identity(octets: &[u8]) -> Option<Identity> {
    let (&length, rest) = octets.split_first()?;
    mobile_identity(rest.get(..usize::from(length))?)
}

/// A network's country code and its network code of two or three digits, kept without heap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Plmn {
    mcc: [u8; 3],
    mnc: [u8; 3],
    mnc_len: usize,
}

impl Plmn {
    pub(crate) fn mcc(&self) -> String {
        text(&self.mcc)
    }

    pub(crate) fn mnc(&self) -> String {
        text(&self.mnc[..self.mnc_len])
    }
}

fn digit(nibble: u8) -> Option<u8> {
    (nibble < 10).then_some(b'0' + nibble)
}

pub(crate) fn plmn(octets: &[u8]) -> Option<Plmn> {
    let [a, b, c] = octets.get(..3)?.try_into().ok()?;
    let mcc = [digit(a & 0xF)?, digit(a >> 4)?, digit(b & 0xF)?];
    let mut mnc = [digit(c & 0xF)?, digit(c >> 4)?, 0];
    let mut mnc_len = 2;
    if b >> 4 != FILLER {
        mnc[2] = digit(b >> 4)?;
        mnc_len = 3;
    }
    Some(Plmn { mcc, mnc, mnc_len })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identities_from_the_capture_decode() {
        let read = |value: &[u8]| mobile_identity(value).map(|identity| identity.wire());
        let imsi = read(&[0x29, 0x43, 0x51, 0x09, 0x28, 0x05, 0x46, 0x12]).unwrap();
        assert_eq!(imsi.kind, GsmIdentityKind::Imsi);
        assert_eq!(imsi.value, "234159082506421");
        let tmsi = read(&[0xF4, 0x01, 0x5C, 0x57, 0x03]).unwrap();
        assert_eq!(tmsi.label(), "TMSI 015C5703");
        assert_eq!(read(&[0xF0]), None);
    }

    #[test]
    fn an_even_identity_drops_its_filler() {
        let imei = mobile_identity(&[0x32, 0x54, 0xF6]).unwrap().wire();
        assert_eq!(imei.kind, GsmIdentityKind::Imei);
        assert_eq!(imei.value, "3456");
    }

    #[test]
    fn location_areas_name_two_and_three_digit_networks() {
        let named = |octets: &[u8]| plmn(octets).map(|plmn| (plmn.mcc(), plmn.mnc()));
        assert_eq!(
            named(&[0x62, 0xF2, 0x20]),
            Some(("262".to_owned(), "02".to_owned()))
        );
        assert_eq!(
            named(&[0x13, 0x00, 0x62]),
            Some(("310".to_owned(), "260".to_owned()))
        );
    }
}
