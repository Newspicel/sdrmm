use sdrmm_wire::cps::{ChannelMode, Codeplug, CpsUser, RadioId};

use crate::group::Person;

/// What a person goes by on air: their callsign, or their name without one.
#[must_use]
pub fn air_name(user: &CpsUser) -> String {
    user.callsign
        .clone()
        .filter(|callsign| !callsign.trim().is_empty())
        .unwrap_or_else(|| user.name.clone())
}

/// The person as others reach them, or none without a DMR ID.
#[must_use]
pub fn person(user: &CpsUser) -> Option<Person> {
    Some(Person {
        name: air_name(user),
        dmr_id: user.dmr_id?,
    })
}

/// Makes the codeplug out to `user`: their DMR ID takes the place of the first one.
pub fn apply_user(codeplug: &mut Codeplug, user: &CpsUser) {
    let Some(Person { name, dmr_id }) = person(user) else {
        return;
    };
    match codeplug.radio_ids.first_mut() {
        Some(first) => {
            let old = first.name.clone();
            first.name.clone_from(&name);
            first.number = dmr_id;
            rename_radio_id(codeplug, &old, &name);
        }
        None => codeplug.radio_ids.push(RadioId {
            name: name.clone(),
            number: dmr_id,
        }),
    }
    codeplug.settings.default_radio_id = Some(name);
}

fn rename_radio_id(codeplug: &mut Codeplug, old: &str, new: &str) {
    for channel in &mut codeplug.channels {
        if let ChannelMode::Dmr(dmr) = &mut channel.mode
            && dmr.radio_id.as_deref() == Some(old)
        {
            dmr.radio_id = Some(new.to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use sdrmm_wire::cps::{Channel, DmrChannel};

    use super::*;

    fn user(callsign: Option<&str>, dmr_id: Option<u32>) -> CpsUser {
        CpsUser {
            id: 1,
            name: "Ann".to_owned(),
            callsign: callsign.map(str::to_owned),
            dmr_id,
            note: None,
            created_at: String::new(),
        }
    }

    #[test]
    fn the_first_id_and_the_channels_on_it_become_the_users() {
        let mut codeplug = Codeplug {
            radio_ids: vec![RadioId {
                name: "Old".to_owned(),
                number: 1,
            }],
            channels: vec![Channel {
                mode: ChannelMode::Dmr(DmrChannel {
                    radio_id: Some("Old".to_owned()),
                    ..DmrChannel::default()
                }),
                ..Channel::default()
            }],
            ..Codeplug::empty()
        };
        apply_user(&mut codeplug, &user(Some("N0CALL"), Some(7)));
        assert_eq!(codeplug.radio_ids[0].name, "N0CALL");
        assert_eq!(codeplug.radio_ids[0].number, 7);
        assert_eq!(
            codeplug.settings.default_radio_id.as_deref(),
            Some("N0CALL")
        );
        let ChannelMode::Dmr(dmr) = &codeplug.channels[0].mode else {
            panic!("a DMR channel");
        };
        assert_eq!(dmr.radio_id.as_deref(), Some("N0CALL"));
    }

    #[test]
    fn nobody_without_an_id_changes_anything() {
        let mut codeplug = Codeplug::empty();
        apply_user(&mut codeplug, &user(None, None));
        assert_eq!(codeplug, Codeplug::empty());
        assert_eq!(air_name(&user(Some(" "), None)), "Ann");
    }
}
