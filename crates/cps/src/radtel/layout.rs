use super::segments::SEGMENTS;
use crate::{
    CpsError, Image,
    letters::{Letters, read_gbk, write_gbk},
};

pub const ERASED: u8 = 0xff;

#[derive(Clone, Copy, Debug)]
pub struct Table {
    pub base: u32,
    pub stride: u32,
    pub count: u32,
}

impl Table {
    const fn new(base: u32, stride: u32, count: u32) -> Self {
        Self {
            base,
            stride,
            count,
        }
    }

    pub const fn bytes(self) -> u32 {
        self.stride * self.count
    }

    pub fn record(self, image: &Image, index: u32) -> Option<&[u8]> {
        if index >= self.count {
            return None;
        }
        image.get(self.base + index * self.stride, self.stride as usize)
    }

    pub fn records(self, image: &Image) -> impl Iterator<Item = (usize, &[u8])> {
        (0..self.count)
            .map_while(move |index| self.record(image, index))
            .enumerate()
    }

    pub fn whole_mut(self, image: &mut Image) -> Result<&mut [u8], CpsError> {
        for segment in &SEGMENTS {
            if (segment.addr..segment.end()).contains(&self.base) {
                image.allocate(segment.addr, segment.len, ERASED);
            }
        }
        image
            .get_mut(self.base, self.bytes() as usize)
            .ok_or(CpsError::MissingRegion {
                addr: self.base,
                len: self.bytes() as usize,
            })
    }

    pub fn fill<T>(
        self,
        image: &mut Image,
        items: &[T],
        mut write: impl FnMut(usize, &mut [u8], &T),
        mut vacate: impl FnMut(usize, &mut [u8]),
    ) -> Result<(), CpsError> {
        let stride = self.stride as usize;
        for (index, record) in self.whole_mut(image)?.chunks_exact_mut(stride).enumerate() {
            match items.get(index) {
                Some(item) => write(index, record, item),
                None => vacate(index, record),
            }
        }
        Ok(())
    }
}

pub const SETTINGS: Table = Table::new(0x0_2000, 0x400, 1);
pub const CHANNELS: Table = Table::new(0x0_4000, 0x30, 1024);
pub const ZONES: Table = Table::new(0x1_e000, 0x208, 250);
pub const CONTACTS: Table = Table::new(0x5_e000, 0x15, 10_000);
pub const GROUP_LISTS: Table = Table::new(0xc_6000, 0x50, 250);
pub const KEYS: Table = Table::new(0xd_0000, 0x30, 256);

/// The radio deletes a contact by erasing its first byte and leaves the rest behind. No channel
/// has all its first flags set either.
pub fn is_vacant(record: &[u8]) -> bool {
    record.first() == Some(&ERASED)
}

pub fn vacate(_: usize, record: &mut [u8]) {
    if !is_vacant(record) {
        record.fill(ERASED);
    }
}

pub fn text(record: &[u8], at: usize, len: usize) -> String {
    read_gbk(record, at, len, ERASED)
}

pub fn put_text(record: &mut [u8], at: usize, len: usize, value: &str) {
    if !value.is_empty() && text(record, at, len) == value {
        return;
    }
    if let Some(field) = record.get_mut(at..at + len) {
        let known = Letters::Gbk.spell(value, len);
        if write_gbk(field, &known, ERASED).is_none() {
            field.fill(ERASED);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filling_a_table_writes_the_used_slots_and_vacates_the_rest() {
        let mut image = Image::new();
        GROUP_LISTS
            .fill(
                &mut image,
                &["A"],
                |_, record, name| put_text(record, 0, 16, name),
                |index, record| put_text(record, 0, 16, &format!("Free {index}")),
            )
            .expect("fill");
        let first = GROUP_LISTS.record(&image, 0).expect("first");
        assert_eq!(&first[..2], &[b'A', ERASED]);
        let second = GROUP_LISTS.record(&image, 1).expect("second");
        assert_eq!(text(second, 0, 16), "Free 1");
        assert_eq!(GROUP_LISTS.records(&image).count(), 250);
    }

    #[test]
    fn every_table_lies_in_a_segment() {
        for table in [SETTINGS, CHANNELS, ZONES, CONTACTS, GROUP_LISTS, KEYS] {
            assert!(
                SEGMENTS
                    .iter()
                    .any(|segment| { segment.addr == table.base && table.bytes() <= segment.len })
            );
        }
    }

    #[test]
    fn an_unread_table_has_no_records() {
        assert_eq!(CONTACTS.records(&Image::new()).count(), 0);
        assert!(CONTACTS.record(&Image::new(), 0).is_none());
    }
}
