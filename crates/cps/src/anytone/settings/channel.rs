use sdrmm_wire::cps::RadioSettingList;

use super::nxdn::NXDN_CHANNEL;
use crate::settings::{Field, Kind, Labels, Presence, Scale, Section, Store, TENS_OF_HERTZ, Table};

const VFO: u32 = 0x01f8_1000;
const CODE_ROW: Kind = Kind::Number(Scale::new(0, 99, "").from(1));
const TONE5_ID: Kind = Kind::Steps(&[(0, "Off")], Scale::new(1, 100, ""));
const CONTACT: Kind = Kind::Entry {
    list: RadioSettingList::Contacts,
    first: 0,
    others: &[(9999, "None")],
};

pub const CHANNEL: &[Field] = &[
    Field::flag("talkaround", "Talkaround", 0x09, 7),
    Field::flag("reverse", "Reverse", 0x09, 4),
    Field::flag("call_confirm", "Private call confirm", 0x09, 6),
    Field::flag("sms_confirm", "Message confirm", 0x21, 1),
    Field::new(
        "dual_slot",
        "Direct dual slot",
        0x21,
        Kind::List(&["Off", "Both slots", "Split 1", "Split 2"]),
    )
    .bits(2, 2),
    Field::flag("slot_suit", "Either slot", 0x21, 4),
    Field::new(
        "squelch_by",
        "Squelch opens by",
        0x19,
        Kind::List(&["Carrier", "Tone"]),
    )
    .bits(4, 2),
    Field::new(
        "ptt_id",
        "PTT ID",
        0x19,
        Kind::List(&["Off", "Start", "End", "Both"]),
    )
    .bits(0, 2),
    Field::new(
        "signal",
        "Signalling",
        0x1a,
        Kind::List(&["Off", "DTMF", "2-tone", "5-tone"]),
    )
    .bits(4, 2),
    Field::new("tone2_call", "2-tone call", 0x1d, CODE_ROW),
    Field::new("tone5_call", "5-tone call", 0x1e, CODE_ROW),
    Field::new("dtmf_code", "DTMF code", 0x1f, CODE_ROW),
    Field::new("tone2_decode", "2-tone decoder", 0x12, CODE_ROW),
    Field::new(
        "tx_color_code",
        "TX color code",
        0x43,
        Kind::Number(Scale::new(0, 15, "")),
    ),
    Field::flag("lone_worker", "Lone worker", 0x21, 7),
    Field::flag("auto_scan", "Scan when selected", 0x34, 4),
    Field::flag("ranging", "Ranging", 0x34, 0),
    Field::flag("no_roaming", "Leave out of roaming", 0x34, 2),
    Field::flag("no_data_ack", "No data confirm", 0x34, 3),
    Field::flag("direct", "Direct mode", 0x34, 1),
    Field::flag("idle_tx", "Idle TX", 0x34, 5),
    Field::flag("compander", "Compander", 0x34, 6),
    Field::flag("ignore_crc", "Ignore CRC", 0x34, 7),
    Field::flag("aprs_receive", "APRS receive", 0x21, 5),
    Field::new(
        "aprs_report",
        "APRS report",
        0x35,
        Kind::List(&["Off", "FM", "DMR"]),
    ),
    Field::new(
        "aprs_fm_ptt",
        "APRS on FM PTT",
        0x36,
        Kind::List(&["Off", "Start", "End"]),
    ),
    Field::on_off("aprs_dmr_ptt", "APRS on DMR PTT", 0x37),
    Field::new(
        "aprs_dmr_row",
        "APRS DMR report",
        0x38,
        Kind::Number(Scale::new(0, 7, "").from(1)),
    ),
    Field::new(
        "aprs_frequency",
        "APRS frequency",
        0x3c,
        Kind::Number(Scale::new(0, 7, "").from(1)),
    ),
    Field::flag("aprs_mute", "Mute APRS", 0x3b, 3),
    Field::new(
        "correction",
        "Frequency correction",
        0x39,
        Kind::Number(Scale::new(0, 255, "")),
    ),
    Field::flag("talker_alias", "Send talker alias", 0x3b, 4),
    Field::flag("no_sms", "No messages", 0x3b, 2),
    Field::flag("tx_interrupt", "TX interrupt", 0x3b, 6),
    Field::new("tone5_start_id", "5-tone at start", 0x40, TONE5_ID),
    Field::new("tone5_end_id", "5-tone at end", 0x41, TONE5_ID),
    Field::new(
        "basic_key",
        "Common encryption code",
        0x3a,
        Kind::Steps(&[(0, "None")], Scale::new(1, 32, "")),
    ),
    Field::flag("random_key", "Random key", 0x3b, 1),
    Field::flag("many_keys", "Try all keys", 0x3b, 0),
    Field::new(
        "scrambler",
        "Scrambler",
        0x3e,
        Kind::List(&[
            "Off",
            "3.5 kHz",
            "3.39 kHz",
            "3.3 kHz",
            "3.29 kHz",
            "3.2 kHz",
            "3.1 kHz",
            "3.0 kHz",
            "2.9 kHz",
            "2.8 kHz",
            "2.7 kHz",
            "2.6 kHz",
            "2.5 kHz",
            "4.095 kHz",
            "3.458 kHz",
        ]),
    ),
    Field::new(
        "scrambler_custom",
        "Custom scrambler",
        0x3f,
        Kind::List(&[
            "1.3 kHz", "1.4 kHz", "1.5 kHz", "1.6 kHz", "1.7 kHz", "1.8 kHz", "1.9 kHz", "2.1 kHz",
            "2.2 kHz", "2.3 kHz", "2.4 kHz", "2.5 kHz", "2.6 kHz", "2.7 kHz", "2.8 kHz", "2.9 kHz",
            "3.0 kHz", "3.1 kHz", "3.2 kHz", "3.3 kHz", "3.4 kHz", "3.5 kHz", "3.6 kHz", "3.7 kHz",
            "3.8 kHz", "3.9 kHz", "4.0 kHz", "4.1 kHz",
        ]),
    ),
    NXDN_CHANNEL[0],
    NXDN_CHANNEL[1],
    NXDN_CHANNEL[2],
    NXDN_CHANNEL[3],
    NXDN_CHANNEL[4],
    NXDN_CHANNEL[5],
    NXDN_CHANNEL[6],
    NXDN_CHANNEL[7],
    NXDN_CHANNEL[8],
    NXDN_CHANNEL[9],
    NXDN_CHANNEL[10],
];

const VFO_COLUMNS: &[Field] = &[
    Field::new("rx", "RX frequency", 0x00, TENS_OF_HERTZ).store(Store::BcdBig),
    Field::new("offset", "Offset", 0x04, TENS_OF_HERTZ).store(Store::BcdBig),
    Field::new("shift", "Shift", 0x08, Kind::List(&["None", "Up", "Down"])).bits(6, 2),
    Field::new(
        "mode",
        "Mode",
        0x08,
        Kind::List(&["FM", "DMR", "FM, DMR heard", "DMR, FM heard"]),
    )
    .bits(0, 2),
    Field::new(
        "power",
        "Power",
        0x08,
        Kind::List(&["Low", "Mid", "High", "Turbo"]),
    )
    .bits(2, 2),
    Field::new(
        "bandwidth",
        "Bandwidth",
        0x08,
        Kind::List(&["12.5 kHz", "25 kHz"]),
    )
    .bits(4, 2),
    Field::new(
        "tx_tone",
        "TX tone",
        0x09,
        Kind::List(&["None", "CTCSS", "DCS"]),
    )
    .bits(2, 2),
    Field::new("tx_ctcss", "TX CTCSS", 0x0a, Kind::Ctcss),
    Field::new("tx_dcs", "TX DCS", 0x0c, Kind::Dcs).store(Store::Word),
    Field::new(
        "rx_tone",
        "RX tone",
        0x09,
        Kind::List(&["None", "CTCSS", "DCS"]),
    )
    .bits(0, 2),
    Field::new("rx_ctcss", "RX CTCSS", 0x0b, Kind::Ctcss),
    Field::new("rx_dcs", "RX DCS", 0x0e, Kind::Dcs).store(Store::Word),
    Field::new(
        "color_code",
        "Color code",
        0x20,
        Kind::Number(Scale::new(0, 15, "")),
    ),
    Field::new("slot", "Slot", 0x21, Kind::List(&["1", "2"])).bits(0, 1),
    Field::new("contact", "Contact", 0x14, CONTACT).store(Store::Long),
];

pub const VFOS: Table = Table::new(
    "vfo",
    "VFO",
    (VFO, 0x80, 2),
    Presence::Fixed(Labels::Names(&["A", "B"])),
    VFO_COLUMNS,
);

pub const VFO_SETTINGS: Section = Section {
    id: "vfo",
    label: "VFO",
    base: VFO,
    fields: &[],
    tables: &[VFOS],
};
