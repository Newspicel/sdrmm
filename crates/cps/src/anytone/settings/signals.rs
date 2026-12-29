use sdrmm_wire::cps::RadioSettingList;

use crate::settings::{Field, Kind, Labels, Presence, Scale, Section, Store, Symbols, Table};

const SIGNALS: u32 = 0x0348_0000;
const DTMF: &str = "0123456789ABCD*#";
const HEX: &str = "0123456789ABCDEF";
const DTMF_CODE: Store = Store::Symbols(Symbols {
    alphabet: DTMF,
    text_at: 0,
    max_len: 16,
    packed: false,
    empty: 0x10,
    count_at: None,
});
/// How many digits, how long each is in ms, then a digit per byte.
const TONE_ID: Store = Store::Symbols(Symbols {
    alphabet: HEX,
    text_at: 2,
    max_len: 24,
    packed: false,
    empty: 0,
    count_at: Some(0),
});
const RESPONSE: Kind = Kind::List(&["None", "Beep", "Beep and answer"]);
const TONE_STANDARD: Kind = Kind::List(&[
    "ZVEI1",
    "ZVEI2",
    "ZVEI3",
    "PZVEI",
    "DZVEI",
    "PDZVEI",
    "CCIR1",
    "CCIR2",
    "PCCIR",
    "EEA",
    "EURO SIGNAL",
    "NATEL",
    "MODAT",
    "CCITT",
    "EIA",
]);
const TONE_LENGTH: Kind = Kind::Number(Scale::new(30, 100, "ms"));
const ALARM_CHANNEL: Kind = Kind::Entry {
    list: RadioSettingList::Channels,
    first: 0,
    others: &[],
};
const HOT_KEY_CONTACT: Kind = Kind::Entry {
    list: RadioSettingList::Contacts,
    first: 0,
    others: &[(0xffff_ffff, "None")],
};

pub const DTMF_SETTINGS: Section = Section {
    id: "dtmf",
    label: "DTMF",
    base: SIGNALS + 0x1e00,
    fields: &[
        Field::new(
            "dtmf_interval",
            "Interval character",
            0x00,
            Kind::Pick(&[
                (10, "A"),
                (11, "B"),
                (12, "C"),
                (13, "D"),
                (14, "*"),
                (15, "#"),
            ]),
        ),
        Field::new(
            "dtmf_group",
            "Group code",
            0x01,
            Kind::Pick(&[
                (255, "Off"),
                (10, "A"),
                (11, "B"),
                (12, "C"),
                (13, "D"),
                (14, "*"),
                (15, "#"),
            ]),
        ),
        Field::new("dtmf_response", "Decode response", 0x02, RESPONSE),
        Field::new(
            "dtmf_pretime",
            "Pretime",
            0x03,
            Kind::Number(Scale::new(1, 250, "ms").times(10)),
        ),
        Field::new(
            "dtmf_first_digit",
            "First digit",
            0x04,
            Kind::Number(Scale::new(0, 250, "ms").times(10)),
        ),
        Field::new(
            "dtmf_reset",
            "Auto reset",
            0x05,
            Kind::Number(Scale::new(0, 250, "s")),
        ),
        Field::new(
            "dtmf_self_id",
            "Own ID",
            0x06,
            Kind::Text("0123456789ABCD*#"),
        )
        .store(Store::Symbols(Symbols {
            alphabet: DTMF,
            text_at: 0,
            max_len: 3,
            packed: false,
            empty: 0x10,
            count_at: None,
        }))
        .personal(),
        Field::on_off("dtmf_side_tone", "Side tone", 0x09),
        Field::new(
            "dtmf_after_decode",
            "Time after decode",
            0x0a,
            Kind::Number(Scale::new(1, 250, "ms").times(10)),
        ),
        Field::new(
            "dtmf_ptt_pause",
            "PTT ID pause",
            0x0b,
            Kind::Steps(&[(0, "Off")], Scale::new(5, 75, "s")),
        ),
        Field::on_off("dtmf_ptt_id", "PTT ID", 0x0c),
        Field::new(
            "dtmf_d_pause",
            "D code pause",
            0x0d,
            Kind::Steps(&[(0, "Off")], Scale::new(1, 16, "s")),
        ),
        Field::new("dtmf_start", "Sent at start", 0x010, Kind::Text(DTMF)).store(DTMF_CODE),
        Field::new("dtmf_end", "Sent at end", 0x020, Kind::Text(DTMF)).store(DTMF_CODE),
        Field::new("dtmf_kill", "Remote kill", 0x030, Kind::Text(DTMF)).store(DTMF_CODE),
        Field::new("dtmf_stun", "Remote stun", 0x040, Kind::Text(DTMF)).store(DTMF_CODE),
    ],
    tables: &[DTMF_CODES, QUICK_CALLS, HOT_KEYS],
};

const CODE_COLUMNS: &[Field] =
    &[Field::new("code", "Code", 0x00, Kind::Text(DTMF)).store(DTMF_CODE)];

pub const DTMF_CODES: Table = Table::new(
    "dtmf_codes",
    "DTMF codes",
    (0x0350_0800, 0x10, 16),
    Presence::Fixed(Labels::Numbered("M", 1)),
    CODE_COLUMNS,
);

const QUICK_CALL_COLUMNS: &[Field] = &[
    Field::new(
        "type",
        "Type",
        0x00,
        Kind::Pick(&[(0, "Off"), (1, "DTMF"), (2, "2-tone"), (3, "5-tone")]),
    ),
    Field::new(
        "call",
        "Call",
        0x01,
        Kind::Steps(&[(255, "None")], Scale::new(0, 99, "").from(1)),
    ),
];

pub const QUICK_CALLS: Table = Table::new(
    "quick_calls",
    "Analogue quick calls",
    (0x0370_0000, 2, 4),
    Presence::Fixed(Labels::Numbered("", 1)),
    QUICK_CALL_COLUMNS,
);

const HOT_KEY_COLUMNS: &[Field] = &[
    Field::new("mode", "Does", 0x00, Kind::List(&["Call", "Menu"])),
    Field::new(
        "menu",
        "Menu",
        0x01,
        Kind::List(&[
            "Off",
            "SMS",
            "New SMS",
            "Hot text",
            "Received SMS",
            "Sent SMS",
            "Contacts",
            "Manual dial",
            "Call log",
            "Dialled",
            "Received",
            "Missed",
            "Zone",
            "Radio settings",
            "Channel settings",
        ]),
    ),
    Field::new(
        "call_type",
        "Call",
        0x02,
        Kind::Pick(&[(255, "Off"), (0, "Analogue"), (1, "Digital")]),
    ),
    Field::new(
        "dmr_call",
        "Digital call",
        0x03,
        Kind::Pick(&[
            (255, "Off"),
            (0, "Group call"),
            (1, "Private call"),
            (2, "All call"),
            (3, "Hot text"),
            (4, "Call tip"),
            (5, "Status"),
            (6, "NXDN group call"),
            (7, "NXDN private call"),
            (8, "NXDN all call"),
            (9, "NXDN status"),
        ]),
    ),
    Field::new("contact", "Contact", 0x04, HOT_KEY_CONTACT)
        .store(Store::Long)
        .only_for(0x03, &[0, 1, 2, 3, 4, 5, 255]),
    Field::new(
        "nx_contact",
        "NXDN contact",
        0x04,
        Kind::Row {
            table: "nxdn_contacts",
            none: 0xffff_ffff,
        },
    )
    .store(Store::Long)
    .only_for(0x03, &[6, 7, 8, 9]),
    Field::new(
        "content",
        "Message",
        0x08,
        Kind::Steps(&[(255, "None")], Scale::new(0, 99, "").from(1)),
    ),
];

pub const HOT_KEYS: Table = Table::new(
    "hot_keys",
    "Hot keys",
    (0x0370_1000, 0x30, 18),
    Presence::Fixed(Labels::Names(&[
        "Hot key 1",
        "Hot key 2",
        "Hot key 3",
        "Hot key 4",
        "Hot key 5",
        "Hot key 6",
        "Menu + 0",
        "Menu + 1",
        "Menu + 2",
        "Menu + 3",
        "Menu + 4",
        "Menu + 5",
        "Menu + 6",
        "Menu + 7",
        "Menu + 8",
        "Menu + 9",
        "Menu + *",
        "Menu + #",
    ])),
    HOT_KEY_COLUMNS,
);

pub const TONES: Section = Section {
    id: "tones",
    label: "2-tone and 5-tone",
    base: SIGNALS,
    fields: &[
        Field::new("tone5_response", "5-tone response", 0x1911, RESPONSE),
        Field::new("tone5_standard", "5-tone standard", 0x1912, TONE_STANDARD),
        Field::new("tone5_self_id", "5-tone own ID", 0x1913, Kind::Text(HEX))
            .store(Store::Symbols(Symbols {
                alphabet: HEX,
                text_at: 2,
                max_len: 7,
                packed: false,
                empty: 0,
                count_at: Some(0),
            }))
            .personal(),
        Field::new("tone5_length", "5-tone length", 0x1914, TONE_LENGTH),
        Field::new(
            "tone5_after_decode",
            "5-tone time after decode",
            0x191c,
            Kind::Number(Scale::new(1, 255, "ms").times(10)),
        ),
        Field::new(
            "tone5_ptt_pause",
            "5-tone PTT ID pause",
            0x191d,
            Kind::Steps(&[(0, "Off")], Scale::new(5, 75, "s")),
        ),
        Field::new(
            "tone5_reset",
            "5-tone auto reset",
            0x191e,
            Kind::Number(Scale::new(0, 250, "s")),
        ),
        Field::new(
            "tone5_first",
            "5-tone first tone",
            0x191f,
            Kind::Number(Scale::new(0, 255, "ms").times(10)),
        ),
        Field::on_off("tone5_side_tone", "5-tone side tone", 0x1920),
        Field::new(
            "tone5_stop",
            "5-tone stop code",
            0x1922,
            Kind::Pick(&[(0, "Off"), (11, "B"), (12, "C"), (13, "D"), (15, "F")]),
        ),
        Field::new(
            "tone5_stop_length",
            "5-tone stop length",
            0x1923,
            Kind::Number(Scale::new(0, 255, "ms").times(10)),
        ),
        Field::new(
            "tone5_decode_time",
            "5-tone decode time",
            0x1924,
            Kind::Number(Scale::new(0, 200, "ms").times(10)),
        ),
        Field::new(
            "tone5_after_stop",
            "5-tone first after stop",
            0x1925,
            Kind::Number(Scale::new(0, 250, "ms").times(10)),
        ),
        Field::new(
            "tone5_pretime",
            "5-tone pretime",
            0x1926,
            Kind::Number(Scale::new(1, 255, "ms").times(10)),
        ),
        Field::new(
            "tone5_start_standard",
            "5-tone start standard",
            0x1931,
            TONE_STANDARD,
        ),
        Field::new(
            "tone5_start_length",
            "5-tone start length",
            0x1933,
            TONE_LENGTH,
        ),
        Field::new("tone5_start", "5-tone start ID", 0x1932, Kind::Text(HEX)).store(TONE_ID),
        Field::new(
            "tone5_end_standard",
            "5-tone end standard",
            0x1951,
            TONE_STANDARD,
        ),
        Field::new("tone5_end_length", "5-tone end length", 0x1953, TONE_LENGTH),
        Field::new("tone5_end", "5-tone end ID", 0x1952, Kind::Text(HEX)).store(TONE_ID),
        Field::new(
            "tone2_first",
            "2-tone first",
            0x2829,
            Kind::Number(Scale::new(5, 100, "s").decimals(1)),
        ),
        Field::new(
            "tone2_second",
            "2-tone second",
            0x282a,
            Kind::Number(Scale::new(5, 100, "s").decimals(1)),
        ),
        Field::new(
            "tone2_long",
            "2-tone long",
            0x282b,
            Kind::Number(Scale::new(5, 100, "s").decimals(1)),
        ),
        Field::new(
            "tone2_gap",
            "2-tone gap",
            0x282c,
            Kind::Number(Scale::new(0, 20, "ms").times(100)),
        ),
        Field::new(
            "tone2_reset",
            "2-tone auto reset",
            0x282d,
            Kind::Number(Scale::new(0, 250, "s")),
        ),
        Field::on_off("tone2_side_tone", "2-tone side tone", 0x282e),
    ],
    tables: &[TONE5_CALLS, TONE5_ACTIONS, TONE2_CALLS, TONE2_DECODES],
};

const TONE5_COLUMNS: &[Field] = &[
    Field::new("name", "Name", 0x18, Kind::Text("")).store(Store::Utf16 { units: 7 }),
    Field::new("standard", "Standard", 0x01, TONE_STANDARD),
    Field::new("length", "Tone length", 0x03, TONE_LENGTH),
    Field::new("id", "ID", 0x02, Kind::Text(HEX)).store(Store::Symbols(Symbols {
        alphabet: HEX,
        text_at: 2,
        max_len: 40,
        packed: true,
        empty: 0,
        count_at: Some(0),
    })),
];

pub const TONE5_CALLS: Table = Table::new(
    "tone5_calls",
    "5-tone calls",
    (SIGNALS, 0x40, 100),
    Presence::Bits(SIGNALS + 0x1900),
    TONE5_COLUMNS,
);

const TONE5_ACTION_COLUMNS: &[Field] = &[
    Field::new("name", "Name", 0x10, Kind::Text("")).store(Store::Utf16 { units: 16 }),
    Field::new(
        "does",
        "Does",
        0x00,
        Kind::List(&[
            "Open squelch",
            "Call all",
            "Emergency alarm",
            "Remote kill",
            "Remote stun",
            "Remote wake-up",
            "Group message",
        ]),
    ),
    Field::new("response", "Response", 0x01, RESPONSE),
    Field::new("id", "ID", 0x02, Kind::Text(HEX)).store(Store::Symbols(Symbols {
        alphabet: HEX,
        text_at: 1,
        max_len: 13,
        packed: false,
        empty: 0,
        count_at: Some(0),
    })),
];

/// What the radio does when it hears one of these codes.
const TONE5_ACTIONS: Table = Table::new(
    "tone5_actions",
    "5-tone actions",
    (SIGNALS + 0x1a00, 0x40, 16),
    Presence::Fixed(Labels::Numbered("", 1)),
    TONE5_ACTION_COLUMNS,
);

const TONE2_COLUMNS: &[Field] = &[
    Field::new("name", "Name", 0x08, Kind::Text("")).store(Store::Utf16 { units: 7 }),
    Field::new(
        "first",
        "First",
        0x00,
        Kind::Number(Scale::new(2885, 34120, "Hz").decimals(1)),
    )
    .store(Store::Word),
    Field::new(
        "second",
        "Second",
        0x02,
        Kind::Number(Scale::new(2885, 34120, "Hz").decimals(1)),
    )
    .store(Store::Word),
];

pub const TONE2_CALLS: Table = Table::new(
    "tone2_calls",
    "2-tone calls",
    (SIGNALS + 0x2000, 0x20, 24),
    Presence::Bits(SIGNALS + 0x2800),
    TONE2_COLUMNS,
);

const TONE2_DECODE_COLUMNS: &[Field] = &[
    Field::new(
        "first",
        "First",
        0x00,
        Kind::Number(Scale::new(0, 34120, "Hz").decimals(1)),
    )
    .store(Store::Word),
    Field::new(
        "second",
        "Second",
        0x02,
        Kind::Number(Scale::new(0, 34120, "Hz").decimals(1)),
    )
    .store(Store::Word),
    Field::new("name", "Name", 0x04, Kind::Text("")).store(Store::Utf16 { units: 16 }),
    Field::new("response", "Response", 0x26, RESPONSE),
];

pub const TONE2_DECODES: Table = Table::new(
    "tone2_decodes",
    "2-tone decoder",
    (SIGNALS + 0x2400, 0x40, 16),
    Presence::Bits(SIGNALS + 0x2810),
    TONE2_DECODE_COLUMNS,
);

pub const ALARM: Section = Section {
    id: "alarm",
    label: "Alarm and lone worker",
    base: SIGNALS,
    fields: &[
        Field::new(
            "alarm_dmr",
            "DMR alarm",
            0x300a,
            Kind::List(&[
                "Alarm",
                "Transpond, background",
                "Transpond, silent",
                "Transpond, loud",
            ]),
        ),
        Field::new(
            "alarm_dmr_time",
            "DMR alarm time",
            0x300b,
            Kind::Number(Scale::new(0, 254, "s").from(1)),
        ),
        Field::new(
            "alarm_dmr_tx",
            "DMR alarm TX",
            0x300c,
            Kind::Number(Scale::new(0, 254, "s").from(1)),
        ),
        Field::new(
            "alarm_dmr_rx",
            "DMR alarm RX",
            0x300d,
            Kind::Number(Scale::new(0, 254, "s").from(1)),
        ),
        Field::new(
            "alarm_dmr_send",
            "DMR alarm on",
            0x3010,
            Kind::List(&["Set channel", "Current channel"]),
        ),
        Field::new(
            "alarm_dmr_channel",
            "DMR alarm channel",
            0x300e,
            ALARM_CHANNEL,
        )
        .store(Store::Word),
        Field::new(
            "alarm_dmr_cycles",
            "DMR alarm cycles",
            0x3011,
            Kind::Steps(&[(0, "Endless")], Scale::new(1, 255, "")),
        ),
        Field::new(
            "alarm_call",
            "Alarm call",
            0x2e00,
            Kind::List(&["Private", "Group", "All"]),
        ),
        Field::new(
            "alarm_id",
            "Alarm DMR ID",
            0x2e02,
            Kind::Number(Scale::new(0, 16777215, "")),
        )
        .store(Store::BcdBig),
        Field::new(
            "alarm_fm",
            "FM alarm",
            0x3000,
            Kind::List(&["Alarm", "Transpond, background", "Transpond, loud", "Both"]),
        ),
        Field::new(
            "alarm_fm_eni",
            "FM alarm ID",
            0x3001,
            Kind::List(&["None", "DTMF", "5-tone"]),
        ),
        Field::new(
            "alarm_fm_id",
            "FM alarm ID row",
            0x3002,
            Kind::Number(Scale::new(0, 99, "").from(1)),
        ),
        Field::new(
            "alarm_fm_time",
            "FM alarm time",
            0x3003,
            Kind::Number(Scale::new(0, 254, "s").from(1)),
        ),
        Field::new(
            "alarm_fm_tx",
            "FM alarm TX",
            0x3004,
            Kind::Number(Scale::new(0, 254, "s").from(1)),
        ),
        Field::new(
            "alarm_fm_rx",
            "FM alarm RX",
            0x3005,
            Kind::Number(Scale::new(0, 254, "s").from(1)),
        ),
        Field::new(
            "alarm_fm_send",
            "FM alarm on",
            0x3008,
            Kind::List(&["Set channel", "Current channel"]),
        ),
        Field::new(
            "alarm_fm_channel",
            "FM alarm channel",
            0x3006,
            ALARM_CHANNEL,
        )
        .store(Store::Word),
        Field::new(
            "alarm_fm_cycles",
            "FM alarm cycles",
            0x3009,
            Kind::Steps(&[(0, "Endless")], Scale::new(1, 255, "")),
        ),
        Field::on_off("alarm_receive", "Receive alarms", 0x3015),
        Field::on_off("man_down", "Man down", 0x8_0024),
        Field::new(
            "man_down_delay",
            "Man down delay",
            0x8_004f,
            Kind::Number(Scale::new(0, 254, "s")),
        ),
        Field::new(
            "alone_response",
            "Lone worker answers in",
            0x3012,
            Kind::Number(Scale::new(0, 254, "min").from(1)),
        ),
        Field::new(
            "alone_warning",
            "Lone worker warning",
            0x3013,
            Kind::Number(Scale::new(0, 254, "s").from(1)),
        ),
        Field::new(
            "alone_by",
            "Lone worker answers by",
            0x3014,
            Kind::List(&["Key", "Voice"]),
        ),
    ],
    tables: &[],
};
