use sdrmm_wire::cps::RadioSettingList;

use super::{
    lists::{GPS_ZONES, OFFSETS, ROAMING_CHANNELS, ROAMING_ZONES},
    nxdn::BASIC_KEYS,
    services::{CALLER_WHITELIST, TALKGROUP_WHITELIST},
};
use crate::settings::{Field, Kind, Labels, Presence, Scale, Section, Store, TENS_OF_HERTZ, Table};

pub const MAIN: u32 = 0x0350_0000;

const KEY_FUNCTIONS: Kind = Kind::List(&[
    "Off",
    "Voltage",
    "Power",
    "Talkaround",
    "Reverse",
    "Digital encryption",
    "Call",
    "VOX",
    "VFO / memory",
    "Sub PTT",
    "Scan",
    "AM/FM radio",
    "Alarm",
    "Record switch",
    "Record",
    "SMS",
    "Dial",
    "GPS information",
    "Monitor",
    "Main channel switch",
    "Hot key 1",
    "Hot key 2",
    "Hot key 3",
    "Hot key 4",
    "Hot key 5",
    "Hot key 6",
    "Work alone",
    "Nuisance delete",
    "Digital monitor",
    "Sub channel switch",
    "Priority zone",
    "VFO scan",
    "Mic sound quality",
    "Last call reply",
    "Channel type switch",
    "Ranging",
    "Roaming",
    "Channel ranging",
    "Maximum volume",
    "Slot switch",
    "APRS type switch",
    "Zone select",
    "Timed roaming",
    "APRS set",
    "Mute timing",
    "CTCSS/DCS set",
    "Tone burst",
    "Bluetooth",
    "GPS",
    "Channel name",
    "CTCSS/DCS scan",
    "APRS send",
    "Analogue APRS information",
    "GPS roaming",
    "Screen off",
    "Satellite prediction",
    "Squelch level",
    "NOAA monitor",
    "Channel settings",
    "RX noise reduction",
    "TX noise reduction",
    "Repeater",
    "Digital protocol",
    "Frequency sync",
    "Frequency step",
]);
const TIME_ZONES: Kind = Kind::List(&[
    "UTC-12:00",
    "UTC-11:00",
    "UTC-10:00",
    "UTC-09:00",
    "UTC-08:00",
    "UTC-07:00",
    "UTC-06:00",
    "UTC-05:00",
    "UTC-04:00",
    "UTC-03:30",
    "UTC-03:00",
    "UTC-02:00",
    "UTC-01:00",
    "UTC",
    "UTC+01:00",
    "UTC+02:00",
    "UTC+03:00",
    "UTC+03:30",
    "UTC+04:00",
    "UTC+04:30",
    "UTC+05:00",
    "UTC+05:30",
    "UTC+05:45",
    "UTC+06:00",
    "UTC+07:00",
    "UTC+08:00",
    "UTC+08:30",
    "UTC+09:00",
    "UTC+09:30",
    "UTC+10:00",
    "UTC+10:30",
    "UTC+11:00",
    "UTC+12:00",
    "UTC+13:00",
]);
const NAME_COLORS: Kind = Kind::List(&[
    "Orange",
    "Red",
    "Yellow",
    "Green",
    "Turquoise",
    "Blue",
    "White",
]);
const CALLER_COLORS: Kind = Kind::List(&[
    "Orange",
    "Red",
    "Yellow",
    "Green",
    "Turquoise",
    "Blue",
    "White",
    "Black",
]);
const STANDBY_COLORS: Kind = Kind::List(&[
    "White",
    "Black",
    "Orange",
    "Red",
    "Yellow",
    "Green",
    "Turquoise",
    "Blue",
]);
const MIC_GAIN: Kind = Kind::List(&["1", "2", "3", "4", "5", "Auto"]);
const REPEATER_SHIFT: Kind = Kind::List(&["Off", "Positive", "Negative"]);
const MAX_VOLUME: Kind = Kind::Steps(&[(0, "Indoor")], Scale::new(1, 8, ""));
const NOISE_REDUCTION: Kind = Kind::Steps(&[(0, "Off")], Scale::new(1, 5, ""));
const HANG_TIME: Kind = Kind::Steps(&[(31, "30 min")], Scale::new(1, 30, "s"));
const OFFSET_ROW: Kind = Kind::Steps(&[(255, "Off")], Scale::new(0, 127, "").from(1));
const MEMORY_OR_VFO: Kind = Kind::List(&["Channels", "VFO"]);
const CURRENT_ZONE: Kind = Kind::Entry {
    list: RadioSettingList::Zones,
    first: 0,
    others: &[],
};
const STARTUP_ZONE: Kind = Kind::Entry {
    list: RadioSettingList::Zones,
    first: 0,
    others: &[(255, "Last used")],
};
const STARTUP_CHANNEL: Kind = Kind::Steps(&[(255, "Last used")], Scale::new(0, 249, "").from(1));

const TONE_COLUMNS: &[Field] = &[
    Field::new(
        "tone_1",
        "Tone 1",
        0x000,
        Kind::Number(Scale::new(0, 5000, "Hz")),
    )
    .store(Store::Word),
    Field::new(
        "tone_2",
        "Tone 2",
        0x002,
        Kind::Number(Scale::new(0, 5000, "Hz")),
    )
    .store(Store::Word),
    Field::new(
        "tone_3",
        "Tone 3",
        0x004,
        Kind::Number(Scale::new(0, 5000, "Hz")),
    )
    .store(Store::Word),
    Field::new(
        "tone_4",
        "Tone 4",
        0x006,
        Kind::Number(Scale::new(0, 5000, "Hz")),
    )
    .store(Store::Word),
    Field::new(
        "tone_5",
        "Tone 5",
        0x008,
        Kind::Number(Scale::new(0, 5000, "Hz")),
    )
    .store(Store::Word),
    Field::new(
        "length_1",
        "Length 1",
        0x00a,
        Kind::Number(Scale::new(0, 1000, "")),
    )
    .store(Store::Word),
    Field::new(
        "length_2",
        "Length 2",
        0x00c,
        Kind::Number(Scale::new(0, 1000, "")),
    )
    .store(Store::Word),
    Field::new(
        "length_3",
        "Length 3",
        0x00e,
        Kind::Number(Scale::new(0, 1000, "")),
    )
    .store(Store::Word),
    Field::new(
        "length_4",
        "Length 4",
        0x010,
        Kind::Number(Scale::new(0, 1000, "")),
    )
    .store(Store::Word),
    Field::new(
        "length_5",
        "Length 5",
        0x012,
        Kind::Number(Scale::new(0, 1000, "")),
    )
    .store(Store::Word),
];
const ALERT_TONES: Table = Table::new(
    "alert_tones",
    "Alert tones",
    (MAIN + 0x72, 0x14, 3),
    Presence::Fixed(Labels::Names(&[
        "Talk permit",
        "Idle channel",
        "Call reset",
    ])),
    TONE_COLUMNS,
);
const CALL_TONES: Table = Table::new(
    "call_tones",
    "Call tones",
    (MAIN + 0x116, 0x14, 2),
    Presence::Fixed(Labels::Names(&["Call end", "All call"])),
    TONE_COLUMNS,
);

pub const DISPLAY: Section = Section {
    id: "display",
    label: "Display",
    base: MAIN,
    fields: &[
        Field::new(
            "display_mode",
            "Channel line shows",
            0x001,
            Kind::List(&["Channel name", "Frequency"]),
        ),
        Field::new(
            "brightness",
            "Brightness",
            0x026,
            Kind::Number(Scale::new(0, 4, "").from(1)),
        ),
        Field::new(
            "backlight_time",
            "Backlight",
            0x027,
            Kind::List(&[
                "Always", "5 s", "10 s", "15 s", "20 s", "25 s", "30 s", "1 min", "2 min", "3 min",
                "4 min", "5 min", "15 min", "30 min", "45 min", "60 min",
            ]),
        ),
        Field::new(
            "tx_backlight",
            "Backlight in TX",
            0x0e0,
            Kind::Steps(&[(0, "Off")], Scale::new(1, 30, "s")),
        ),
        Field::on_off("night_mode", "Night mode", 0x14d),
        Field::new(
            "menu_exit",
            "Leave menus after",
            0x037,
            Kind::Steps(&[], Scale::new(0, 11, "s").times(5).from(5)),
        ),
        Field::new(
            "last_caller",
            "Last caller",
            0x04d,
            Kind::List(&["Off", "ID", "Callsign", "ID and callsign"]),
        ),
        Field::on_off("keep_caller", "Keep last caller", 0x0e2)
            .help("Show the last caller after a channel change"),
        Field::new(
            "call_display",
            "Caller shown by",
            0x0af,
            Kind::List(&["Contact list", "Callsign", "Name"]),
        )
        .help("Contact list turns the talker alias off"),
        Field::new(
            "alias_priority",
            "Talker alias",
            0x0ed,
            Kind::List(&["Off", "Contact first", "Alias first"]),
        ),
        Field::new(
            "alias_format",
            "Alias sent as",
            0x0ee,
            Kind::List(&["ISO 8-bit", "ISO 7-bit", "Unicode"]),
        ),
        Field::on_off("current_contact", "Show contact", 0x0b9),
        Field::new(
            "channel_number",
            "Channel number",
            0x0b8,
            Kind::List(&["In the radio", "In the zone"]),
        ),
        Field::flag("show_channel_type", "Show channel type", 0x110, 0),
        Field::flag("show_slot", "Show time slot", 0x110, 1),
        Field::flag("show_color_code", "Show color code", 0x110, 2),
        Field::on_off("separate_display", "Separate display", 0x0e1)
            .help("Show both channels in areas of their own"),
        Field::on_off("volume_bar", "Volume bar", 0x047),
        Field::new(
            "standby_picture",
            "Background",
            0x0c1,
            Kind::List(&["Default", "Picture 1", "Picture 2"]),
        ),
        Field::new("standby_color", "Text color", 0x0c0, STANDBY_COLORS),
        Field::new("caller_color", "Caller color", 0x0bc, CALLER_COLORS),
        Field::new("channel_color_a", "Channel A color", 0x0e3, NAME_COLORS),
        Field::new("channel_color_b", "Channel B color", 0x109, NAME_COLORS),
        Field::new("zone_color_a", "Zone A color", 0x10d, NAME_COLORS),
        Field::new("zone_color_b", "Zone B color", 0x10e, NAME_COLORS),
        Field::on_off("clock", "Clock", 0x051),
        Field::new(
            "date_format",
            "Date",
            0x112,
            Kind::List(&["2026/1/31", "31/1/2026"]),
        ),
        Field::new("time_zone", "Time zone", 0x030, TIME_ZONES),
        Field::new(
            "language",
            "Language",
            0x005,
            Kind::List(&["English", "Chinese", "Russian"]),
        ),
    ],
    tables: &[],
};

pub const KEYS: Section = Section {
    id: "keys",
    label: "Keys",
    base: MAIN,
    fields: &[
        Field::new("pf1_short", "PF1 short", 0x010, KEY_FUNCTIONS),
        Field::new("pf1_long", "PF1 long", 0x041, KEY_FUNCTIONS),
        Field::new("pf2_short", "PF2 short", 0x011, KEY_FUNCTIONS),
        Field::new("pf2_long", "PF2 long", 0x042, KEY_FUNCTIONS),
        Field::new("pf3_short", "PF3 short", 0x012, KEY_FUNCTIONS),
        Field::new("pf3_long", "PF3 long", 0x043, KEY_FUNCTIONS),
        Field::new("p1_short", "P1 short", 0x013, KEY_FUNCTIONS),
        Field::new("p1_long", "P1 long", 0x044, KEY_FUNCTIONS),
        Field::new("p2_short", "P2 short", 0x014, KEY_FUNCTIONS),
        Field::new("p2_long", "P2 long", 0x045, KEY_FUNCTIONS),
        Field::new(
            "long_press",
            "Long press",
            0x046,
            Kind::Steps(&[], Scale::new(0, 4, "s").from(1)),
        ),
        Field::new(
            "key_lock",
            "Key lock",
            0x002,
            Kind::List(&["Manual", "Auto"]),
        ),
        Field::flag("lock_knob", "Lock knob", 0x0be, 0),
        Field::flag("lock_keypad", "Lock keypad", 0x0be, 1),
        Field::flag("lock_side_keys", "Lock side keys", 0x0be, 3),
        Field::flag("lock_forced", "Forced lock", 0x0be, 4),
        Field::new(
            "work_mode",
            "Working mode",
            0x034,
            Kind::List(&["Amateur", "Professional"]),
        )
        .help("Professional hides the VFO and most menus"),
        Field::on_off("sub_channel", "Sub channel", 0x02d).help("Listen on both channels"),
    ],
    tables: &[],
};

pub const SOUND: Section = Section {
    id: "sound",
    label: "Sound",
    base: MAIN,
    fields: &[
        Field::new("max_volume", "Maximum volume", 0x03b, MAX_VOLUME),
        Field::new("max_headphone", "Maximum headphones", 0x052, MAX_VOLUME),
        Field::new("dmr_mic_gain", "DMR mic gain", 0x00f, MIC_GAIN),
        Field::new("fm_mic_gain", "FM mic gain", 0x113, MIC_GAIN),
        Field::new("nx_mic_gain", "NXDN mic gain", 0x153, MIC_GAIN),
        Field::new(
            "audio_profile",
            "Audio profile",
            0x057,
            Kind::List(&["Normal", "Mic enhance", "Indoor", "Outdoor"]),
        ),
        Field::new("rx_noise", "RX noise reduction", 0x148, NOISE_REDUCTION),
        Field::new("tx_noise", "TX noise reduction", 0x149, NOISE_REDUCTION),
        Field::on_off("rx_drc", "RX level control", 0x147),
        Field::on_off("sub_speaker_tx", "Hear B while sending", 0x15b),
        Field::on_off("key_tone", "Key tone", 0x000),
        Field::on_off("startup_tone", "Start-up tone", 0x039),
        Field::new(
            "talk_permit",
            "Talk permit tone",
            0x031,
            Kind::List(&["Off", "DMR", "FM", "Both"]),
        ),
        Field::on_off("call_reset", "Call reset tone", 0x032),
        Field::new(
            "dmr_idle",
            "DMR idle tone",
            0x036,
            Kind::List(&["Off", "Type 1", "Type 2", "Type 3"]),
        ),
        Field::on_off("fm_idle", "FM idle tone", 0x111),
        Field::on_off("sms_alert", "Message tone", 0x029),
        Field::on_off("call_alert", "Call tone", 0x02f),
        Field::new(
            "mute_time",
            "Mute for",
            0x0e8,
            Kind::Steps(&[], Scale::new(0, 254, "min").from(1)),
        ),
        Field::on_off("record", "Recording", 0x022),
        Field::new(
            "record_delay",
            "Recording delay",
            0x0ae,
            Kind::Number(Scale::new(0, 255, "")),
        ),
    ],
    tables: &[ALERT_TONES, CALL_TONES],
};

pub const POWER: Section = Section {
    id: "power",
    label: "Power and start-up",
    base: MAIN,
    fields: &[
        Field::new(
            "auto_off",
            "Auto power off",
            0x003,
            Kind::List(&["Off", "10 min", "30 min", "60 min", "120 min"]),
        ),
        Field::new(
            "auto_off_calls",
            "Calls restart it",
            0x10f,
            Kind::List(&["Yes", "No"]),
        ),
        Field::new(
            "power_save",
            "Power save",
            0x00b,
            Kind::List(&["Off", "1:1", "2:1"]),
        ),
        Field::new(
            "tx_timeout",
            "TX time-out",
            0x004,
            Kind::Steps(&[(0, "Off")], Scale::new(1, 8, "s").times(30)),
        ),
        Field::on_off("timeout_warning", "Time-out warning", 0x10b),
        Field::on_off("tx_agc", "TX power control", 0x10c),
        Field::new(
            "startup_screen",
            "Start-up screen",
            0x006,
            Kind::List(&["Default", "Text", "Picture"]),
        ),
        Field::new("startup_line_1", "Start-up line 1", 0x900, Kind::Text(""))
            .store(Store::Utf16 { units: 14 }),
        Field::new("startup_line_2", "Start-up line 2", 0x920, Kind::Text(""))
            .store(Store::Utf16 { units: 14 }),
        Field::new(
            "startup_volume",
            "Start-up volume",
            0x155,
            Kind::List(&["Fixed", "As the knob is"]),
        ),
        Field::new("startup_level", "Fixed volume", 0x156, Kind::Level(1, 15)),
        Field::on_off("startup_fixed", "Start on a channel", 0x0d6),
        Field::new("startup_zone_a", "Start zone A", 0x0d7, STARTUP_ZONE),
        Field::new(
            "startup_channel_a",
            "Start channel A",
            0x0d9,
            STARTUP_CHANNEL,
        )
        .help("Its place in the zone"),
        Field::new("startup_zone_b", "Start zone B", 0x0d8, STARTUP_ZONE),
        Field::new(
            "startup_channel_b",
            "Start channel B",
            0x0da,
            STARTUP_CHANNEL,
        )
        .help("Its place in the zone"),
        Field::on_off("startup_reset", "Reset at start", 0x0ea)
            .help("Lets a key held at power-on reset the radio"),
        Field::on_off("password_on", "Power-on password", 0x007)
            .personal()
            .help("Asked for at every start, and before the radio can be programmed"),
        Field::new("password", "Password", 0x940, Kind::Text("0123456789"))
            .store(Store::Latin { len: 8, end: 0xff })
            .personal(),
    ],
    tables: &[],
};

pub const FM: Section = Section {
    id: "fm",
    label: "FM and VFO",
    base: MAIN,
    fields: &[
        Field::new("squelch_a", "Squelch A", 0x009, Kind::Level(0, 5)),
        Field::new("squelch_b", "Squelch B", 0x00a, Kind::Level(0, 5)),
        Field::new(
            "step",
            "Frequency step",
            0x008,
            Kind::List(&[
                "2.5 kHz", "5 kHz", "6.25 kHz", "8.33 kHz", "10 kHz", "12.5 kHz", "20 kHz",
                "25 kHz", "30 kHz", "50 kHz",
            ]),
        ),
        Field::new(
            "tail_tone",
            "Tail tone",
            0x017,
            Kind::List(&["Off", "Silent", "120°", "180°", "240°", "55 Hz"]),
        ),
        Field::new(
            "tail_no_tone",
            "Tail without CTCSS",
            0x018,
            Kind::List(&["Off", "55.2 Hz", "259.2 Hz"]),
        ),
        Field::new(
            "tail_time",
            "Tail length",
            0x106,
            Kind::Number(Scale::new(1, 99, "ms").times(10)),
        ),
        Field::on_off("dcs_tail", "DCS tail", 0x14a),
        Field::new(
            "tone_burst",
            "Tone burst",
            0x02e,
            Kind::List(&["1000 Hz", "1450 Hz", "1750 Hz", "2100 Hz"]),
        ),
        Field::new(
            "dtmf_speed",
            "DTMF digit length",
            0x023,
            Kind::List(&["50 ms", "100 ms", "200 ms", "300 ms", "500 ms"]),
        ),
        Field::new(
            "fm_hold",
            "FM call hold",
            0x050,
            Kind::Number(Scale::new(0, 30, "s")),
        ),
        Field::new("vox", "VOX", 0x00c, Kind::List(&["Off", "1", "2", "3"])),
        Field::new(
            "vox_delay",
            "VOX delay",
            0x00d,
            Kind::Number(Scale::new(0, 24, "s").from(5).decimals(1)),
        ),
        Field::new(
            "vox_mic",
            "VOX microphone",
            0x033,
            Kind::List(&["Built-in", "External", "Both"]),
        ),
        Field::new(
            "vfo_scan",
            "VFO scan",
            0x00e,
            Kind::List(&["Time", "Carrier", "Search"]),
        ),
        Field::new("uhf_scan_from", "UHF scan from", 0x058, TENS_OF_HERTZ).store(Store::Long),
        Field::new("uhf_scan_to", "UHF scan to", 0x05c, TENS_OF_HERTZ).store(Store::Long),
        Field::new("vhf_scan_from", "VHF scan from", 0x060, TENS_OF_HERTZ).store(Store::Long),
        Field::new("vhf_scan_to", "VHF scan to", 0x064, TENS_OF_HERTZ).store(Store::Long),
        Field::new(
            "noaa_alert",
            "NOAA alert",
            0x0ef,
            Kind::List(&["Off", "On"]),
        ),
        Field::on_off("noaa_scan", "NOAA scan", 0x158),
        Field::on_off("fm_radio_monitor", "Watch channels on FM radio", 0x02b),
        Field::new("am_squelch", "Airband squelch", 0x142, Kind::Level(0, 5)),
        Field::new(
            "am_offset",
            "Airband offset",
            0x141,
            Kind::List(&["Off", "On"]),
        ),
        Field::new(
            "am_step",
            "Airband step",
            0x159,
            Kind::Number(Scale::new(0, 9, "")),
        ),
    ],
    tables: &[],
};

pub const DMR: Section = Section {
    id: "dmr",
    label: "DMR",
    base: MAIN,
    fields: &[
        Field::new("group_hang", "Group call hang", 0x019, HANG_TIME),
        Field::new("private_hang", "Private call hang", 0x01a, HANG_TIME),
        Field::new("dial_group_hang", "Dialled group hang", 0x107, HANG_TIME),
        Field::new(
            "dial_private_hang",
            "Dialled private hang",
            0x108,
            HANG_TIME,
        ),
        Field::new(
            "voice_headers",
            "Voice headers",
            0x01b,
            Kind::Number(Scale::new(2, 10, "")),
        ),
        Field::new(
            "preamble",
            "TX preamble",
            0x01c,
            Kind::Number(Scale::new(5, 40, "ms").times(60)),
        ),
        Field::new(
            "sms_format",
            "Message format",
            0x0c3,
            Kind::List(&["Motorola", "Hytera", "DMR standard"]),
        ),
        Field::new(
            "digital_monitor",
            "Digital monitor",
            0x049,
            Kind::List(&["Off", "One slot", "Both slots"]),
        ),
        Field::new(
            "monitor_cc",
            "Monitor color code",
            0x04a,
            Kind::List(&["Any", "Same"]),
        ),
        Field::new(
            "monitor_id",
            "Monitor ID",
            0x04b,
            Kind::List(&["Any", "Same"]),
        ),
        Field::on_off("monitor_hold", "Monitor holds slot", 0x04c),
        Field::on_off("missed_own", "Hide own missed calls", 0x038),
        Field::on_off("send_own_book", "Send own ID with contacts", 0x0d5),
        Field::new(
            "encryption",
            "Encryption",
            0x10a,
            Kind::List(&["Common", "AES and ARC4"]),
        ),
        Field::on_off("remote_kill", "Accept remote kill", 0x03c),
        Field::on_off("remote_monitor", "Accept remote monitor", 0x03e),
        Field::on_off("remote_position", "Answer position requests", 0x03f),
        Field::new(
            "protocol",
            "Digital protocol",
            0x152,
            Kind::List(&["DMR", "NXDN"]),
        ),
        Field::new(
            "protocol_at_start",
            "Protocol at start",
            0x154,
            Kind::List(&["As left", "DMR", "NXDN"]),
        ),
        Field::on_off("own_id_everywhere", "One ID on every channel", 0x18_4026),
    ],
    tables: &[BASIC_KEYS],
};

/// Where the radio stands when it starts. It keeps these up to date itself.
pub const STATE: Section = Section {
    id: "state",
    label: "Current state",
    base: MAIN,
    fields: &[
        Field::new("main_side", "Main channel", 0x02c, Kind::List(&["A", "B"])),
        Field::new("side_a", "A works on", 0x015, MEMORY_OR_VFO),
        Field::new("side_b", "B works on", 0x016, MEMORY_OR_VFO),
        Field::new("zone_a", "Zone A", 0x01f, CURRENT_ZONE),
        Field::new("zone_b", "Zone B", 0x020, CURRENT_ZONE),
        Field::new("priority_zone_a", "Priority zone A", 0x06f, STARTUP_ZONE),
        Field::new("priority_zone_b", "Priority zone B", 0x070, STARTUP_ZONE),
        Field::new(
            "roaming_zone",
            "Roaming zone",
            0x0db,
            Kind::Row {
                table: "roaming_zones",
                none: 0xff,
            },
        ),
        Field::on_off("broadcast", "Broadcast radio", 0x021),
        Field::new("fm_side", "FM radio works on", 0x01e, MEMORY_OR_VFO),
        Field::new(
            "fm_station",
            "FM station",
            0x01d,
            Kind::Row {
                table: "fm_stations",
                none: 0xff,
            },
        ),
        Field::new("air_side", "Airband works on", 0x13f, MEMORY_OR_VFO),
        Field::new(
            "air_zone",
            "Airband zone",
            0x140,
            Kind::Row {
                table: "air_zones",
                none: 0xff,
            },
        ),
        Field::on_off("noaa", "NOAA monitor", 0x157),
        Field::new(
            "noaa_channel",
            "NOAA channel",
            0x13e,
            Kind::Number(Scale::new(0, 9, "").from(1)),
        ),
    ],
    tables: &[],
};

pub const REPEATER: Section = Section {
    id: "repeater",
    label: "Repeater and roaming",
    base: MAIN,
    fields: &[
        Field::new("shift_a", "Auto repeater A", 0x048, REPEATER_SHIFT),
        Field::new("shift_b", "Auto repeater B", 0x0d4, REPEATER_SHIFT),
        Field::new("uhf_offset_1", "UHF offset 1", 0x068, OFFSET_ROW).help("A row of the offsets"),
        Field::new("vhf_offset_1", "VHF offset 1", 0x069, OFFSET_ROW).help("A row of the offsets"),
        Field::new("vhf_from_1", "VHF 1 from", 0x0c4, TENS_OF_HERTZ).store(Store::Long),
        Field::new("vhf_to_1", "VHF 1 to", 0x0c8, TENS_OF_HERTZ).store(Store::Long),
        Field::new("uhf_from_1", "UHF 1 from", 0x0cc, TENS_OF_HERTZ).store(Store::Long),
        Field::new("uhf_to_1", "UHF 1 to", 0x0d0, TENS_OF_HERTZ).store(Store::Long),
        Field::new("uhf_offset_2", "UHF offset 2", 0x0f1, OFFSET_ROW).help("A row of the offsets"),
        Field::new("vhf_offset_2", "VHF offset 2", 0x0f2, OFFSET_ROW).help("A row of the offsets"),
        Field::new("vhf_from_2", "VHF 2 from", 0x0f4, TENS_OF_HERTZ).store(Store::Long),
        Field::new("vhf_to_2", "VHF 2 to", 0x0f8, TENS_OF_HERTZ).store(Store::Long),
        Field::new("uhf_from_2", "UHF 2 from", 0x0fc, TENS_OF_HERTZ).store(Store::Long),
        Field::new("uhf_to_2", "UHF 2 to", 0x100, TENS_OF_HERTZ).store(Store::Long),
        Field::on_off("repeater_check", "Repeater check", 0x0dc),
        Field::new(
            "check_interval",
            "Check every",
            0x0dd,
            Kind::Steps(&[], Scale::new(0, 9, "s").times(5).from(5)),
        ),
        Field::new(
            "check_retries",
            "Check retries",
            0x0de,
            Kind::Number(Scale::new(0, 9, "").from(1)),
        ),
        Field::new(
            "out_of_range",
            "Out of range",
            0x0e4,
            Kind::List(&["Off", "Bell", "Voice"]),
        ),
        Field::new(
            "out_of_range_times",
            "Out of range notices",
            0x0e9,
            Kind::Number(Scale::new(0, 9, "").from(1)),
        ),
        Field::on_off("auto_roaming", "Auto roaming", 0x0e6),
        Field::new(
            "roaming_start",
            "Roaming starts",
            0x0df,
            Kind::List(&["At fixed times", "Out of range"]),
        ),
        Field::new(
            "roaming_period",
            "Roam every",
            0x0ba,
            Kind::Number(Scale::new(0, 255, "min").from(1)),
        ),
        Field::new(
            "roaming_wait",
            "Roaming wait",
            0x0bf,
            Kind::Steps(&[(0, "None")], Scale::new(1, 30, "s")),
        ),
        Field::on_off("repeater_mode", "Repeater mode", 0x143)
            .help("The radio works as a repeater and little else"),
        Field::on_off("repeater_cc", "Repeater checks color code", 0x144),
        Field::new(
            "repeater_slot_a",
            "Repeater slot A",
            0x145,
            Kind::Number(Scale::new(0, 3, "")),
        ),
        Field::new(
            "repeater_slot_b",
            "Repeater slot B",
            0x146,
            Kind::Number(Scale::new(0, 3, "")),
        ),
        Field::on_off("repeater_whitelist", "Repeater whitelist", 0x15a),
    ],
    tables: &[
        OFFSETS,
        ROAMING_CHANNELS,
        ROAMING_ZONES,
        TALKGROUP_WHITELIST,
        CALLER_WHITELIST,
    ],
};

pub const GPS: Section = Section {
    id: "gps",
    label: "GPS",
    base: MAIN,
    fields: &[
        Field::on_off("gps", "GPS", 0x028),
        Field::new(
            "gps_system",
            "Satellites",
            0x105,
            Kind::List(&[
                "GPS",
                "BeiDou",
                "GPS and BeiDou",
                "GLONASS",
                "GPS and GLONASS",
                "BeiDou and GLONASS",
                "All",
            ]),
        ),
        Field::new(
            "distance_unit",
            "Distance",
            0x0bd,
            Kind::List(&["Metric", "Imperial"]),
        ),
        Field::new(
            "ranging_interval",
            "Ranging every",
            0x0b5,
            Kind::Number(Scale::new(5, 255, "s")),
        ),
        Field::on_off("gps_roaming", "GPS roaming", 0x114),
        Field::on_off("gps_text_on", "Send position text", 0x053),
        Field::new("gps_text", "Position text", 0x1280, Kind::Text(""))
            .store(Store::Utf16 { units: 32 }),
    ],
    tables: &[GPS_ZONES],
};

pub const BLUETOOTH: Section = Section {
    id: "bluetooth",
    label: "Bluetooth",
    base: MAIN,
    fields: &[
        Field::on_off("bluetooth", "Bluetooth", 0x0b1),
        Field::on_off("bt_speaker", "Built-in speaker too", 0x0b3),
        Field::new(
            "bt_mic",
            "Mic gain",
            0x0b6,
            Kind::Number(Scale::new(0, 4, "").from(1)),
        ),
        Field::new(
            "bt_volume",
            "Speaker gain",
            0x0b7,
            Kind::Number(Scale::new(0, 4, "").from(1)),
        ),
        Field::new(
            "bt_hold",
            "Hold time",
            0x0eb,
            Kind::Steps(
                &[(0, "Off"), (31, "60 s"), (32, "120 s"), (33, "Endless")],
                Scale::new(1, 30, "s"),
            ),
        ),
        Field::new(
            "bt_rx_delay",
            "RX delay",
            0x0ec,
            Kind::List(&[
                "30 ms", "1.0 s", "1.5 s", "2.0 s", "2.5 s", "3.0 s", "3.5 s", "4.0 s", "4.5 s",
                "5.0 s", "5.5 s",
            ]),
        ),
        Field::on_off("bt_ptt_hold", "PTT hold", 0x0f0),
        Field::new(
            "bt_ptt_sleep",
            "PTT sleep",
            0x104,
            Kind::List(&["Never", "1 min", "2 min", "3 min", "4 min"]),
        ),
        Field::on_off("bt_noise_before", "Noise reduction in", 0x14b),
        Field::on_off("bt_noise_after", "Noise reduction out", 0x14c),
    ],
    tables: &[],
};
