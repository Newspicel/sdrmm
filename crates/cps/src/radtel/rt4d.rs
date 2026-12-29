use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::LazyLock,
};

use sdrmm_wire::cps::{
    ALL_CALL_NUMBER, Channel, ChannelKind, ChannelMode, Codeplug, CodeplugMeta, Contact,
    ContactKind, ConversionIssue, ConversionReport, FrequencyRange, IssueScope, IssueSeverity,
    KeyKind, Power, RadioFeatures, RadioId, RadioLimits, RadioModelDescriptor, RadioSettingValues,
    RadioSettingsSchema, UsbMatch,
};

use super::{
    channel::{self, Decoded, KeyTarget, Links, Targets},
    keys,
    layout::{self, CHANNELS, CONTACTS, GROUP_LISTS, KEYS, SETTINGS, Table, ZONES},
    protocol::Rt4DSession,
    records::{self, GROUP_LIST_MEMBERS, Listing, NAME_LEN, ZONE_MEMBERS},
    segments::SEGMENTS,
    settings::SETTINGS as RADIO_SETTINGS,
};
use crate::{
    CpsError, Image, RadioModel, RadioSession, Region, SerialLink,
    catalog::{Catalog, NameList, SlotNames, UniqueNames},
    convert::fit,
    letters::Letters,
    settings::{self, Extras, Lists, RowNames, Snapshot},
};

pub const MODEL_ID: &str = "radtel-rt4d";
const RADIO_ID_NAME: &str = "Radio ID";
/// The CH340 in the programming cable, which many other cables share.
const CABLE: UsbMatch = UsbMatch {
    vid: 0x1a86,
    pid: 0x7523,
};

pub struct Rt4D;

static SCHEMA: LazyLock<RadioSettingsSchema> = LazyLock::new(|| settings::schema(&RADIO_SETTINGS));

#[must_use]
pub fn limits() -> RadioLimits {
    RadioLimits {
        channels: CHANNELS.count,
        contacts: CONTACTS.count,
        group_lists: GROUP_LISTS.count,
        group_list_members: GROUP_LIST_MEMBERS as u32,
        zones: ZONES.count,
        zone_channels: ZONE_MEMBERS as u32,
        scan_lists: 0,
        scan_list_members: 0,
        radio_ids: 1,
        channel_name_len: channel::NAME_LEN as u32,
        contact_name_len: NAME_LEN as u32,
        group_list_name_len: NAME_LEN as u32,
        zone_name_len: NAME_LEN as u32,
        scan_list_name_len: 0,
        radio_id_name_len: NAME_LEN as u32,
        keys: KEYS.count,
        key_name_len: keys::NAME_LEN as u32,
        key_kinds: vec![KeyKind::Arc4, KeyKind::Aes128, KeyKind::Aes256],
        rx_ranges: vec![FrequencyRange::new(18_000_000, 1_000_000_000)],
        tx_ranges: vec![
            FrequencyRange::new(136_000_000, 174_000_000),
            FrequencyRange::new(400_000_000, 520_000_000),
        ],
        powers: vec![Power::Low, Power::High],
        modes: vec![ChannelKind::Fm, ChannelKind::Dmr],
        frequency_step_hz: 10,
        features: RadioFeatures {
            per_channel_radio_id: true,
            group_lists: true,
            dcs_tones: true,
            receive_only: true,
            ..RadioFeatures::default()
        },
    }
}

impl RadioModel for Rt4D {
    fn descriptor(&self) -> RadioModelDescriptor {
        RadioModelDescriptor {
            id: MODEL_ID.to_owned(),
            manufacturer: "Radtel".to_owned(),
            model: "RT-4D".to_owned(),
            family: MODEL_ID.to_owned(),
            usb: vec![CABLE],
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
        &SEGMENTS
    }

    fn erased_byte(&self) -> u8 {
        super::layout::ERASED
    }

    fn open(&self, link: Box<dyn SerialLink>) -> Result<Box<dyn RadioSession>, CpsError> {
        Ok(Box::new(Rt4DSession::open(link)?))
    }

    fn decode(&self, image: &Image) -> Result<Codeplug, CpsError> {
        let mut codeplug = Codeplug::empty();
        codeplug.meta = CodeplugMeta {
            source_model: Some(MODEL_ID.to_owned()),
            ..CodeplugMeta::default()
        };
        read_radio_id(image, &mut codeplug);
        let contacts = read_contacts(image, &mut codeplug);
        let group_lists = read_group_lists(image, &contacts, &mut codeplug);
        let (keys, key_slots) = keys::decode(image);
        codeplug.keys = keys;
        let links = Links {
            contacts: &contacts,
            group_lists: &group_lists,
            keys: &key_slots,
        };
        let channels = read_channels(image, &links, &mut codeplug);
        let zones = read_zones(image, &channels, &mut codeplug);
        let lists = Lists {
            channels,
            contacts,
            zones,
            scan_lists: SlotNames::default(),
        };
        let mut held = settings::read(&RADIO_SETTINGS, image, &lists).into_settings();
        held.channels = channel_settings(image, &lists);
        if !held.is_empty() {
            codeplug.radio_settings.insert(MODEL_ID.to_owned(), held);
        }
        Ok(codeplug)
    }

    fn encode(&self, codeplug: &Codeplug, image: &mut Image) -> Result<ConversionReport, CpsError> {
        let (complete, mut issues) = with_all_call_first(codeplug);
        let (fitted, mut report) = fit(&complete, MODEL_ID, &limits());
        report.before = codeplug.counts();
        issues.extend(channels_without_contact(&fitted));
        report.issues.extend(issues);

        let catalog = Catalog::of(&fitted);
        let default_id = default_radio_number(&fitted);
        let held = Held::of(image)?;
        write_radio_id(image, default_id)?;
        CONTACTS.fill(
            image,
            &fitted.contacts,
            |_, record, contact| {
                let mut contact = contact.clone();
                respell(&held.stored.contacts, &mut contact.name);
                records::put_contact(record, &contact);
            },
            layout::vacate,
        )?;
        let group_lists = listings(&fitted.group_lists, &catalog.contacts, |list| {
            (&list.name, &list.contacts)
        });
        GROUP_LISTS.fill(
            image,
            &group_lists,
            |_, record, list| {
                let mut list = list.clone();
                respell(&held.stored.group_lists, &mut list.name);
                records::put_group_list(record, &list);
            },
            records::vacate_group_list,
        )?;
        let key_slots = if fitted.keys.is_empty() {
            None
        } else {
            Some(keys::encode(image, &fitted.keys)?)
        };
        let origins = held.origins(&fitted.channels);
        let wanted = fitted.radio_settings.get(MODEL_ID);
        let lists = Lists::of(&catalog);
        let no_rows = RowNames::default();
        let extras = Extras {
            fields: RADIO_SETTINGS.channel,
            lists: &lists,
            before: &no_rows,
            after: &no_rows,
        };
        CHANNELS.fill(
            image,
            &fitted.channels,
            |index, record, item| {
                let origin = origins.get(index).copied().flatten();
                let source = origin.and_then(|slot| held.record(slot));
                record.copy_from_slice(source.unwrap_or(&channel::FRESH));
                let mut targets = targets(item, &catalog, &fitted, default_id);
                targets.key = key_target(item, key_slots.as_ref());
                let mut item = item.clone();
                respell(&held.stored.channels, &mut item.name);
                channel::encode(record, &item, &targets);
                if let (Some(wanted), Some(named)) = (wanted, fitted.channels.get(index)) {
                    let entry = (IssueScope::Channel, named.name.as_str());
                    let asked = wanted.channels.get(&named.name);
                    let refused = settings::put_extras(&extras, record, entry, asked);
                    report.issues.extend(refused);
                    channel::settle_direction(record, item.rx_only);
                }
            },
            layout::vacate,
        )?;
        let current: Vec<[Option<u16>; 2]> = fitted
            .zones
            .iter()
            .map(|zone| {
                [&zone.current_a, &zone.current_b].map(|name| {
                    let at = catalog.channels.index_of(name.as_deref()?)?;
                    u16::try_from(at).ok()
                })
            })
            .collect();
        let zones = listings(&fitted.zones, &catalog.channels, |zone| {
            (&zone.name, &zone.channels_a)
        });
        ZONES.fill(
            image,
            &zones,
            |index, record, zone| {
                let mut selected = held.selected(index, zone, &origins);
                for (side, wanted) in selected.iter_mut().zip(current[index]) {
                    *side = wanted.unwrap_or(*side);
                }
                let mut zone = zone.clone();
                respell(&held.stored.zones, &mut zone.name);
                records::put_zone(record, &zone, selected);
            },
            records::vacate_zone,
        )?;
        let refused = settings::write(&RADIO_SETTINGS, image, &lists, &held.settings, wanted);
        report.issues.extend(refused);
        Ok(report)
    }
}

fn channel_settings(image: &Image, lists: &Lists) -> BTreeMap<String, RadioSettingValues> {
    CHANNELS
        .records(image)
        .filter_map(|(slot, record)| {
            let name = lists.channels.name(slot)?;
            let values =
                settings::read_extras(RADIO_SETTINGS.channel, record, lists, &RowNames::default());
            Some((name, values))
        })
        .collect()
}

/// The firmware takes its first contact for the All Call, whatever it holds.
fn with_all_call_first(codeplug: &Codeplug) -> (Codeplug, Vec<ConversionIssue>) {
    let mut out = codeplug.clone();
    let at = out
        .contacts
        .iter()
        .position(|contact| contact.kind == ContactKind::All);
    if let Some(at) = at {
        let all_call = out.contacts.remove(at);
        out.contacts.insert(0, all_call);
        return (out, Vec::new());
    }
    let mut names = UniqueNames::spelled_in(Letters::Gbk);
    for contact in &out.contacts {
        names.claim(&contact.name, "Contact", NAME_LEN);
    }
    let name = names.claim("All Call", "All Call", NAME_LEN);
    let issue = ConversionIssue::new(
        IssueSeverity::Note,
        IssueScope::Contact,
        "added, because this radio always has one",
    )
    .item(name.clone());
    out.contacts.insert(
        0,
        Contact {
            name,
            kind: ContactKind::All,
            number: ALL_CALL_NUMBER,
            ring: false,
        },
    );
    (out, vec![issue])
}

fn channels_without_contact(codeplug: &Codeplug) -> impl Iterator<Item = ConversionIssue> {
    codeplug
        .channels
        .iter()
        .filter(|channel| matches!(&channel.mode, ChannelMode::Dmr(dmr) if dmr.contact.is_none()))
        .map(|channel| {
            ConversionIssue::new(
                IssueSeverity::Adjusted,
                IssueScope::Channel,
                "has no contact, so it calls All Call",
            )
            .item(channel.name.clone())
            .field("contact")
        })
}

/// What the radio held before a write, so entries that move take their unmodelled settings along.
struct Held {
    channels: Vec<u8>,
    slots: HashMap<String, usize>,
    names: SlotNames,
    zones: Vec<(String, [u16; 2])>,
    stored: StoredNames,
    settings: Snapshot,
}

/// Names as the radio spells them, where telling entries apart took another one.
struct StoredNames {
    contacts: HashMap<String, String>,
    group_lists: HashMap<String, String>,
    channels: HashMap<String, String>,
    zones: HashMap<String, String>,
}

fn stored_names(
    table: Table,
    name_at: usize,
    image: &Image,
    names: &SlotNames,
) -> HashMap<String, String> {
    table
        .records(image)
        .filter_map(|(slot, record)| {
            let name = names.name(slot)?;
            let stored = layout::text(record, name_at, NAME_LEN);
            (stored != name).then_some((name, stored))
        })
        .collect()
}

fn respell(names: &HashMap<String, String>, name: &mut String) {
    if let Some(stored) = names.get(name) {
        name.clone_from(stored);
    }
}

impl Held {
    fn of(image: &mut Image) -> Result<Self, CpsError> {
        let mut codeplug = Codeplug::empty();
        let contacts = read_contacts(image, &mut codeplug);
        let group_lists = read_group_lists(image, &contacts, &mut codeplug);
        let (_, key_slots) = keys::decode(image);
        let links = Links {
            contacts: &contacts,
            group_lists: &group_lists,
            keys: &key_slots,
        };
        let names = read_channels(image, &links, &mut codeplug);
        let zone_names = read_zones(image, &names, &mut codeplug);
        let stored = StoredNames {
            contacts: stored_names(CONTACTS, records::CONTACT_NAME_AT, image, &contacts),
            group_lists: stored_names(
                GROUP_LISTS,
                records::GROUP_LIST_NAME_AT,
                image,
                &group_lists,
            ),
            channels: stored_names(CHANNELS, channel::NAME_AT, image, &names),
            zones: stored_names(ZONES, records::ZONE_NAME_AT, image, &zone_names),
        };
        let slots = (0..CHANNELS.count as usize)
            .filter_map(|slot| Some((names.name(slot)?, slot)))
            .collect();
        let zones = ZONES
            .records(image)
            .filter_map(|(slot, record)| {
                Some((zone_names.name(slot)?, records::zone_selected(record)))
            })
            .collect();
        let lists = Lists {
            channels: names.clone(),
            contacts,
            zones: zone_names,
            scan_lists: SlotNames::default(),
        };
        Ok(Self {
            settings: settings::read(&RADIO_SETTINGS, image, &lists),
            channels: CHANNELS.whole_mut(image)?.to_vec(),
            slots,
            names,
            zones,
            stored,
        })
    }

    /// The slot each channel was read from. Settings such as an encryption key never pass to a
    /// channel that only took over the slot.
    fn origins(&self, channels: &[Channel]) -> Vec<Option<usize>> {
        let wanted: HashSet<&str> = channels.iter().map(|item| item.name.as_str()).collect();
        channels
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let slot = self
                    .slots
                    .get(&item.name)
                    .copied()
                    .or_else(|| self.renamed(index, item, &wanted))?;
                let analogue = item.mode.kind() == ChannelKind::Fm;
                (channel::is_analogue(self.record(slot)?) == analogue).then_some(slot)
            })
            .collect()
    }

    fn renamed(&self, index: usize, item: &Channel, wanted: &HashSet<&str>) -> Option<usize> {
        let held = self.names.name(index)?;
        let same_frequency = channel::rx_hz(self.record(index)?) == item.rx_hz;
        (same_frequency && !wanted.contains(held.as_str())).then_some(index)
    }

    fn record(&self, slot: usize) -> Option<&[u8]> {
        let stride = CHANNELS.stride as usize;
        self.channels.get(slot * stride..(slot + 1) * stride)
    }

    fn selected(&self, index: usize, zone: &Listing, origins: &[Option<usize>]) -> [u16; 2] {
        let first = zone.members.first().copied().unwrap_or(0);
        let held = self
            .zones
            .iter()
            .find(|(name, _)| *name == zone.name)
            .or_else(|| self.zones.get(index));
        let Some((_, sides)) = held else {
            return [first; 2];
        };
        sides.map(|old| {
            zone.members
                .iter()
                .copied()
                .find(|member| {
                    origins.get(usize::from(*member)).copied().flatten() == Some(usize::from(old))
                })
                .unwrap_or(first)
        })
    }
}

fn read_radio_id(image: &Image, codeplug: &mut Codeplug) {
    let Some(number) = SETTINGS.record(image, 0).and_then(records::radio_id) else {
        return;
    };
    codeplug.radio_ids.push(RadioId {
        name: RADIO_ID_NAME.to_owned(),
        number,
    });
    codeplug.settings.default_radio_id = Some(RADIO_ID_NAME.to_owned());
}

fn read_contacts(image: &Image, codeplug: &mut Codeplug) -> SlotNames {
    let mut names = UniqueNames::spelled_in(Letters::Gbk);
    let mut slots = SlotNames::default();
    for (slot, record) in CONTACTS.records(image) {
        let Some(mut contact) = records::contact(record) else {
            continue;
        };
        contact.name = names.claim(&contact.name, "Contact", NAME_LEN);
        slots.remember(slot, &contact.name);
        codeplug.contacts.push(contact);
    }
    slots
}

fn read_group_lists(image: &Image, contacts: &SlotNames, codeplug: &mut Codeplug) -> SlotNames {
    let mut names = UniqueNames::spelled_in(Letters::Gbk);
    let mut slots = SlotNames::default();
    for (slot, record) in GROUP_LISTS.records(image) {
        let Some(listing) = records::group_list(slot, record) else {
            continue;
        };
        let name = names.claim(&listing.name, "Group list", NAME_LEN);
        slots.remember(slot, &name);
        codeplug.group_lists.push(sdrmm_wire::cps::GroupList {
            name,
            contacts: resolve(&listing.members, contacts),
        });
    }
    slots
}

fn read_channels(image: &Image, links: &Links, codeplug: &mut Codeplug) -> SlotNames {
    let mut names = UniqueNames::spelled_in(Letters::Gbk);
    let mut slots = SlotNames::default();
    for (slot, record) in CHANNELS.records(image) {
        let Some(Decoded {
            mut channel,
            own_id,
        }) = channel::decode(record, links)
        else {
            continue;
        };
        if let ChannelMode::Dmr(dmr) = &mut channel.mode {
            dmr.radio_id = own_id.and_then(|number| own_radio_id(codeplug, number));
        }
        channel.name = names.claim(&channel.name, "Channel", channel::NAME_LEN);
        slots.remember(slot, &channel.name);
        codeplug.channels.push(channel);
    }
    slots
}

fn own_radio_id(codeplug: &mut Codeplug, number: u32) -> Option<String> {
    if number == 0 || default_radio_number(codeplug) == Some(number) {
        return None;
    }
    if let Some(known) = codeplug.radio_ids.iter().find(|id| id.number == number) {
        return Some(known.name.clone());
    }
    let name = format!("ID {number}");
    codeplug.radio_ids.push(RadioId {
        name: name.clone(),
        number,
    });
    Some(name)
}

fn read_zones(image: &Image, channels: &SlotNames, codeplug: &mut Codeplug) -> SlotNames {
    let mut names = UniqueNames::spelled_in(Letters::Gbk);
    let mut slots = SlotNames::default();
    for (slot, record) in ZONES.records(image) {
        let Some(listing) = records::zone(slot, record) else {
            continue;
        };
        let name = names.claim(&listing.name, "Zone", NAME_LEN);
        slots.remember(slot, &name);
        let [current_a, current_b] = records::zone_selected(record).map(|at| {
            let listed = listing.members.contains(&at);
            listed.then(|| channels.name(usize::from(at))).flatten()
        });
        codeplug.zones.push(sdrmm_wire::cps::Zone {
            name,
            channels_a: resolve(&listing.members, channels),
            channels_b: Vec::new(),
            current_a,
            current_b,
            hidden: None,
        });
    }
    slots
}

fn resolve(members: &[u16], slots: &SlotNames) -> Vec<String> {
    members
        .iter()
        .filter_map(|member| slots.name(usize::from(*member)))
        .collect()
}

fn default_radio_number(codeplug: &Codeplug) -> Option<u32> {
    codeplug
        .settings
        .default_radio_id
        .as_deref()
        .and_then(|name| codeplug.radio_ids.iter().find(|id| id.name == name))
        .or_else(|| codeplug.radio_ids.first())
        .map(|id| id.number)
}

fn write_radio_id(image: &mut Image, number: Option<u32>) -> Result<(), CpsError> {
    records::put_radio_id(SETTINGS.whole_mut(image)?, number);
    Ok(())
}

fn slot_of(names: &NameList, name: &str) -> Option<u16> {
    names
        .index_of(name)
        .and_then(|index| u16::try_from(index).ok())
}

fn listings<T>(
    items: &[T],
    members: &NameList,
    parts: impl Fn(&T) -> (&String, &Vec<String>),
) -> Vec<Listing> {
    items
        .iter()
        .map(|item| {
            let (name, wanted) = parts(item);
            Listing {
                name: name.clone(),
                members: wanted
                    .iter()
                    .filter_map(|member| slot_of(members, member))
                    .collect(),
            }
        })
        .collect()
}

fn key_target(item: &Channel, slots: Option<&HashMap<String, usize>>) -> KeyTarget {
    let (ChannelMode::Dmr(dmr), Some(slots)) = (&item.mode, slots) else {
        return KeyTarget::Keep;
    };
    dmr.key
        .as_ref()
        .and_then(|name| slots.get(name))
        .map_or(KeyTarget::Clear, |slot| KeyTarget::Slot(*slot))
}

fn targets(
    item: &Channel,
    catalog: &Catalog,
    codeplug: &Codeplug,
    default_id: Option<u32>,
) -> Targets {
    let ChannelMode::Dmr(dmr) = &item.mode else {
        return Targets {
            contact: None,
            group_list: None,
            own_id: None,
            key: KeyTarget::Keep,
        };
    };
    let own_id = dmr
        .radio_id
        .as_deref()
        .and_then(|name| codeplug.radio_ids.iter().find(|id| id.name == name))
        .map(|id| id.number)
        .filter(|number| *number != 0 && Some(*number) != default_id);
    Targets {
        contact: dmr
            .contact
            .as_deref()
            .and_then(|name| slot_of(&catalog.contacts, name)),
        group_list: dmr
            .group_list
            .as_deref()
            .and_then(|name| slot_of(&catalog.group_lists, name))
            .and_then(|slot| u8::try_from(slot).ok()),
        own_id,
        key: KeyTarget::Keep,
    }
}

#[cfg(test)]
mod tests {
    use sdrmm_wire::cps::{
        DmrChannel, EncryptionKey, FmChannel, GroupList, KeyKind, TimeSlot, Zone,
    };

    use super::*;

    fn contact(name: &str, number: u32) -> Contact {
        Contact {
            name: name.to_owned(),
            kind: ContactKind::Group,
            number,
            ring: false,
        }
    }

    fn all_call() -> Contact {
        Contact {
            kind: ContactKind::All,
            ..contact("All Call", ALL_CALL_NUMBER)
        }
    }

    fn dmr(name: &str, contact: &str, radio_id: Option<&str>) -> Channel {
        Channel {
            name: name.to_owned(),
            rx_hz: 439_000_000,
            tx_hz: 431_400_000,
            power: Power::High,
            rx_only: false,
            timeout_s: None,
            scan_list: None,
            mode: ChannelMode::Dmr(DmrChannel {
                color_code: 1,
                time_slot: TimeSlot::One,
                contact: Some(contact.to_owned()),
                group_list: Some("Local".to_owned()),
                radio_id: radio_id.map(str::to_owned),
                key: None,
                admit: sdrmm_wire::cps::Admit::Always,
            }),
        }
    }

    fn sample() -> Codeplug {
        let mut codeplug = Codeplug::empty();
        codeplug.radio_ids = vec![RadioId {
            name: "Me".to_owned(),
            number: 2_628_001,
        }];
        codeplug.contacts = vec![all_call(), contact("TG1", 1), contact("TG2", 2)];
        codeplug.group_lists = vec![GroupList {
            name: "Local".to_owned(),
            contacts: vec!["TG2".to_owned(), "TG1".to_owned()],
        }];
        codeplug.channels = vec![
            dmr("One", "TG2", Some("Me")),
            Channel {
                name: "Two".to_owned(),
                rx_hz: 145_500_000,
                tx_hz: 145_500_000,
                power: Power::High,
                mode: ChannelMode::Fm(FmChannel::default()),
                ..Channel::default()
            },
        ];
        codeplug.zones = vec![Zone {
            name: "Home".to_owned(),
            channels_a: vec!["Two".to_owned(), "One".to_owned()],
            channels_b: Vec::new(),
            current_a: Some("Two".to_owned()),
            current_b: Some("One".to_owned()),
            hidden: None,
        }];
        codeplug
    }

    #[test]
    fn a_codeplug_survives_the_image() {
        let model = Rt4D;
        let mut image = model.blank_image();
        model.encode(&sample(), &mut image).expect("encode");
        let decoded = model.decode(&image).expect("decode");
        let source = sample();
        assert_eq!(decoded.radio_ids[0].number, 2_628_001);
        assert_eq!(
            decoded.settings.default_radio_id.as_deref(),
            Some("Radio ID")
        );
        assert_eq!(decoded.contacts, source.contacts);
        assert_eq!(decoded.group_lists, source.group_lists);
        assert_eq!(decoded.zones, source.zones);
        let ChannelMode::Dmr(first) = &decoded.channels[0].mode else {
            panic!("the first channel is DMR");
        };
        assert_eq!(first.contact.as_deref(), Some("TG2"));
        assert_eq!(first.group_list.as_deref(), Some("Local"));
        assert_eq!(first.radio_id, None);
        let record = CHANNELS.record(&image, 0).expect("slot");
        assert_eq!(
            record[0] & 0x08,
            0,
            "the default ID is not written per channel"
        );
    }

    #[test]
    fn a_foreign_per_channel_id_decodes_as_its_own_radio_id() {
        let model = Rt4D;
        let mut image = model.blank_image();
        let mut source = sample();
        source.radio_ids.push(RadioId {
            name: "Club".to_owned(),
            number: 2_628_999,
        });
        model.encode(&source, &mut image).expect("encode");
        let record = CHANNELS.whole_mut(&mut image).expect("channels");
        record[0] |= 0x08;
        crate::bits::set_bcd8_le(record, 0x16, 2_628_999);
        let decoded = model.decode(&image).expect("decode");
        let ChannelMode::Dmr(first) = &decoded.channels[0].mode else {
            panic!("the first channel is DMR");
        };
        assert_eq!(first.radio_id.as_deref(), Some("ID 2628999"));
        assert_eq!(decoded.radio_ids.len(), 2);

        let mut written = image.clone();
        let report = model.encode(&decoded, &mut written).expect("encode");
        assert!(report.is_clean(), "{:?}", report.issues);
        let again = model.decode(&written).expect("decode");
        assert_eq!(again.channels, decoded.channels);
        assert_eq!(again.radio_ids, decoded.radio_ids);
    }

    #[test]
    fn a_name_the_radio_cannot_store_does_not_lose_its_entry() {
        let model = Rt4D;
        let mut source = sample();
        source.channels[1].name = "ช่อง".to_owned();
        source.zones[0].channels_a = vec!["ช่อง".to_owned()];
        let mut image = model.blank_image();
        let report = model.encode(&source, &mut image).expect("encode");
        let decoded = model.decode(&image).expect("decode");
        assert_eq!(decoded.channels[1].name, "Channel");
        assert_eq!(decoded.zones[0].channels_a, vec!["Channel".to_owned()]);
        assert!(
            report
                .issues
                .iter()
                .any(|issue| issue.item.as_deref() == Some("ช่อง")
                    && issue.field.as_deref() == Some("name"))
        );
    }

    #[test]
    fn references_follow_slots_across_gaps() {
        let model = Rt4D;
        let mut image = model.blank_image();
        model.encode(&sample(), &mut image).expect("encode");
        let contacts = CONTACTS.whole_mut(&mut image).expect("contacts");
        contacts[0x15..0x2a].fill(0xff);
        let decoded = model.decode(&image).expect("decode");
        assert_eq!(decoded.contacts, vec![all_call(), contact("TG2", 2)]);
        let ChannelMode::Dmr(first) = &decoded.channels[0].mode else {
            panic!("the first channel is DMR");
        };
        assert_eq!(first.contact.as_deref(), Some("TG2"));
    }

    #[test]
    fn slots_no_longer_used_are_erased() {
        let model = Rt4D;
        let mut image = model.blank_image();
        model.encode(&sample(), &mut image).expect("encode");
        let mut smaller = sample();
        smaller.channels.truncate(1);
        smaller.zones.clear();
        model.encode(&smaller, &mut image).expect("encode");
        assert!(super::super::layout::is_vacant(
            CHANNELS.record(&image, 1).expect("slot")
        ));
        let zone = ZONES.record(&image, 0).expect("slot");
        assert_eq!(&zone[4..12], b"Zone-001");
        assert!(model.decode(&image).expect("decode").zones.is_empty());
    }

    #[test]
    fn a_missing_all_call_is_added_and_a_late_one_moves_to_the_front() {
        let model = Rt4D;
        let mut source = sample();
        source.contacts.rotate_left(1);
        let mut image = model.blank_image();
        let report = model.encode(&source, &mut image).expect("encode");
        assert!(report.is_clean(), "{:?}", report.issues);
        let decoded = model.decode(&image).expect("decode");
        assert_eq!(decoded.contacts, sample().contacts);
        assert_eq!(decoded.channels[0].mode, sample_read().channels[0].mode);

        source.contacts.pop();
        let report = model.encode(&source, &mut image).expect("encode");
        assert_eq!(report.issues.len(), 1, "{:?}", report.issues);
        let decoded = model.decode(&image).expect("decode");
        assert_eq!(decoded.contacts, sample().contacts);
    }

    #[test]
    fn a_dmr_channel_without_a_contact_is_reported_as_all_call() {
        let model = Rt4D;
        let mut source = sample();
        let ChannelMode::Dmr(first) = &mut source.channels[0].mode else {
            panic!("the first channel is DMR");
        };
        first.contact = None;
        let mut image = model.blank_image();
        let report = model.encode(&source, &mut image).expect("encode");
        assert_eq!(report.issues[0].item.as_deref(), Some("One"));
        let decoded = model.decode(&image).expect("decode");
        let ChannelMode::Dmr(first) = &decoded.channels[0].mode else {
            panic!("the first channel is DMR");
        };
        assert_eq!(first.contact.as_deref(), Some("All Call"));
    }

    fn sample_read() -> Codeplug {
        let model = Rt4D;
        let mut image = model.blank_image();
        model.encode(&sample(), &mut image).expect("encode");
        model.decode(&image).expect("decode")
    }

    const KEY_AT: usize = 0x14;

    fn keyed_image() -> Image {
        let mut image = Rt4D.blank_image();
        let mut keyed = sample();
        keyed.keys = vec![EncryptionKey::new(
            "Team",
            KeyKind::Arc4,
            7,
            &[1, 2, 3, 4, 5],
        )];
        if let ChannelMode::Dmr(dmr) = &mut keyed.channels[0].mode {
            dmr.key = Some("Team".to_owned());
        }
        Rt4D.encode(&keyed, &mut image).expect("encode");
        image
    }

    fn keys(image: &Image) -> Vec<u8> {
        CHANNELS
            .records(image)
            .take(3)
            .map(|(_, record)| record[KEY_AT])
            .collect()
    }

    #[test]
    fn an_encryption_key_follows_its_channel_and_reaches_no_other() {
        let model = Rt4D;
        let mut image = keyed_image();
        let mut moved = model.decode(&image).expect("decode");
        moved.channels.swap(0, 1);
        model.encode(&moved, &mut image).expect("encode");
        assert_eq!(keys(&image), [0, 7, 0xff]);

        let mut image = keyed_image();
        let mut renamed = model.decode(&image).expect("decode");
        renamed.channels[0].name = "Uno".to_owned();
        model.encode(&renamed, &mut image).expect("encode");
        assert_eq!(keys(&image)[0], 7);

        let mut image = keyed_image();
        let mut replaced = model.decode(&image).expect("decode");
        replaced.channels[0] = Channel {
            rx_hz: 439_012_500,
            ..dmr("Other", "TG2", None)
        };
        replaced.keys.clear();
        model.encode(&replaced, &mut image).expect("encode");
        assert_eq!(keys(&image)[0], 0);
    }

    #[test]
    fn entries_that_share_a_name_keep_it_on_the_radio() {
        let model = Rt4D;
        let mut source = sample();
        source.contacts.push(contact("TG3", 3));
        let mut image = model.blank_image();
        model.encode(&source, &mut image).expect("encode");
        let slot = 3 * CONTACTS.stride as usize;
        let contacts = CONTACTS.whole_mut(&mut image).expect("contacts");
        put_name(&mut contacts[slot + records::CONTACT_NAME_AT..], "TG2");
        let channels = CHANNELS.whole_mut(&mut image).expect("channels");
        put_name(&mut channels[0x30 + channel::NAME_AT..], "One");

        let read = model.decode(&image).expect("decode");
        assert_eq!(read.contacts[3].name, "TG2 (2)");
        assert_eq!(read.channels[1].name, "One (2)");
        let mut written = image.clone();
        model.encode(&read, &mut written).expect("encode");
        assert_eq!(written, image);
    }

    fn put_name(field: &mut [u8], name: &str) {
        layout::put_text(field, 0, NAME_LEN, name);
    }

    #[test]
    fn a_zone_keeps_the_channels_it_stood_on() {
        let model = Rt4D;
        let mut image = model.blank_image();
        model.encode(&sample(), &mut image).expect("encode");
        let selected =
            |image: &Image| records::zone_selected(ZONES.record(image, 0).expect("zone"));
        assert_eq!(selected(&image), [1, 0]);
        ZONES.whole_mut(&mut image).expect("zones")[..4].copy_from_slice(&[0, 0, 1, 0]);
        let mut read = model.decode(&image).expect("decode");
        model.encode(&read, &mut image).expect("encode");
        assert_eq!(selected(&image), [0, 1]);
        read.channels.swap(0, 1);
        model.encode(&read, &mut image).expect("encode");
        assert_eq!(selected(&image), [1, 0]);
        let zone = &mut read.zones[0];
        zone.current_a.clone_from(&zone.current_b);
        zone.current_b = None;
        model.encode(&read, &mut image).expect("encode");
        assert_eq!(selected(&image), [0, 0]);
    }

    #[test]
    fn a_channel_with_an_unreadable_name_is_kept() {
        let model = Rt4D;
        let mut image = model.blank_image();
        model.encode(&sample(), &mut image).expect("encode");
        let record = CHANNELS.whole_mut(&mut image).expect("channels");
        record[0x30 + 0x20] = 0x05;
        record[0x30 + 0x21] = 0xff;
        let decoded = model.decode(&image).expect("decode");
        assert_eq!(decoded.channels.len(), 2);
        assert_eq!(decoded.channels[1].name, "Channel");
        let mut written = model.blank_image();
        let report = model.encode(&decoded, &mut written).expect("encode");
        let again = model.decode(&written).expect("decode");
        assert_eq!(report.after.channels as usize, again.channels.len());
    }

    #[test]
    fn the_descriptor_names_the_radio() {
        let descriptor = Rt4D.descriptor();
        assert_eq!(descriptor.id, MODEL_ID);
        assert_eq!(descriptor.model, "RT-4D");
        assert_eq!(descriptor.usb, [CABLE]);
        assert_eq!(Rt4D.erased_byte(), 0xff);
        assert_eq!(
            descriptor.transfer_bytes,
            SEGMENTS
                .iter()
                .map(|segment| u64::from(segment.len))
                .sum::<u64>()
        );
    }
}
