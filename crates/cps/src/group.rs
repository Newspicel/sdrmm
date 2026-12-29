use std::collections::HashSet;

use sdrmm_wire::cps::{ChannelMode, Codeplug, CodeplugMeta, Contact, ContactKind, RadioId};

use crate::{catalog::UniqueNames, settings};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Person {
    pub name: String,
    pub dmr_id: u32,
}

/// The codeplug a group shares as `owner` carries it: under their own ID, with everyone else in
/// `crew` as a private contact and themselves as none.
#[must_use]
pub fn personal(shared: &Codeplug, owner: &Person, crew: &[Person]) -> Codeplug {
    let mut out = shared.clone();
    out.meta = CodeplugMeta {
        source_model: shared.meta.source_model.clone(),
        ..CodeplugMeta::default()
    };
    settings::drop_personal(&mut out);
    take_identity(&mut out, owner);
    forget_own_contact(&mut out, owner.dmr_id);
    add_crew(&mut out, owner, crew);
    out
}

fn take_identity(codeplug: &mut Codeplug, owner: &Person) {
    codeplug.radio_ids = vec![RadioId {
        name: owner.name.clone(),
        number: owner.dmr_id,
    }];
    codeplug.settings.default_radio_id = Some(owner.name.clone());
    for name in
        codeplug
            .settings
            .radio_name
            .iter_mut()
            .chain(
                codeplug
                    .channels
                    .iter_mut()
                    .filter_map(|channel| match &mut channel.mode {
                        ChannelMode::Dmr(dmr) => dmr.radio_id.as_mut(),
                        ChannelMode::Fm(_) => None,
                    }),
            )
    {
        name.clone_from(&owner.name);
    }
}

fn is_private(contact: &Contact, dmr_id: u32) -> bool {
    contact.kind == ContactKind::Private && contact.number == dmr_id
}

fn forget_own_contact(codeplug: &mut Codeplug, dmr_id: u32) {
    let own: HashSet<String> = codeplug
        .contacts
        .iter()
        .filter(|contact| is_private(contact, dmr_id))
        .map(|contact| contact.name.clone())
        .collect();
    codeplug
        .contacts
        .retain(|contact| !is_private(contact, dmr_id));
    for list in &mut codeplug.group_lists {
        list.contacts.retain(|name| !own.contains(name));
    }
    for channel in &mut codeplug.channels {
        if let ChannelMode::Dmr(dmr) = &mut channel.mode
            && dmr.contact.as_ref().is_some_and(|name| own.contains(name))
        {
            dmr.contact = None;
        }
    }
}

fn add_crew(codeplug: &mut Codeplug, owner: &Person, crew: &[Person]) {
    let mut names = UniqueNames::default();
    for contact in &codeplug.contacts {
        names.claim(&contact.name, "Contact", usize::MAX);
    }
    for person in crew {
        let known = person.dmr_id == owner.dmr_id
            || codeplug
                .contacts
                .iter()
                .any(|contact| is_private(contact, person.dmr_id));
        if !known {
            codeplug.contacts.push(Contact {
                name: names.claim(&person.name, "Contact", usize::MAX),
                kind: ContactKind::Private,
                number: person.dmr_id,
                ring: false,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use sdrmm_wire::cps::{Channel, DmrChannel, GroupList};

    use super::*;

    fn person(name: &str, dmr_id: u32) -> Person {
        Person {
            name: name.to_owned(),
            dmr_id,
        }
    }

    fn contact(name: &str, kind: ContactKind, number: u32) -> Contact {
        Contact {
            name: name.to_owned(),
            kind,
            number,
            ring: false,
        }
    }

    fn shared() -> Codeplug {
        let channel = |name: &str, contact: &str| Channel {
            name: name.to_owned(),
            mode: ChannelMode::Dmr(DmrChannel {
                color_code: 5,
                contact: Some(contact.to_owned()),
                radio_id: Some("Whoever".to_owned()),
                key: Some("Team".to_owned()),
                ..DmrChannel::default()
            }),
            ..Channel::default()
        };
        Codeplug {
            radio_ids: vec![RadioId {
                name: "Whoever".to_owned(),
                number: 99,
            }],
            contacts: vec![
                contact("Team", ContactKind::Group, 1),
                contact("Ann direct", ContactKind::Private, 1),
            ],
            group_lists: vec![GroupList {
                name: "All".to_owned(),
                contacts: vec!["Team".to_owned(), "Ann direct".to_owned()],
            }],
            channels: vec![channel("Team", "Team"), channel("Ann", "Ann direct")],
            ..Codeplug::empty()
        }
    }

    fn dmr(codeplug: &Codeplug, index: usize) -> &DmrChannel {
        match &codeplug.channels[index].mode {
            ChannelMode::Dmr(dmr) => dmr,
            ChannelMode::Fm(_) => panic!("a DMR channel"),
        }
    }

    #[test]
    fn everyone_gets_the_others_as_contacts_and_their_own_id() {
        let crew = [person("Ann", 1), person("Ben", 2), person("Cat", 3)];
        let ben = personal(&shared(), &crew[1], &crew);

        assert_eq!(ben.radio_ids.len(), 1);
        assert_eq!(ben.radio_ids[0].number, 2);
        assert_eq!(ben.settings.default_radio_id.as_deref(), Some("Ben"));
        assert_eq!(dmr(&ben, 0).radio_id.as_deref(), Some("Ben"));
        assert_eq!(dmr(&ben, 0).color_code, 5);
        assert_eq!(dmr(&ben, 0).key.as_deref(), Some("Team"));
        let numbers: Vec<_> = ben
            .contacts
            .iter()
            .map(|contact| (contact.name.as_str(), contact.kind, contact.number))
            .collect();
        assert_eq!(
            numbers,
            [
                ("Team", ContactKind::Group, 1),
                ("Ann direct", ContactKind::Private, 1),
                ("Cat", ContactKind::Private, 3),
            ]
        );
    }

    #[test]
    fn nobody_carries_themselves() {
        let crew = [person("Ann", 1), person("Ben", 2)];
        let ann = personal(&shared(), &crew[0], &crew);

        let names: Vec<_> = ann.contacts.iter().map(|item| item.name.as_str()).collect();
        assert_eq!(names, ["Team", "Ben"]);
        assert_eq!(ann.group_lists[0].contacts, ["Team"]);
        assert_eq!(dmr(&ann, 0).contact.as_deref(), Some("Team"));
        assert_eq!(dmr(&ann, 1).contact, None);
    }

    #[test]
    fn a_person_named_like_a_talkgroup_does_not_take_its_links() {
        let crew = [person("Ann", 1), person("Team", 2)];
        let ann = personal(&shared(), &crew[0], &crew);
        let names: Vec<_> = ann.contacts.iter().map(|item| item.name.as_str()).collect();
        assert_eq!(names, ["Team", "Team (2)"]);
    }
}
