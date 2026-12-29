use crate::settings::{
    Directory, Field, Kind, Labels, Presence, Scale, Section, Store, Symbols, Table,
};

const NXDN: u32 = 0x04b0_0000;
const GROUPS: u32 = 0x04b8_0000;
const CONTACT_ROWS: u32 = 0x1800_0000;
const CONTACTS_FREE: u32 = 0x1808_0000;
const CONTACTS: u32 = 0x1810_0000;
const CONTACTS_SORTED: u32 = 0x1818_0000;
const HIGHEST_ID: i64 = 65535;
const ID: Kind = Kind::Number(Scale::new(0, HIGHEST_ID, ""));
const ANY_OR_SAME: Kind = Kind::List(&["Any", "Same"]);
const HALF_SECONDS: Kind = Kind::Number(Scale::new(0, 12, "s").times(5).decimals(1));
const WAIT: Kind = Kind::Number(Scale::new(0, 595, "s").from(5).decimals(1));
const STATUS: Kind = Kind::Steps(&[(0, "None")], Scale::new(1, 207, ""));
const RAN: Kind = Kind::Number(Scale::new(0, 63, ""));

pub const NXDN_SETTINGS: Section = Section {
    id: "nxdn",
    label: "NXDN",
    base: NXDN,
    fields: &[
        Field::new("nx_id", "Own ID", 0x00, ID)
            .store(Store::BcdShort)
            .personal(),
        Field::on_off("nx_alias_on", "Send own name", 0x0d),
        Field::new("nx_alias", "Own name", 0x0e, Kind::Text(""))
            .store(Store::Utf16 { units: 6 })
            .personal(),
        Field::new("nx_base_id", "Base ID", 0x03, ID).store(Store::BcdShort),
        Field::new(
            "nx_base_kind",
            "Base ID type",
            0x06,
            Kind::List(&["Group ID", "Unit ID"]),
        ),
        Field::new("nx_id_from", "Own IDs from", 0x07, ID).store(Store::BcdShort),
        Field::new("nx_id_to", "Own IDs to", 0x0a, ID).store(Store::BcdShort),
        Field::new("nx_busy_wait", "Wait while busy", 0x1c, WAIT).store(Store::Word),
        Field::new("nx_ack_wait", "Wait for an answer", 0x1e, WAIT).store(Store::Word),
        Field::new(
            "nx_retries",
            "Retries",
            0x30,
            Kind::Number(Scale::new(0, 8, "")),
        ),
        Field::new(
            "nx_data_delay",
            "Data TX delay",
            0x20,
            Kind::Number(Scale::new(0, 6000, "ms")),
        )
        .store(Store::Word),
        Field::new(
            "nx_pretime",
            "TX pretime",
            0x22,
            Kind::Number(Scale::new(0, 127, "")),
        ),
        Field::on_off("nx_private_tone", "Private call request tone", 0x23),
        Field::new(
            "nx_progress_delay",
            "Call progress delay",
            0x24,
            HALF_SECONDS,
        ),
        Field::on_off("nx_auto_answer", "Answer by itself", 0x25),
        Field::new(
            "nx_data_ack",
            "Data confirm delay",
            0x26,
            Kind::Number(Scale::new(0, 49, "ms").from(100).times(100)),
        ),
        Field::new("nx_status_on", "Status at power-on", 0x27, STATUS),
        Field::new("nx_status_off", "Status at power-off", 0x28, STATUS),
        Field::new("nx_status_kill", "Status after remote kill", 0x29, STATUS),
        Field::new(
            "nx_roam_stay",
            "Roaming stays",
            0x2a,
            Kind::Number(Scale::new(0, 200, "s")),
        ),
        Field::on_off("nx_monitor", "Monitor", 0x2b),
        Field::new("nx_monitor_ran", "Monitor RAN", 0x2c, ANY_OR_SAME),
        Field::new("nx_monitor_id", "Monitor ID", 0x2d, ANY_OR_SAME),
        Field::on_off("nx_no_group_alert", "No alert for group calls", 0x2e),
        Field::on_off("nx_ignore_groups", "Hold private calls", 0x2f),
    ],
    tables: &[NXDN_CONTACTS, NXDN_GROUPS, NXDN_KEYS, NXDN_STATUS],
};

const CONTACT_COLUMNS: &[Field] = &[
    Field::new("name", "Name", 0x06, Kind::Text("")).store(Store::Utf16 { units: 16 }),
    Field::new(
        "number",
        "ID",
        0x02,
        Kind::Number(Scale::new(1, HIGHEST_ID, "")),
    )
    .store(Store::BcdShort),
    Field::new("type", "Type", 0x00, Kind::List(&["Private", "Group"])),
    Field::new(
        "ring",
        "Ring",
        0x01,
        Kind::List(&["None", "Ring", "Online alert"]),
    ),
    Field::on_off("tx_forbid", "No TX", 0x05),
    Field::new("callsign", "Callsign", 0x6c, Kind::Text("")).store(Store::Utf16 { units: 8 }),
    Field::new("city", "City", 0x4c, Kind::Text("")).store(Store::Utf16 { units: 15 }),
    Field::new("state", "State", 0x84, Kind::Text("")).store(Store::Utf16 { units: 16 }),
    Field::new("country", "Country", 0xa6, Kind::Text("")).store(Store::Utf16 { units: 16 }),
];

pub const NXDN_CONTACTS: Table = Table::new(
    "nxdn_contacts",
    "NXDN contacts",
    (CONTACTS, 0xc8, 1000),
    Presence::ClearBits(CONTACTS_FREE),
    CONTACT_COLUMNS,
)
.directory(Directory::Numbers {
    rows: CONTACT_ROWS,
    sorted: CONTACTS_SORTED,
})
.sparse();

const GROUP_COLUMNS: &[Field] = &[
    Field::new("name", "Name", 0x100, Kind::Text("")).store(Store::Utf16 { units: 16 }),
    Field::new("contacts", "Contacts", 0x00, Kind::Rows("nxdn_contacts")).store(Store::Slots {
        width: 4,
        count: 64,
    }),
];

pub const NXDN_GROUPS: Table = Table::new(
    "nxdn_groups",
    "NXDN group lists",
    (GROUPS, 0x200, 250),
    Presence::Bits(GROUPS + 0x2_0000),
    GROUP_COLUMNS,
)
.sparse();

const KEY_COLUMNS: &[Field] = &[
    Field::new("key", "Key", 0x00, Kind::Number(Scale::new(0, 32767, ""))).store(Store::Word),
    Field::new(
        "key_id",
        "Key ID",
        NXDN + 0x240,
        Kind::Number(Scale::new(0, 255, "")),
    )
    .aside(1),
];

pub const NXDN_KEYS: Table = Table::new(
    "nxdn_keys",
    "NXDN keys",
    (NXDN + 0x200, 2, 32),
    Presence::Fixed(Labels::Numbered("", 1)),
    KEY_COLUMNS,
);

const STATUS_COLUMNS: &[Field] = &[
    Field::new("text", "Text", 0x02, Kind::Text("")).store(Store::Utf16 { units: 16 }),
    Field::new(
        "number",
        "Number",
        0x00,
        Kind::Number(Scale::new(0, 255, "")),
    ),
    Field::on_off("tx_forbid", "No TX", 0x01),
    Field::on_off("beep", "Beep", 0x24),
];

pub const NXDN_STATUS: Table = Table::new(
    "nxdn_status",
    "NXDN status messages",
    (NXDN + 0x400, 0x40, 50),
    Presence::Fixed(Labels::Numbered("", 1)),
    STATUS_COLUMNS,
);

pub const NXDN_CHANNEL: [Field; 11] = [
    Field::new(
        "nx_bandwidth",
        "NXDN bandwidth",
        0x66,
        Kind::List(&["6.25 kHz", "12.5 kHz"]),
    )
    .bits(0, 1),
    Field::new("nx_tx_ran", "NXDN TX RAN", 0x68, RAN),
    Field::new("nx_rx_ran", "NXDN RX RAN", 0x69, RAN),
    Field::new(
        "nx_squelch",
        "NXDN opens by",
        0x66,
        Kind::List(&["RAN", "RAN and ID"]),
    )
    .bits(4, 4),
    Field::new(
        "nx_signal",
        "NXDN signalling",
        0x66,
        Kind::List(&["Off", "NXDN ID"]),
    )
    .bits(1, 1),
    Field::new(
        "nx_busy_lock",
        "NXDN busy lock",
        0x67,
        Kind::Number(Scale::new(0, 4, "")),
    )
    .bits(0, 4),
    Field::on_off("nx_ptt_call", "NXDN calls the contact", 0x67).bits(4, 4),
    Field::new(
        "nx_contact",
        "NXDN contact",
        0x6c,
        Kind::Row {
            table: "nxdn_contacts",
            none: 0,
        },
    )
    .store(Store::Word)
    .help("Without one the radio takes the first of the list"),
    Field::new(
        "nx_group",
        "NXDN group list",
        0x6b,
        Kind::Row {
            table: "nxdn_groups",
            none: 0xff,
        },
    ),
    Field::new(
        "nx_key",
        "NXDN key",
        0x6a,
        Kind::Steps(&[(0, "None")], Scale::new(1, 32, "")),
    ),
    Field::new(
        "nx_status",
        "NXDN status",
        0x6e,
        Kind::Steps(&[(0, "None")], Scale::new(1, 50, "")),
    ),
];

const HEX: Symbols = Symbols {
    alphabet: "0123456789ABCDEF",
    text_at: 0,
    max_len: 4,
    packed: true,
    empty: 0,
    count_at: None,
};

const BASIC_KEY_COLUMNS: &[Field] = &[
    Field::new("id", "ID", 0x00, Kind::Text(HEX.alphabet)).store(Store::Symbols(HEX)),
    Field::new("key", "Key", 0x0358_5100, Kind::Text(HEX.alphabet))
        .store(Store::Symbols(HEX))
        .aside(2),
];

/// What a DMR channel is scrambled with when the encryption is set to common.
pub const BASIC_KEYS: Table = Table::new(
    "basic_keys",
    "Common encryption codes",
    (0x0358_5000, 2, 32),
    Presence::Fixed(Labels::Numbered("", 1)),
    BASIC_KEY_COLUMNS,
);
