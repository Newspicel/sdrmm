use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// The codeplug lists a setting can point into.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RadioSettingList {
    Channels,
    Contacts,
    Zones,
    ScanLists,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RadioSettingOption {
    pub value: i64,
    pub label: String,
}

impl RadioSettingOption {
    #[must_use]
    pub fn new(value: i64, label: impl Into<String>) -> Self {
        Self {
            value,
            label: label.into(),
        }
    }
}

/// What a setting takes, and the value that stands for it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RadioSettingKind {
    /// The number of the option.
    Choice {
        options: Vec<RadioSettingOption>,
    },
    /// A whole number, shown with its last `decimals` digits behind the point.
    Number {
        min: i64,
        max: i64,
        step: i64,
        decimals: u8,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        unit: String,
    },
    Level {
        min: i64,
        max: i64,
    },
    /// Hertz, zero for none.
    Frequency,
    /// Any text, or only the `characters` listed.
    Text {
        max_len: u32,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        characters: String,
    },
    /// The name of an entry, or the number of one of the `others`.
    Entry {
        list: RadioSettingList,
        others: Vec<RadioSettingOption>,
    },
    /// The names of rows of another table of the same radio.
    Rows {
        table: String,
        max: u32,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RadioSettingField {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub help: String,
    pub kind: RadioSettingKind,
    /// Belongs to the person with the radio, so a group never shares it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub personal: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RadioSettingTable {
    pub id: String,
    pub label: String,
    pub columns: Vec<RadioSettingField>,
    pub max_rows: u32,
    /// The names of rows that are always there. Empty lets rows come and go.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rows: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub personal: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RadioSettingSection {
    pub id: String,
    pub label: String,
    pub fields: Vec<RadioSettingField>,
    pub tables: Vec<RadioSettingTable>,
}

/// Everything a radio model can be set to besides the lists every codeplug has.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RadioSettingsSchema {
    pub sections: Vec<RadioSettingSection>,
    /// What each channel has on this model besides the shared channel fields.
    pub channel: Vec<RadioSettingField>,
    /// The same for each contact.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contact: Vec<RadioSettingField>,
}

impl RadioSettingsSchema {
    pub fn fields(&self) -> impl Iterator<Item = &RadioSettingField> {
        self.sections.iter().flat_map(|section| &section.fields)
    }

    pub fn tables(&self) -> impl Iterator<Item = &RadioSettingTable> {
        self.sections.iter().flat_map(|section| &section.tables)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(untagged)]
pub enum RadioSettingValue {
    Number(i64),
    Text(String),
    Names(Vec<String>),
}

pub type RadioSettingValues = BTreeMap<String, RadioSettingValue>;

/// The settings of one radio model by the ids of its schema. What is missing stays as the radio
/// has it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RadioSettings {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub values: BTreeMap<String, RadioSettingValue>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tables: BTreeMap<String, Vec<BTreeMap<String, RadioSettingValue>>>,
    /// By channel name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub channels: BTreeMap<String, BTreeMap<String, RadioSettingValue>>,
    /// By contact name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub contacts: BTreeMap<String, BTreeMap<String, RadioSettingValue>>,
}

impl RadioSettings {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
            && self.tables.is_empty()
            && self.channels.is_empty()
            && self.contacts.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_keep_their_shape_in_json() {
        let settings = RadioSettings {
            values: BTreeMap::from([
                ("a".to_owned(), RadioSettingValue::Number(3)),
                ("b".to_owned(), RadioSettingValue::Text("3".to_owned())),
                (
                    "c".to_owned(),
                    RadioSettingValue::Names(vec!["3".to_owned()]),
                ),
            ]),
            ..RadioSettings::default()
        };
        let json = serde_json::to_string(&settings).expect("json");
        assert_eq!(json, r#"{"values":{"a":3,"b":"3","c":["3"]}}"#);
        assert_eq!(
            serde_json::from_str::<RadioSettings>(&json).expect("settings"),
            settings
        );
    }
}
