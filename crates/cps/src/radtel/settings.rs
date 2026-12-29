use sdrmm_wire::cps::RadioSettingList;

use crate::settings::{
    Field, Kind, Labels, Presence, Scale, Section, Settings, Store, TENS_OF_HERTZ, Table,
};

const MAIN: u32 = 0x2000;
const STATE: u32 = 0x1_c060;
const VFO: u32 = 0x1_c000;
const MESSAGES: u32 = 0xd_6000;
const FM: u32 = 0xf_0000;
const DTMF: &str = "0123456789ABCD*#";
const FM_BAND: Kind = Kind::Frequency {
    unit: 100_000,
    none: 0xffff,
};
const AM_BAND: Kind = Kind::Frequency {
    unit: 1_000,
    none: 0xffff,
};
const CHANNEL_ENTRY: Kind = Kind::Entry {
    list: RadioSettingList::Channels,
    first: 0,
    others: &[],
};
const ZONE: Kind = Kind::Entry {
    list: RadioSettingList::Zones,
    first: 0,
    others: &[],
};
const CONTACT: Kind = Kind::Entry {
    list: RadioSettingList::Contacts,
    first: 0,
    others: &[],
};
const TIMES: Kind = Kind::List(&[
    "Off", "5 s", "10 s", "15 s", "30 s", "45 s", "60 s", "75 s", "90 s", "105 s", "120 s",
    "135 s", "150 s", "165 s", "180 s", "195 s", "210 s", "225 s", "240 s", "255 s", "270 s",
    "285 s", "300 s", "315 s", "330 s", "345 s", "360 s", "375 s", "390 s", "405 s", "420 s",
    "435 s", "450 s", "465 s", "480 s", "495 s", "510 s", "525 s", "540 s", "555 s", "570 s",
    "585 s", "600 s",
]);
const KEY_FUNCTIONS: Kind = Kind::List(&[
    "None",
    "Monitor",
    "Power",
    "Dual watch",
    "TX priority",
    "Scan",
    "Backlight",
    "Roger beep",
    "FM radio",
    "Talkaround",
    "Alarm",
    "Frequency detect",
    "CTCSS/DCS scan",
    "Send tone",
    "Status query",
    "Remote monitor",
    "Remote stun",
    "Remote kill",
    "Remote wake",
    "Online check",
    "Called display",
    "AM/FM",
    "Spectrum",
    "Squelch",
    "Frequency step",
    "FM / DMR",
    "NOAA",
    "Save channel",
    "New SMS",
    "SMS menu",
    "Brightness",
    "VOX",
    "Zone select",
    "Promiscuous",
    "Dual slot",
    "Slot switch",
    "Color code switch",
    "Encryption",
    "RX group",
    "Contacts",
    "DTMF select",
]);
const END_BEEP: Kind = Kind::List(&["Off", "Beep 1", "Beep 2"]);
const SIDE_SHOWS: Kind = Kind::List(&["Number", "Frequency", "Name"]);
const SIDE_WORKS: Kind = Kind::List(&["Frequency", "Channel", "Zone"]);
const HUNDREDS: Kind = Kind::Number(Scale::new(0, 20, "ms").times(100));
const HOLD: Kind = Kind::Number(Scale::new(0, 60_000, "ms"));
const DIGIT_TIME: Kind = Kind::Number(Scale::new(0, 17, "ms").times(10).from(30));

const DISPLAY: Section = Section {
    id: "display",
    label: "Display",
    base: MAIN,
    fields: &[
        Field::on_off("light", "Backlight", 96),
        Field::new("light_time", "Backlight time", 98, TIMES),
        Field::new(
            "brightness",
            "Brightness",
            97,
            Kind::Number(Scale::new(0, 4, "").from(1)),
        ),
        Field::new("contrast", "Contrast", 233, Kind::Level(5, 25)),
        Field::new("menu_exit", "Leave menus after", 101, TIMES),
        Field::new("digits", "Frequency digits", 234, Kind::List(&["6", "8"])),
        Field::new(
            "group_display",
            "Caller shown by",
            404,
            Kind::List(&["City", "ID"]),
        ),
        Field::new(
            "caller_time",
            "Keep caller",
            408,
            Kind::Number(Scale::new(0, 4, "s")),
        ),
        Field::new("signal_refresh", "Signal meter every", 169, HUNDREDS),
        Field::on_off("carrier_light", "Carrier light", 852),
        Field::new("lock_time", "Lock keys after", 95, TIMES),
    ],
    tables: &[],
};

const KEYS: Section = Section {
    id: "keys",
    label: "Keys",
    base: STATE,
    fields: &[
        Field::on_off("key_lock", "Key lock", 0),
        Field::new("side1_short", "Side key 1 short", 31, KEY_FUNCTIONS),
        Field::new("side1_long", "Side key 1 long", 32, KEY_FUNCTIONS),
        Field::new("side2_short", "Side key 2 short", 33, KEY_FUNCTIONS),
        Field::new("side2_long", "Side key 2 long", 34, KEY_FUNCTIONS),
        Field::new("alarm_short", "Alarm key short", 35, KEY_FUNCTIONS),
        Field::new("alarm_long", "Alarm key long", 36, KEY_FUNCTIONS),
        Field::new("digit0_long", "0 long", 37, KEY_FUNCTIONS),
        Field::new("digit1_long", "1 long", 38, KEY_FUNCTIONS),
        Field::new("digit2_long", "2 long", 39, KEY_FUNCTIONS),
        Field::new("digit3_long", "3 long", 40, KEY_FUNCTIONS),
        Field::new("digit4_long", "4 long", 41, KEY_FUNCTIONS),
        Field::new("digit5_long", "5 long", 42, KEY_FUNCTIONS),
        Field::new("digit6_long", "6 long", 43, KEY_FUNCTIONS),
        Field::new("digit7_long", "7 long", 44, KEY_FUNCTIONS),
        Field::new("digit8_long", "8 long", 45, KEY_FUNCTIONS),
        Field::new("digit9_long", "9 long", 46, KEY_FUNCTIONS),
    ],
    tables: &[],
};

const SIDES: Section = Section {
    id: "sides",
    label: "Side A and B",
    base: STATE,
    fields: &[
        Field::new("work_a", "A works by", 20, SIDE_WORKS),
        Field::new("work_b", "B works by", 21, SIDE_WORKS),
        Field::new("shows_a", "A shows", 22, SIDE_SHOWS),
        Field::new("shows_b", "B shows", 23, SIDE_SHOWS),
        Field::new("zone_a", "Zone A", 24, ZONE),
        Field::new("zone_b", "Zone B", 25, ZONE),
        Field::new("channel_a", "Channel A", 26, CHANNEL_ENTRY).store(Store::Word),
        Field::new("channel_b", "Channel B", 28, CHANNEL_ENTRY).store(Store::Word),
        Field::new("main_side", "Main side", 1, Kind::List(&["A", "B"])),
        Field::new(
            "dual_display",
            "Display",
            3,
            Kind::List(&["Both sides", "Main side"]),
        ),
        Field::on_off("second_ptt", "Second PTT", 30),
        Field::on_off("dual_watch", "Dual watch", 2),
        Field::new(
            "scan_direction",
            "Scan direction",
            4,
            Kind::List(&["Up", "Down"]),
        ),
        Field::on_off("fm_standby", "Watch channels on FM radio", 19),
        Field::new(
            "step",
            "Frequency step",
            5,
            Kind::List(&[
                "0.01 kHz", "0.02 kHz", "0.03 kHz", "0.05 kHz", "0.1 kHz", "0.25 kHz", "0.5 kHz",
                "1.25 kHz", "2.5 kHz", "5 kHz", "6.25 kHz", "8.33 kHz", "10 kHz", "12.5 kHz",
                "20 kHz", "25 kHz", "50 kHz", "100 kHz", "500 kHz", "1 MHz", "5 MHz",
            ]),
        ),
    ],
    tables: &[VFOS],
};

const RADIO: Section = Section {
    id: "radio",
    label: "Radio",
    base: MAIN,
    fields: &[
        Field::new("name", "Radio name", 76, Kind::Text(""))
            .store(Store::Gbk { len: 16, end: 0xff })
            .personal(),
        Field::on_off("logo", "Start-up picture", 16),
        Field::on_off("startup_beep", "Start-up beep", 19),
        Field::on_off("startup_password_on", "Ask for a password", 27),
        Field::new("startup_password", "Password", 28, Kind::Text(""))
            .store(Store::Gbk { len: 16, end: 0xff }),
        Field::on_off("startup_text_on", "Show start-up text", 20),
        Field::new("startup_text", "Start-up text", 44, Kind::Text(""))
            .store(Store::Gbk { len: 32, end: 0xff }),
        Field::new(
            "startup_line",
            "Text line",
            23,
            Kind::Number(Scale::new(0, 7, "").from(1)),
        )
        .store(Store::Word),
        Field::new(
            "startup_column",
            "Text column",
            25,
            Kind::Number(Scale::new(0, 127, "px")),
        )
        .store(Store::Word),
        Field::on_off("voice", "Voice", 92),
        Field::on_off("key_beep", "Key beep", 93),
        Field::new(
            "power_save",
            "Power save",
            99,
            Kind::List(&["Off", "1:1", "1:2", "1:3"]),
        ),
        Field::new(
            "power_save_after",
            "Power save after",
            100,
            Kind::Number(Scale::new(0, 200, "s")),
        ),
        Field::on_off("auto_off", "Auto power off", 105),
        Field::new(
            "auto_off_after",
            "Power off after",
            106,
            Kind::Number(Scale::new(0, 235_929_599, "s")),
        )
        .store(Store::Long),
        Field::new(
            "main_ptt",
            "PTT sends on",
            127,
            Kind::List(&["A", "Main side"]),
        ),
        Field::new(
            "tx_priority",
            "TX priority",
            126,
            Kind::List(&["Edit", "Busy"]),
        ),
        Field::new(
            "talkaround",
            "Talkaround",
            103,
            Kind::List(&["Off", "Talkaround", "Reverse"]),
        ),
        Field::on_off("reversed", "Reversed direction", 842),
        Field::new(
            "alarm",
            "Alarm",
            104,
            Kind::List(&["Local", "Remote", "Both"]),
        ),
        Field::new(
            "scan_mode",
            "Scan mode",
            163,
            Kind::List(&["Carrier", "Time", "Search"]),
        ),
        Field::new(
            "scan_return",
            "After a scan",
            164,
            Kind::List(&["Back to the first channel", "Stay"]),
        ),
        Field::new(
            "scan_pause",
            "Scan pause",
            165,
            Kind::Number(Scale::new(0, 30, "")),
        ),
        Field::new(
            "scan_interval",
            "Scan interval",
            166,
            Kind::Number(Scale::new(0, 30, "")),
        ),
        Field::new(
            "detect_range",
            "Detect range",
            272,
            Kind::List(&[
                "18 to 64 MHz",
                "64 to 136 MHz",
                "136 to 174 MHz",
                "174 to 240 MHz",
                "240 to 320 MHz",
                "320 to 400 MHz",
                "400 to 480 MHz",
                "480 to 560 MHz",
                "560 to 640 MHz",
                "840 to 920 MHz",
                "920 to 1000 MHz",
            ]),
        ),
        Field::new("scan_from", "Scan from", 844, TENS_OF_HERTZ).store(Store::Long),
        Field::new("scan_to", "Scan to", 848, TENS_OF_HERTZ).store(Store::Long),
    ],
    tables: &[LIMITS],
};

const SPECTRUM: Section = Section {
    id: "spectrum",
    label: "Spectrum",
    base: STATE,
    fields: &[
        Field::new("spectrum_center", "Frequency", 8, TENS_OF_HERTZ).store(Store::Long),
        Field::new("spectrum_step", "Step", 12, TENS_OF_HERTZ).store(Store::Long),
        Field::new("spectrum_level", "Level", 16, Kind::Level(0, 255)),
    ],
    tables: &[],
};

const ANALOGUE: Section = Section {
    id: "fm",
    label: "FM",
    base: MAIN,
    fields: &[
        Field::new("fm_squelch", "Squelch", 258, Kind::Level(0, 10)),
        Field::new("fm_mic", "Mic gain", 261, Kind::Level(0, 31)),
        Field::new("fm_speaker", "Speaker gain", 262, Kind::Level(0, 63)),
        Field::on_off("fm_start_beep", "Beep at TX start", 267),
        Field::new(
            "fm_roger",
            "Beep at TX end",
            268,
            Kind::List(&["Off", "Beep 1", "Beep 2", "MDC1200", "GPS"]),
        ),
        Field::on_off("vox", "VOX", 269),
        Field::new("vox_threshold", "VOX threshold", 270, Kind::Level(0, 245)),
        Field::new(
            "vox_delay",
            "VOX delay",
            271,
            Kind::Number(Scale::new(0, 5, "")),
        ),
        Field::new("repeater_delay", "Repeater delay", 273, HUNDREDS),
        Field::new("glitch", "Glitch threshold", 276, Kind::Level(0, 10)),
        Field::new(
            "tone_length",
            "Tone length",
            277,
            Kind::Number(Scale::new(0, 120, "")),
        ),
        Field::new(
            "tone",
            "Tone",
            256,
            Kind::Number(Scale::new(0, 20_000, "Hz")),
        )
        .store(Store::Word),
        Field::on_off("noaa", "NOAA weather", 275),
        Field::on_off("short_tail", "Short tail", 278),
    ],
    tables: &[],
};

const DIGITAL: Section = Section {
    id: "dmr",
    label: "DMR",
    base: MAIN,
    fields: &[
        Field::new("dmr_squelch", "Squelch", 403, Kind::Level(0, 10)),
        Field::new("dmr_mic", "Mic gain", 391, Kind::Level(0, 24)),
        Field::new("dmr_speaker", "Speaker gain", 392, Kind::Level(0, 24)),
        Field::new("dmr_noise_tx", "TX noise reduction", 389, Kind::Level(0, 4)),
        Field::new("dmr_noise_rx", "RX noise reduction", 390, Kind::Level(0, 4)),
        Field::on_off("call_beep", "Call beep", 397),
        Field::new("call_end_beep", "Call end beep", 398, END_BEEP),
        Field::on_off("dmr_dtmf", "Send DTMF", 405),
        Field::on_off("dmr_remote", "Remote control", 388),
        Field::new("group_hold", "Group call hold", 399, HOLD).store(Store::Word),
        Field::new("private_hold", "Private call hold", 401, HOLD).store(Store::Word),
    ],
    tables: &[],
};

const TONES: Section = Section {
    id: "dtmf",
    label: "DTMF",
    base: MAIN,
    fields: &[
        Field::new(
            "dtmf_mode",
            "Send",
            515,
            Kind::List(&["Off", "At start", "At end", "Both"]),
        ),
        Field::new(
            "dtmf_select",
            "Code",
            516,
            Kind::Number(Scale::new(0, 15, "").from(1)),
        ),
        Field::new("dtmf_delay", "Delay", 512, HUNDREDS),
        Field::new("dtmf_interval", "Digit gap", 514, DIGIT_TIME),
        Field::new("dtmf_length", "Digit length", 513, DIGIT_TIME),
        Field::on_off("dtmf_display", "Show codes", 517),
        Field::new("dtmf_gain", "TX gain", 518, Kind::Level(0, 127)),
        Field::new("dtmf_threshold", "RX threshold", 519, Kind::Level(0, 63)),
        Field::on_off("dtmf_remote", "Remote control", 520),
    ],
    tables: &[DTMF_CODES],
};

const TEXTS: Section = Section {
    id: "messages",
    label: "Messages",
    base: MAIN,
    fields: &[
        Field::new(
            "message_format",
            "Format",
            406,
            Kind::List(&["Hytera", "Motorola"]),
        ),
        Field::new(
            "message_letters",
            "Letters",
            407,
            Kind::List(&["Unicode", "GBK"]),
        ),
        Field::on_off("message_tone", "Tone", 843),
    ],
    tables: &[QUICK_MESSAGES],
};

const BROADCAST: Section = Section {
    id: "broadcast",
    label: "Broadcast radio",
    base: STATE,
    fields: &[Field::new(
        "station",
        "Station",
        18,
        Kind::Number(Scale::new(0, 79, "").from(1)),
    )],
    tables: &[STATIONS],
};

const VFO_COLUMNS: &[Field] = &[
    Field::new("rx", "RX frequency", 0x05, TENS_OF_HERTZ).store(Store::Long),
    Field::new("tx", "TX frequency", 0x09, TENS_OF_HERTZ).store(Store::Long),
    Field::new("mode", "Mode", 0x00, Kind::List(&["DMR", "FM"])).bits(6, 1),
    Field::new("power", "Power", 0x02, Kind::List(&["Low", "High"])).bits(6, 1),
    Field::new(
        "bandwidth",
        "Bandwidth",
        0x04,
        Kind::List(&["25 kHz", "12.5 kHz"]),
    )
    .bits(6, 1),
    Field::new(
        "modulation",
        "Modulation",
        0x04,
        Kind::List(&["FM", "AM", "SSB"]),
    )
    .bits(4, 2),
    Field::new("rx_tone", "RX tone", 0x0d, Kind::Tone).store(Store::Word),
    Field::new("tx_tone", "TX tone", 0x0f, Kind::Tone).store(Store::Word),
    Field::new(
        "color_code",
        "Color code",
        0x01,
        Kind::Number(Scale::new(0, 15, "")),
    )
    .bits(4, 4),
    Field::new("slot", "Slot", 0x00, Kind::List(&["1", "2"])).bits(1, 1),
    Field::new("contact", "Contact", 0x11, CONTACT).store(Store::Word),
];

const VFOS: Table = Table::new(
    "vfo",
    "VFO",
    (VFO, 0x30, 2),
    Presence::Fixed(Labels::Names(&["A", "B"])),
    VFO_COLUMNS,
);

const LIMIT_COLUMNS: &[Field] = &[
    Field::new("rule", "Rule", 0, Kind::List(&["Off", "RX only", "Locked"])),
    Field::new("from", "From", 1, Kind::Number(Scale::new(18, 1000, "MHz"))).store(Store::Word),
    Field::new("to", "To", 3, Kind::Number(Scale::new(18, 1000, "MHz"))).store(Store::Word),
];

const LIMITS: Table = Table::new(
    "limits",
    "Frequency limits",
    (MAIN + 142, 5, 4),
    Presence::Fixed(Labels::Numbered("", 1)),
    LIMIT_COLUMNS,
);

const DTMF_COLUMNS: &[Field] =
    &[Field::new("code", "Code", 0, Kind::Text(DTMF)).store(Store::Counted { len: 15 })];

const DTMF_CODES: Table = Table::new(
    "dtmf_codes",
    "DTMF codes",
    (MAIN + 522, 16, 20),
    Presence::Fixed(Labels::Names(&[
        "1",
        "2",
        "3",
        "4",
        "5",
        "6",
        "7",
        "8",
        "9",
        "10",
        "11",
        "12",
        "13",
        "14",
        "15",
        "16",
        "Remote stun",
        "Remote kill",
        "Remote wake",
        "Remote monitor",
    ])),
    DTMF_COLUMNS,
);

const MESSAGE_COLUMNS: &[Field] =
    &[
        Field::new("text", "Text", 56, Kind::Text("")).store(Store::Gbk {
            len: 160,
            end: 0xff,
        }),
    ];

const QUICK_MESSAGES: Table = Table::new(
    "messages",
    "Quick messages",
    (MESSAGES, 0x100, 16),
    Presence::ZeroBytes(MESSAGES, 0x100),
    MESSAGE_COLUMNS,
)
.fresh(0xff);

const SIDEBAND: Kind = Kind::List(&["AM", "LSB", "USB", "CW"]);
const AM_STEP: Kind = Kind::List(&["1 kHz", "5 kHz", "9 kHz", "10 kHz"]);
const AM_WIDTH: Kind = Kind::List(&["0.5 kHz", "1 kHz", "1.2 kHz", "2.2 kHz", "3 kHz", "4 kHz"]);
const AM_GAIN: Kind = Kind::Steps(&[(0, "Automatic")], Scale::new(1, 38, "").times(-1).from(1));
const BEAT: Kind = Kind::Number(Scale::new(-32_767, 32_767, "Hz"));

const STATION_COLUMNS: &[Field] = &[
    Field::new("name", "Name", 30, Kind::Text("")).store(Store::Gbk { len: 16, end: 0xff }),
    Field::new(
        "band",
        "Band",
        0,
        Kind::List(&["FM", "Short wave", "Medium wave", "Long wave"]),
    ),
    Field::new("fm", "FM", 1, FM_BAND).store(Store::Word),
    Field::new("short", "Short wave", 9, AM_BAND).store(Store::Word),
    Field::new("short_mode", "Short wave mode", 3, SIDEBAND),
    Field::new("short_step", "Short wave step", 4, AM_STEP),
    Field::new("short_width", "Short wave bandwidth", 5, AM_WIDTH),
    Field::new("short_gain", "Short wave gain", 6, AM_GAIN),
    Field::new("short_bfo", "Short wave BFO", 7, BEAT).store(Store::Signed),
    Field::new("medium", "Medium wave", 18, AM_BAND).store(Store::Word),
    Field::new("medium_mode", "Medium wave mode", 12, SIDEBAND),
    Field::new("medium_step", "Medium wave step", 13, AM_STEP),
    Field::new("medium_width", "Medium wave bandwidth", 14, AM_WIDTH),
    Field::new("medium_gain", "Medium wave gain", 15, AM_GAIN),
    Field::new("medium_bfo", "Medium wave BFO", 16, BEAT).store(Store::Signed),
    Field::new("long", "Long wave", 27, AM_BAND).store(Store::Word),
    Field::new("long_mode", "Long wave mode", 21, SIDEBAND),
    Field::new("long_step", "Long wave step", 22, AM_STEP),
    Field::new("long_width", "Long wave bandwidth", 23, AM_WIDTH),
    Field::new("long_gain", "Long wave gain", 24, AM_GAIN),
    Field::new("long_bfo", "Long wave BFO", 25, BEAT).store(Store::Signed),
];

const STATIONS: Table = Table::new(
    "stations",
    "Stations",
    (FM, 48, 80),
    Presence::Filled,
    STATION_COLUMNS,
);

const CHANNEL: &[Field] = &[
    Field::new("timeout", "TX time-out", 0x02, TIMES).bits(0, 6),
    Field::new(
        "modulation",
        "Modulation",
        0x04,
        Kind::List(&["FM", "AM", "SSB"]),
    )
    .bits(4, 2),
    Field::new(
        "tail_tone",
        "Tail tone",
        0x03,
        Kind::List(&["Off", "55 Hz", "120°", "180°", "240°"]),
    )
    .bits(0, 3),
    Field::new(
        "tone_select",
        "Tone decode",
        0x04,
        Kind::List(&[
            "Normal",
            "Encrypted 1",
            "Encrypted 2",
            "Encrypted 3",
            "Decode",
        ]),
    )
    .bits(1, 3),
    Field::new(
        "scrambler",
        "Scrambler",
        0x01,
        Kind::List(&["Off", "1", "2", "3", "4", "5", "6", "7", "8"]),
    )
    .bits(0, 4),
    Field::flag("no_scan", "Leave out of scan", 0x03, 7),
    Field::flag("promiscuous", "Promiscuous", 0x00, 0),
    Field::flag("tx_only", "TX only", 0x00, 5),
    Field::flag("dual_slot", "Direct dual slot", 0x00, 2),
    Field::new(
        "mute_code",
        "Mute code",
        0x1a,
        Kind::Number(Scale::new(0, 4294967295, "")),
    )
    .store(Store::Long),
];

/// Everything the RT-4D keeps besides its channels, zones, contacts, lists and keys.
pub static SETTINGS: Settings = Settings {
    sections: &[
        DISPLAY, KEYS, SIDES, RADIO, SPECTRUM, ANALOGUE, DIGITAL, TONES, TEXTS, BROADCAST,
    ],
    channel: CHANNEL,
    contact: &[],
};
