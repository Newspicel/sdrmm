use sdrmm_wire::cps::{
    Admit, Bandwidth, Channel, ChannelMode, DmrChannel, FmChannel, Power, TimeSlot, Tone,
};

use super::layout::{is_vacant, put_text, text};
use crate::{
    bits::{
        get_bcd8_le, get_bits, get_u8, get_u16_le, get_u32_le, set_bcd8_le, set_bits, set_u8,
        set_u16_le, set_u32_le,
    },
    catalog::SlotNames,
    tones::{dcs_from_binary, dcs_to_binary},
};

#[derive(Clone, Copy, Debug)]
struct Field {
    byte: usize,
    shift: u8,
    width: u8,
}

impl Field {
    const fn new(byte: usize, shift: u8, width: u8) -> Self {
        Self { byte, shift, width }
    }

    fn get(self, record: &[u8]) -> u8 {
        get_bits(record, self.byte, self.shift, self.width)
    }

    fn is_set(self, record: &[u8]) -> bool {
        self.get(record) != 0
    }

    fn set(self, record: &mut [u8], value: u8) {
        set_bits(record, self.byte, self.shift, self.width, value);
    }

    fn flag(self, record: &mut [u8], value: bool) {
        self.set(record, u8::from(value));
    }
}

const SECOND_SLOT: Field = Field::new(0, 1, 1);
const OWN_ID_ENABLED: Field = Field::new(0, 3, 1);
const TX_MODE: Field = Field::new(0, 4, 2);
const ANALOGUE: Field = Field::new(0, 6, 1);
const COLOR_CODE: Field = Field::new(1, 4, 4);
const HIGH_POWER: Field = Field::new(2, 6, 1);
const FM_ADMIT: Field = Field::new(3, 3, 2);
const DMR_ADMIT: Field = Field::new(3, 5, 2);
const NARROW: Field = Field::new(4, 6, 1);

const RX_FREQ_AT: usize = 0x05;
const TX_FREQ_AT: usize = 0x09;
const RX_TONE_AT: usize = 0x0d;
const TX_TONE_AT: usize = 0x0f;
const CONTACT_AT: usize = 0x11;
const GROUP_LIST_AT: usize = 0x13;
const KEY_AT: usize = 0x14;
const OWN_ID_AT: usize = 0x16;
pub const NAME_AT: usize = 0x20;
pub const NAME_LEN: usize = 16;

const RX_ONLY: u8 = 1;
/// The radio has no channel without a contact; its first one is always the All Call.
const ALL_CALL_SLOT: u16 = 0;
const NO_FREQUENCY: u32 = u32::MAX;
const HZ_PER_UNIT: u64 = 10;

const TONE_NONE: u16 = 0;
const TONE_CODE_MASK: u16 = 0x0fff;
const TONE_CTCSS: u16 = 1;
const TONE_DCS_NORMAL: u16 = 2;
const TONE_DCS_INVERTED: u16 = 3;

/// A channel as the factory software creates it: color code 1, 180 s time-out, tail tone on.
pub const FRESH: [u8; 0x30] = {
    let mut record = [0u8; 0x30];
    record[0x01] = 0x10;
    record[0x02] = 0x0e;
    record[0x03] = 0x01;
    record[OWN_ID_AT] = 0x01;
    record
};

pub fn tone_from_word(word: u16) -> Option<Tone> {
    let code = word & TONE_CODE_MASK;
    match word >> 12 {
        TONE_CTCSS => Some(Tone::Ctcss { decihertz: code }),
        TONE_DCS_NORMAL => Some(Tone::Dcs {
            code: dcs_from_binary(code),
            inverted: false,
        }),
        TONE_DCS_INVERTED => Some(Tone::Dcs {
            code: dcs_from_binary(code),
            inverted: true,
        }),
        _ => None,
    }
}

pub fn tone_word(tone: Option<Tone>) -> u16 {
    match tone {
        None => TONE_NONE,
        Some(Tone::Ctcss { decihertz }) => (TONE_CTCSS << 12) | (decihertz & TONE_CODE_MASK),
        Some(Tone::Dcs { code, inverted }) => {
            let kind = if inverted {
                TONE_DCS_INVERTED
            } else {
                TONE_DCS_NORMAL
            };
            (kind << 12) | dcs_to_binary(code)
        }
    }
}

fn put_tone(record: &mut [u8], at: usize, tone: Option<Tone>) {
    if tone_from_word(get_u16_le(record, at)) != tone {
        set_u16_le(record, at, tone_word(tone));
    }
}

pub fn is_analogue(record: &[u8]) -> bool {
    ANALOGUE.is_set(record)
}

pub fn rx_hz(record: &[u8]) -> u64 {
    hz(record, RX_FREQ_AT)
}

fn hz(record: &[u8], at: usize) -> u64 {
    u64::from(get_u32_le(record, at)) * HZ_PER_UNIT
}

fn put_hz(record: &mut [u8], at: usize, hz: u64) {
    set_u32_le(
        record,
        at,
        u32::try_from(hz / HZ_PER_UNIT).unwrap_or(u32::MAX),
    );
}

fn fm_admit(raw: u8) -> Admit {
    match raw {
        1 => Admit::ChannelFree,
        2 => Admit::ToneFree,
        _ => Admit::Always,
    }
}

fn fm_admit_raw(admit: Admit) -> u8 {
    match admit {
        Admit::ChannelFree => 1,
        Admit::ToneFree => 2,
        _ => 0,
    }
}

fn dmr_admit(raw: u8) -> Admit {
    match raw {
        1 => Admit::ChannelFree,
        2 => Admit::ColorCodeFree,
        _ => Admit::Always,
    }
}

fn dmr_admit_raw(admit: Admit) -> u8 {
    match admit {
        Admit::ChannelFree => 1,
        Admit::ColorCodeFree | Admit::DifferentColorCode => 2,
        _ => 0,
    }
}

/// The record counts keys from one; zero is no key.
pub fn key_slot(record: &[u8]) -> Option<usize> {
    usize::from(get_u16_le(record, KEY_AT)).checked_sub(1)
}

pub struct Links<'a> {
    pub contacts: &'a SlotNames,
    pub group_lists: &'a SlotNames,
    pub keys: &'a SlotNames,
}

pub struct Decoded {
    pub channel: Channel,
    pub own_id: Option<u32>,
}

pub fn decode(record: &[u8], links: &Links) -> Option<Decoded> {
    if is_vacant(record) {
        return None;
    }
    let name = text(record, NAME_AT, NAME_LEN);
    if name.is_empty() && matches!(get_u32_le(record, RX_FREQ_AT), 0 | NO_FREQUENCY) {
        return None;
    }
    let (mode, own_id) = if ANALOGUE.is_set(record) {
        (ChannelMode::Fm(decode_fm(record)), None)
    } else {
        decode_dmr(record, links)
    };
    let channel = Channel {
        name,
        rx_hz: hz(record, RX_FREQ_AT),
        tx_hz: hz(record, TX_FREQ_AT),
        power: if HIGH_POWER.is_set(record) {
            Power::High
        } else {
            Power::Low
        },
        rx_only: TX_MODE.get(record) == RX_ONLY,
        timeout_s: None,
        scan_list: None,
        mode,
    };
    Some(Decoded { channel, own_id })
}

fn decode_fm(record: &[u8]) -> FmChannel {
    FmChannel {
        bandwidth: if NARROW.is_set(record) {
            Bandwidth::Narrow
        } else {
            Bandwidth::Wide
        },
        rx_tone: tone_from_word(get_u16_le(record, RX_TONE_AT)),
        tx_tone: tone_from_word(get_u16_le(record, TX_TONE_AT)),
        squelch: None,
        admit: fm_admit(FM_ADMIT.get(record)),
    }
}

fn decode_dmr(record: &[u8], links: &Links) -> (ChannelMode, Option<u32>) {
    let group_list = match get_u8(record, GROUP_LIST_AT) {
        0 => None,
        slot => links.group_lists.name(usize::from(slot) - 1),
    };
    let dmr = DmrChannel {
        color_code: COLOR_CODE.get(record),
        time_slot: if SECOND_SLOT.is_set(record) {
            TimeSlot::Two
        } else {
            TimeSlot::One
        },
        contact: links
            .contacts
            .name(usize::from(get_u16_le(record, CONTACT_AT))),
        group_list,
        radio_id: None,
        key: key_slot(record).map(|slot| links.keys.link(slot, "key")),
        admit: dmr_admit(DMR_ADMIT.get(record)),
    };
    let own_id = OWN_ID_ENABLED
        .is_set(record)
        .then(|| get_bcd8_le(record, OWN_ID_AT));
    (ChannelMode::Dmr(dmr), own_id)
}

pub struct Targets {
    pub contact: Option<u16>,
    pub group_list: Option<u8>,
    pub own_id: Option<u32>,
    pub key: KeyTarget,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyTarget {
    /// The codeplug knows no keys, so the record keeps its own.
    Keep,
    Clear,
    Slot(usize),
}

/// Leaves every bit the codeplug does not model as the record holds it.
pub fn encode(record: &mut [u8], channel: &Channel, targets: &Targets) {
    if channel.rx_only != (TX_MODE.get(record) == RX_ONLY) {
        TX_MODE.set(record, if channel.rx_only { RX_ONLY } else { 0 });
    }
    HIGH_POWER.flag(record, channel.power >= Power::Mid);
    put_hz(record, RX_FREQ_AT, channel.rx_hz);
    put_hz(record, TX_FREQ_AT, channel.tx_hz);
    put_text(record, NAME_AT, NAME_LEN, &channel.name);
    match &channel.mode {
        ChannelMode::Fm(fm) => encode_fm(record, fm),
        ChannelMode::Dmr(dmr) => encode_dmr(record, dmr, targets),
    }
}

/// A channel that only receives never transmits, whatever its settings say.
pub fn settle_direction(record: &mut [u8], rx_only: bool) {
    if rx_only {
        TX_MODE.set(record, RX_ONLY);
    }
}

fn encode_fm(record: &mut [u8], fm: &FmChannel) {
    ANALOGUE.flag(record, true);
    NARROW.flag(record, fm.bandwidth == Bandwidth::Narrow);
    if fm_admit(FM_ADMIT.get(record)) != fm.admit {
        FM_ADMIT.set(record, fm_admit_raw(fm.admit));
    }
    put_tone(record, RX_TONE_AT, fm.rx_tone);
    put_tone(record, TX_TONE_AT, fm.tx_tone);
}

fn encode_dmr(record: &mut [u8], dmr: &DmrChannel, targets: &Targets) {
    ANALOGUE.flag(record, false);
    if dmr_admit(DMR_ADMIT.get(record)) != dmr.admit {
        DMR_ADMIT.set(record, dmr_admit_raw(dmr.admit));
    }
    SECOND_SLOT.flag(record, dmr.time_slot == TimeSlot::Two);
    COLOR_CODE.set(record, dmr.color_code);
    set_u16_le(record, CONTACT_AT, targets.contact.unwrap_or(ALL_CALL_SLOT));
    set_u8(
        record,
        GROUP_LIST_AT,
        targets.group_list.map_or(0, |slot| slot.saturating_add(1)),
    );
    match targets.key {
        KeyTarget::Keep => {}
        KeyTarget::Clear => set_u16_le(record, KEY_AT, 0),
        KeyTarget::Slot(slot) => set_u16_le(record, KEY_AT, (slot + 1) as u16),
    }
    OWN_ID_ENABLED.flag(record, targets.own_id.is_some());
    if let Some(number) = targets.own_id {
        set_bcd8_le(record, OWN_ID_AT, number);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECORD: usize = 0x30;

    fn named_slots() -> SlotNames {
        let mut names = SlotNames::default();
        for slot in 0..8 {
            names.remember(slot, &format!("slot {slot}"));
        }
        names
    }

    #[test]
    fn subtones_round_trip_through_their_word() {
        assert_eq!(tone_word(None), 0);
        assert_eq!(tone_from_word(0), None);
        assert_eq!(tone_from_word(0x0fff), None);
        assert_eq!(tone_from_word(0x4123), None);
        let ctcss = Some(Tone::Ctcss { decihertz: 1230 });
        assert_eq!(tone_word(ctcss), 0x14ce);
        assert_eq!(tone_from_word(0x14ce), ctcss);
        let normal = Some(Tone::Dcs {
            code: 23,
            inverted: false,
        });
        assert_eq!(tone_word(normal), 0x2013);
        assert_eq!(tone_from_word(0x2013), normal);
        let inverted = Some(Tone::Dcs {
            code: 754,
            inverted: true,
        });
        assert_eq!(tone_word(inverted), 0x31ec);
        assert_eq!(tone_from_word(0x31ec), inverted);
    }

    #[test]
    fn an_fm_channel_keeps_every_field_it_has() {
        let channel = Channel {
            name: "OE1XUU".to_owned(),
            rx_hz: 438_950_000,
            tx_hz: 431_350_000,
            power: Power::High,
            rx_only: false,
            timeout_s: None,
            scan_list: None,
            mode: ChannelMode::Fm(FmChannel {
                bandwidth: Bandwidth::Wide,
                rx_tone: Some(Tone::Ctcss { decihertz: 1230 }),
                tx_tone: Some(Tone::Dcs {
                    code: 23,
                    inverted: true,
                }),
                squelch: None,
                admit: Admit::ToneFree,
            }),
        };
        let mut record = [0u8; RECORD];
        let targets = Targets {
            contact: None,
            group_list: None,
            own_id: None,
            key: KeyTarget::Keep,
        };
        encode(&mut record, &channel, &targets);
        assert_eq!(record[0], 0x40);
        assert_eq!(
            &record[RX_FREQ_AT..RX_FREQ_AT + 4],
            &43_895_000u32.to_le_bytes()
        );
        let none = SlotNames::default();
        let links = Links {
            contacts: &none,
            group_lists: &none,
            keys: &none,
        };
        let decoded = decode(&record, &links).expect("decode");
        assert_eq!(decoded.channel, channel);
        assert_eq!(decoded.own_id, None);
    }

    #[test]
    fn a_dmr_channel_points_at_its_slots_and_own_id() {
        let channel = Channel {
            name: "DMR".to_owned(),
            rx_hz: 438_500_000,
            tx_hz: 430_900_000,
            power: Power::Low,
            rx_only: true,
            timeout_s: None,
            scan_list: None,
            mode: ChannelMode::Dmr(DmrChannel {
                color_code: 7,
                time_slot: TimeSlot::Two,
                contact: Some("slot 4".to_owned()),
                group_list: Some("slot 2".to_owned()),
                radio_id: None,
                key: Some("slot 6".to_owned()),
                admit: Admit::ColorCodeFree,
            }),
        };
        let mut record = [0u8; RECORD];
        let targets = Targets {
            contact: Some(4),
            group_list: Some(2),
            own_id: Some(2_628_002),
            key: KeyTarget::Slot(6),
        };
        encode(&mut record, &channel, &targets);
        assert_eq!(record[0], 0b0001_1010);
        assert_eq!(record[1], 0x70);
        assert_eq!(record[3], 0x40);
        assert_eq!(record[0x13], 3);
        assert_eq!(record[0x14..0x16], [7, 0]);
        assert_eq!(&record[OWN_ID_AT..OWN_ID_AT + 4], &[0x02, 0x80, 0x62, 0x02]);
        let names = named_slots();
        let links = Links {
            contacts: &names,
            group_lists: &names,
            keys: &names,
        };
        let decoded = decode(&record, &links).expect("decode");
        assert_eq!(decoded.channel, channel);
        assert_eq!(decoded.own_id, Some(2_628_002));
    }

    /// Two records read off a radio, but for the key number.
    const MEASURED: [&str; 2] = [
        "0050404140807da502807da50200000000010001890001000000000000000000\
         4d543620444d52ffffffffffffffffff",
        "4010402100807da502807da5029e129e12010001000001000000000000000000\
         4d543620464dffffffffffffffffffff",
    ];

    fn measured(index: usize) -> Vec<u8> {
        MEASURED[index]
            .as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| {
                let digits = std::str::from_utf8(pair).expect("ASCII");
                u8::from_str_radix(digits, 16).expect("hex")
            })
            .collect()
    }

    #[test]
    fn a_measured_record_decodes_and_encodes_back_to_the_same_bytes() {
        let names = named_slots();
        let links = Links {
            contacts: &names,
            group_lists: &names,
            keys: &names,
        };
        let digital = measured(0);
        let decoded = decode(&digital, &links).expect("decode").channel;
        assert_eq!(decoded.name, "MT6 DMR");
        assert_eq!(decoded.rx_hz, 444_000_000);
        let ChannelMode::Dmr(dmr) = &decoded.mode else {
            panic!("a DMR channel");
        };
        assert_eq!(dmr.color_code, 5);
        assert_eq!(dmr.contact.as_deref(), Some("slot 1"));
        assert_eq!(dmr.group_list.as_deref(), Some("slot 0"));
        assert_eq!(dmr.admit, Admit::ColorCodeFree);
        let targets = Targets {
            contact: Some(1),
            group_list: Some(0),
            own_id: None,
            key: KeyTarget::Keep,
        };
        let mut again = digital.clone();
        encode(&mut again, &decoded, &targets);
        assert_eq!(again, digital);

        let analogue = measured(1);
        let decoded = decode(&analogue, &links).expect("decode").channel;
        let ChannelMode::Fm(fm) = &decoded.mode else {
            panic!("an FM channel");
        };
        assert_eq!(fm.bandwidth, Bandwidth::Wide);
        assert_eq!(fm.tx_tone, Some(Tone::Ctcss { decihertz: 670 }));
        let mut again = analogue.clone();
        encode(&mut again, &decoded, &targets);
        assert_eq!(again, analogue);
    }

    #[test]
    fn a_nameless_slot_is_empty_only_without_a_frequency() {
        let none = SlotNames::default();
        let links = Links {
            contacts: &none,
            group_lists: &none,
            keys: &none,
        };
        assert!(decode(&[0xffu8; RECORD], &links).is_none());
        assert!(decode(&[0u8; RECORD], &links).is_none());
        let mut record = [0u8; RECORD];
        put_hz(&mut record, RX_FREQ_AT, 145_500_000);
        assert!(decode(&record, &links).is_some());
    }
}
