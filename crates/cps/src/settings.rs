//! Settings of a radio described as data: where each one lives, how it is stored and what it takes.

mod codec;
mod memory;
mod schema;

pub use codec::Lists;
pub use memory::{
    Extras, RowNames, Snapshot, listed, put_extras, read, read_extras, row_names, write,
};
pub use schema::{Links, drop_personal, rename, schema};

use sdrmm_wire::cps::RadioSettingList;

/// Counts stored from `first` to `last` that stand for `base + stored * step`.
#[derive(Clone, Copy, Debug)]
pub struct Scale {
    pub first: i64,
    pub last: i64,
    pub base: i64,
    pub step: i64,
    pub decimals: u8,
    pub unit: &'static str,
}

impl Scale {
    #[must_use]
    pub const fn new(first: i64, last: i64, unit: &'static str) -> Self {
        Self {
            first,
            last,
            base: 0,
            step: 1,
            decimals: 0,
            unit,
        }
    }

    #[must_use]
    pub const fn times(mut self, step: i64) -> Self {
        self.step = step;
        self
    }

    #[must_use]
    pub const fn from(mut self, base: i64) -> Self {
        self.base = base;
        self
    }

    #[must_use]
    pub const fn decimals(mut self, decimals: u8) -> Self {
        self.decimals = decimals;
        self
    }

    const fn shown(self, stored: i64) -> i64 {
        self.base + stored * self.step
    }
}

type Options = &'static [(i64, &'static str)];

#[derive(Clone, Copy, Debug)]
pub enum Kind {
    /// Stored as the place in the list.
    List(&'static [&'static str]),
    Pick(Options),
    /// A choice of the options and then every step of the scale.
    Steps(Options, Scale),
    Number(Scale),
    Level(i64, i64),
    /// Stored in units of that many hertz, and as `none` when there is none.
    Frequency {
        unit: i64,
        none: i64,
    },
    /// Only these characters, or any when empty.
    Text(&'static str),
    /// Stored as the place in the list counted from `first`.
    Entry {
        list: RadioSettingList,
        first: i64,
        others: Options,
    },
    /// Places in another table.
    Rows(&'static str),
    /// One place in another table, or `none`.
    Row {
        table: &'static str,
        none: i64,
    },
    Ctcss,
    Dcs,
    /// The kind of tone in the top digit of a word, CTCSS or DCS either way round, then the tone.
    Tone,
}

/// Text of one symbol per byte or nibble, each its place in the alphabet.
#[derive(Clone, Copy, Debug)]
pub struct Symbols {
    pub alphabet: &'static str,
    pub text_at: usize,
    pub max_len: usize,
    pub packed: bool,
    pub empty: u8,
    pub count_at: Option<usize>,
}

impl Symbols {
    const fn bytes(self) -> usize {
        if self.packed {
            self.max_len.div_ceil(2)
        } else {
            self.max_len
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Store {
    Byte,
    Bits {
        bit: u8,
        width: u8,
    },
    /// One bit per row, counted from the address of the first.
    RowBit,
    Word,
    /// A word that goes below zero.
    Signed,
    Long,
    BcdBig,
    BcdLittle,
    /// Six digits in three bytes.
    BcdShort,
    /// Eight digits above a flag in the lowest bit.
    BcdAboveFlag,
    Utf16 {
        units: usize,
    },
    /// A digit or letter per byte, filled up with `end`.
    Latin {
        len: usize,
        end: u8,
    },
    /// ASCII filled up with spaces, on its left when `right`.
    Padded {
        len: usize,
        right: bool,
    },
    Symbols(Symbols),
    /// Text in GBK, filled up with `end`.
    Gbk {
        len: usize,
        end: u8,
    },
    /// Letters as they are, filled up with 0xff, then how many there are.
    Counted {
        len: usize,
    },
    Slots {
        width: usize,
        count: usize,
    },
}

impl Store {
    const fn span(self) -> usize {
        match self {
            Self::Byte | Self::Bits { .. } | Self::RowBit => 1,
            Self::Word | Self::Signed => 2,
            Self::BcdShort => 3,
            Self::Long | Self::BcdBig | Self::BcdLittle | Self::BcdAboveFlag => 4,
            Self::Utf16 { units } => units * 2,
            Self::Latin { len, .. } | Self::Gbk { len, .. } | Self::Padded { len, .. } => len,
            Self::Symbols(symbols) => {
                let end = symbols.text_at + symbols.bytes();
                match symbols.count_at {
                    Some(at) if at >= end => at + 1,
                    _ => end,
                }
            }
            Self::Counted { len } => len + 1,
            Self::Slots { width, count } => width * count,
        }
    }
}

/// Where a column that is not part of the record keeps its values.
#[derive(Clone, Copy, Debug)]
struct Aside {
    first: Option<u32>,
    stride: u32,
}

/// Tens of hertz, the unit most radios count in.
pub const TENS_OF_HERTZ: Kind = Kind::Frequency { unit: 10, none: 0 };

#[derive(Clone, Copy, Debug)]
pub struct Field {
    pub id: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    pub at: u32,
    pub kind: Kind,
    pub store: Store,
    pub personal: bool,
    aside: Option<Aside>,
    only_for: Option<(usize, &'static [u8])>,
}

impl Field {
    #[must_use]
    pub const fn new(id: &'static str, label: &'static str, at: u32, kind: Kind) -> Self {
        Self {
            id,
            label,
            help: "",
            at,
            kind,
            store: Store::Byte,
            personal: false,
            aside: None,
            only_for: None,
        }
    }

    #[must_use]
    pub const fn on_off(id: &'static str, label: &'static str, at: u32) -> Self {
        Self::new(id, label, at, Kind::List(&["Off", "On"]))
    }

    #[must_use]
    pub const fn flag(id: &'static str, label: &'static str, at: u32, bit: u8) -> Self {
        Self::on_off(id, label, at).bits(bit, 1)
    }

    #[must_use]
    pub const fn store(mut self, store: Store) -> Self {
        self.store = store;
        self
    }

    #[must_use]
    pub const fn bits(self, bit: u8, width: u8) -> Self {
        self.store(Store::Bits { bit, width })
    }

    #[must_use]
    pub const fn help(mut self, help: &'static str) -> Self {
        self.help = help;
        self
    }

    #[must_use]
    pub const fn personal(mut self) -> Self {
        self.personal = true;
        self
    }

    /// Means this only while the byte at `at` of the record is one of `values`.
    #[must_use]
    pub const fn only_for(mut self, at: usize, values: &'static [u8]) -> Self {
        self.only_for = Some((at, values));
        self
    }

    fn applies(&self, record: &[u8]) -> bool {
        self.only_for
            .is_none_or(|(at, values)| record.get(at).is_some_and(|byte| values.contains(byte)))
    }

    /// Kept outside the record, `stride` bytes from row to row. `at` is then an address.
    #[must_use]
    pub const fn aside(mut self, stride: u32) -> Self {
        self.aside = Some(Aside {
            first: None,
            stride,
        });
        self
    }

    /// Like [`Field::aside`], with the first row somewhere else and the second at `at`.
    #[must_use]
    pub const fn aside_after(mut self, first: u32, stride: u32) -> Self {
        self.aside = Some(Aside {
            first: Some(first),
            stride,
        });
        self
    }

    fn points_into(&self) -> Option<&'static str> {
        match self.kind {
            Kind::Rows(table) | Kind::Row { table, .. } => Some(table),
            _ => None,
        }
    }

    fn address(&self, record: u32, row: u32) -> u32 {
        match self.aside {
            None => record + self.at,
            Some(_) if matches!(self.store, Store::RowBit) => self.at + row / 8,
            Some(Aside {
                first: Some(first), ..
            }) if row == 0 => first,
            Some(Aside {
                first: Some(_),
                stride,
            }) => self.at + (row - 1) * stride,
            Some(Aside {
                first: None,
                stride,
            }) => self.at + row * stride,
        }
    }
}

/// How a radio tells which rows it has.
#[derive(Clone, Copy, Debug)]
pub enum Presence {
    /// All of them, under these names.
    Fixed(Labels),
    Bits(u32),
    /// A clear bit for every row there is.
    ClearBits(u32),
    /// A zero byte for every row there is, that many bytes apart.
    ZeroBytes(u32, u32),
    /// The record itself holds something.
    Filled,
}

#[derive(Clone, Copy, Debug)]
pub enum Labels {
    Numbered(&'static str, u32),
    Names(&'static [&'static str]),
}

impl Labels {
    fn all(self, count: u32) -> Vec<String> {
        match self {
            Self::Numbered(prefix, first) => (first..first + count)
                .map(|number| format!("{prefix}{number}"))
                .collect(),
            Self::Names(names) => names.iter().map(|name| (*name).to_owned()).collect(),
        }
    }
}

/// A list the radio finds the rows by, besides the presence marks.
#[derive(Clone, Copy, Debug)]
pub enum Directory {
    None,
    /// The numbers of the rows, a byte each.
    Order(u32),
    /// A chain of 16 bytes per row, each naming the next.
    Chain(u32),
    /// Where the rows are, then the sorted numbers in them with the row of each.
    Numbers {
        rows: u32,
        sorted: u32,
    },
    /// The records themselves, sorted by their first four bytes, with the row of each in the next four.
    Sorted,
}

#[derive(Clone, Copy, Debug)]
pub struct Table {
    pub id: &'static str,
    pub label: &'static str,
    pub base: u32,
    pub stride: u32,
    pub count: u32,
    /// Rows per bank, and the bytes from bank to bank.
    pub banks: (u32, u32),
    pub presence: Presence,
    pub directory: Directory,
    pub fresh: u8,
    pub vacant: u8,
    pub columns: &'static [Field],
    pub personal: bool,
    /// Read only as far as there are rows.
    pub sparse: bool,
}

impl Table {
    #[must_use]
    pub const fn new(
        id: &'static str,
        label: &'static str,
        (base, stride, count): (u32, u32, u32),
        presence: Presence,
        columns: &'static [Field],
    ) -> Self {
        Self {
            id,
            label,
            base,
            stride,
            count,
            banks: (count, 0),
            presence,
            directory: Directory::None,
            fresh: 0,
            vacant: 0xff,
            columns,
            personal: false,
            sparse: false,
        }
    }

    #[must_use]
    pub const fn banks(mut self, rows: u32, apart: u32) -> Self {
        self.banks = (rows, apart);
        self
    }

    #[must_use]
    pub const fn directory(mut self, directory: Directory) -> Self {
        self.directory = directory;
        self
    }

    #[must_use]
    pub const fn vacant(mut self, vacant: u8) -> Self {
        self.vacant = vacant;
        self
    }

    #[must_use]
    pub const fn fresh(mut self, fresh: u8) -> Self {
        self.fresh = fresh;
        self
    }

    #[must_use]
    pub const fn personal(mut self) -> Self {
        self.personal = true;
        self
    }

    #[must_use]
    pub const fn sparse(mut self) -> Self {
        self.sparse = true;
        self
    }

    const fn address(&self, row: u32) -> u32 {
        let (rows, apart) = self.banks;
        self.base + (row / rows) * apart + (row % rows) * self.stride
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Section {
    pub id: &'static str,
    pub label: &'static str,
    /// What the places of the fields count from.
    pub base: u32,
    pub fields: &'static [Field],
    pub tables: &'static [Table],
}

/// A table comes after the ones its rows point into.
#[derive(Clone, Copy, Debug)]
pub struct Settings {
    pub sections: &'static [Section],
    pub channel: &'static [Field],
    pub contact: &'static [Field],
}

impl Settings {
    fn fields(&self) -> impl Iterator<Item = (u32, &'static Field)> {
        self.sections
            .iter()
            .flat_map(|section| section.fields.iter().map(|field| (section.base, field)))
    }

    fn tables(&self) -> impl Iterator<Item = &'static Table> {
        self.sections.iter().flat_map(|section| section.tables)
    }

    /// Whether another table names the rows of this one, which then need names of their own.
    fn points_at(&self, table: &str) -> bool {
        self.tables()
            .flat_map(|other| other.columns)
            .chain(self.channel)
            .any(|column| column.points_into() == Some(table))
    }
}
