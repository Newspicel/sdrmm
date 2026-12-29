use sdrmm_wire::cps::{ALL_CALL_NUMBER, Contact, ContactKind};

use super::layout::{ERASED, put_text, text};
use crate::bits::{
    get_bcd8_le, get_u8, get_u16_le, get_u32_le, set_bcd8_le, set_u8, set_u16_le, set_u32_le,
};

pub const NAME_LEN: usize = 16;
pub const GROUP_LIST_MEMBERS: usize = 32;
pub const ZONE_MEMBERS: usize = 250;

const UNUSED_MEMBER: u16 = 0xffff;
pub const ALL_CALL_RAW: u32 = 0xaaaa_aaaa;
const HIGHEST_DMR_ID: u32 = 0x00ff_ffff;
const RADIO_ID_AT: usize = 0x180;

const CONTACT_KIND_AT: usize = 0x00;
const CONTACT_NUMBER_AT: usize = 0x01;
pub const CONTACT_NAME_AT: usize = 0x05;

pub const GROUP_LIST_NAME_AT: usize = 0x00;
const GROUP_LIST_MEMBERS_AT: usize = 0x10;

const ZONE_SELECTED_AT: usize = 0x00;
pub const ZONE_NAME_AT: usize = 0x04;
const ZONE_MEMBERS_AT: usize = 0x14;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listing {
    pub name: String,
    pub members: Vec<u16>,
}

pub fn radio_id(settings: &[u8]) -> Option<u32> {
    let number = get_bcd8_le(settings, RADIO_ID_AT);
    (number != 0 && number <= HIGHEST_DMR_ID).then_some(number)
}

pub fn put_radio_id(settings: &mut [u8], number: Option<u32>) {
    set_bcd8_le(settings, RADIO_ID_AT, number.unwrap_or(0));
}

pub fn contact(record: &[u8]) -> Option<Contact> {
    let kind = match get_u8(record, CONTACT_KIND_AT) {
        0 => ContactKind::Private,
        1 => ContactKind::Group,
        2 => ContactKind::All,
        _ => return None,
    };
    let name = text(record, CONTACT_NAME_AT, NAME_LEN);
    let raw_number = get_u32_le(record, CONTACT_NUMBER_AT);
    if name.is_empty() && raw_number == 0 {
        return None;
    }
    let number = if raw_number == ALL_CALL_RAW {
        ALL_CALL_NUMBER
    } else {
        get_bcd8_le(record, CONTACT_NUMBER_AT)
    };
    Some(Contact {
        name,
        kind,
        number,
        ring: false,
    })
}

pub fn put_contact(record: &mut [u8], contact: &Contact) {
    let kind = match contact.kind {
        ContactKind::Private => 0,
        ContactKind::Group => 1,
        ContactKind::All => 2,
    };
    set_u8(record, CONTACT_KIND_AT, kind);
    if contact.kind == ContactKind::All {
        set_u32_le(record, CONTACT_NUMBER_AT, ALL_CALL_RAW);
    } else {
        set_bcd8_le(record, CONTACT_NUMBER_AT, contact.number);
    }
    put_text(record, CONTACT_NAME_AT, NAME_LEN, &contact.name);
}

fn members(record: &[u8], at: usize, count: usize) -> Vec<u16> {
    (0..count)
        .map(|slot| get_u16_le(record, at + slot * 2))
        .filter(|member| *member != UNUSED_MEMBER)
        .collect()
}

fn put_members(record: &mut [u8], at: usize, count: usize, members: &[u16]) {
    for slot in 0..count {
        let member = members.get(slot).copied().unwrap_or(UNUSED_MEMBER);
        set_u16_le(record, at + slot * 2, member);
    }
}

/// The factory names every unused list and zone, so its own name on an empty one means unused.
fn in_use(listing: Listing, unused_name: &str) -> Option<Listing> {
    let empty = listing.members.is_empty();
    let unnamed = listing.name.is_empty() || listing.name == unused_name;
    (!(empty && unnamed)).then_some(listing)
}

fn unused_group_list_name(slot: usize) -> String {
    format!("TG List-{:03}", slot + 1)
}

fn unused_zone_name(slot: usize) -> String {
    format!("Zone-{:03}", slot + 1)
}

pub fn group_list(slot: usize, record: &[u8]) -> Option<Listing> {
    let listing = Listing {
        name: text(record, GROUP_LIST_NAME_AT, NAME_LEN),
        members: members(record, GROUP_LIST_MEMBERS_AT, GROUP_LIST_MEMBERS),
    };
    in_use(listing, &unused_group_list_name(slot))
}

pub fn put_group_list(record: &mut [u8], listing: &Listing) {
    put_text(record, GROUP_LIST_NAME_AT, NAME_LEN, &listing.name);
    put_members(
        record,
        GROUP_LIST_MEMBERS_AT,
        GROUP_LIST_MEMBERS,
        &listing.members,
    );
}

pub fn vacate_group_list(slot: usize, record: &mut [u8]) {
    record.fill(ERASED);
    put_text(
        record,
        GROUP_LIST_NAME_AT,
        NAME_LEN,
        &unused_group_list_name(slot),
    );
}

pub fn zone(slot: usize, record: &[u8]) -> Option<Listing> {
    let listing = Listing {
        name: text(record, ZONE_NAME_AT, NAME_LEN),
        members: members(record, ZONE_MEMBERS_AT, ZONE_MEMBERS),
    };
    in_use(listing, &unused_zone_name(slot))
}

/// The channel slots the A and B sides last stood on in this zone.
pub fn zone_selected(record: &[u8]) -> [u16; 2] {
    [
        get_u16_le(record, ZONE_SELECTED_AT),
        get_u16_le(record, ZONE_SELECTED_AT + 2),
    ]
}

pub fn put_zone(record: &mut [u8], listing: &Listing, selected: [u16; 2]) {
    for (side, slot) in selected.into_iter().enumerate() {
        set_u16_le(record, ZONE_SELECTED_AT + side * 2, slot);
    }
    put_text(record, ZONE_NAME_AT, NAME_LEN, &listing.name);
    put_members(record, ZONE_MEMBERS_AT, ZONE_MEMBERS, &listing.members);
}

pub fn vacate_zone(slot: usize, record: &mut [u8]) {
    record.fill(ERASED);
    let unused = Listing {
        name: unused_zone_name(slot),
        members: Vec::new(),
    };
    put_zone(record, &unused, [0, 0]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_radio_id_is_packed_bcd_and_zero_means_none() {
        let mut settings = [0xffu8; 0x400];
        assert_eq!(radio_id(&settings), None);
        put_radio_id(&mut settings, Some(2_628_001));
        assert_eq!(
            &settings[RADIO_ID_AT..RADIO_ID_AT + 4],
            &[0x01, 0x80, 0x62, 0x02]
        );
        assert_eq!(radio_id(&settings), Some(2_628_001));
        put_radio_id(&mut settings, None);
        assert_eq!(radio_id(&settings), None);
    }

    #[test]
    fn an_all_call_contact_keeps_its_marker() {
        let mut record = [0u8; 0x15];
        let all = Contact {
            name: "All".to_owned(),
            kind: ContactKind::All,
            number: ALL_CALL_NUMBER,
            ring: false,
        };
        put_contact(&mut record, &all);
        assert_eq!(&record[1..5], &[0xaa; 4]);
        assert_eq!(contact(&record), Some(all));
    }

    #[test]
    fn a_zone_writes_its_members_and_marks_the_rest_unused() {
        let mut record = [0u8; 0x208];
        let listing = Listing {
            name: "Home".to_owned(),
            members: vec![3, 0],
        };
        put_zone(&mut record, &listing, [3, 0]);
        assert_eq!(zone_selected(&record), [3, 0]);
        assert_eq!(
            &record[ZONE_MEMBERS_AT..ZONE_MEMBERS_AT + 6],
            &[3, 0, 0, 0, 0xff, 0xff]
        );
        assert_eq!(zone(0, &record), Some(listing));
    }

    #[test]
    fn an_erased_or_factory_named_empty_record_is_unused() {
        assert_eq!(group_list(0, &[0xffu8; 0x50]), None);
        let mut record = [0u8; 0x50];
        vacate_group_list(1, &mut record);
        assert_eq!(&record[..11], b"TG List-002");
        assert_eq!(group_list(1, &record), None);
        assert!(group_list(2, &record).is_some());
        let mut record = [0u8; 0x208];
        vacate_zone(1, &mut record);
        assert_eq!(&record[..12], b"\0\0\0\0Zone-002");
        assert_eq!(zone(1, &record), None);
        put_members(&mut record, ZONE_MEMBERS_AT, ZONE_MEMBERS, &[5]);
        assert_eq!(zone(1, &record).map(|zone| zone.members), Some(vec![5]));
    }

    #[test]
    fn a_deleted_contact_stays_deleted() {
        let mut record = [0u8; 0x15];
        let contact_of = |name: &str| Contact {
            name: name.to_owned(),
            kind: ContactKind::Private,
            number: 1431,
            ring: false,
        };
        put_contact(&mut record, &contact_of("Julius"));
        record[CONTACT_KIND_AT] = ERASED;
        assert_eq!(contact(&record), None);
        put_contact(&mut record, &contact_of("Anna"));
        assert_eq!(contact(&record), Some(contact_of("Anna")));
    }

    #[test]
    fn a_nameless_contact_with_a_number_is_kept() {
        let mut record = [0xffu8; 0x15];
        assert_eq!(contact(&record), None);
        record[0] = 1;
        set_bcd8_le(&mut record, CONTACT_NUMBER_AT, 262);
        assert_eq!(contact(&record).map(|contact| contact.number), Some(262));
    }
}
