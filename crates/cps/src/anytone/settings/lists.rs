use sdrmm_wire::cps::RadioSettingList;

use super::services::QDC_BOOK;
use crate::settings::{
    Directory, Field, Kind, Labels, Presence, Scale, Section, Store, Symbols, TENS_OF_HERTZ, Table,
};

const AIR: u32 = 0x0388_0000;
const FM: u32 = 0x0340_0000;
const ROAMING: u32 = 0x0208_0000;
const MESSAGES: u32 = 0x0298_0000;
const PHONE_BOOK: u32 = 0x0380_0000;
/// Broadcast stations count in hundreds of hertz.
const STATION: Kind = Kind::Frequency { unit: 100, none: 0 };
const GPS_ZONE: Kind = Kind::Entry {
    list: RadioSettingList::Zones,
    first: 0,
    others: &[(255, "None")],
};

const STATION_COLUMNS: &[Field] = &[
    Field::new("name", "Name", 0x04, Kind::Text("")).store(Store::Utf16 { units: 16 }),
    Field::new("frequency", "Frequency", 0x00, STATION).store(Store::BcdBig),
    Field::on_off("scan", "Scan", FM + 0x2050)
        .store(Store::RowBit)
        .aside(0),
];

pub const STATIONS: Table = Table::new(
    "fm_stations",
    "FM stations",
    (FM, 0x40, 100),
    Presence::Bits(FM + 0x2040),
    STATION_COLUMNS,
);

const AIR_CHANNEL_COLUMNS: &[Field] = &[
    Field::new("name", "Name", 0x04, Kind::Text("")).store(Store::Utf16 { units: 16 }),
    Field::new("frequency", "Frequency", 0x00, TENS_OF_HERTZ).store(Store::BcdBig),
];

pub const AIR_CHANNELS: Table = Table::new(
    "air_channels",
    "Airband channels",
    (AIR, 0x40, 256),
    Presence::Bits(AIR + 0x4200),
    AIR_CHANNEL_COLUMNS,
);

const AIR_ZONE_COLUMNS: &[Field] = &[
    Field::new("name", "Name", 0x00, Kind::Text("")).store(Store::Utf16 { units: 16 }),
    Field::new("channels", "Channels", 0x22, Kind::Rows("air_channels")).store(Store::Slots {
        width: 2,
        count: 32,
    }),
    Field::new(
        "selected",
        "Selected",
        AIR + 0x4600,
        Kind::Number(Scale::new(0, 31, "").from(1)),
    )
    .store(Store::Word)
    .aside(2),
];

pub const AIR_ZONES: Table = Table::new(
    "air_zones",
    "Airband zones",
    (AIR + 0x8000, 0x80, 16),
    Presence::Bits(AIR + 0x4400),
    AIR_ZONE_COLUMNS,
);

const ROAMING_CHANNEL_COLUMNS: &[Field] = &[
    Field::new("name", "Name", 0x0a, Kind::Text("")).store(Store::Utf16 { units: 16 }),
    Field::new("rx", "RX frequency", 0x00, TENS_OF_HERTZ).store(Store::BcdBig),
    Field::new("tx", "TX frequency", 0x04, TENS_OF_HERTZ).store(Store::BcdBig),
    Field::new(
        "color_code",
        "Color code",
        0x08,
        Kind::Steps(&[(16, "Any")], Scale::new(0, 15, "")),
    ),
    Field::new("slot", "Slot", 0x09, Kind::List(&["1", "2", "Any"])),
];

pub const ROAMING_CHANNELS: Table = Table::new(
    "roaming_channels",
    "Roaming channels",
    (ROAMING, 0x40, 250),
    Presence::Bits(ROAMING + 0x4000),
    ROAMING_CHANNEL_COLUMNS,
);

const ROAMING_ZONE_COLUMNS: &[Field] = &[
    Field::new("name", "Name", 0x40, Kind::Text("")).store(Store::Utf16 { units: 16 }),
    Field::new("channels", "Channels", 0x00, Kind::Rows("roaming_channels")).store(Store::Slots {
        width: 1,
        count: 64,
    }),
];

pub const ROAMING_ZONES: Table = Table::new(
    "roaming_zones",
    "Roaming zones",
    (ROAMING + 0x5000, 0x80, 64),
    Presence::Bits(ROAMING + 0x4080),
    ROAMING_ZONE_COLUMNS,
);

const OFFSET_COLUMNS: &[Field] =
    &[Field::new("offset", "Offset", 0x00, TENS_OF_HERTZ).store(Store::Long)];

pub const OFFSETS: Table = Table::new(
    "repeater_offsets",
    "Repeater offsets",
    (0x0348_3200, 4, 128),
    Presence::Filled,
    OFFSET_COLUMNS,
)
.vacant(0);

const GPS_ZONE_COLUMNS: &[Field] = &[
    Field::on_off("enabled", "On", 0x00),
    Field::new("zone", "Zone", 0x01, GPS_ZONE),
    Field::new(
        "lat_degrees",
        "Lat. °",
        0x02,
        Kind::Number(Scale::new(0, 90, "")),
    ),
    Field::new(
        "lat_minutes",
        "Lat. min",
        0x03,
        Kind::Number(Scale::new(0, 59, "")),
    ),
    Field::new(
        "lat_hundredths",
        "Lat. min/100",
        0x04,
        Kind::Number(Scale::new(0, 99, "")),
    ),
    Field::new("lat_side", "N/S", 0x05, Kind::List(&["N", "S"])),
    Field::new(
        "lon_degrees",
        "Lon. °",
        0x06,
        Kind::Number(Scale::new(0, 180, "")),
    ),
    Field::new(
        "lon_minutes",
        "Lon. min",
        0x07,
        Kind::Number(Scale::new(0, 59, "")),
    ),
    Field::new(
        "lon_hundredths",
        "Lon. min/100",
        0x08,
        Kind::Number(Scale::new(0, 99, "")),
    ),
    Field::new("lon_side", "E/W", 0x09, Kind::List(&["E", "W"])),
    Field::new(
        "radius",
        "Radius",
        0x0c,
        Kind::Number(Scale::new(0, 1000000, "m")),
    )
    .store(Store::Long),
];

pub const GPS_ZONES: Table = Table::new(
    "gps_zones",
    "Zones by position",
    (0x0350_2000, 0x10, 32),
    Presence::Fixed(Labels::Names(&[
        "1", "17", "2", "18", "3", "19", "4", "20", "5", "21", "6", "22", "7", "23", "8", "24",
        "9", "25", "10", "26", "11", "27", "12", "28", "13", "29", "14", "30", "15", "31", "16",
        "32",
    ])),
    GPS_ZONE_COLUMNS,
);

const MESSAGE_COLUMNS: &[Field] =
    &[Field::new("text", "Text", 0x00, Kind::Text("")).store(Store::Utf16 { units: 200 })];

pub const QUICK_MESSAGES: Table = Table::new(
    "messages",
    "Quick messages",
    (0x0318_0000, 0x200, 100),
    Presence::ZeroBytes(MESSAGES + 0x800, 1),
    MESSAGE_COLUMNS,
)
.banks(20, 0x0008_0000)
.directory(Directory::Chain(MESSAGES));

const STATUS_COLUMNS: &[Field] =
    &[Field::new("text", "Text", 0x00, Kind::Text("")).store(Store::Utf16 { units: 16 })];

pub const STATUS_MESSAGES: Table = Table::new(
    "status_messages",
    "Status messages",
    (0x0370_0100, 0x40, 32),
    Presence::Bits(0x0370_1500),
    STATUS_COLUMNS,
);

const PHONE_COLUMNS: &[Field] = &[
    Field::new("name", "Name", 0x08, Kind::Text("")).store(Store::Utf16 { units: 15 }),
    Field::new("number", "Number", 0x00, Kind::Text("0123456789")).store(Store::Symbols(Symbols {
        alphabet: "0123456789",
        text_at: 0,
        max_len: 10,
        packed: true,
        empty: 0,
        count_at: Some(7),
    })),
];

pub const PHONE_NUMBERS: Table = Table::new(
    "phone_book",
    "Analogue contacts",
    (PHONE_BOOK + 0x1000, 0x40, 128),
    Presence::ZeroBytes(PHONE_BOOK + 0x100, 1),
    PHONE_COLUMNS,
)
.directory(Directory::Order(PHONE_BOOK));

pub const RADIO: Section = Section {
    id: "radio",
    label: "Broadcast and airband",
    base: 0,
    fields: &[],
    tables: &[STATIONS, AIR_CHANNELS, AIR_ZONES],
};

pub const TEXTS: Section = Section {
    id: "messages",
    label: "Messages and contacts",
    base: 0,
    fields: &[],
    tables: &[QUICK_MESSAGES, STATUS_MESSAGES, PHONE_NUMBERS, QDC_BOOK],
};

/// What a contact has besides its number, for the caller display.
pub const CONTACT: &[Field] = &[
    Field::new("callsign", "Callsign", 0x6c, Kind::Text("")).store(Store::Utf16 { units: 8 }),
    Field::new("city", "City", 0x4c, Kind::Text("")).store(Store::Utf16 { units: 15 }),
    Field::new("state", "State", 0x84, Kind::Text("")).store(Store::Utf16 { units: 16 }),
    Field::new("country", "Country", 0xa6, Kind::Text("")).store(Store::Utf16 { units: 16 }),
    Field::new("remarks", "Remarks", 0x2a, Kind::Text("")).store(Store::Utf16 { units: 16 }),
];
