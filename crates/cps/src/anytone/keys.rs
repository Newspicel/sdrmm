use std::collections::HashMap;

use sdrmm_wire::cps::{Codeplug, EncryptionKey, KeyKind};

use super::layout::{AES_KEYS, ARC4_KEYS, SETTINGS, Table};
use crate::{
    CpsError, Image,
    bits::{get_bit, get_u8, is_blank, set_bit, set_u8},
    catalog::UniqueNames,
};

pub const NAME_UNITS: usize = 16;

const KEY_AT: usize = 0x01;
const AES_FIELD: usize = 32;
const AES_DIGITS_AT: usize = 0x22;
const ENCRYPTION_TYPE_AT: usize = 0x10a;
const AES_OR_ARC4: u8 = 1;

const AES_KEY: usize = 0x22;
const EXTENDED_FLAGS: usize = 0x3b;
const ARC4_BIT: u8 = 5;
const ARC4_KEY: usize = 0x3d;

/// A channel names its key by table and by position counted from one; zero is no key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct KeySlot {
    arc4: bool,
    number: u8,
}

/// The keys of a codeplug by where the radio holds them.
#[derive(Clone, Debug, Default)]
pub struct KeySlots(HashMap<KeySlot, String>);

impl KeySlots {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn slot_of(&self, name: &str) -> Option<KeySlot> {
        self.0
            .iter()
            .find_map(|(slot, held)| (held == name).then_some(*slot))
    }

    pub fn of_channel(&self, record: &[u8]) -> Option<String> {
        let slot = channel_slot(record)?;
        Some(
            self.0
                .get(&slot)
                .cloned()
                .unwrap_or_else(|| format!("Missing key {}", slot.number)),
        )
    }

    pub fn put_channel(&self, record: &mut [u8], key: Option<&str>) {
        let wanted = key.and_then(|name| self.slot_of(name));
        if channel_slot(record) == wanted {
            return;
        }
        let number =
            |arc4| wanted.map_or(0, |slot| if slot.arc4 == arc4 { slot.number } else { 0 });
        set_u8(record, AES_KEY, number(false));
        set_u8(record, ARC4_KEY, number(true));
        set_bit(
            record,
            EXTENDED_FLAGS,
            ARC4_BIT,
            wanted.is_some_and(|slot| slot.arc4),
        );
    }
}

fn channel_slot(record: &[u8]) -> Option<KeySlot> {
    let arc4 = get_bit(record, EXTENDED_FLAGS, ARC4_BIT);
    let number = get_u8(record, if arc4 { ARC4_KEY } else { AES_KEY });
    (number != 0).then_some(KeySlot { arc4, number })
}

fn read_aes(record: &[u8]) -> Option<(KeyKind, Vec<u8>)> {
    let kind = match get_u8(record, AES_DIGITS_AT) {
        0x40 => KeyKind::Aes256,
        0x20 => KeyKind::Aes128,
        _ => return None,
    };
    let end = KEY_AT + AES_FIELD;
    Some((kind, record.get(end - kind.key_bytes()..end)?.to_vec()))
}

fn read_arc4(record: &[u8]) -> Option<(KeyKind, Vec<u8>)> {
    let key = record.get(KEY_AT..KEY_AT + KeyKind::Arc4.key_bytes())?;
    Some((KeyKind::Arc4, key.to_vec()))
}

type ReadKey = fn(&[u8]) -> Option<(KeyKind, Vec<u8>)>;

pub fn decode(image: &Image) -> (Vec<EncryptionKey>, KeySlots) {
    let mut names = UniqueNames::default();
    let mut keys = Vec::new();
    let mut slots = HashMap::new();
    let tables: [(Table, bool, ReadKey); 2] =
        [(AES_KEYS, false, read_aes), (ARC4_KEYS, true, read_arc4)];
    for (table, arc4, read) in tables {
        for (index, record) in table.records(image) {
            let Some((kind, bytes)) = read(record).filter(|_| !is_blank(record)) else {
                continue;
            };
            let Ok(number) = u8::try_from(index + 1) else {
                continue;
            };
            let id = get_u8(record, 0);
            let name = names.claim(&format!("{} {id}", kind.label()), "Key", NAME_UNITS);
            slots.insert(KeySlot { arc4, number }, name.clone());
            keys.push(EncryptionKey::new(name, kind, id, &bytes));
        }
    }
    (keys, KeySlots(slots))
}

fn put_key(record: &mut [u8], key: &EncryptionKey) {
    let Some(bytes) = key.bytes() else {
        return;
    };
    record.fill(0);
    set_u8(record, 0, key.id);
    let end = if key.kind == KeyKind::Arc4 {
        KEY_AT + bytes.len()
    } else {
        set_u8(record, AES_DIGITS_AT, (bytes.len() * 2) as u8);
        KEY_AT + AES_FIELD
    };
    if let Some(field) = record.get_mut(end - bytes.len()..end) {
        field.copy_from_slice(&bytes);
    }
}

/// Stores the keys and tells where each went. The radio keeps no names, so keys it holds already
/// stay where they are.
pub fn encode(image: &mut Image, codeplug: &Codeplug) -> Result<KeySlots, CpsError> {
    let (held, slots) = decode(image);
    let same = held.len() == codeplug.keys.len()
        && held
            .iter()
            .zip(&codeplug.keys)
            .all(|(held, wanted)| held.matches(wanted));
    if same {
        let renamed: HashMap<&str, &str> = held
            .iter()
            .zip(&codeplug.keys)
            .map(|(held, wanted)| (held.name.as_str(), wanted.name.as_str()))
            .collect();
        return Ok(KeySlots(
            slots
                .0
                .into_iter()
                .filter_map(|(slot, name)| Some((slot, (*renamed.get(name.as_str())?).to_owned())))
                .collect(),
        ));
    }
    let mut placed = HashMap::new();
    for (table, arc4) in [(AES_KEYS, false), (ARC4_KEYS, true)] {
        let keys: Vec<&EncryptionKey> = codeplug
            .keys
            .iter()
            .filter(|key| (key.kind == KeyKind::Arc4) == arc4)
            .collect();
        table.fill(image, &keys, |_, record, key| put_key(record, key))?;
        placed.extend(
            keys.iter()
                .zip(1..=u8::MAX)
                .map(|(key, number)| (KeySlot { arc4, number }, key.name.clone())),
        );
    }
    let settings =
        image
            .get_mut(SETTINGS.addr, SETTINGS.len as usize)
            .ok_or(CpsError::MissingRegion {
                addr: SETTINGS.addr,
                len: SETTINGS.len as usize,
            })?;
    set_u8(settings, ENCRYPTION_TYPE_AT, AES_OR_ARC4);
    Ok(KeySlots(placed))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codeplug() -> Codeplug {
        let mut codeplug = Codeplug::empty();
        codeplug.keys = vec![
            EncryptionKey::new("Team", KeyKind::Arc4, 0x89, &[1, 2, 3, 4, 5]),
            EncryptionKey::new("Long", KeyKind::Aes256, 7, &[0xa5; 32]),
            EncryptionKey::new("Short", KeyKind::Aes128, 8, &[0x5a; 16]),
        ];
        codeplug
    }

    fn image() -> Image {
        let mut image = Image::new();
        image.allocate(SETTINGS.addr, SETTINGS.len, 0);
        image
    }

    #[test]
    fn keys_land_in_the_records_the_radio_reads() {
        let mut image = image();
        let slots = encode(&mut image, &codeplug()).expect("encode");
        assert_eq!(
            image.get(0x0358_4000, 7),
            Some(&[0x89, 1, 2, 3, 4, 5, 0][..])
        );
        let short = image.get(0x0358_0040, 0x40).expect("the second AES key");
        assert_eq!(short[0], 8);
        assert_eq!(short[0x10..0x12], [0, 0x5a]);
        assert_eq!(short[0x20..0x23], [0x5a, 0, 0x20]);
        assert_eq!(image.get(0x0350_010a, 1), Some(&[1][..]));

        let mut channel = [0u8; 0x80];
        for (name, bytes) in [
            (Some("Team"), [0, 0x20, 1]),
            (Some("Short"), [2, 0, 0]),
            (None, [0, 0, 0]),
        ] {
            slots.put_channel(&mut channel, name);
            assert_eq!([channel[0x22], channel[0x3b], channel[0x3d]], bytes);
            assert_eq!(slots.of_channel(&channel).as_deref(), name);
        }
    }

    #[test]
    fn keys_the_radio_already_holds_are_not_moved() {
        let mut image = image();
        encode(&mut image, &codeplug()).expect("encode");
        let (mut read, _) = decode(&image);
        assert_eq!(read.len(), 3);
        assert_eq!(read[2].name, "ARC4 137");
        read[2].name = "Team".to_owned();
        let mut again = image.clone();
        let slots = encode(
            &mut again,
            &Codeplug {
                keys: read,
                ..Codeplug::empty()
            },
        )
        .expect("encode");
        assert_eq!(again, image);
        assert!(slots.slot_of("Team").is_some());
    }
}
