use crate::{
    CpsError, Image, Region,
    bits::{get_bit, is_blank, set_bit},
};

pub const ERASED: u8 = 0xff;
pub const BLOCK: u32 = 16;
const BETWEEN_BANKS: u32 = 0x0008_0000;

/// One bit per slot, telling which records the radio takes for real.
#[derive(Clone, Copy, Debug)]
pub struct Presence {
    addr: u32,
    len: u32,
    /// The contacts mark their empty slots instead.
    marks_empty: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Table {
    name: &'static str,
    base: u32,
    pub stride: u32,
    per_bank: u32,
    pub count: u32,
    presence: Presence,
}

const fn used(addr: u32, len: u32) -> Presence {
    Presence {
        addr,
        len,
        marks_empty: false,
    }
}

const ZONES_USED: Presence = used(0x0348_2c00, 0x20);

pub const CHANNELS: Table = Table {
    name: "channels",
    base: 0x0100_0000,
    stride: 0x80,
    per_bank: 128,
    count: 4000,
    presence: used(0x0348_2a00, 0x200),
};
pub const ZONE_MEMBERS: Table = Table {
    name: "zone channels",
    base: 0x0200_0000,
    stride: 0x200,
    per_bank: 250,
    count: 250,
    presence: ZONES_USED,
};
pub const ZONE_NAMES: Table = Table {
    name: "zone names",
    base: 0x0360_0000,
    stride: 0x40,
    per_bank: 250,
    count: 250,
    presence: ZONES_USED,
};
pub const SCAN_LISTS: Table = Table {
    name: "scan lists",
    base: 0x0210_0000,
    stride: 0x200,
    per_bank: 32,
    count: 250,
    presence: used(0x0348_2c60, 0x20),
};
pub const RADIO_IDS: Table = Table {
    name: "radio IDs",
    base: 0x0368_0000,
    stride: 0x40,
    per_bank: 250,
    count: 250,
    presence: used(0x0348_2c40, 0x20),
};
pub const GROUP_LISTS: Table = Table {
    name: "group lists",
    base: 0x0378_0000,
    stride: 0x200,
    per_bank: 250,
    count: 250,
    presence: used(0x0370_1510, 0x20),
};
/// The last of the 10000 slots is the number a channel without a contact holds.
pub const CONTACTS: Table = Table {
    name: "contacts",
    base: 0x03a0_0000,
    stride: 0xc8,
    per_bank: 1000,
    count: 9999,
    presence: Presence {
        addr: 0x0398_0000,
        len: 0x4f0,
        marks_empty: true,
    },
};
pub const AES_KEYS: Table = Table {
    name: "AES keys",
    base: 0x0358_0000,
    stride: 0x40,
    per_bank: 255,
    count: 255,
    presence: used(0x0358_5600, 0x20),
};
pub const ARC4_KEYS: Table = Table {
    name: "ARC4 keys",
    base: 0x0358_4000,
    stride: 0x10,
    per_bank: 255,
    count: 255,
    presence: used(0x0358_5620, 0x20),
};

const TABLES: [Table; 9] = [
    RADIO_IDS,
    CONTACTS,
    GROUP_LISTS,
    ZONE_NAMES,
    ZONE_MEMBERS,
    SCAN_LISTS,
    CHANNELS,
    AES_KEYS,
    ARC4_KEYS,
];

pub const ZONES_HIDDEN: u32 = 0x0348_2c20;
pub const SETTINGS: Region = Region::fixed("settings", 0x0350_0000, 0x2600);
pub const ZONE_SELECTED: [u32; 2] = [0x0350_0400, 0x0350_0600];
pub const DEFAULT_RADIO_ID: Region = Region::fixed("default radio ID", 0x0368_4000, 0x40);
const CONTACT_ORDER: u32 = 0x0390_0000;
const CONTACT_LOOKUP: u32 = 0x03f0_0000;

/// What says which records to read, and the settings read whole.
pub static REGIONS: [Region; 23] = [
    Region::fixed("signalling", 0x0348_0000, 0x3600),
    Region::fixed("hot keys", 0x0370_0000, 0x1600),
    Region::fixed("directory", 0x0398_0000, 0x4f0),
    Region::fixed("directory", 0x0358_5600, 0x40),
    SETTINGS,
    DEFAULT_RADIO_ID,
    Region::fixed("VFO", 0x01f8_1000, 0x100),
    Region::fixed("roaming", 0x0208_0000, 0x7000),
    Region::fixed("message directory", 0x0298_0000, 0x880),
    Region::fixed("FM radio", 0x0340_0000, 0x2060),
    Region::fixed("analogue contacts", 0x0380_0000, 0x3000),
    Region::fixed("airband", 0x0388_0000, 0x8800),
    Region::fixed("encryption codes", 0x0358_5000, 0x140),
    Region::fixed("QDC1200 directory", 0x0498_0000, 0x180),
    Region::fixed("QDC1200 contacts", 0x04a0_0000, 0x2000),
    Region::fixed("satellites", 0x04a8_0000, 0x3200),
    Region::fixed("NXDN", 0x04b0_0000, 0x1080),
    Region::fixed("directory", 0x04ba_0000, 0x20),
    Region::fixed("whitelist", 0x04c8_0000, 0x1f40),
    Region::fixed("whitelist", 0x04c8_2000, 0x1f40),
    Region::fixed("NXDN directory", 0x1800_0000, 0x0fa0),
    Region::fixed("NXDN directory", 0x1808_0000, 0x80),
    Region::fixed("NXDN directory", 0x1818_0000, 0x1f40),
];

const MESSAGES: u32 = 0x0318_0000;
const MESSAGE_BANKS: u32 = 5;
const MESSAGE_BANK_BYTES: u32 = 0x2800;

impl Table {
    #[must_use]
    pub const fn address(self, index: u32) -> u32 {
        self.base + (index / self.per_bank) * BETWEEN_BANKS + (index % self.per_bank) * self.stride
    }

    fn is_present(self, image: &Image, index: u32) -> bool {
        image
            .get(self.presence.addr, self.presence.len as usize)
            .is_some_and(|bits| {
                get_bit(bits, index as usize / 8, (index % 8) as u8) != self.presence.marks_empty
            })
    }

    pub fn record(self, image: &Image, index: u32) -> Option<&[u8]> {
        if index >= self.count || !self.is_present(image, index) {
            return None;
        }
        image.get(self.address(index), self.stride as usize)
    }

    pub fn records(self, image: &Image) -> impl Iterator<Item = (usize, &[u8])> {
        (0..self.count).filter_map(move |index| Some((index as usize, self.record(image, index)?)))
    }

    /// One stretch per bank, up to its last present record.
    fn spans(self, image: &Image) -> impl Iterator<Item = Region> {
        (0..self.count)
            .step_by(self.per_bank as usize)
            .filter_map(move |first| -> Option<Region> {
                let end = (first + self.per_bank).min(self.count);
                let last = (first..end).rfind(|index| self.is_present(image, *index))?;
                let len = (last - first + 1) * self.stride;
                Some(Region::fixed(
                    self.name,
                    self.address(first),
                    len.next_multiple_of(BLOCK),
                ))
            })
    }

    /// Writes `items` into the first slots, erases what the image holds of the others and marks
    /// which are present.
    pub fn fill<T>(
        self,
        image: &mut Image,
        items: &[T],
        mut write: impl FnMut(usize, &mut [u8], &T),
    ) -> Result<(), CpsError> {
        for index in 0..self.count {
            let addr = self.address(index);
            let item = items.get(index as usize);
            if item.is_none() && image.get(addr, self.stride as usize).is_none() {
                continue;
            }
            let record = slot(image, addr, self.stride, ERASED)?;
            match item {
                Some(item) => write(index as usize, record, item),
                None if !is_blank(record) => record.fill(ERASED),
                None => {}
            }
        }
        let empty = if self.presence.marks_empty { ERASED } else { 0 };
        let bits = slot(image, self.presence.addr, self.presence.len, empty)?;
        for index in 0..self.count {
            let present = (index as usize) < items.len();
            set_bit(
                bits,
                index as usize / 8,
                (index % 8) as u8,
                present != self.presence.marks_empty,
            );
        }
        Ok(())
    }
}

pub fn slot(image: &mut Image, addr: u32, len: u32, fill: u8) -> Result<&mut [u8], CpsError> {
    image.allocate(addr, len, fill);
    image
        .get_mut(addr, len as usize)
        .ok_or(CpsError::MissingRegion {
            addr,
            len: len as usize,
        })
}

/// A record nothing was written to yet starts out as zeros.
pub fn prepare(record: &mut [u8]) {
    if is_blank(record) {
        record.fill(0);
    }
}

fn contact_index_bytes(contacts: u32, entry: u32) -> u32 {
    ((contacts + 1) * entry).next_multiple_of(BLOCK)
}

/// What else to read, once the directory tells which records there are.
#[must_use]
pub fn listed(image: &Image) -> Vec<Region> {
    let contacts = (0..CONTACTS.count)
        .filter(|index| CONTACTS.is_present(image, *index))
        .count() as u32;
    let mut regions: Vec<Region> = TABLES
        .into_iter()
        .flat_map(|table| table.spans(image))
        .collect();
    regions.extend((0..MESSAGE_BANKS).map(|bank| {
        let addr = MESSAGES + bank * BETWEEN_BANKS;
        Region::fixed("messages", addr, MESSAGE_BANK_BYTES)
    }));
    regions.push(Region::fixed(
        "contact order",
        CONTACT_ORDER,
        contact_index_bytes(contacts, 4),
    ));
    regions.push(Region::fixed(
        "contact lookup",
        CONTACT_LOOKUP,
        contact_index_bytes(contacts, 8),
    ));
    regions
}

/// The lists the radio shows contacts from and finds callers in. `keys` holds the lookup key of
/// every contact, by slot.
pub fn index_contacts(image: &mut Image, keys: &[u32]) -> Result<(), CpsError> {
    let count = keys.len() as u32;
    let order: Vec<u8> = (0..count).flat_map(u32::to_le_bytes).collect();
    put_list(image, CONTACT_ORDER, contact_index_bytes(count, 4), &order)?;

    let mut lookup: Vec<(u32, u32)> = keys.iter().copied().zip(0..count).collect();
    lookup.sort_unstable();
    lookup.dedup_by_key(|(key, _)| *key);
    let lookup: Vec<u8> = lookup
        .into_iter()
        .flat_map(|(key, slot)| [key.to_le_bytes(), slot.to_le_bytes()])
        .flatten()
        .collect();
    put_list(
        image,
        CONTACT_LOOKUP,
        contact_index_bytes(count, 8),
        &lookup,
    )
}

fn put_list(image: &mut Image, addr: u32, len: u32, entries: &[u8]) -> Result<(), CpsError> {
    slot(image, addr, len, ERASED)?;
    let held = image
        .segments()
        .find(|(start, _)| *start == addr)
        .map_or(len, |(_, data)| data.len() as u32);
    let list = slot(image, addr, held, ERASED)?;
    list.fill(ERASED);
    for (byte, entry) in list.iter_mut().zip(entries) {
        *byte = *entry;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn banked_tables_skip_to_the_next_bank() {
        assert_eq!(CHANNELS.address(127), 0x0100_3f80);
        assert_eq!(CHANNELS.address(128), 0x0108_0000);
        assert_eq!(CONTACTS.address(999), 0x03a3_0c78);
        assert_eq!(CONTACTS.address(1000), 0x03a8_0000);
        assert_eq!(SCAN_LISTS.address(32), 0x0218_0000);
        assert_eq!(ZONE_NAMES.address(249), 0x0360_3e40);
    }

    #[test]
    fn only_marked_records_exist_and_a_gap_is_read_with_its_bank() {
        let mut image = Image::new();
        CHANNELS
            .fill(&mut image, &[1u8; 130], |_, record, value| {
                record.fill(*value);
            })
            .expect("fill");
        let bits = image.get_mut(0x0348_2a00, 0x200).expect("bits");
        bits[0] = 0b1111_1101;
        assert!(CHANNELS.record(&image, 1).is_none());
        assert_eq!(CHANNELS.records(&image).count(), 129);
        let spans: Vec<(u32, u32)> = CHANNELS
            .spans(&image)
            .map(|region| (region.addr, region.len))
            .collect();
        assert_eq!(spans, [(0x0100_0000, 0x4000), (0x0108_0000, 0x100)]);
    }

    #[test]
    fn filling_leaves_the_bits_past_the_table_alone() {
        let mut image = Image::new();
        image.put(0x0348_2a00, &[0xff; 0x200]);
        CHANNELS
            .fill(&mut image, &[0u8], |_, _, _| {})
            .expect("fill");
        let bits = image.get(0x0348_2a00, 0x200).expect("bits");
        assert_eq!(bits[0], 1);
        assert!(bits[1..500].iter().all(|byte| *byte == 0));
        assert!(bits[500..].iter().all(|byte| *byte == 0xff));
    }

    #[test]
    fn contacts_mark_what_is_empty_and_stay_findable_by_number() {
        let mut image = Image::new();
        CONTACTS
            .fill(&mut image, &[0u8; 3], |_, record, _| record.fill(0))
            .expect("fill");
        assert_eq!(image.get(0x0398_0000, 2), Some(&[0xf8, 0xff][..]));
        index_contacts(&mut image, &[9, 5, 9]).expect("index");
        assert_eq!(
            image.get(CONTACT_ORDER, 16),
            Some(&[0, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 0xff, 0xff, 0xff, 0xff][..])
        );
        assert_eq!(
            image.get(CONTACT_LOOKUP, 20),
            Some(
                &[
                    5, 0, 0, 0, 1, 0, 0, 0, 9, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff
                ][..]
            )
        );
        index_contacts(&mut image, &[7]).expect("index");
        assert!(
            image
                .get(CONTACT_ORDER + 4, 12)
                .is_some_and(|rest| rest.iter().all(|byte| *byte == ERASED))
        );
    }
}
