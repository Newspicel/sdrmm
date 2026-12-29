use std::collections::HashMap;

use sdrmm_wire::cps::{RadioSettingList, RadioSettingValue};

use super::{Field, Kind, Store, Symbols};
use crate::{
    bits::{
        get_bcd8_be, get_bcd8_le, get_bit, get_bits, get_u8, get_u16_le, get_u32_le, read_ascii,
        read_utf16, set_bcd8_be, set_bcd8_le, set_bit, set_bits, set_u8, set_u16_le, set_u32_le,
        write_ascii, write_utf16,
    },
    catalog::{Catalog, SlotNames},
    letters::{read_gbk, write_gbk},
    tones::{CTCSS_DECIHERTZ, DCS_CODES, dcs_from_binary},
};

/// What a tone word says, or nothing when it is no tone.
pub(super) fn tone_label(stored: i64) -> Option<String> {
    let code = u16::try_from(stored & 0x0fff).ok()?;
    match stored >> 12 {
        0 => (code == 0).then(|| "None".to_owned()),
        1 => CTCSS_DECIHERTZ
            .contains(&code)
            .then(|| format!("{}.{} Hz", code / 10, code % 10)),
        2 if code < INVERTED => dcs_label(code.into()),
        3 if code < INVERTED => dcs_label((code + INVERTED).into()),
        _ => None,
    }
}

const ERASED: u8 = 0xff;
const HIGHEST_BCD: i64 = 99_999_999;
const HIGHEST_SHORT_BCD: i64 = 999_999;
const HIGHEST_BCD_ABOVE_FLAG: i64 = 79_999_999;
/// Added to a DCS code that is sent the other way round.
const INVERTED: u16 = 512;

pub(super) fn dcs_label(stored: i64) -> Option<String> {
    let stored = u16::try_from(stored).ok()?;
    let code = dcs_from_binary(stored % INVERTED);
    let side = if stored < INVERTED { 'N' } else { 'I' };
    (stored < 2 * INVERTED && DCS_CODES.contains(&code)).then(|| format!("D{code:03}{side}"))
}

/// The names of the entries a radio points at, by the slot it keeps them in.
#[derive(Clone, Debug, Default)]
pub struct Lists {
    pub channels: SlotNames,
    pub contacts: SlotNames,
    pub zones: SlotNames,
    pub scan_lists: SlotNames,
}

impl Lists {
    #[must_use]
    pub fn of(catalog: &Catalog) -> Self {
        let slots = |names: &crate::catalog::NameList| {
            let mut slots = SlotNames::default();
            for index in 0..names.len() as u32 {
                if let Some(name) = names.name_at(index) {
                    slots.remember(index as usize, name);
                }
            }
            slots
        };
        Self {
            channels: slots(&catalog.channels),
            contacts: slots(&catalog.contacts),
            zones: slots(&catalog.zones),
            scan_lists: slots(&catalog.scan_lists),
        }
    }

    pub(super) fn get(&self, list: RadioSettingList) -> &SlotNames {
        match list {
            RadioSettingList::Channels => &self.channels,
            RadioSettingList::Contacts => &self.contacts,
            RadioSettingList::Zones => &self.zones,
            RadioSettingList::ScanLists => &self.scan_lists,
        }
    }
}

/// What the names in a value stand for.
pub(super) struct Names<'a> {
    pub lists: &'a Lists,
    pub rows: &'a HashMap<&'static str, SlotNames>,
}

fn load(store: Store, data: &[u8], row: u32) -> i64 {
    match store {
        Store::Bits { bit, width } => i64::from(get_bits(data, 0, bit, width)),
        Store::RowBit => i64::from(get_bit(data, 0, (row % 8) as u8)),
        Store::Word => i64::from(get_u16_le(data, 0)),
        Store::Signed => i64::from(get_u16_le(data, 0).cast_signed()),
        Store::Long => i64::from(get_u32_le(data, 0)),
        Store::BcdBig => i64::from(get_bcd8_be(data, 0)),
        Store::BcdLittle => i64::from(get_bcd8_le(data, 0)),
        Store::BcdShort => i64::from(get_bcd8_be(&[0, data[0], data[1], data[2]], 0)),
        Store::BcdAboveFlag => {
            let packed = (get_u32_le(data, 0) >> 1).to_be_bytes();
            i64::from(get_bcd8_be(&packed, 0))
        }
        _ => i64::from(get_u8(data, 0)),
    }
}

pub(super) fn save(store: Store, data: &mut [u8], row: u32, stored: i64) -> Option<()> {
    match store {
        Store::Bits { bit, width } => {
            let value = u8::try_from(stored).ok()?;
            (u32::from(value) < 1 << width).then(|| set_bits(data, 0, bit, width, value))
        }
        Store::RowBit => {
            set_bit(data, 0, (row % 8) as u8, stored != 0);
            Some(())
        }
        Store::Word => u16::try_from(stored)
            .ok()
            .map(|raw| set_u16_le(data, 0, raw)),
        Store::Signed => i16::try_from(stored)
            .ok()
            .map(|raw| set_u16_le(data, 0, raw.cast_unsigned())),
        Store::Long => u32::try_from(stored)
            .ok()
            .map(|raw| set_u32_le(data, 0, raw)),
        Store::BcdBig | Store::BcdLittle => {
            if !(0..=HIGHEST_BCD).contains(&stored) {
                return None;
            }
            let raw = u32::try_from(stored).ok()?;
            match store {
                Store::BcdBig => set_bcd8_be(data, 0, raw),
                _ => set_bcd8_le(data, 0, raw),
            }
            Some(())
        }
        Store::BcdShort => {
            if !(0..=HIGHEST_SHORT_BCD).contains(&stored) {
                return None;
            }
            let mut packed = [0u8; 4];
            set_bcd8_be(&mut packed, 0, u32::try_from(stored).ok()?);
            data[..3].copy_from_slice(&packed[1..]);
            Some(())
        }
        Store::BcdAboveFlag => {
            if !(0..=HIGHEST_BCD_ABOVE_FLAG).contains(&stored) {
                return None;
            }
            let mut packed = [0u8; 4];
            set_bcd8_be(&mut packed, 0, u32::try_from(stored).ok()?);
            let flag = get_u32_le(data, 0) & 1;
            set_u32_le(data, 0, (u32::from_be_bytes(packed) << 1) | flag);
            Some(())
        }
        _ => u8::try_from(stored).ok().map(|raw| set_u8(data, 0, raw)),
    }
}

impl Symbols {
    fn read(self, data: &[u8]) -> String {
        let held = self
            .count_at
            .map_or(self.max_len, |at| usize::from(get_u8(data, at)));
        (0..held.min(self.max_len))
            .map_while(|index| {
                let symbol = if self.packed {
                    let byte = get_u8(data, self.text_at + index / 2);
                    if index % 2 == 0 {
                        byte >> 4
                    } else {
                        byte & 0xf
                    }
                } else {
                    get_u8(data, self.text_at + index)
                };
                self.alphabet.chars().nth(usize::from(symbol))
            })
            .collect()
    }

    fn write(self, data: &mut [u8], text: &str) -> Option<()> {
        let symbols: Vec<u8> = text
            .chars()
            .map(|c| u8::try_from(self.alphabet.chars().position(|known| known == c)?).ok())
            .collect::<Option<_>>()?;
        data.get_mut(self.text_at..self.text_at + self.bytes())?
            .fill(self.empty);
        for (index, symbol) in symbols.iter().enumerate() {
            if self.packed {
                let bit = if index % 2 == 0 { 4 } else { 0 };
                set_bits(data, self.text_at + index / 2, bit, 4, *symbol);
            } else {
                set_u8(data, self.text_at + index, *symbol);
            }
        }
        if let Some(at) = self.count_at {
            set_u8(data, at, symbols.len() as u8);
        }
        Some(())
    }
}

pub(super) fn max_len(store: Store) -> usize {
    match store {
        Store::Utf16 { units } => units,
        Store::Latin { len, .. }
        | Store::Gbk { len, .. }
        | Store::Padded { len, .. }
        | Store::Counted { len } => len,
        Store::Symbols(symbols) => symbols.max_len,
        _ => 0,
    }
}

fn read_text(store: Store, data: &[u8]) -> String {
    match store {
        Store::Utf16 { units } => read_utf16(data, 0, units),
        Store::Latin { len, end } => {
            let used = data.iter().take(len).position(|byte| *byte == ERASED);
            read_ascii(data, 0, used.unwrap_or(len), end)
        }
        Store::Gbk { len, end } => read_gbk(data, 0, len, end),
        Store::Padded { len, .. } => {
            let used = data.iter().take(len).position(|byte| *byte == ERASED);
            read_ascii(data, 0, used.unwrap_or(len), 0)
                .trim()
                .to_owned()
        }
        Store::Symbols(symbols) => symbols.read(data),
        Store::Counted { len } => {
            read_ascii(data, 0, len.min(usize::from(get_u8(data, len))), 0xff)
        }
        _ => String::new(),
    }
}

fn write_text(store: Store, data: &mut [u8], text: &str) -> Option<()> {
    match store {
        Store::Utf16 { units } => {
            data.fill(0);
            write_utf16(data, 0, text, units);
        }
        Store::Latin { len, end } => {
            text.chars().all(|c| u32::from(c) < 0xff).then_some(())?;
            data.fill(end);
            write_ascii(data, 0, text, len, end);
        }
        Store::Gbk { end, .. } => write_gbk(data, text, end)?,
        Store::Padded { len, right } => {
            text.is_ascii().then_some(())?;
            let start = if right { len - text.len() } else { 0 };
            data.fill(b' ');
            data[start..start + text.len()].copy_from_slice(text.as_bytes());
        }
        Store::Symbols(symbols) => symbols.write(data, text)?,
        Store::Counted { len } => {
            data.fill(0xff);
            write_ascii(data, 0, text, len, 0xff);
            set_u8(data, len, text.chars().count() as u8);
        }
        _ => return None,
    }
    Some(())
}

fn read_slots(data: &[u8], width: usize, count: usize) -> impl Iterator<Item = usize> {
    (0..count)
        .map(move |index| match width {
            1 => (usize::from(get_u8(data, index)), 0xff),
            4 => (get_u32_le(data, index * 4) as usize, u32::MAX as usize),
            _ => (usize::from(get_u16_le(data, index * 2)), 0xffff),
        })
        .take_while(|(slot, none)| slot != none)
        .map(|(slot, _)| slot)
}

impl Field {
    /// What `data` holds, or nothing when the radio holds what no setting stands for.
    pub(super) fn decode(&self, data: &[u8], row: u32, names: &Names) -> Option<RadioSettingValue> {
        match (self.kind, self.store) {
            (Kind::Text(characters), store) => {
                let text = read_text(store, data);
                let known = characters.is_empty() || text.chars().all(|c| characters.contains(c));
                return known.then_some(RadioSettingValue::Text(text));
            }
            (Kind::Rows(table), Store::Slots { width, count }) => {
                let rows = names.rows.get(table)?;
                let members = read_slots(data, width, count);
                return Some(RadioSettingValue::Names(
                    members.filter_map(|slot| rows.name(slot)).collect(),
                ));
            }
            _ => {}
        }
        let stored = load(self.store, data, row);
        match self.kind {
            Kind::Row { table, none } => {
                let rows = names.rows.get(table)?;
                let slot = usize::try_from(stored).ok()?;
                let name = rows.name(slot);
                (name.is_some() || stored == none)
                    .then(|| RadioSettingValue::Names(name.into_iter().collect()))
            }
            Kind::Entry {
                list,
                first,
                others,
            } => {
                if others.iter().any(|(value, _)| *value == stored) {
                    return Some(RadioSettingValue::Number(stored));
                }
                let slot = usize::try_from(stored - first).ok()?;
                names
                    .lists
                    .get(list)
                    .name(slot)
                    .map(RadioSettingValue::Text)
            }
            Kind::Number(scale) => self
                .takes(stored)
                .then(|| RadioSettingValue::Number(scale.shown(stored))),
            Kind::Frequency { unit, none } => Some(RadioSettingValue::Number(if stored == none {
                0
            } else {
                stored * unit
            })),
            _ => self
                .takes(stored)
                .then_some(RadioSettingValue::Number(stored)),
        }
    }

    fn takes(&self, stored: i64) -> bool {
        let known = |options: &[(i64, &str)]| options.iter().any(|(value, _)| *value == stored);
        let within = |first: i64, last: i64| (first..=last).contains(&stored);
        match self.kind {
            Kind::List(labels) => within(0, labels.len() as i64 - 1),
            Kind::Pick(options) => known(options),
            Kind::Steps(options, scale) => known(options) || within(scale.first, scale.last),
            Kind::Number(scale) => within(scale.first, scale.last),
            Kind::Level(min, max) => within(min, max),
            Kind::Ctcss => within(0, CTCSS_DECIHERTZ.len() as i64 - 1),
            Kind::Dcs => dcs_label(stored).is_some(),
            Kind::Tone => tone_label(stored).is_some(),
            Kind::Frequency { .. }
            | Kind::Text(_)
            | Kind::Entry { .. }
            | Kind::Rows(_)
            | Kind::Row { .. } => false,
        }
    }

    /// Puts `value` into `data`, or leaves it alone and returns nothing when it cannot stand
    /// there.
    pub(super) fn encode(
        &self,
        data: &mut [u8],
        row: u32,
        value: &RadioSettingValue,
        names: &Names,
    ) -> Option<()> {
        if let (Kind::Rows(table), RadioSettingValue::Names(members)) = (self.kind, value) {
            return self.encode_rows(data, members, names.rows.get(table)?);
        }
        if self.decode(data, row, names).as_ref() == Some(value) {
            return Some(());
        }
        let number = match (self.kind, value) {
            (Kind::Text(characters), RadioSettingValue::Text(text)) => {
                let fits = text.encode_utf16().count() <= max_len(self.store)
                    && text.chars().all(|c| {
                        !c.is_control() && (characters.is_empty() || characters.contains(c))
                    });
                return fits.then(|| write_text(self.store, data, text)).flatten();
            }
            (Kind::Entry { list, first, .. }, RadioSettingValue::Text(name)) => {
                let slot = names.lists.get(list).slot(name)?;
                return save(self.store, data, row, i64::try_from(slot).ok()? + first);
            }
            (Kind::Row { table, none }, RadioSettingValue::Names(members)) => {
                let slot = match members.as_slice() {
                    [] => none,
                    [name] => i64::try_from(names.rows.get(table)?.slot(name)?).ok()?,
                    _ => return None,
                };
                return save(self.store, data, row, slot);
            }
            (_, RadioSettingValue::Number(number)) => *number,
            _ => return None,
        };
        let stored = match self.kind {
            Kind::Entry { others, .. } => others
                .iter()
                .any(|(value, _)| *value == number)
                .then_some(number)?,
            Kind::Number(scale) => {
                let stored = (number - scale.base) / scale.step;
                (scale.shown(stored) == number && self.takes(stored)).then_some(stored)?
            }
            Kind::Frequency { none, .. } if number == 0 => none,
            Kind::Frequency { unit, .. } => {
                (number > 0 && number % unit == 0).then_some(number / unit)?
            }
            _ => self.takes(number).then_some(number)?,
        };
        save(self.store, data, row, stored)
    }

    fn encode_rows(&self, data: &mut [u8], members: &[String], rows: &SlotNames) -> Option<()> {
        let Store::Slots { width, count } = self.store else {
            return None;
        };
        let slots: Vec<usize> = members
            .iter()
            .map(|name| rows.slot(name))
            .collect::<Option<_>>()?;
        if slots.len() > count {
            return None;
        }
        if read_slots(data, width, count).eq(slots.iter().copied()) {
            return Some(());
        }
        data.fill(0xff);
        for (index, slot) in slots.into_iter().enumerate() {
            match width {
                1 => set_u8(data, index, u8::try_from(slot).ok()?),
                4 => set_u32_le(data, index * 4, u32::try_from(slot).ok()?),
                _ => set_u16_le(data, index * 2, u16::try_from(slot).ok()?),
            }
        }
        Some(())
    }
}
