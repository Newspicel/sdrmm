use std::cmp::Ordering;

use sdrmm_wire::cps::{
    Admit, Bandwidth, Channel, ChannelMode, ConversionIssue, DmrChannel, FmChannel, IssueScope,
    IssueSeverity, Power, TimeSlot, Tone,
};

use super::keys::KeySlots;
use crate::{
    bits::{
        get_bcd8_be, get_bit, get_bits, get_u8, get_u16_le, get_u32_le, is_erased, read_utf16,
        set_bcd8_be, set_bit, set_bits, set_u8, set_u16_le, set_u32_le, write_utf16,
    },
    catalog::{Catalog, SlotNames, UniqueNames},
    tones::{
        ctcss_from_index, ctcss_index, dcs_from_binary, dcs_to_binary, describe,
        nearest_ctcss_index,
    },
};

pub const CHANNEL_SIZE: usize = 0x80;
pub const NAME_UNITS: usize = 16;

const RX_FREQUENCY: usize = 0x0000;
const TX_OFFSET: usize = 0x0004;
const MODE_FLAGS: usize = 0x0008;
const SIGNALING_FLAGS: usize = 0x0009;
const TX_CTCSS: usize = 0x000a;
const RX_CTCSS: usize = 0x000b;
const TX_DCS: usize = 0x000c;
const RX_DCS: usize = 0x000e;
const CUSTOM_CTCSS: usize = 0x0010;
const CONTACT_INDEX: usize = 0x0014;
const RADIO_ID_INDEX: usize = 0x0018;
const ADMIT_FLAGS: usize = 0x001a;
const SCAN_LIST_INDEX: usize = 0x001b;
const GROUP_LIST_INDEX: usize = 0x001c;
const COLOR_CODE: usize = 0x0020;
const DMR_FLAGS: usize = 0x0021;
const TX_COLOR_CODE: usize = 0x0043;
const NAME: usize = 0x0044;

const MODE_BIT: u8 = 0;
const LEVEL_BIT: u8 = 2;
const ANALOGUE: u8 = 0;
/// Two more modes mix both; they count as digital and stay as they are.
const DIGITAL: u8 = 1;
const BANDWIDTH_BIT: u8 = 4;
const REPEATER_BIT: u8 = 6;

const TX_PROHIBIT_BIT: u8 = 5;
const RX_SIGNALING_BIT: u8 = 0;
const TX_SIGNALING_BIT: u8 = 2;
const SIGNALING_NONE: u8 = 0;
const SIGNALING_CTCSS: u8 = 1;
const SIGNALING_DCS: u8 = 2;

const ADMIT_BIT: u8 = 0;
const TIME_SLOT_BIT: u8 = 0;

const CUSTOM_CTCSS_INDEX: u8 = 0x33;
const NO_INDEX: u8 = 0xff;
/// The radio refuses to start over any higher number in a channel.
const NO_CONTACT: u32 = 9999;

#[must_use]
pub fn rx_hz(data: &[u8]) -> u64 {
    u64::from(get_bcd8_be(data, RX_FREQUENCY)) * 10
}

fn tx_hz(data: &[u8]) -> u64 {
    let offset = u64::from(get_bcd8_be(data, TX_OFFSET)) * 10;
    match get_bits(data, MODE_FLAGS, REPEATER_BIT, 2) {
        2 => rx_hz(data).saturating_sub(offset),
        1 => rx_hz(data).saturating_add(offset),
        _ => rx_hz(data),
    }
}

/// The transmit side follows, unless it was set apart on purpose.
/// What the settings call the color code a channel sends with, when it is another one.
pub const TX_COLOR_CODE_SETTING: &str = "tx_color_code";

#[must_use]
pub fn sends_as_it_hears(data: &[u8]) -> bool {
    get_u8(data, TX_COLOR_CODE) == get_u8(data, COLOR_CODE)
}

fn put_color_code(data: &mut [u8], color_code: u8) {
    let held = get_u8(data, COLOR_CODE);
    if held != color_code || get_u8(data, TX_COLOR_CODE) == held {
        set_u8(data, COLOR_CODE, color_code);
        set_u8(data, TX_COLOR_CODE, color_code);
    }
}

fn read_tone(data: &[u8], signaling: u8, ctcss_at: usize, dcs_at: usize) -> Option<Tone> {
    match signaling {
        SIGNALING_CTCSS => {
            let index = get_u8(data, ctcss_at);
            if index == CUSTOM_CTCSS_INDEX {
                return Some(Tone::Ctcss {
                    decihertz: get_u16_le(data, CUSTOM_CTCSS),
                });
            }
            ctcss_from_index(index).map(|decihertz| Tone::Ctcss { decihertz })
        }
        SIGNALING_DCS => {
            let raw = get_u16_le(data, dcs_at);
            Some(Tone::Dcs {
                code: dcs_from_binary(raw % 512),
                inverted: raw >= 512,
            })
        }
        _ => None,
    }
}

fn write_tone(data: &mut [u8], tone: Option<Tone>, mode_bit: u8, ctcss_at: usize, dcs_at: usize) {
    match tone {
        None => set_bits(data, SIGNALING_FLAGS, mode_bit, 2, SIGNALING_NONE),
        Some(Tone::Ctcss { decihertz }) => {
            set_bits(data, SIGNALING_FLAGS, mode_bit, 2, SIGNALING_CTCSS);
            let index = ctcss_index(decihertz);
            set_u8(data, ctcss_at, index.unwrap_or(CUSTOM_CTCSS_INDEX));
            if index.is_none() {
                set_u16_le(data, CUSTOM_CTCSS, decihertz);
            }
        }
        Some(Tone::Dcs { code, inverted }) => {
            set_bits(data, SIGNALING_FLAGS, mode_bit, 2, SIGNALING_DCS);
            set_u16_le(
                data,
                dcs_at,
                dcs_to_binary(code) + if inverted { 512 } else { 0 },
            );
        }
    }
}

fn custom_tone(tone: Option<Tone>) -> Option<u16> {
    match tone {
        Some(Tone::Ctcss { decihertz }) if ctcss_index(decihertz).is_none() => Some(decihertz),
        _ => None,
    }
}

/// A record holds one custom tone. Transmit keeps it, since that one opens the repeater.
pub fn share_custom_tone(channel: &mut Channel) -> Option<ConversionIssue> {
    let ChannelMode::Fm(fm) = &mut channel.mode else {
        return None;
    };
    let rx = custom_tone(fm.rx_tone)?;
    if custom_tone(fm.tx_tone)? == rx {
        return None;
    }
    let decihertz = ctcss_from_index(nearest_ctcss_index(rx))?;
    let nearest = Tone::Ctcss { decihertz };
    fm.rx_tone = Some(nearest);
    Some(
        ConversionIssue::new(
            IssueSeverity::Adjusted,
            IssueScope::Channel,
            format!(
                "this radio holds one custom tone per channel; using {}",
                describe(nearest)
            ),
        )
        .item(channel.name.as_str())
        .field("rx_tone"),
    )
}

fn power_from(raw: u8) -> Power {
    match raw {
        1 => Power::Mid,
        2 => Power::High,
        3 => Power::Max,
        _ => Power::Low,
    }
}

fn power_to(power: Power) -> u8 {
    match power {
        Power::Min | Power::Low => 0,
        Power::Mid => 1,
        Power::High => 2,
        Power::Max => 3,
    }
}

fn dmr_admit_from(raw: u8) -> Admit {
    match raw {
        1 => Admit::ChannelFree,
        2 => Admit::DifferentColorCode,
        3 => Admit::ColorCodeFree,
        _ => Admit::Always,
    }
}

fn dmr_admit_to(admit: Admit) -> u8 {
    match admit {
        Admit::Always => 0,
        Admit::ChannelFree | Admit::ToneFree => 1,
        Admit::DifferentColorCode => 2,
        Admit::ColorCodeFree => 3,
    }
}

fn fm_admit_from(raw: u8) -> Admit {
    match raw {
        1 => Admit::ToneFree,
        2 => Admit::ChannelFree,
        _ => Admit::Always,
    }
}

fn fm_admit_to(admit: Admit) -> u8 {
    match admit {
        Admit::Always => 0,
        Admit::ToneFree => 1,
        _ => 2,
    }
}

#[derive(Clone, Debug, Default)]
pub struct Links {
    pub contacts: SlotNames,
    pub group_lists: SlotNames,
    pub scan_lists: SlotNames,
    pub radio_ids: SlotNames,
    pub keys: KeySlots,
}

#[must_use]
pub fn decode(data: &[u8], links: &Links, names: &mut UniqueNames) -> Option<Channel> {
    if is_erased(data) || rx_hz(data) == 0 {
        return None;
    }
    let raw_name = read_utf16(data, NAME, NAME_UNITS);
    let digital = get_bits(data, MODE_FLAGS, MODE_BIT, 2) != ANALOGUE;
    let mode = if digital {
        ChannelMode::Dmr(DmrChannel {
            color_code: get_u8(data, COLOR_CODE).min(15),
            time_slot: if get_bit(data, DMR_FLAGS, TIME_SLOT_BIT) {
                TimeSlot::Two
            } else {
                TimeSlot::One
            },
            contact: match get_u32_le(data, CONTACT_INDEX) {
                NO_CONTACT.. => None,
                raw => Some(links.contacts.link(raw as usize, "contact")),
            },
            group_list: linked(data, GROUP_LIST_INDEX, &links.group_lists, "group list"),
            radio_id: links
                .radio_ids
                .name(usize::from(get_u8(data, RADIO_ID_INDEX))),
            key: links.keys.of_channel(data),
            admit: dmr_admit_from(get_bits(data, ADMIT_FLAGS, ADMIT_BIT, 2)),
        })
    } else {
        ChannelMode::Fm(FmChannel {
            bandwidth: if get_bit(data, MODE_FLAGS, BANDWIDTH_BIT) {
                Bandwidth::Wide
            } else {
                Bandwidth::Narrow
            },
            rx_tone: read_tone(
                data,
                get_bits(data, SIGNALING_FLAGS, RX_SIGNALING_BIT, 2),
                RX_CTCSS,
                RX_DCS,
            ),
            tx_tone: read_tone(
                data,
                get_bits(data, SIGNALING_FLAGS, TX_SIGNALING_BIT, 2),
                TX_CTCSS,
                TX_DCS,
            ),
            squelch: None,
            admit: fm_admit_from(get_bits(data, ADMIT_FLAGS, ADMIT_BIT, 2)),
        })
    };
    Some(Channel {
        name: names.claim(&raw_name, "Channel", NAME_UNITS),
        rx_hz: rx_hz(data),
        tx_hz: tx_hz(data),
        power: power_from(get_bits(data, MODE_FLAGS, LEVEL_BIT, 2)),
        rx_only: get_bit(data, SIGNALING_FLAGS, TX_PROHIBIT_BIT),
        timeout_s: None,
        scan_list: linked(data, SCAN_LIST_INDEX, &links.scan_lists, "scan list"),
        mode,
    })
}

fn put_shift(data: &mut [u8], channel: &Channel) {
    let direction = match channel.tx_hz.cmp(&channel.rx_hz) {
        Ordering::Equal => 0,
        Ordering::Greater => 1,
        Ordering::Less => 2,
    };
    let offset = channel.tx_hz.abs_diff(channel.rx_hz);
    set_bcd8_be(data, TX_OFFSET, (offset / 10) as u32);
    set_bits(data, MODE_FLAGS, REPEATER_BIT, 2, direction);
}

/// What a channel points at besides the entries it names.
pub struct Targets<'a> {
    pub catalog: &'a Catalog,
    /// The ID a channel without one of its own uses, by its place in the list.
    pub default_radio_id: u8,
    pub keys: &'a KeySlots,
}

/// What a new channel holds beyond zeros on a radio fresh from the factory.
const FACTORY: [(usize, u8); 4] = [(0x34, 0x08), (0x3f, 13), (0x66, 1), (0x6b, 0xff)];

pub fn start(data: &mut [u8]) {
    data.fill(0);
    for (at, value) in FACTORY {
        set_u8(data, at, value);
    }
}

pub fn encode(data: &mut [u8], channel: &Channel, targets: &Targets) {
    let catalog = targets.catalog;
    set_bcd8_be(data, RX_FREQUENCY, (channel.rx_hz / 10) as u32);
    if tx_hz(data) != channel.tx_hz {
        put_shift(data, channel);
    }
    set_bits(data, MODE_FLAGS, LEVEL_BIT, 2, power_to(channel.power));
    set_bit(data, SIGNALING_FLAGS, TX_PROHIBIT_BIT, channel.rx_only);
    set_u8(data, SCAN_LIST_INDEX, NO_INDEX);
    if let Some(index) = channel
        .scan_list
        .as_deref()
        .and_then(|name| catalog.scan_lists.index_of(name))
        .and_then(|index| u8::try_from(index).ok())
    {
        set_u8(data, SCAN_LIST_INDEX, index);
    }

    match &channel.mode {
        ChannelMode::Fm(fm) => {
            set_bits(data, MODE_FLAGS, MODE_BIT, 2, ANALOGUE);
            set_bit(
                data,
                MODE_FLAGS,
                BANDWIDTH_BIT,
                matches!(fm.bandwidth, Bandwidth::Wide),
            );
            write_tone(data, fm.rx_tone, RX_SIGNALING_BIT, RX_CTCSS, RX_DCS);
            write_tone(data, fm.tx_tone, TX_SIGNALING_BIT, TX_CTCSS, TX_DCS);
            set_bits(data, ADMIT_FLAGS, ADMIT_BIT, 2, fm_admit_to(fm.admit));
        }
        ChannelMode::Dmr(dmr) => {
            if get_bits(data, MODE_FLAGS, MODE_BIT, 2) == ANALOGUE {
                set_bits(data, MODE_FLAGS, MODE_BIT, 2, DIGITAL);
                set_bit(data, MODE_FLAGS, BANDWIDTH_BIT, false);
            }
            write_tone(data, None, RX_SIGNALING_BIT, RX_CTCSS, RX_DCS);
            write_tone(data, None, TX_SIGNALING_BIT, TX_CTCSS, TX_DCS);
            put_color_code(data, dmr.color_code.min(15));
            set_bit(
                data,
                DMR_FLAGS,
                TIME_SLOT_BIT,
                matches!(dmr.time_slot, TimeSlot::Two),
            );
            set_u32_le(
                data,
                CONTACT_INDEX,
                dmr.contact
                    .as_deref()
                    .and_then(|name| catalog.contacts.index_of(name))
                    .filter(|index| *index < NO_CONTACT)
                    .unwrap_or(NO_CONTACT),
            );
            let group_list = dmr
                .group_list
                .as_deref()
                .and_then(|name| catalog.group_lists.index_of(name))
                .and_then(|index| u8::try_from(index).ok());
            set_u8(data, GROUP_LIST_INDEX, group_list.unwrap_or(NO_INDEX));
            set_u8(
                data,
                RADIO_ID_INDEX,
                dmr.radio_id
                    .as_deref()
                    .and_then(|name| catalog.radio_ids.index_of(name))
                    .and_then(|index| u8::try_from(index).ok())
                    .unwrap_or(targets.default_radio_id),
            );
            if !targets.keys.is_empty() {
                targets.keys.put_channel(data, dmr.key.as_deref());
            }
            set_bits(data, ADMIT_FLAGS, ADMIT_BIT, 2, dmr_admit_to(dmr.admit));
        }
    }
    write_utf16(data, NAME, &channel.name, NAME_UNITS);
}

fn linked(data: &[u8], at: usize, slots: &SlotNames, kind: &str) -> Option<String> {
    let raw = get_u8(data, at);
    (raw != NO_INDEX).then(|| slots.link(usize::from(raw), kind))
}

#[cfg(test)]
mod tests {
    use sdrmm_wire::cps::{ChannelKind, Codeplug};

    use super::*;

    fn catalog() -> Catalog {
        let mut codeplug = Codeplug::empty();
        codeplug.contacts = vec![
            sdrmm_wire::cps::Contact {
                name: "Local".to_owned(),
                ..Default::default()
            },
            sdrmm_wire::cps::Contact {
                name: "Worldwide".to_owned(),
                ..Default::default()
            },
        ];
        codeplug.group_lists = vec![sdrmm_wire::cps::GroupList {
            name: "TG list".to_owned(),
            contacts: Vec::new(),
        }];
        codeplug.scan_lists = vec![sdrmm_wire::cps::ScanList {
            name: "Local scan".to_owned(),
            ..Default::default()
        }];
        codeplug.radio_ids = vec![
            sdrmm_wire::cps::RadioId {
                name: "Home".to_owned(),
                number: 2_628_001,
            },
            sdrmm_wire::cps::RadioId {
                name: "Portable".to_owned(),
                number: 2_628_002,
            },
        ];
        Catalog::of(&codeplug)
    }

    fn put(data: &mut [u8], channel: &Channel) {
        encode(
            data,
            channel,
            &Targets {
                catalog: &catalog(),
                default_radio_id: 1,
                keys: &KeySlots::default(),
            },
        );
    }

    fn slots(names: &[&str]) -> SlotNames {
        let mut slots = SlotNames::default();
        for (slot, name) in names.iter().enumerate() {
            slots.remember(slot, name);
        }
        slots
    }

    fn links() -> Links {
        Links {
            contacts: slots(&["Local", "Worldwide"]),
            group_lists: slots(&["TG list"]),
            scan_lists: slots(&["Local scan"]),
            radio_ids: slots(&["Home", "Portable"]),
            keys: KeySlots::default(),
        }
    }

    #[test]
    fn an_fm_repeater_channel_round_trips_through_the_element() {
        let channel = Channel {
            name: "OE1XUU".to_owned(),
            rx_hz: 438_950_000,
            tx_hz: 431_350_000,
            power: Power::High,
            rx_only: false,
            timeout_s: None,
            scan_list: Some("Local scan".to_owned()),
            mode: ChannelMode::Fm(FmChannel {
                bandwidth: Bandwidth::Wide,
                rx_tone: Some(Tone::Ctcss { decihertz: 1230 }),
                tx_tone: Some(Tone::Dcs {
                    code: 23,
                    inverted: true,
                }),
                squelch: None,
                admit: Admit::ChannelFree,
            }),
        };
        let mut data = [0u8; CHANNEL_SIZE];
        put(&mut data, &channel);
        let decoded = decode(&data, &links(), &mut UniqueNames::default()).expect("valid");
        assert_eq!(decoded, channel);
    }

    fn toned(rx: u16, tx: u16) -> Channel {
        let tone = |decihertz| Some(Tone::Ctcss { decihertz });
        Channel {
            name: "Custom".to_owned(),
            rx_hz: 145_600_000,
            tx_hz: 145_600_000,
            mode: ChannelMode::Fm(FmChannel {
                rx_tone: tone(rx),
                tx_tone: tone(tx),
                ..FmChannel::default()
            }),
            ..Channel::default()
        }
    }

    #[test]
    fn a_custom_tone_survives_beside_a_standard_or_equal_one() {
        for (rx, tx) in [(1234, 1000), (1000, 1234), (1234, 1234)] {
            let mut channel = toned(rx, tx);
            assert!(share_custom_tone(&mut channel).is_none());
            let mut data = [0u8; CHANNEL_SIZE];
            put(&mut data, &channel);
            let decoded = decode(&data, &links(), &mut UniqueNames::default()).expect("valid");
            assert_eq!(decoded.mode, toned(rx, tx).mode);
        }
    }

    #[test]
    fn a_second_custom_tone_is_snapped_and_reported() {
        let mut channel = toned(1234, 1500);
        let issue = share_custom_tone(&mut channel).expect("an issue");
        assert_eq!(issue.severity, IssueSeverity::Adjusted);
        assert_eq!(issue.item.as_deref(), Some("Custom"));
        assert_eq!(issue.field.as_deref(), Some("rx_tone"));
        assert_eq!(channel.mode, toned(1230, 1500).mode);
    }

    #[test]
    fn a_dmr_channel_keeps_its_references_by_name() {
        let channel = Channel {
            name: "TG Worldwide".to_owned(),
            rx_hz: 439_012_500,
            tx_hz: 431_412_500,
            power: Power::Mid,
            rx_only: false,
            timeout_s: None,
            scan_list: None,
            mode: ChannelMode::Dmr(DmrChannel {
                color_code: 1,
                time_slot: TimeSlot::Two,
                contact: Some("Worldwide".to_owned()),
                group_list: Some("TG list".to_owned()),
                radio_id: Some("Portable".to_owned()),
                key: None,
                admit: Admit::ColorCodeFree,
            }),
        };
        let mut data = [0u8; CHANNEL_SIZE];
        put(&mut data, &channel);
        let decoded = decode(&data, &links(), &mut UniqueNames::default()).expect("valid");
        assert_eq!(decoded, channel);
    }

    #[test]
    fn a_channel_without_an_id_of_its_own_takes_the_default_one() {
        let mut channel = Channel {
            name: "TG Home".to_owned(),
            rx_hz: 439_012_500,
            tx_hz: 439_012_500,
            mode: ChannelMode::Dmr(DmrChannel {
                radio_id: Some("Home".to_owned()),
                ..DmrChannel::default()
            }),
            ..Default::default()
        };
        let mut data = [0u8; CHANNEL_SIZE];
        put(&mut data, &channel);
        assert_eq!(get_u8(&data, RADIO_ID_INDEX), 0);
        assert_eq!(get_u32_le(&data, CONTACT_INDEX), NO_CONTACT);
        let decoded = decode(&data, &links(), &mut UniqueNames::default()).expect("valid");
        assert_eq!(decoded.mode, channel.mode);

        channel.mode = ChannelMode::Dmr(DmrChannel::default());
        put(&mut data, &channel);
        assert_eq!(get_u8(&data, RADIO_ID_INDEX), 1);
    }

    #[test]
    fn transmitting_follows_the_color_code_and_the_receive_only_setting() {
        let mut channel = Channel {
            name: "Net".to_owned(),
            rx_hz: 439_012_500,
            tx_hz: 439_012_500,
            rx_only: true,
            mode: ChannelMode::Dmr(DmrChannel {
                color_code: 5,
                ..DmrChannel::default()
            }),
            ..Default::default()
        };
        let mut data = [0u8; CHANNEL_SIZE];
        put(&mut data, &channel);
        assert_eq!([data[COLOR_CODE], data[TX_COLOR_CODE]], [5, 5]);
        assert_eq!(data[SIGNALING_FLAGS], 0x20);
        channel.rx_only = false;
        data[TX_COLOR_CODE] = 9;
        put(&mut data, &channel);
        assert_eq!([data[COLOR_CODE], data[TX_COLOR_CODE]], [5, 9]);
        assert_eq!(data[SIGNALING_FLAGS], 0);
    }

    #[test]
    fn a_tone_is_marked_on_the_side_it_belongs_to() {
        let mut channel = toned(0, 1000);
        if let ChannelMode::Fm(fm) = &mut channel.mode {
            fm.rx_tone = None;
        }
        let mut data = [0u8; CHANNEL_SIZE];
        put(&mut data, &channel);
        assert_eq!(data[SIGNALING_FLAGS], 0x04);
    }

    /// What a factory reset stores, one channel of each mode.
    #[test]
    fn a_factory_channel_encodes_back_to_the_same_bytes() {
        for mode in 0..4 {
            let mut data = [0u8; CHANNEL_SIZE];
            data[..0x12].copy_from_slice(&[
                0x43,
                0x55,
                0x25,
                0,
                0,
                0,
                0x01,
                0,
                0x1c + mode,
                0,
                0x15,
                0x15,
                0x13,
                0,
                0x13,
                0,
                0x26,
                0x05,
            ]);
            data[COLOR_CODE] = 1;
            data[TX_COLOR_CODE] = 1;
            data[0x34] = 0x08;
            data[0x3f] = 0x0d;
            write_utf16(&mut data, NAME, "Channel 1", NAME_UNITS);
            let decoded = decode(&data, &links(), &mut UniqueNames::default()).expect("valid");
            assert_eq!(decoded.mode.kind() == ChannelKind::Fm, mode == 0);
            assert!(!decoded.rx_only);
            let mut again = data;
            put(&mut again, &decoded);
            assert_eq!(again, data, "mode {mode}");
        }
    }

    #[test]
    fn an_erased_element_is_not_mistaken_for_a_channel() {
        assert!(decode(&[0xff; CHANNEL_SIZE], &links(), &mut UniqueNames::default()).is_none());
        assert!(decode(&[0x00; CHANNEL_SIZE], &links(), &mut UniqueNames::default()).is_none());
    }

    #[test]
    fn the_frequency_pair_is_stored_as_a_signed_repeater_offset() {
        let mut data = [0u8; CHANNEL_SIZE];
        let mut channel = Channel {
            name: "Simplex".to_owned(),
            rx_hz: 145_500_000,
            tx_hz: 145_500_000,
            ..Default::default()
        };
        put(&mut data, &channel);
        assert_eq!(get_bits(&data, MODE_FLAGS, REPEATER_BIT, 2), 0);
        assert_eq!(tx_hz(&data), 145_500_000);

        channel.tx_hz = 145_000_000;
        put(&mut data, &channel);
        assert_eq!(get_bits(&data, MODE_FLAGS, REPEATER_BIT, 2), 2);
        assert_eq!(tx_hz(&data), 145_000_000);
    }

    #[test]
    fn the_mode_and_signalling_bits_match_the_bytes_a_real_radio_holds() {
        let mut fm = [0u8; CHANNEL_SIZE];
        fm[MODE_FLAGS] = 0x08;
        fm[SIGNALING_FLAGS] = 0x25;
        fm[TX_CTCSS] = 0x29;
        fm[RX_CTCSS] = 0x29;
        write_utf16(&mut fm, NAME, "MT6 FM", NAME_UNITS);
        set_bcd8_be(&mut fm, RX_FREQUENCY, 44_606_875);
        let decoded = decode(&fm, &links(), &mut UniqueNames::default()).expect("valid");
        let ChannelMode::Fm(params) = &decoded.mode else {
            panic!("byte 0x08 bit 0 clear means an FM channel");
        };
        assert!(decoded.rx_only);
        assert_eq!(params.rx_tone, Some(Tone::Ctcss { decihertz: 2035 }));
        assert_eq!(params.tx_tone, Some(Tone::Ctcss { decihertz: 2035 }));

        let mut dmr = [0u8; CHANNEL_SIZE];
        dmr[MODE_FLAGS] = 0x05;
        dmr[COLOR_CODE] = 0x01;
        write_utf16(&mut dmr, NAME, "PMR DMR 1", NAME_UNITS);
        set_bcd8_be(&mut dmr, RX_FREQUENCY, 44_600_625);
        let decoded = decode(&dmr, &links(), &mut UniqueNames::default()).expect("valid");
        let ChannelMode::Dmr(params) = &decoded.mode else {
            panic!("byte 0x08 bit 0 set means a DMR channel");
        };
        assert_eq!(params.color_code, 1);
        assert_eq!(decoded.power, Power::Mid);
    }
}
