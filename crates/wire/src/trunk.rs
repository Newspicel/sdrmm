use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// The protocol a trunk node runs when the operator leaves it to the signalling.
pub const AUTO_TRUNK_PROTOCOL: &str = "auto";

pub const MAX_TRUNK_TALKGROUPS: usize = 256;
pub const MAX_TALKGROUP_NAME_LEN: usize = 48;
pub const MAX_TRUNK_RADIOS: usize = 512;
pub const MAX_RADIO_NAME_LEN: usize = 48;
pub const DEFAULT_TRUNK_HANG_S: u32 = 2;
pub const MAX_TRUNK_HANG_S: u32 = 60;

/// How a trunked protocol places its calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TrunkKind {
    /// A control channel grants each call a logical channel elsewhere.
    Grants,
    /// Every carrier is a traffic channel and the system is followed by watching all of them.
    Distributed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TrunkScheme {
    pub id: String,
    pub label: String,
    pub kind: TrunkKind,
}

/// How a decoder trunks: the protocols it recognises, how many calls share a carrier and how
/// far its logical channels are numbered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TrunkSpec {
    /// Timeslots per carrier; one on a protocol that gives every call a carrier of its own.
    pub slots: u8,
    /// The highest logical channel number the protocol can name.
    #[serde(default = "widest_channel")]
    pub max_channel: u16,
    pub schemes: Vec<TrunkScheme>,
    /// Followed calls can play through a vocoder chip.
    #[serde(default)]
    pub vocoder: bool,
}

const fn widest_channel() -> u16 {
    u16::MAX
}

impl TrunkSpec {
    #[must_use]
    pub fn scheme(&self, id: &str) -> Option<&TrunkScheme> {
        self.schemes.iter().find(|scheme| scheme.id == id)
    }

    /// The timeslots a carrier holds calls in: none to name on a protocol with one call each.
    #[must_use]
    pub fn timeslots(&self) -> Vec<Option<u8>> {
        if self.slots <= 1 {
            vec![None]
        } else {
            (1..=self.slots).map(Some).collect()
        }
    }
}

/// What a trunk node sets on every call it follows, written as decoder settings: the decoder
/// that follows a call reads those its protocol has and leaves the rest.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrunkCallSettings {
    #[serde(default)]
    pub ignore_crc: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<crate::VoiceKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vocoder: Option<String>,
}

/// A name the operator gave a talkgroup.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TalkgroupName {
    pub id: u32,
    pub name: String,
}

impl TalkgroupName {
    #[must_use]
    pub fn valid(&self) -> bool {
        name_fits(&self.name, MAX_TALKGROUP_NAME_LEN)
    }
}

/// A name the operator gave a radio, by the id it sends. A blank name is a radio on the list
/// that has no name yet, and calls from it read as the bare id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RadioName {
    pub id: u32,
    pub name: String,
}

impl RadioName {
    #[must_use]
    pub fn valid(&self) -> bool {
        name_fits(&self.name, MAX_RADIO_NAME_LEN)
    }
}

/// Whether a list of radio names is one a node may hold.
#[must_use]
pub fn names_fit(names: &[RadioName]) -> bool {
    names.len() <= MAX_TRUNK_RADIOS && names.iter().all(RadioName::valid)
}

/// The operator's name for `radio`; the last entry wins when one is named twice.
#[must_use]
pub fn name_of_radio(names: &[RadioName], radio: u32) -> Option<&str> {
    names
        .iter()
        .rev()
        .find(|entry| entry.id == radio)
        .map(|entry| entry.name.trim())
        .filter(|name| !name.is_empty())
}

fn name_fits(name: &str, max_len: usize) -> bool {
    name.trim().chars().count() <= max_len
}

/// Which talkgroups a trunk node follows, which win a traffic channel when all are busy, and
/// what the operator calls them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(default)]
pub struct TrunkTalkgroups {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub priority: Vec<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lockout: Vec<u32>,
    /// Follow only the priority talkgroups.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub listed_only: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<TalkgroupName>,
}

impl TrunkTalkgroups {
    #[must_use]
    pub fn valid(&self) -> bool {
        self.priority.len() <= MAX_TRUNK_TALKGROUPS
            && self.lockout.len() <= MAX_TRUNK_TALKGROUPS
            && self.names.len() <= MAX_TRUNK_TALKGROUPS
            && self.names.iter().all(TalkgroupName::valid)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.priority.is_empty()
            && self.lockout.is_empty()
            && !self.listed_only
            && self.names.is_empty()
    }

    /// The operator's name for `talkgroup`; the last entry wins when one is named twice.
    #[must_use]
    pub fn name_of(&self, talkgroup: u32) -> Option<&str> {
        self.names
            .iter()
            .rev()
            .find(|entry| entry.id == talkgroup)
            .map(|entry| entry.name.trim())
            .filter(|name| !name.is_empty())
    }

    #[must_use]
    pub fn follows(&self, talkgroup: u32) -> bool {
        !self.lockout.contains(&talkgroup) && (!self.listed_only || self.priority(talkgroup))
    }

    #[must_use]
    pub fn priority(&self, talkgroup: u32) -> bool {
        self.priority.contains(&talkgroup)
    }
}

/// The identity a site broadcasts on its control channel, each part as wide as the protocol
/// numbers it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TrunkSite {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_id: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_id: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site_id: Option<u32>,
}

impl TrunkSite {
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.system_id.is_none() && self.network_id.is_none() && self.site_id.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_locked_out_talkgroup_is_never_followed() {
        let talkgroups = TrunkTalkgroups {
            priority: vec![9],
            lockout: vec![9, 7],
            ..TrunkTalkgroups::default()
        };
        assert!(!talkgroups.follows(7));
        assert!(!talkgroups.follows(9));
        assert!(talkgroups.follows(3));
    }

    #[test]
    fn listed_only_follows_just_the_priority_talkgroups() {
        let talkgroups = TrunkTalkgroups {
            priority: vec![9],
            listed_only: true,
            ..TrunkTalkgroups::default()
        };
        assert!(talkgroups.follows(9));
        assert!(!talkgroups.follows(3));
    }

    #[test]
    fn a_named_talkgroup_reads_back_its_name() {
        let talkgroups = TrunkTalkgroups {
            names: vec![
                TalkgroupName {
                    id: 9,
                    name: " Fire ".to_owned(),
                },
                TalkgroupName {
                    id: 9,
                    name: "Fire Dispatch".to_owned(),
                },
            ],
            ..TrunkTalkgroups::default()
        };
        assert_eq!(talkgroups.name_of(9), Some("Fire Dispatch"));
        assert_eq!(talkgroups.name_of(3), None);
        assert!(!talkgroups.is_empty());
    }

    #[test]
    fn a_blank_name_keeps_its_row_and_names_nothing() {
        let named = |name: &str| TrunkTalkgroups {
            names: vec![TalkgroupName {
                id: 1,
                name: name.to_owned(),
            }],
            ..TrunkTalkgroups::default()
        };
        assert!(named("Fire").valid());
        assert!(named("  ").valid());
        assert_eq!(named("  ").name_of(1), None);
        assert!(!named(&"x".repeat(MAX_TALKGROUP_NAME_LEN + 1)).valid());
    }

    #[test]
    fn a_radio_on_the_list_without_a_name_is_not_named() {
        let names = vec![
            RadioName {
                id: 1001,
                name: "Truck 7".to_owned(),
            },
            RadioName {
                id: 1002,
                name: String::new(),
            },
        ];
        assert!(names_fit(&names));
        assert_eq!(name_of_radio(&names, 1001), Some("Truck 7"));
        assert_eq!(name_of_radio(&names, 1002), None);
        assert_eq!(name_of_radio(&names, 1003), None);
    }

    #[test]
    fn a_carrier_with_one_call_names_no_timeslot() {
        let spec = |slots| TrunkSpec {
            slots,
            max_channel: u16::MAX,
            schemes: Vec::new(),
            vocoder: false,
        };
        assert_eq!(spec(1).timeslots(), vec![None]);
        assert_eq!(spec(2).timeslots(), vec![Some(1), Some(2)]);
    }

    #[test]
    fn an_old_node_without_a_hang_gets_the_default() {
        let node: crate::TrunkNode = serde_json::from_str("{}").expect("empty node");
        assert_eq!(node.hang_s, DEFAULT_TRUNK_HANG_S);
    }

    #[test]
    fn an_old_node_without_talkgroups_follows_everything() {
        let talkgroups: TrunkTalkgroups = serde_json::from_str("{}").expect("empty rules");
        assert!(talkgroups.follows(1234));
    }
}
