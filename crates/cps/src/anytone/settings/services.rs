use crate::settings::{
    Directory, Field, Kind, Presence, Scale, Section, Store, TENS_OF_HERTZ, Table,
};

const SATELLITES: u32 = 0x04a8_0000;
const QDC_ORDER: u32 = 0x0498_0000;
const QDC_CONTACTS: u32 = 0x04a0_0000;
const TALKGROUPS_ALLOWED: u32 = 0x04c8_0000;
const CALLERS_ALLOWED: u32 = 0x04c8_2000;
const QDC_ID: Kind = Kind::Number(Scale::new(0, 65535, ""));
const TONE_KIND: Kind = Kind::List(&["None", "CTCSS", "DCS"]);

const fn element(id: &'static str, label: &'static str, at: u32, len: usize) -> Field {
    Field::new(id, label, at, Kind::Text("+-.0123456789")).store(Store::Padded { len, right: true })
}

const SATELLITE_COLUMNS: &[Field] = &[
    Field::new("name", "Name", 0x00, Kind::Text("")).store(Store::Padded {
        len: 8,
        right: false,
    }),
    Field::new("epoch", "Epoch", 0x08, Kind::Text(".0123456789")).store(Store::Padded {
        len: 14,
        right: false,
    }),
    element("drag", "Mean motion change", 0x16, 11),
    element("inclination", "Inclination", 0x21, 8),
    element("node", "Ascending node", 0x29, 9),
    element("eccentricity", "Eccentricity", 0x32, 8),
    element("perigee", "Perigee", 0x3a, 9),
    element("anomaly", "Mean anomaly", 0x43, 9),
    element("motion", "Mean motion", 0x4c, 12),
    element("orbit", "Orbit", 0x58, 5),
    Field::new("rx", "RX frequency", 0x60, TENS_OF_HERTZ).store(Store::Long),
    Field::new("tx", "TX frequency", 0x64, TENS_OF_HERTZ).store(Store::Long),
    Field::new("tx_tone", "TX tone", 0x68, TONE_KIND),
    Field::new("tx_ctcss", "TX CTCSS", 0x6a, Kind::Ctcss),
    Field::new("tx_dcs", "TX DCS", 0x6c, Kind::Dcs).store(Store::Word),
    Field::new("rx_tone", "RX tone", 0x69, TONE_KIND),
    Field::new("rx_ctcss", "RX CTCSS", 0x6b, Kind::Ctcss),
    Field::new("rx_dcs", "RX DCS", 0x6e, Kind::Dcs).store(Store::Word),
];

pub const SATELLITE_LIST: Table = Table::new(
    "satellites",
    "Satellites",
    (SATELLITES, 0x200, 25),
    Presence::Filled,
    SATELLITE_COLUMNS,
);

const QDC_COLUMNS: &[Field] = &[
    Field::new("name", "Name", 0x08, Kind::Text("")).store(Store::Utf16 { units: 16 }),
    Field::new(
        "call",
        "Call",
        0x00,
        Kind::List(&["Private", "Group", "All"]),
    ),
    Field::new(
        "type",
        "Type",
        0x01,
        Kind::List(&[
            "Selective call",
            "Check",
            "Alert",
            "Remote kill",
            "Wake",
            "Alarm",
            "Remote monitor",
        ]),
    ),
    Field::on_off("answer", "Needs an answer", 0x02),
    Field::new("private_id", "Private ID", 0x04, QDC_ID).store(Store::Word),
    Field::new("group_id", "Group ID", 0x06, QDC_ID).store(Store::Word),
];

pub const QDC_BOOK: Table = Table::new(
    "qdc_contacts",
    "QDC1200 contacts",
    (QDC_CONTACTS, 0x40, 128),
    Presence::ZeroBytes(QDC_ORDER + 0x100, 1),
    QDC_COLUMNS,
)
.directory(Directory::Order(QDC_ORDER));

const ALLOWED_COLUMNS: &[Field] = &[
    Field::new(
        "number",
        "DMR ID",
        0x00,
        Kind::Number(Scale::new(1, 16_777_215, "")),
    )
    .store(Store::BcdAboveFlag),
    Field::new("type", "Type", 0x00, Kind::List(&["Private", "Group"])).bits(0, 1),
];

const fn allowed(id: &'static str, label: &'static str, base: u32) -> Table {
    Table::new(
        id,
        label,
        (base, 8, 1000),
        Presence::Filled,
        ALLOWED_COLUMNS,
    )
    .directory(Directory::Sorted)
}

pub const TALKGROUP_WHITELIST: Table = allowed(
    "talkgroup_whitelist",
    "Talkgroups let through",
    TALKGROUPS_ALLOWED,
);
pub const CALLER_WHITELIST: Table =
    allowed("caller_whitelist", "Callers let through", CALLERS_ALLOWED);

pub const SATELLITE_SETTINGS: Section = Section {
    id: "satellites",
    label: "Satellites",
    base: super::main::MAIN,
    fields: &[
        Field::new(
            "satellite_place",
            "Predict for",
            0x14e,
            Kind::Steps(&[(0, "GPS position")], Scale::new(1, 8, "")),
        )
        .help("The numbers are the fixed points"),
        Field::new(
            "satellite_power",
            "Power",
            0x14f,
            Kind::List(&["Low", "Mid", "High", "Turbo"]),
        ),
        Field::new("satellite_squelch", "Squelch", 0x150, Kind::Level(0, 5)),
        Field::new(
            "satellite_limit",
            "Pass limit",
            0x151,
            Kind::Number(Scale::new(0, 90, "°")),
        ),
    ],
    tables: &[SATELLITE_LIST],
};
