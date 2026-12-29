use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::LazyLock,
    time::Duration,
};

use sdrmm_wire::cps::{
    ChannelKind, Codeplug, CodeplugMeta, Contact, ContactKind, ConversionIssue, ConversionReport,
    FrequencyRange, GroupList, IssueScope, IssueSeverity, KeyKind, Power, RadioFeatures, RadioId,
    RadioLimits, RadioModelDescriptor, RadioSettingValue, RadioSettingValues, RadioSettingsSchema,
    ScanList, ScanRevert, ScanTarget, UsbMatch, Zone,
};

use super::{
    channel, keys,
    layout::{
        self, AES_KEYS, CHANNELS, CONTACTS, DEFAULT_RADIO_ID, ERASED, GROUP_LISTS, RADIO_IDS,
        REGIONS, SCAN_LISTS, SETTINGS, ZONE_MEMBERS, ZONE_NAMES, ZONE_SELECTED, ZONES_HIDDEN,
        prepare, slot,
    },
    protocol::AnytoneSession,
    settings::SETTINGS as RADIO_SETTINGS,
};
use crate::{
    CpsError, Image, RadioModel, RadioSession, Region, SerialLink,
    bits::{
        get_bcd8_be, get_bit, get_u8, get_u16_le, get_u32_be, get_u32_le, is_blank, read_utf16,
        set_bcd8_be, set_bit, set_u8, set_u16_le, set_u32_le, write_utf16,
    },
    catalog::{Catalog, NameList, SlotNames, UniqueNames},
    convert::fit,
    model::Restart,
    settings::{self, Extras, Lists, RowNames, Snapshot},
};

pub const MODEL_ID: &str = "anytone-d890uv";
const ACCEPTED: &[&str] = &["D890UV", "890UV"];

const CHANNELS_PER_ZONE: u32 = 250;
const SCAN_LIST_MEMBERS: u32 = 100;
const SCAN_MEMBERS_AT: usize = 0x0030;
const SCAN_NAME_AT: usize = 0x000e;
const SCAN_REVERT_AT: usize = 0x00f8;

const NUMBER_NAME_AT: usize = 0x0004;
const PRIMARY_NAME_KEY: &str = "primary_radio_id_name";
const PRIMARY_NUMBER_KEY: &str = "primary_radio_id_number";
const PRIMARY_LIST_NAME_KEY: &str = "primary_radio_id_list_name";
const HIGHEST_DMR_ID: u32 = 0x00ff_ffff;

const GROUP_LIST_MEMBERS: u32 = 64;
const GROUP_NAME_AT: usize = 0x0100;
const NO_MEMBER: u32 = u32::MAX;

const CONTACT_NUMBER_AT: usize = 0x0002;
const CONTACT_NAME_AT: usize = 0x0006;

const STARTUP_ZONES_AT: usize = 0x00d7;
const STARTUP_CHANNELS_AT: usize = 0x00d9;
const STARTUP_LEN: u32 = 0x00e0;

const NAME_UNITS: usize = 16;
const NO_INDEX16: u16 = 0xffff;

pub struct D890Uv;

static SCHEMA: LazyLock<RadioSettingsSchema> = LazyLock::new(|| settings::schema(&RADIO_SETTINGS));

#[must_use]
pub fn limits() -> RadioLimits {
    RadioLimits {
        channels: CHANNELS.count,
        contacts: CONTACTS.count,
        group_lists: GROUP_LISTS.count,
        group_list_members: GROUP_LIST_MEMBERS,
        zones: ZONE_NAMES.count,
        zone_channels: CHANNELS_PER_ZONE,
        scan_lists: SCAN_LISTS.count,
        scan_list_members: SCAN_LIST_MEMBERS,
        radio_ids: RADIO_IDS.count,
        channel_name_len: NAME_UNITS as u32,
        contact_name_len: NAME_UNITS as u32,
        group_list_name_len: NAME_UNITS as u32,
        zone_name_len: NAME_UNITS as u32,
        scan_list_name_len: NAME_UNITS as u32,
        radio_id_name_len: NAME_UNITS as u32,
        keys: AES_KEYS.count,
        key_name_len: NAME_UNITS as u32,
        key_kinds: vec![KeyKind::Arc4, KeyKind::Aes128, KeyKind::Aes256],
        rx_ranges: vec![
            FrequencyRange::new(136_000_000, 174_000_000),
            FrequencyRange::new(400_000_000, 480_000_000),
        ],
        tx_ranges: vec![
            FrequencyRange::new(136_000_000, 174_000_000),
            FrequencyRange::new(400_000_000, 480_000_000),
        ],
        powers: vec![Power::Low, Power::Mid, Power::High, Power::Max],
        modes: vec![ChannelKind::Fm, ChannelKind::Dmr],
        frequency_step_hz: 10,
        features: RadioFeatures {
            dual_zone_lists: false,
            hidden_zones: true,
            per_channel_radio_id: true,
            scan_lists: true,
            group_lists: true,
            dcs_tones: true,
            talkaround: true,
            named_radio_ids: true,
            receive_only: true,
            unicode_names: true,
        },
    }
}

impl RadioModel for D890Uv {
    fn erased_byte(&self) -> u8 {
        ERASED
    }

    fn descriptor(&self) -> RadioModelDescriptor {
        RadioModelDescriptor {
            id: MODEL_ID.to_owned(),
            manufacturer: "AnyTone".to_owned(),
            model: "AT-D890UV".to_owned(),
            family: "anytone-gen2".to_owned(),
            usb: vec![UsbMatch {
                vid: 0x0483,
                pid: 0x5740,
            }],
            needs_explicit_selection: true,
            transfer_bytes: self.transfer_bytes(),
            limits: limits(),
            settings: SCHEMA.clone(),
        }
    }

    fn limits(&self) -> RadioLimits {
        limits()
    }

    fn regions(&self) -> &'static [Region] {
        &REGIONS
    }

    fn listed(&self, image: &Image) -> Vec<Region> {
        let mut regions = layout::listed(image);
        regions.extend(settings::listed(&RADIO_SETTINGS, image));
        regions
    }

    fn restart(&self) -> Option<Restart> {
        Some(Restart {
            leaves_within: Duration::from_secs(6),
            back_within: Duration::from_secs(60),
        })
    }

    fn open(&self, link: Box<dyn SerialLink>) -> Result<Box<dyn RadioSession>, CpsError> {
        Ok(Box::new(AnytoneSession::open(link, MODEL_ID, ACCEPTED)?))
    }

    fn decode(&self, image: &Image) -> Result<Codeplug, CpsError> {
        let (mut codeplug, lists) = read(image);
        let mut held = settings::read(&RADIO_SETTINGS, image, &lists).into_settings();
        let rows = settings::row_names(&RADIO_SETTINGS, image, &lists);
        held.channels = channel_settings(image, &lists, &rows);
        held.contacts = contact_settings(image, &lists, &rows);
        if !held.is_empty() {
            codeplug.radio_settings.insert(MODEL_ID.to_owned(), held);
        }
        Ok(codeplug)
    }

    fn encode(&self, codeplug: &Codeplug, image: &mut Image) -> Result<ConversionReport, CpsError> {
        let held_lists = read(image).1;
        let held = settings::read(&RADIO_SETTINGS, image, &held_lists);
        let held_rows = settings::row_names(&RADIO_SETTINGS, image, &held_lists);
        let (mut fitted, mut report) = fit(codeplug, MODEL_ID, &limits());
        let shared_tones = fitted
            .channels
            .iter_mut()
            .filter_map(channel::share_custom_tone);
        report.issues.extend(shared_tones);
        report.issues.extend(settle_zones(&mut fitted));
        report.after = fitted.counts();
        let catalog = Catalog::of(&fitted);
        encode_radio_ids(image, &fitted)?;
        encode_contacts(image, &fitted, &mut report.issues)?;
        encode_group_lists(image, &catalog, &fitted)?;
        encode_scan_lists(image, &catalog, &fitted)?;
        let keys = if fitted.keys.is_empty() {
            keys::KeySlots::default()
        } else {
            keys::encode(image, &fitted)?
        };
        let targets = channel::Targets {
            catalog: &catalog,
            default_radio_id: default_radio_id(&fitted, &catalog),
            keys: &keys,
        };
        let zone_sizes = encode_zones(image, &catalog, &fitted)?;
        report
            .issues
            .extend(encode_settings(image, &catalog, &held, &fitted));
        encode_channels(image, &targets, &held_rows, &fitted, &mut report.issues)?;
        settle_startup(image, &zone_sizes)?;
        Ok(report)
    }
}

/// What is on the radio, and the slot each entry sits in.
fn read(image: &Image) -> (Codeplug, Lists) {
    let mut codeplug = Codeplug::empty();
    codeplug.meta = CodeplugMeta {
        source_model: Some(MODEL_ID.to_owned()),
        ..CodeplugMeta::default()
    };
    let radio_ids = decode_radio_ids(image, &mut codeplug);
    let contacts = decode_contacts(image, &mut codeplug);
    let group_lists = decode_group_lists(image, &contacts, &mut codeplug);
    let (keys, key_slots) = keys::decode(image);
    codeplug.keys = keys;
    let links = channel::Links {
        radio_ids,
        contacts,
        group_lists,
        scan_lists: decode_scan_list_names(image, &mut codeplug),
        keys: key_slots,
    };
    let channels = decode_channels(image, &links, &mut codeplug);
    let zones = decode_zones(image, &channels, &mut codeplug);
    link_scan_lists(image, &channels, &mut codeplug);
    let lists = Lists {
        channels,
        contacts: links.contacts,
        zones,
        scan_lists: links.scan_lists,
    };
    (codeplug, lists)
}

/// The radio stops at "Program Error" when it stands on an empty zone or on none at all.
fn settle_zones(codeplug: &mut Codeplug) -> Vec<ConversionIssue> {
    let mut issues = Vec::new();
    codeplug.zones.retain(|zone| {
        let holds_channels = !(zone.channels_a.is_empty() && zone.channels_b.is_empty());
        if !holds_channels {
            issues.push(
                ConversionIssue::new(
                    IssueSeverity::Dropped,
                    IssueScope::Zone,
                    "this radio takes no empty zone",
                )
                .item(zone.name.as_str()),
            );
        }
        holds_channels
    });
    if codeplug.zones.is_empty() && !codeplug.channels.is_empty() {
        let name = "Zone 1".to_owned();
        issues.push(
            ConversionIssue::new(
                IssueSeverity::Adjusted,
                IssueScope::Zone,
                "added, because this radio needs a zone",
            )
            .item(name.as_str()),
        );
        codeplug.zones.push(Zone {
            name,
            channels_a: codeplug
                .channels
                .iter()
                .take(CHANNELS_PER_ZONE as usize)
                .map(|channel| channel.name.clone())
                .collect(),
            ..Zone::default()
        });
    }
    issues
}

fn contact_settings(
    image: &Image,
    lists: &Lists,
    rows: &RowNames,
) -> BTreeMap<String, RadioSettingValues> {
    let says_something = |values: &RadioSettingValues| {
        values
            .values()
            .any(|value| !matches!(value, RadioSettingValue::Text(text) if text.is_empty()))
    };
    CONTACTS
        .records(image)
        .filter_map(|(index, data)| {
            let name = lists.contacts.name(index)?;
            let values = settings::read_extras(RADIO_SETTINGS.contact, data, lists, rows);
            says_something(&values).then_some((name, values))
        })
        .collect()
}

fn channel_settings(
    image: &Image,
    lists: &Lists,
    rows: &RowNames,
) -> BTreeMap<String, RadioSettingValues> {
    CHANNELS
        .records(image)
        .filter_map(|(index, data)| {
            let mut values = settings::read_extras(RADIO_SETTINGS.channel, data, lists, rows);
            if channel::sends_as_it_hears(data) {
                values.remove(channel::TX_COLOR_CODE_SETTING);
            }
            Some((lists.channels.name(index)?, values))
        })
        .collect()
}

fn encode_settings(
    image: &mut Image,
    catalog: &Catalog,
    held: &Snapshot,
    codeplug: &Codeplug,
) -> Vec<ConversionIssue> {
    let wanted = codeplug.radio_settings.get(MODEL_ID);
    settings::write(&RADIO_SETTINGS, image, &Lists::of(catalog), held, wanted)
}

fn default_radio_id(codeplug: &Codeplug, catalog: &Catalog) -> u8 {
    codeplug
        .settings
        .default_radio_id
        .as_deref()
        .and_then(|name| catalog.radio_ids.index_of(name))
        .and_then(|index| u8::try_from(index).ok())
        .unwrap_or(0)
}

fn is_dmr_id(number: u32) -> bool {
    (1..=HIGHEST_DMR_ID).contains(&number)
}

fn decode_radio_ids(image: &Image, codeplug: &mut Codeplug) -> SlotNames {
    let mut names = UniqueNames::default();
    let mut slots = SlotNames::default();
    for (index, data) in RADIO_IDS.records(image) {
        let number = get_bcd8_be(data, 0);
        if is_blank(data) || !is_dmr_id(number) {
            continue;
        }
        let name = read_utf16(data, NUMBER_NAME_AT, NAME_UNITS);
        let name = names.claim(&name, "Radio ID", NAME_UNITS);
        slots.remember(index, &name);
        codeplug.radio_ids.push(RadioId { name, number });
    }
    decode_primary_radio_id(image, &mut names, codeplug);
    slots
}

fn decode_primary_radio_id(image: &Image, names: &mut UniqueNames, codeplug: &mut Codeplug) {
    let Some(data) = image.get(DEFAULT_RADIO_ID.addr, DEFAULT_RADIO_ID.len as usize) else {
        return;
    };
    let number = get_bcd8_be(data, 0);
    let name = read_utf16(data, 0x0004, NAME_UNITS);
    if number == 0 || number > 0x00ff_ffff {
        return;
    }
    if !codeplug.radio_ids.iter().any(|id| id.number == number) {
        codeplug.radio_ids.push(RadioId {
            name: names.claim(&name, "Radio ID", NAME_UNITS),
            number,
        });
    }
    let matched = codeplug
        .radio_ids
        .iter()
        .find(|id| id.number == number)
        .map(|id| id.name.clone());
    if matched.as_deref() != Some(name.as_str()) && !name.is_empty() {
        codeplug.extensions.insert(
            MODEL_ID.to_owned(),
            serde_json::json!({
                PRIMARY_NAME_KEY: name,
                PRIMARY_NUMBER_KEY: number,
                PRIMARY_LIST_NAME_KEY: matched,
            }),
        );
    }
    codeplug.settings.default_radio_id = matched;
}

/// The name read off the radio holds only while the default is still the ID it was read with.
fn primary_name<'a>(codeplug: &'a Codeplug, id: &'a RadioId) -> &'a str {
    let saved = |key: &str| codeplug.extensions.get(MODEL_ID)?.get(key);
    let same_number =
        saved(PRIMARY_NUMBER_KEY).and_then(serde_json::Value::as_u64) == Some(u64::from(id.number));
    let same_entry =
        saved(PRIMARY_LIST_NAME_KEY).and_then(serde_json::Value::as_str) == Some(id.name.as_str());
    saved(PRIMARY_NAME_KEY)
        .and_then(serde_json::Value::as_str)
        .filter(|_| same_number && same_entry)
        .unwrap_or(&id.name)
}

fn put_radio_id(data: &mut [u8], number: u32, name: &str) {
    prepare(data);
    set_bcd8_be(data, 0, number);
    write_utf16(data, NUMBER_NAME_AT, name, NAME_UNITS);
}

fn encode_radio_ids(image: &mut Image, codeplug: &Codeplug) -> Result<(), CpsError> {
    RADIO_IDS.fill(image, &codeplug.radio_ids, |_, data, id| {
        put_radio_id(data, id.number, &id.name);
    })?;
    let primary = codeplug
        .settings
        .default_radio_id
        .as_deref()
        .and_then(|name| codeplug.radio_ids.iter().find(|id| id.name == name))
        .or_else(|| codeplug.radio_ids.first());
    if let Some(id) = primary {
        let data = slot(image, DEFAULT_RADIO_ID.addr, DEFAULT_RADIO_ID.len, ERASED)?;
        put_radio_id(data, id.number, primary_name(codeplug, id));
    }
    Ok(())
}

fn contact_kind(raw: u8) -> ContactKind {
    match raw {
        1 => ContactKind::Group,
        2 => ContactKind::All,
        _ => ContactKind::Private,
    }
}

fn contact_raw(kind: ContactKind) -> u8 {
    match kind {
        ContactKind::Private => 0,
        ContactKind::Group => 1,
        ContactKind::All => 2,
    }
}

fn decode_contacts(image: &Image, codeplug: &mut Codeplug) -> SlotNames {
    let mut names = UniqueNames::default();
    let mut slots = SlotNames::default();
    for (index, data) in CONTACTS.records(image) {
        let number = get_bcd8_be(data, CONTACT_NUMBER_AT);
        if is_blank(data) || get_u8(data, 0) > 2 || !is_dmr_id(number) {
            continue;
        }
        let name = read_utf16(data, CONTACT_NAME_AT, NAME_UNITS);
        let name = names.claim(&name, "Contact", NAME_UNITS);
        slots.remember(index, &name);
        codeplug.contacts.push(Contact {
            name,
            kind: contact_kind(get_u8(data, 0)),
            number,
            ring: get_u8(data, 0x0001) == 2,
        });
    }
    slots
}

/// City, country and the like belong to the number, so they follow it to its new slot.
fn encode_contacts(
    image: &mut Image,
    codeplug: &Codeplug,
    issues: &mut Vec<ConversionIssue>,
) -> Result<(), CpsError> {
    let wanted = codeplug.radio_settings.get(MODEL_ID);
    let extras = Extras {
        fields: RADIO_SETTINGS.contact,
        lists: &Lists::default(),
        before: &RowNames::default(),
        after: &RowNames::default(),
    };
    let identity = |data: &[u8]| (get_u8(data, 0), get_bcd8_be(data, CONTACT_NUMBER_AT));
    let held: HashMap<(u8, u32), Vec<u8>> = CONTACTS
        .records(image)
        .filter(|(_, data)| !is_blank(data))
        .map(|(_, data)| (identity(data), data.to_vec()))
        .collect();
    CONTACTS.fill(image, &codeplug.contacts, |_, data, contact| {
        let kind = contact_raw(contact.kind);
        if identity(data) != (kind, contact.number) {
            match held.get(&(kind, contact.number)) {
                Some(record) => data.copy_from_slice(record),
                None => data.fill(0),
            }
        }
        set_u8(data, 0, kind);
        if (get_u8(data, 0x0001) == 2) != contact.ring {
            set_u8(data, 0x0001, u8::from(contact.ring) * 2);
        }
        set_bcd8_be(data, CONTACT_NUMBER_AT, contact.number);
        write_utf16(data, CONTACT_NAME_AT, &contact.name, NAME_UNITS);
        issues.extend(settings::put_extras(
            &extras,
            data,
            (IssueScope::Contact, &contact.name),
            wanted.and_then(|wanted| wanted.contacts.get(&contact.name)),
        ));
    })?;
    let lookup: Vec<u32> = codeplug
        .contacts
        .iter()
        .map(|contact| {
            let mut packed = [0u8; 4];
            set_bcd8_be(&mut packed, 0, contact.number);
            get_u32_be(&packed, 0) * 2 + u32::from(contact.kind == ContactKind::Group)
        })
        .collect();
    layout::index_contacts(image, &lookup)
}

/// A factory reset stores its own list name with every letter doubled, twice as long as a name
/// can be.
fn group_list_name(data: &[u8]) -> String {
    let units: Vec<u16> = (0..NAME_UNITS * 2)
        .map(|index| get_u16_le(data, GROUP_NAME_AT + index * 2))
        .take_while(|unit| *unit != 0 && *unit != 0xffff)
        .collect();
    let doubled =
        units.len() > NAME_UNITS && units.chunks(2).all(|pair| pair[0] == pair[1 % pair.len()]);
    if doubled {
        let units: Vec<u16> = units.into_iter().step_by(2).collect();
        return String::from_utf16_lossy(&units).trim().to_owned();
    }
    read_utf16(data, GROUP_NAME_AT, NAME_UNITS)
}

/// Past its members a list holds whatever the firmware left there.
fn group_members(data: &[u8]) -> Vec<u32> {
    (0..GROUP_LIST_MEMBERS)
        .map(|member| get_u32_le(data, member as usize * 4))
        .filter(|member| *member < CONTACTS.count)
        .collect()
}

fn decode_group_lists(image: &Image, contacts: &SlotNames, codeplug: &mut Codeplug) -> SlotNames {
    let mut names = UniqueNames::default();
    let mut slots = SlotNames::default();
    for (index, data) in GROUP_LISTS.records(image) {
        if is_blank(data) {
            continue;
        }
        let contacts = group_members(data)
            .into_iter()
            .map(|member| contacts.link(member as usize, "contact"))
            .collect();
        let name = names.claim(&group_list_name(data), "Group list", NAME_UNITS);
        slots.remember(index, &name);
        codeplug.group_lists.push(GroupList { name, contacts });
    }
    slots
}

fn encode_group_lists(
    image: &mut Image,
    catalog: &Catalog,
    codeplug: &Codeplug,
) -> Result<(), CpsError> {
    GROUP_LISTS.fill(image, &codeplug.group_lists, |_, data, list| {
        let fresh = is_blank(data);
        prepare(data);
        let members: Vec<u32> = list
            .contacts
            .iter()
            .filter_map(|name| catalog.contacts.index_of(name))
            .take(GROUP_LIST_MEMBERS as usize)
            .collect();
        if fresh || group_members(data) != members {
            for member in 0..GROUP_LIST_MEMBERS as usize {
                let index = members.get(member).copied().unwrap_or(NO_MEMBER);
                set_u32_le(data, member * 4, index);
            }
        }
        if group_list_name(data) != list.name {
            data[GROUP_NAME_AT..GROUP_NAME_AT + NAME_UNITS * 4].fill(0);
            write_utf16(data, GROUP_NAME_AT, &list.name, NAME_UNITS);
        }
    })
}

fn decode_zones(image: &Image, channels: &SlotNames, codeplug: &mut Codeplug) -> SlotNames {
    let mut names = UniqueNames::default();
    let mut slots = SlotNames::default();
    let states = zone_states(image);
    for (index, name) in ZONE_NAMES.records(image) {
        let members: Vec<String> =
            ZONE_MEMBERS
                .record(image, index as u32)
                .map_or_default(|data| {
                    (0..CHANNELS_PER_ZONE)
                        .map(|member| get_u16_le(data, member as usize * 2))
                        .filter(|member| *member != NO_INDEX16)
                        .map(|member| channels.link(usize::from(member), "channel"))
                        .collect()
                });
        let name = names.claim(&read_utf16(name, 0, NAME_UNITS), "Zone", NAME_UNITS);
        slots.remember(index, &name);
        let state = states.get(&name).copied().unwrap_or_default();
        let [current_a, current_b] = state
            .selected
            .map(|at| members.get(usize::from(at?)).cloned());
        codeplug.zones.push(Zone {
            name,
            channels_a: members,
            channels_b: Vec::new(),
            current_a,
            current_b,
            hidden: Some(state.hidden),
        });
    }
    slots
}

/// What the radio keeps about a zone besides its list.
#[derive(Clone, Copy, Default)]
struct ZoneState {
    hidden: bool,
    selected: [Option<u16>; 2],
}

fn zone_states(image: &Image) -> HashMap<String, ZoneState> {
    let hidden = image.get(ZONES_HIDDEN, 0x20);
    let mut names = UniqueNames::default();
    ZONE_NAMES
        .records(image)
        .map(|(index, name)| {
            let state = ZoneState {
                hidden: hidden.is_some_and(|bits| get_bit(bits, index / 8, (index % 8) as u8)),
                selected: ZONE_SELECTED.map(|table| {
                    image
                        .get(table + index as u32 * 2, 2)
                        .map(|data| get_u16_le(data, 0))
                }),
            };
            let name = names.claim(&read_utf16(name, 0, NAME_UNITS), "Zone", NAME_UNITS);
            (name, state)
        })
        .collect()
}

/// Where a channel sits in its zone, at the held place if the zone lists it twice.
fn position_of(members: &[u16], channel: u32, held: Option<u16>) -> Option<u16> {
    let at = |position: &u16| {
        members
            .get(usize::from(*position))
            .is_some_and(|member| u32::from(*member) == channel)
    };
    held.filter(at)
        .or_else(|| (0..members.len() as u16).find(at))
}

/// Tells how many channels each zone got.
fn encode_zones(
    image: &mut Image,
    catalog: &Catalog,
    codeplug: &Codeplug,
) -> Result<Vec<u16>, CpsError> {
    let states = zone_states(image);
    ZONE_NAMES.fill(image, &codeplug.zones, |_, data, zone| {
        prepare(data);
        write_utf16(data, 0, &zone.name, NAME_UNITS);
    })?;
    let members = |zone: &Zone| -> Vec<u16> {
        zone.channels_a
            .iter()
            .chain(&zone.channels_b)
            .filter_map(|name| catalog.channels.index_of(name))
            .filter_map(|at| u16::try_from(at).ok())
            .take(CHANNELS_PER_ZONE as usize)
            .collect()
    };
    ZONE_MEMBERS.fill(image, &codeplug.zones, |_, data, zone| {
        prepare(data);
        let members = members(zone);
        for position in 0..CHANNELS_PER_ZONE as usize {
            let member = members.get(position).copied().unwrap_or(NO_INDEX16);
            set_u16_le(data, position * 2, member);
        }
    })?;
    let mut sizes = Vec::with_capacity(codeplug.zones.len());
    for (index, zone) in codeplug.zones.iter().enumerate() {
        let state = states.get(&zone.name).copied().unwrap_or_default();
        let members = members(zone);
        let size = members.len() as u16;
        sizes.push(size);
        let current = [&zone.current_a, &zone.current_b];
        for (side, table) in ZONE_SELECTED.into_iter().enumerate() {
            let fallback = (side as u16).min(size.saturating_sub(1));
            let held = state.selected[side].filter(|at| *at < size);
            let wanted = current[side]
                .as_deref()
                .and_then(|name| catalog.channels.index_of(name));
            let selected = match wanted {
                Some(wanted) => position_of(&members, wanted, held),
                None => held,
            };
            let data = slot(image, table + index as u32 * 2, 2, 0)?;
            set_u16_le(data, 0, selected.unwrap_or(fallback));
        }
        let hidden = slot(image, ZONES_HIDDEN, 0x20, 0)?;
        set_bit(
            hidden,
            index / 8,
            (index % 8) as u8,
            zone.hidden.unwrap_or(state.hidden),
        );
    }
    Ok(sizes)
}

/// Keeps the zones and channels the radio starts on within what it now holds.
fn settle_startup(image: &mut Image, zone_sizes: &[u16]) -> Result<(), CpsError> {
    let settings = slot(image, SETTINGS.addr, STARTUP_LEN, ERASED)?;
    for side in 0..2 {
        let zone = get_u8(settings, STARTUP_ZONES_AT + side);
        let channel = get_u8(settings, STARTUP_CHANNELS_AT + side);
        let size = zone_sizes.get(usize::from(zone)).copied();
        if zone != ERASED && size.is_none() {
            set_u8(settings, STARTUP_ZONES_AT + side, 0);
        }
        if channel != ERASED && size.is_none_or(|size| u16::from(channel) >= size) {
            set_u8(settings, STARTUP_CHANNELS_AT + side, 0);
        }
    }
    Ok(())
}

fn scan_revert_from(raw: u8) -> ScanRevert {
    match raw {
        2 | 6 => ScanRevert::Primary,
        3 | 7 => ScanRevert::Secondary,
        4 => ScanRevert::LastCalled,
        5 => ScanRevert::LastUsed,
        _ => ScanRevert::Selected,
    }
}

fn scan_revert_to(revert: ScanRevert) -> u8 {
    match revert {
        ScanRevert::Selected => 0,
        ScanRevert::Primary => 2,
        ScanRevert::Secondary => 3,
        ScanRevert::LastCalled => 4,
        ScanRevert::LastUsed => 5,
    }
}

fn scan_target(raw: u16, channels: &SlotNames) -> Option<ScanTarget> {
    match raw {
        NO_INDEX16 => None,
        0 => Some(ScanTarget::Selected),
        other => Some(ScanTarget::Channel {
            name: channels.link(usize::from(other - 1), "channel"),
        }),
    }
}

fn scan_target_raw(target: Option<&ScanTarget>, catalog: &Catalog) -> u16 {
    match target {
        None => NO_INDEX16,
        Some(ScanTarget::Selected) => 0,
        Some(ScanTarget::Channel { name }) => catalog
            .channels
            .index_of(name)
            .and_then(|at| u16::try_from(at + 1).ok())
            .unwrap_or(NO_INDEX16),
    }
}

fn decode_scan_list_names(image: &Image, codeplug: &mut Codeplug) -> SlotNames {
    let mut names = UniqueNames::default();
    let mut slots = SlotNames::default();
    for (index, data) in SCAN_LISTS.records(image) {
        let name = read_utf16(data, SCAN_NAME_AT, NAME_UNITS);
        let name = names.claim(&name, "Scan list", NAME_UNITS);
        slots.remember(index, &name);
        codeplug.scan_lists.push(ScanList {
            name,
            revert: scan_revert_from(get_u8(data, SCAN_REVERT_AT)),
            dwell_ms: Some(u32::from(get_u16_le(data, 0x000c)) * 100),
            hang_ms: Some(u32::from(get_u16_le(data, 0x000a)) * 100),
            ..ScanList::default()
        });
    }
    slots
}

fn link_scan_lists(image: &Image, channels: &SlotNames, codeplug: &mut Codeplug) {
    for (list, (_, data)) in codeplug
        .scan_lists
        .iter_mut()
        .zip(SCAN_LISTS.records(image))
    {
        let priority = get_u8(data, 0x0001);
        list.channels = (0..SCAN_LIST_MEMBERS)
            .map(|member| get_u16_le(data, SCAN_MEMBERS_AT + member as usize * 2))
            .filter(|member| *member != NO_INDEX16)
            .map(|member| channels.link(usize::from(member), "channel"))
            .collect();
        list.primary = (priority == 1 || priority == 3)
            .then(|| scan_target(get_u16_le(data, 0x0002), channels))
            .flatten();
        list.secondary = (priority == 2 || priority == 3)
            .then(|| scan_target(get_u16_le(data, 0x0004), channels))
            .flatten();
    }
}

fn encode_scan_lists(
    image: &mut Image,
    catalog: &Catalog,
    codeplug: &Codeplug,
) -> Result<(), CpsError> {
    SCAN_LISTS.fill(image, &codeplug.scan_lists, |_, data, list| {
        prepare(data);
        let priority = u8::from(list.primary.is_some()) + 2 * u8::from(list.secondary.is_some());
        set_u8(data, 0x0001, priority);
        if let Some(primary) = list.primary.as_ref() {
            set_u16_le(data, 0x0002, scan_target_raw(Some(primary), catalog));
        }
        if let Some(secondary) = list.secondary.as_ref() {
            set_u16_le(data, 0x0004, scan_target_raw(Some(secondary), catalog));
        }
        set_u16_le(data, 0x000a, (list.hang_ms.unwrap_or(2900) / 100) as u16);
        set_u16_le(data, 0x000c, (list.dwell_ms.unwrap_or(2900) / 100) as u16);
        write_utf16(data, SCAN_NAME_AT, &list.name, NAME_UNITS);
        put_scan_members(data, &list.channels, &catalog.channels);
        if scan_revert_from(get_u8(data, SCAN_REVERT_AT)) != list.revert {
            set_u8(data, SCAN_REVERT_AT, scan_revert_to(list.revert));
        }
    })
}

fn put_scan_members(data: &mut [u8], names: &[String], channels: &NameList) {
    let mut members = names
        .iter()
        .filter_map(|name| channels.index_of(name))
        .filter_map(|at| u16::try_from(at).ok());
    for member in 0..SCAN_LIST_MEMBERS as usize {
        set_u16_le(
            data,
            SCAN_MEMBERS_AT + member * 2,
            members.next().unwrap_or(NO_INDEX16),
        );
    }
}

fn decode_channels(image: &Image, links: &channel::Links, codeplug: &mut Codeplug) -> SlotNames {
    let mut names = UniqueNames::default();
    let mut slots = SlotNames::default();
    for (index, data) in CHANNELS.records(image) {
        if let Some(decoded) = channel::decode(data, links, &mut names) {
            slots.remember(index, &decoded.name);
            codeplug.channels.push(decoded);
        }
    }
    slots
}

/// The channel records a radio holds, by the name each decodes to, so the settings this build
/// does not know move with their channel when a write closes a gap.
struct StoredChannels<'a> {
    records: HashMap<String, Vec<u8>>,
    names: SlotNames,
    wanted: HashSet<&'a str>,
}

impl<'a> StoredChannels<'a> {
    fn of(image: &Image, codeplug: &'a Codeplug) -> Self {
        let mut names = UniqueNames::default();
        let mut stored = Self {
            records: HashMap::new(),
            names: SlotNames::default(),
            wanted: codeplug
                .channels
                .iter()
                .map(|item| item.name.as_str())
                .collect(),
        };
        let links = channel::Links::default();
        for (index, data) in CHANNELS.records(image) {
            if let Some(decoded) = channel::decode(data, &links, &mut names) {
                stored.names.remember(index, &decoded.name);
                stored.records.insert(decoded.name, data.to_vec());
            }
        }
        stored
    }

    /// Fills `data` with what the channel held before. A new name on the same frequency is a
    /// renamed channel; any other starts clean.
    fn restore(&self, item: &sdrmm_wire::cps::Channel, index: usize, data: &mut [u8]) {
        let renamed = || {
            let held = self.names.name(index)?;
            let record = self.records.get(&held)?;
            (channel::rx_hz(record) == item.rx_hz && !self.wanted.contains(held.as_str()))
                .then_some(record)
        };
        match self.records.get(&item.name).or_else(renamed) {
            Some(record) => data.copy_from_slice(record),
            None => channel::start(data),
        }
    }
}

fn encode_channels(
    image: &mut Image,
    targets: &channel::Targets,
    held_rows: &RowNames,
    codeplug: &Codeplug,
    issues: &mut Vec<ConversionIssue>,
) -> Result<(), CpsError> {
    let stored = StoredChannels::of(image, codeplug);
    let wanted = codeplug.radio_settings.get(MODEL_ID);
    let lists = Lists::of(targets.catalog);
    let extras = Extras {
        fields: RADIO_SETTINGS.channel,
        lists: &lists,
        before: held_rows,
        after: &settings::row_names(&RADIO_SETTINGS, image, &lists),
    };
    CHANNELS.fill(image, &codeplug.channels, |index, data, item| {
        stored.restore(item, index, data);
        channel::encode(data, item, targets);
        issues.extend(settings::put_extras(
            &extras,
            data,
            (IssueScope::Channel, &item.name),
            wanted.and_then(|wanted| wanted.channels.get(&item.name)),
        ));
    })
}
