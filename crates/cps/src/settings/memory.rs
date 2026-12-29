use std::collections::{BTreeMap, BTreeSet, HashMap};

use sdrmm_wire::cps::{
    ConversionIssue, IssueScope, IssueSeverity, RadioSettingValue, RadioSettingValues,
    RadioSettings,
};

use super::{
    Directory, Field, Presence, Settings, Store, Table,
    codec::{Lists, Names, max_len, save},
};
use crate::{
    Image, Region,
    bits::{get_bit, get_u8, get_u32_be, get_u32_le, is_blank, set_bit, set_u8, set_u32_le},
    catalog::{SlotNames, UniqueNames},
};

const NAME: &str = "name";
const CHAIN_LINK: u32 = 0x10;
const END: u8 = 0xff;

/// What a radio held before a write, by name, so nothing loses track of an entry that moves.
#[derive(Clone, Debug, Default)]
pub struct Snapshot(RadioSettings);

type Rows = HashMap<&'static str, SlotNames>;

/// The names of the rows in every table, by the slot each sits in.
#[derive(Clone, Debug, Default)]
pub struct RowNames(Rows);

impl Table {
    fn is_present(&self, image: &Image, row: u32) -> bool {
        match self.presence {
            Presence::Bits(_) | Presence::ClearBits(_) => {
                self.is_marked(image, row) && !self.is_erased(image, row)
            }
            Presence::Fixed(_) | Presence::ZeroBytes(..) => self.is_marked(image, row),
            Presence::Filled => self.is_filled(image, row),
        }
    }

    /// Whether there is a record to look at.
    fn is_marked(&self, image: &Image, row: u32) -> bool {
        let bit = |addr: u32, set: bool| {
            image
                .get(addr + row / 8, 1)
                .is_some_and(|bits| get_bit(bits, 0, (row % 8) as u8) == set)
        };
        match self.presence {
            Presence::Fixed(_) | Presence::Filled => true,
            Presence::Bits(addr) => bit(addr, true),
            Presence::ClearBits(addr) => bit(addr, false),
            Presence::ZeroBytes(addr, apart) => image.get(addr + row * apart, 1) == Some(&[0]),
        }
    }

    /// The slots of the rows there are, in the order the operator gave them.
    fn rows_held(&self, image: &Image) -> Vec<u32> {
        let mut rows: Vec<u32> = (0..self.count)
            .filter(|row| self.is_present(image, *row))
            .collect();
        if matches!(self.directory, Directory::Sorted) {
            rows.sort_by_key(|row| {
                image
                    .get(self.address(*row), self.stride as usize)
                    .map(|record| get_u32_le(record, 4))
            });
        }
        rows
    }

    fn is_erased(&self, image: &Image, row: u32) -> bool {
        image
            .get(self.address(row), self.stride as usize)
            .is_none_or(|record| record.iter().all(|byte| *byte == END))
    }

    fn is_filled(&self, image: &Image, row: u32) -> bool {
        image
            .get(self.address(row), self.stride as usize)
            .is_some_and(|record| !is_blank(record))
    }

    fn mark(&self, image: &mut Image, row: u32, present: bool) {
        match self.presence {
            Presence::ClearBits(addr) => {
                if let Some(bits) = image.get_mut(addr + row / 8, 1) {
                    set_bit(bits, 0, (row % 8) as u8, !present);
                }
            }
            Presence::Bits(addr) => {
                if let Some(bits) = image.get_mut(addr + row / 8, 1) {
                    set_bit(bits, 0, (row % 8) as u8, present);
                }
            }
            Presence::ZeroBytes(addr, apart) => {
                if let Some(mark) = image.get_mut(addr + row * apart, 1) {
                    set_u8(mark, 0, if present { 0 } else { END });
                }
            }
            Presence::Fixed(_) | Presence::Filled => {}
        }
    }

    /// Flags kept apart from the records do not go with them.
    fn vacate_flags(&self, image: &mut Image, row: u32) {
        for column in self.columns {
            if matches!(column.store, Store::RowBit)
                && let Some(flags) = image.get_mut(column.address(0, row), 1)
            {
                set_bit(flags, 0, (row % 8) as u8, false);
            }
        }
    }

    fn is_fixed(&self) -> bool {
        matches!(self.presence, Presence::Fixed(_))
    }

    fn is_held(&self, image: &Image) -> bool {
        let marks = match self.presence {
            Presence::Bits(addr) | Presence::ClearBits(addr) => (addr, self.count.div_ceil(8)),
            Presence::ZeroBytes(addr, apart) => (addr, (self.count - 1) * apart + 1),
            Presence::Fixed(_) | Presence::Filled => (self.base, self.stride),
        };
        image.get(marks.0, marks.1 as usize).is_some()
            && (0..self.count).all(|row| {
                (self.sparse && !self.is_marked(image, row))
                    || image.get(self.address(row), self.stride as usize).is_some()
            })
    }

    fn name_len(&self) -> usize {
        self.columns
            .iter()
            .find(|column| column.id == NAME)
            .map_or(usize::MAX, |column| max_len(column.store))
    }

    fn values(&self, image: &Image, row: u32, names: &Names) -> RadioSettingValues {
        self.columns
            .iter()
            .filter_map(|column| {
                let record = image.get(self.address(row), self.stride as usize);
                if !record.is_none_or(|record| column.applies(record)) {
                    return None;
                }
                let addr = column.address(self.address(row), row);
                let data = image.get(addr, column.store.span())?;
                Some((column.id.to_owned(), column.decode(data, row, names)?))
            })
            .collect()
    }

    /// The rows there are and the slot of each.
    fn read(
        &self,
        image: &Image,
        names: &Names,
        pointed_at: bool,
    ) -> Option<Vec<(u32, RadioSettingValues)>> {
        if !self.is_held(image) {
            return None;
        }
        let max = self.name_len();
        let mut taken = UniqueNames::default();
        Some(
            self.rows_held(image)
                .into_iter()
                .map(|row| {
                    let mut values = self.values(image, row, names);
                    if let Some(RadioSettingValue::Text(name)) = values.get_mut(NAME)
                        && pointed_at
                    {
                        *name = taken.claim(name, self.label, max);
                    }
                    (row, values)
                })
                .collect(),
        )
    }

    fn directory_bytes(&self, rows: u32) -> Vec<u8> {
        match self.directory {
            Directory::None | Directory::Numbers { .. } | Directory::Sorted => Vec::new(),
            Directory::Order(_) => (0..self.count)
                .map(|row| if row < rows { row as u8 } else { END })
                .collect(),
            Directory::Chain(_) => (0..self.count)
                .flat_map(|row| {
                    let mut link = [if row < rows { 0 } else { END }; CHAIN_LINK as usize];
                    if row < rows {
                        link[2] = if row + 1 < rows { row as u8 + 1 } else { END };
                        link[3] = row as u8;
                    }
                    link
                })
                .collect(),
        }
    }

    fn write_directory(&self, image: &mut Image, slots: &[u32]) {
        let addr = match self.directory {
            Directory::None => return,
            Directory::Order(addr) | Directory::Chain(addr) => addr,
            Directory::Numbers {
                rows: places,
                sorted,
            } => {
                self.write_numbers(image, slots, (places, sorted));
                return;
            }
            Directory::Sorted => {
                self.sort_records(image, slots);
                return;
            }
        };
        let bytes = self.directory_bytes(slots.len() as u32);
        if let Some(held) = image.get_mut(addr, bytes.len()) {
            held.copy_from_slice(&bytes);
        }
    }
}

/// The number of a contact the way the radio looks it up, from the kind and the digits its record
/// starts with.
fn lookup_key(record: &[u8]) -> u32 {
    let digits = [0, get_u8(record, 2), get_u8(record, 3), get_u8(record, 4)];
    get_u32_be(&digits, 0) * 2 + u32::from(get_u8(record, 0) == 1)
}

fn put_pairs(data: &mut [u8], pairs: &[(u32, u32)]) {
    data.fill(END);
    for (entry, (first, second)) in data.as_chunks_mut::<8>().0.iter_mut().zip(pairs) {
        set_u32_le(entry, 0, *first);
        set_u32_le(entry, 4, *second);
    }
}

impl Table {
    fn write_numbers(&self, image: &mut Image, slots: &[u32], (places, sorted): (u32, u32)) {
        if let Some(data) = image.get_mut(places, self.count as usize * 4) {
            data.fill(END);
            for (slot, entry) in slots.iter().zip(data.as_chunks_mut::<4>().0) {
                set_u32_le(entry, 0, *slot);
            }
        }
        let mut keys: Vec<(u32, u32)> = slots
            .iter()
            .filter_map(|slot| {
                let record = image.get(self.address(*slot), self.stride as usize)?;
                Some((lookup_key(record), *slot))
            })
            .collect();
        keys.sort_unstable();
        keys.dedup_by_key(|(key, _)| *key);
        if let Some(data) = image.get_mut(sorted, self.count as usize * 8) {
            put_pairs(data, &keys);
        }
    }

    fn sort_records(&self, image: &mut Image, slots: &[u32]) {
        let Some(data) = image.get_mut(self.base, (self.count * self.stride) as usize) else {
            return;
        };
        let mut pairs: Vec<(u32, u32)> = slots
            .iter()
            .zip(0..)
            .map(|(slot, row)| (get_u32_le(data, (slot * self.stride) as usize), row))
            .collect();
        pairs.sort_unstable();
        put_pairs(data, &pairs);
    }
}

fn slots(rows: &[(u32, RadioSettingValues)]) -> SlotNames {
    let mut slots = SlotNames::default();
    for (row, values) in rows {
        if let Some(RadioSettingValue::Text(name)) = values.get(NAME) {
            slots.remember(*row as usize, name);
        }
    }
    slots
}

#[must_use]
pub fn row_names(settings: &Settings, image: &Image, lists: &Lists) -> RowNames {
    read_tables(settings, image, lists).1
}

type HeldTables = BTreeMap<String, Vec<RadioSettingValues>>;

fn read_tables(settings: &Settings, image: &Image, lists: &Lists) -> (HeldTables, RowNames) {
    let mut rows = Rows::new();
    let mut tables = BTreeMap::new();
    for table in settings.tables() {
        let names = Names { lists, rows: &rows };
        let Some(held) = table.read(image, &names, settings.points_at(table.id)) else {
            continue;
        };
        rows.insert(table.id, slots(&held));
        let held = held.into_iter().map(|(_, values)| values).collect();
        tables.insert(table.id.to_owned(), held);
    }
    (tables, RowNames(rows))
}

#[must_use]
pub fn read(settings: &Settings, image: &Image, lists: &Lists) -> Snapshot {
    let (tables, rows) = read_tables(settings, image, lists);
    let names = Names {
        lists,
        rows: &rows.0,
    };
    let values = settings
        .fields()
        .filter_map(|(base, field)| {
            let data = image.get(base + field.at, field.store.span())?;
            Some((field.id.to_owned(), field.decode(data, 0, &names)?))
        })
        .collect();
    Snapshot(RadioSettings {
        values,
        tables,
        ..RadioSettings::default()
    })
}

impl Snapshot {
    #[must_use]
    pub fn into_settings(self) -> RadioSettings {
        self.0
    }
}

fn refused(label: &str, field: &str, message: &str) -> ConversionIssue {
    ConversionIssue::new(IssueSeverity::Adjusted, IssueScope::Settings, message)
        .item(label)
        .field(field)
}

const LEFT_ALONE: &str = "left as the radio has it, since it does not take this";
const GONE: &str = "points at an entry that is gone";
const UNUSED: &str = "left out, since the rest of the row makes no use of it";
const NOT_READ: &str = "left out, since the radio was never read this far";

/// Writes `wanted` over what the radio `held`. Both are told by name, so what is left alone still
/// follows an entry to its new place.
pub fn write(
    settings: &Settings,
    image: &mut Image,
    lists: &Lists,
    held: &Snapshot,
    wanted: Option<&RadioSettings>,
) -> Vec<ConversionIssue> {
    let mut issues = Vec::new();
    let mut rows = Rows::new();
    let mut unmoved = BTreeSet::new();
    for table in settings.tables() {
        let asked = wanted.and_then(|wanted| wanted.tables.get(table.id));
        let Some(before) = held.0.tables.get(table.id) else {
            if asked.is_some() {
                issues.push(refused(table.label, table.id, NOT_READ));
            }
            continue;
        };
        let after = asked.unwrap_or(before);
        let links = (&mut rows, &mut unmoved);
        write_table(table, image, lists, links, (before, after), &mut issues);
    }
    let names = Names { lists, rows: &rows };
    for (base, field) in settings.fields() {
        let asked = wanted.and_then(|wanted| wanted.values.get(field.id));
        let Some(value) = asked.or_else(|| held.0.values.get(field.id)) else {
            continue;
        };
        let Some(data) = image.get_mut(base + field.at, field.store.span()) else {
            if asked.is_some() {
                issues.push(refused(field.label, field.id, NOT_READ));
            }
            continue;
        };
        if field.encode(data, 0, value, &names).is_none() {
            field.forget_entry(data, 0);
            issues.push(refused(field.label, field.id, field.refusal()));
        }
    }
    issues
}

/// The slot each row of a table goes to.
fn placed(table: &Table, image: &Image, before: usize, after: usize) -> (Vec<u32>, Vec<u32>) {
    let held = table.rows_held(image);
    if before == after {
        return (held.clone(), held);
    }
    (held, (0..after as u32).collect())
}

/// Rows that leave an entry to the radio still have to follow it to its new place.
fn with_links(
    table: &Table,
    after: &[RadioSettingValues],
    before: &[RadioSettingValues],
    origins: &[Option<usize>],
) -> Vec<RadioSettingValues> {
    let mut rows = after.to_vec();
    for (values, from) in rows.iter_mut().zip(origins) {
        let Some(held) = from.and_then(|from| before.get(from)) else {
            continue;
        };
        for column in table.columns {
            let points =
                matches!(column.kind, super::Kind::Entry { .. }) || column.points_into().is_some();
            if points
                && !values.contains_key(column.id)
                && let Some(value) = held.get(column.id)
            {
                values.insert(column.id.to_owned(), value.clone());
            }
        }
    }
    rows
}

/// The row each one was before, told by its name or else by its place.
fn origins(before: &[RadioSettingValues], after: &[RadioSettingValues]) -> Vec<Option<usize>> {
    let same_name = |from: usize, values: &RadioSettingValues| {
        values.contains_key(NAME)
            && before
                .get(from)
                .is_some_and(|held| held.get(NAME) == values.get(NAME))
    };
    let mut left: BTreeSet<usize> = (0..before.len()).collect();
    after
        .iter()
        .enumerate()
        .map(|(index, values)| {
            let named = if left.contains(&index) && same_name(index, values) {
                Some(index)
            } else {
                left.iter().copied().find(|from| same_name(*from, values))
            };
            if let Some(from) = named {
                left.remove(&from);
            }
            named.or_else(|| (before.len() == after.len()).then_some(index))
        })
        .collect()
}

fn write_table(
    table: &'static Table,
    image: &mut Image,
    lists: &Lists,
    (rows, unmoved): (&mut Rows, &mut BTreeSet<&'static str>),
    (before, after): (&[RadioSettingValues], &[RadioSettingValues]),
    issues: &mut Vec<ConversionIssue>,
) {
    let kept = after.len().min(table.count as usize);
    if kept < after.len() {
        issues.push(refused(
            table.label,
            table.id,
            "more rows than the radio holds",
        ));
    }
    let after = &after[..kept];
    let (old, new) = placed(table, image, before.len(), after.len());
    let stride = table.stride as usize;
    let origins = if table.is_fixed() {
        (0..after.len()).map(Some).collect()
    } else {
        origins(before, after)
    };
    let records: Vec<Option<Vec<u8>>> = origins
        .iter()
        .map(|from| {
            Some(
                image
                    .get(table.address(*old.get((*from)?)?), stride)?
                    .to_vec(),
            )
        })
        .collect();
    let names_before = slots(
        &old.iter()
            .copied()
            .zip(before.iter().cloned())
            .collect::<Vec<_>>(),
    );
    let after = with_links(table, after, before, &origins);
    if !table.is_fixed() && before.len() != after.len() {
        for row in old {
            table.vacate_flags(image, row);
            table.mark(image, row, false);
            if let Some(record) = image.get_mut(table.address(row), stride) {
                record.fill(table.vacant);
            }
        }
    }
    let placed_rows: Vec<(u32, RadioSettingValues)> =
        new.iter().copied().zip(after.iter().cloned()).collect();
    let now = slots(&placed_rows);
    if now == names_before {
        unmoved.insert(table.id);
    }
    rows.insert(table.id, now);
    let names = Names { lists, rows };
    for (((row, values), record), origin) in placed_rows.iter().zip(records).zip(origins) {
        let was = origin.and_then(|origin| before.get(origin));
        if !table.is_fixed() {
            image.allocate(table.address(*row), table.stride, END);
            if let Some(data) = image.get_mut(table.address(*row), stride) {
                match &record {
                    Some(record) => data.copy_from_slice(record),
                    None => data.fill(table.fresh),
                }
            }
            table.mark(image, *row, true);
        }
        for column in table.columns {
            let Some(value) = values.get(column.id) else {
                let used = record.as_deref().is_none_or(|old| column.applies(old));
                if !used
                    && image
                        .get(table.address(*row), stride)
                        .is_some_and(|new| column.applies(new))
                    && let Some(data) =
                        image.get_mut(table.address(*row) + column.at, column.store.span())
                {
                    column.forget_entry(data, *row);
                }
                continue;
            };
            let same = was.and_then(|was| was.get(column.id)) == Some(value);
            if same && (column.id == NAME || column.lists_from(unmoved)) {
                continue;
            }
            let record = image.get(table.address(*row), stride);
            if !record.is_none_or(|record| column.applies(record)) {
                if was.and_then(|was| was.get(column.id)) != Some(value) {
                    issues.push(refused(table.label, column.id, UNUSED));
                }
                continue;
            }
            let addr = column.address(table.address(*row), *row);
            let Some(data) = image.get_mut(addr, column.store.span()) else {
                issues.push(refused(table.label, column.id, NOT_READ));
                continue;
            };
            if column.encode(data, *row, value, &names).is_none() {
                column.forget_entry(data, *row);
                issues.push(refused(table.label, column.id, column.refusal()));
            }
        }
    }
    let by_content = matches!(
        table.directory,
        Directory::Numbers { .. } | Directory::Sorted
    );
    if before.len() != after.len() || (by_content && before != after) {
        table.write_directory(image, &new);
    }
}

impl Field {
    /// Names rows of a table that kept its places, so its members still mean the same. They may
    /// include places without a row, which have no name to write them by.
    fn lists_from(&self, unmoved: &BTreeSet<&'static str>) -> bool {
        matches!(self.kind, super::Kind::Rows(table) if unmoved.contains(table))
    }

    fn refusal(&self) -> &'static str {
        match self.kind {
            super::Kind::Entry { .. } | super::Kind::Row { .. } => GONE,
            _ => LEFT_ALONE,
        }
    }

    /// A number that points at an entry which is gone would now mean another one.
    fn forget_entry(&self, data: &mut [u8], row: u32) {
        let safe = match self.kind {
            super::Kind::Entry { others, first, .. } => {
                others.first().map_or(first, |(none, _)| *none)
            }
            super::Kind::Row { none, .. } => none,
            _ => return,
        };
        save(self.store, data, row, safe);
    }
}

/// What the settings of single channels or contacts are read and written with. The rows they point
/// at go by name, so a pointer nobody asks to change still follows its row.
#[derive(Clone, Copy)]
pub struct Extras<'a> {
    pub fields: &'static [Field],
    pub lists: &'a Lists,
    pub before: &'a RowNames,
    pub after: &'a RowNames,
}

#[must_use]
pub fn read_extras(
    fields: &[Field],
    record: &[u8],
    lists: &Lists,
    rows: &RowNames,
) -> RadioSettingValues {
    let names = Names {
        lists,
        rows: &rows.0,
    };
    fields
        .iter()
        .filter_map(|field| {
            let data = record.get(field.at as usize..field.at as usize + field.store.span())?;
            Some((field.id.to_owned(), field.decode(data, 0, &names)?))
        })
        .collect()
}

/// Puts what is `wanted` of the entry `name` into its record.
pub fn put_extras(
    extras: &Extras,
    record: &mut [u8],
    (scope, name): (IssueScope, &str),
    wanted: Option<&RadioSettingValues>,
) -> Vec<ConversionIssue> {
    let before = Names {
        lists: extras.lists,
        rows: &extras.before.0,
    };
    let after = Names {
        lists: extras.lists,
        rows: &extras.after.0,
    };
    let mut issues = Vec::new();
    for field in extras.fields {
        let at = field.at as usize;
        let Some(data) = record.get_mut(at..at + field.store.span()) else {
            continue;
        };
        let asked = wanted.and_then(|values| values.get(field.id)).cloned();
        let held = || {
            field.points_into()?;
            field.decode(data, 0, &before)
        };
        let Some(value) = asked.or_else(held) else {
            continue;
        };
        if field.encode(data, 0, &value, &after).is_none() {
            field.forget_entry(data, 0);
            issues.push(
                ConversionIssue::new(IssueSeverity::Adjusted, scope, field.refusal())
                    .item(name)
                    .field(field.id),
            );
        }
    }
    issues
}

/// How far to read the tables that are read only as far as there are rows.
#[must_use]
pub fn listed(settings: &Settings, image: &Image) -> Vec<Region> {
    settings
        .tables()
        .filter(|table| table.sparse)
        .flat_map(|table| {
            let (per_bank, _) = table.banks;
            (0..table.count)
                .step_by(per_bank as usize)
                .filter_map(move |first| {
                    let end = (first + per_bank).min(table.count);
                    let last = (first..end).rfind(|row| table.is_marked(image, *row))?;
                    let len = (last - first + 1) * table.stride;
                    Some(Region::fixed(table.label, table.address(first), len))
                })
        })
        .collect()
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
