use std::collections::{HashMap, HashSet};

use sdrmm_wire::cps::{EncryptionKey, KeyKind};

use super::{
    channel,
    layout::{CHANNELS, KEYS, is_vacant, put_text, text},
};
use crate::{
    CpsError, Image,
    bits::{get_u8, set_u8},
    catalog::{SlotNames, UniqueNames},
    letters::Letters,
};

pub const NAME_LEN: usize = 14;

const ID_AT: usize = 0x00;
const KIND_AT: usize = 0x01;
const NAME_AT: usize = 0x02;
const KEY_AT: usize = 0x10;
const KEY_FIELD: usize = 0x20;
const UNUSED: u8 = 0xff;

fn kind_from(raw: u8) -> Option<KeyKind> {
    match raw {
        0 => Some(KeyKind::Arc4),
        1 => Some(KeyKind::Aes128),
        2 => Some(KeyKind::Aes256),
        _ => None,
    }
}

fn kind_raw(kind: KeyKind) -> u8 {
    match kind {
        KeyKind::Arc4 => 0,
        KeyKind::Aes128 => 1,
        KeyKind::Aes256 => 2,
    }
}

fn unused_name(slot: usize) -> String {
    format!("Key {}", slot + 1)
}

fn read(record: &[u8]) -> Option<EncryptionKey> {
    let kind = kind_from(get_u8(record, KIND_AT))?;
    let bytes = record.get(KEY_AT..KEY_AT + kind.key_bytes())?;
    Some(EncryptionKey::new(
        text(record, NAME_AT, NAME_LEN),
        kind,
        get_u8(record, ID_AT),
        bytes,
    ))
}

fn put(record: &mut [u8], key: &EncryptionKey) {
    let Some(bytes) = key.bytes() else {
        return;
    };
    set_u8(record, ID_AT, key.id);
    set_u8(record, KIND_AT, kind_raw(key.kind));
    put_text(record, NAME_AT, NAME_LEN, &key.name);
    if let Some(field) = record.get_mut(KEY_AT..KEY_AT + KEY_FIELD) {
        field.fill(UNUSED);
        field[..bytes.len()].copy_from_slice(&bytes);
    }
}

fn put_unused(slot: usize, record: &mut [u8]) {
    let number = (slot + 1) as u8;
    let key = EncryptionKey::new(
        unused_name(slot),
        KeyKind::Arc4,
        number,
        &[0, 0, 0, 0, number],
    );
    put(record, &key);
}

fn slots_in_use(image: &Image) -> HashSet<usize> {
    CHANNELS
        .records(image)
        .filter(|(_, record)| !is_vacant(record) && !channel::is_analogue(record))
        .filter_map(|(_, record)| channel::key_slot(record))
        .collect()
}

/// The factory fills every slot with a key of its own; only a renamed or used one is the owner's.
pub fn decode(image: &Image) -> (Vec<EncryptionKey>, SlotNames) {
    let used = slots_in_use(image);
    let mut names = UniqueNames::spelled_in(Letters::Gbk);
    let mut slots = SlotNames::default();
    let mut keys = Vec::new();
    for (slot, record) in KEYS.records(image) {
        let Some(mut key) = read(record) else {
            continue;
        };
        if !used.contains(&slot) && (key.name.is_empty() || key.name == unused_name(slot)) {
            continue;
        }
        key.name = names.claim(&key.name, "Key", NAME_LEN);
        slots.remember(slot, &key.name);
        keys.push(key);
    }
    (keys, slots)
}

/// Stores the keys and tells the slot of each by name. A key stays where the radio holds it, or
/// goes to the slot its ID names.
pub fn encode(
    image: &mut Image,
    keys: &[EncryptionKey],
) -> Result<HashMap<String, usize>, CpsError> {
    let (held, names) = decode(image);
    let held: Vec<(usize, EncryptionKey)> = (0..KEYS.count as usize)
        .filter(|slot| names.name(*slot).is_some())
        .zip(held)
        .collect();
    let mut placed: HashMap<usize, &EncryptionKey> = HashMap::new();
    let mut waiting = Vec::new();
    for key in keys {
        let same = held
            .iter()
            .find(|(slot, held)| held.matches(key) && !placed.contains_key(slot));
        match same {
            Some((slot, _)) => {
                placed.insert(*slot, key);
            }
            None => waiting.push(key),
        }
    }
    for key in waiting {
        let own = usize::from(key.id).checked_sub(1);
        let free = own
            .into_iter()
            .chain(0..KEYS.count as usize)
            .find(|slot| !placed.contains_key(slot));
        if let Some(slot) = free {
            placed.insert(slot, key);
        }
    }
    let stride = KEYS.stride as usize;
    for (slot, record) in KEYS.whole_mut(image)?.chunks_exact_mut(stride).enumerate() {
        let known = held.iter().find(|(at, _)| *at == slot);
        match placed.get(&slot) {
            Some(key) if known.is_none_or(|(_, held)| held != *key) => put(record, key),
            None if known.is_some() => put_unused(slot, record),
            _ => {}
        }
    }
    Ok(placed
        .into_iter()
        .map(|(slot, key)| (key.name.clone(), slot))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn factory() -> Image {
        let mut image = Image::new();
        let stride = KEYS.stride as usize;
        let table = KEYS.whole_mut(&mut image).expect("keys");
        for (slot, record) in table.chunks_exact_mut(stride).enumerate() {
            put_unused(slot, record);
        }
        image
    }

    #[test]
    fn a_key_goes_to_the_slot_of_its_id_and_leaves_no_trace_when_dropped() {
        let empty = factory();
        assert!(decode(&empty).0.is_empty());
        let team = EncryptionKey::new("Team", KeyKind::Arc4, 0x89, &[1, 2, 3, 4, 5]);
        let long = EncryptionKey::new("Long", KeyKind::Aes256, 0x89, &[0xa5; 32]);
        let mut image = empty.clone();
        let slots = encode(&mut image, &[team.clone(), long.clone()]).expect("encode");
        assert_eq!((slots["Team"], slots["Long"]), (136, 0));
        let record = KEYS.record(&image, 136).expect("record");
        assert_eq!(record[..7], *b"\x89\0Team\xff");
        assert_eq!(record[0x10..0x16], [1, 2, 3, 4, 5, 0xff]);
        assert_eq!(decode(&image).0, [long.clone(), team]);

        encode(&mut image, &[long]).expect("encode");
        assert_eq!(KEYS.record(&image, 136), KEYS.record(&empty, 136));
    }
}
