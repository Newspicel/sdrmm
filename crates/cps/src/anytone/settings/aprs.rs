use sdrmm_wire::cps::RadioSettingList;

use crate::settings::{Field, Kind, Labels, Presence, Scale, Section, Store, TENS_OF_HERTZ, Table};

const APRS: u32 = 0x0350_1000;
const SSID: Kind = Kind::Number(Scale::new(0, 15, ""));
const REPORT_CHANNEL: Kind = Kind::Entry {
    list: RadioSettingList::Channels,
    first: 0,
    others: &[
        (0x0fa2, "Current channel"),
        (0x0fa0, "VFO A"),
        (0x0fa1, "VFO B"),
        (0xffff, "None"),
    ],
};

pub const APRS_SETTINGS: Section = Section {
    id: "aprs",
    label: "APRS",
    base: APRS,
    fields: &[
        Field::new("aprs_call", "Callsign", 0x1d, Kind::Text(""))
            .store(Store::Latin { len: 6, end: 0 })
            .personal(),
        Field::new("aprs_ssid", "SSID", 0x23, SSID).personal(),
        Field::new("aprs_to", "To", 0x16, Kind::Text("")).store(Store::Latin { len: 6, end: 0 }),
        Field::new("aprs_to_ssid", "To SSID", 0x1c, SSID),
        Field::new("aprs_path", "Path", 0x24, Kind::Text(""))
            .store(Store::Latin { len: 20, end: 0 }),
        Field::new("aprs_symbol_table", "Symbol table", 0x39, Kind::Text(""))
            .store(Store::Latin { len: 1, end: 0 }),
        Field::new("aprs_symbol", "Symbol", 0x3a, Kind::Text(""))
            .store(Store::Latin { len: 1, end: 0 }),
        Field::new("aprs_text", "Text", 0x200, Kind::Text("")).store(Store::Utf16 { units: 48 }),
        Field::new(
            "aprs_manual",
            "Manual interval",
            0x0a,
            Kind::Number(Scale::new(0, 255, "s")),
        ),
        Field::new(
            "aprs_auto",
            "Send every",
            0x0b,
            Kind::Steps(&[(0, "Off")], Scale::new(1, 255, "s").times(15).from(45)),
        ),
        Field::on_off("aprs_fixed", "Fixed position", 0x0d),
        Field::new(
            "aprs_altitude",
            "Altitude",
            0xa6,
            Kind::Number(Scale::new(0, 65535, "")),
        )
        .store(Store::Word),
        Field::new(
            "aprs_tx_delay",
            "TX delay",
            0x05,
            Kind::Number(Scale::new(0, 255, "ms").times(20)),
        ),
        Field::new(
            "aprs_prewave",
            "Prewave",
            0x3c,
            Kind::Number(Scale::new(0, 255, "ms").times(10)),
        ),
        Field::new(
            "aprs_power",
            "TX power",
            0x3b,
            Kind::List(&["Low", "Mid", "High", "Turbo"]),
        ),
        Field::on_off("aprs_tone", "TX tone", 0x0c),
        Field::new(
            "aprs_mode",
            "TX mode",
            0xaa,
            Kind::Number(Scale::new(0, 3, "")),
        ),
        Field::new(
            "aprs_subtone",
            "Subtone",
            0x06,
            Kind::List(&["Off", "CTCSS", "DCS"]),
        ),
        Field::new("aprs_ctcss", "CTCSS", 0x07, Kind::Ctcss),
        Field::new("aprs_dcs", "DCS", 0x08, Kind::Dcs).store(Store::Word),
        Field::on_off("aprs_roaming", "Roaming", 0x78),
        Field::new(
            "aprs_activation",
            "Repeater activation",
            0x81,
            Kind::Number(Scale::new(0, 9, "ms").times(100).from(100)),
        ),
        Field::new(
            "aprs_display_time",
            "Show for",
            0x82,
            Kind::Number(Scale::new(0, 12, "s").from(3)),
        ),
        Field::on_off("aprs_pass_all", "Take bad checksums", 0xab),
    ],
    tables: &[FREQUENCIES, POSITIONS, REPORTS, FILTERS],
};

const FREQUENCY_COLUMNS: &[Field] =
    &[
        Field::new("frequency", "Frequency", APRS + 0xac, TENS_OF_HERTZ)
            .store(Store::BcdBig)
            .aside_after(APRS + 0x01, 4),
    ];

pub const FREQUENCIES: Table = Table::new(
    "aprs_frequencies",
    "APRS frequencies",
    (APRS, 1, 8),
    Presence::Fixed(Labels::Numbered("", 1)),
    FREQUENCY_COLUMNS,
);

const POSITION_COLUMNS: &[Field] = &[
    Field::new("name", "Name", 0x0350_2400, Kind::Text(""))
        .store(Store::Utf16 { units: 16 })
        .aside(0x22),
    Field::new(
        "lat_degrees",
        "Lat. °",
        APRS + 0x0cd,
        Kind::Number(Scale::new(0, 90, "")),
    )
    .aside_after(APRS + 0x00e, 1),
    Field::new(
        "lat_minutes",
        "Lat. min",
        APRS + 0x0d4,
        Kind::Number(Scale::new(0, 59, "")),
    )
    .aside_after(APRS + 0x00f, 1),
    Field::new(
        "lat_hundredths",
        "Lat. min/100",
        APRS + 0x0db,
        Kind::Number(Scale::new(0, 99, "")),
    )
    .aside_after(APRS + 0x010, 1),
    Field::new("lat_side", "N/S", APRS + 0x0e2, Kind::List(&["N", "S"]))
        .aside_after(APRS + 0x011, 1),
    Field::new(
        "lon_degrees",
        "Lon. °",
        APRS + 0x0e9,
        Kind::Number(Scale::new(0, 180, "")),
    )
    .aside_after(APRS + 0x012, 1),
    Field::new(
        "lon_minutes",
        "Lon. min",
        APRS + 0x0f0,
        Kind::Number(Scale::new(0, 59, "")),
    )
    .aside_after(APRS + 0x013, 1),
    Field::new(
        "lon_hundredths",
        "Lon. min/100",
        APRS + 0x0f7,
        Kind::Number(Scale::new(0, 99, "")),
    )
    .aside_after(APRS + 0x014, 1),
    Field::new("lon_side", "E/W", APRS + 0x0fe, Kind::List(&["E", "W"]))
        .aside_after(APRS + 0x015, 1),
];

pub const POSITIONS: Table = Table::new(
    "aprs_positions",
    "Fixed positions",
    (APRS, 1, 8),
    Presence::Fixed(Labels::Numbered("", 1)),
    POSITION_COLUMNS,
)
.personal();

const REPORT_COLUMNS: &[Field] = &[
    Field::new("channel", "Channel", APRS + 0x40, REPORT_CHANNEL)
        .store(Store::Word)
        .aside(2),
    Field::new(
        "talkgroup",
        "DMR ID",
        APRS + 0x50,
        Kind::Number(Scale::new(0, 16777215, "")),
    )
    .store(Store::BcdBig)
    .aside(4),
    Field::new(
        "call",
        "Call",
        APRS + 0x70,
        Kind::List(&["Private", "Group", "All"]),
    )
    .aside(1),
    Field::new(
        "slot",
        "Slot",
        APRS + 0x79,
        Kind::List(&["Channel", "1", "2"]),
    )
    .aside(1),
];

pub const REPORTS: Table = Table::new(
    "aprs_reports",
    "DMR reports",
    (APRS, 1, 8),
    Presence::Fixed(Labels::Numbered("", 1)),
    REPORT_COLUMNS,
);

const FILTER_COLUMNS: &[Field] = &[
    Field::on_off("enabled", "On", 0x00),
    Field::new("call", "Callsign", 0x01, Kind::Text("")).store(Store::Latin { len: 6, end: 0 }),
    Field::new(
        "ssid",
        "SSID",
        0x07,
        Kind::Steps(&[(16, "Any")], Scale::new(0, 15, "")),
    ),
];

pub const FILTERS: Table = Table::new(
    "aprs_filters",
    "Receive filter",
    (APRS + 0x300, 8, 32),
    Presence::Fixed(Labels::Numbered("", 1)),
    FILTER_COLUMNS,
);
