use std::collections::HashMap;

use sdrmm_wire::cps::{
    Codeplug, RadioSettingField, RadioSettingKind, RadioSettingList, RadioSettingOption,
    RadioSettingSection, RadioSettingTable, RadioSettingValue, RadioSettingValues, RadioSettings,
    RadioSettingsSchema,
};

use super::{
    Field, Kind, Presence, Scale, Section, Settings, Table,
    codec::{dcs_label, max_len, tone_label},
};
use crate::{model, tones::CTCSS_DECIHERTZ};

fn decimal(value: i64, decimals: u8) -> String {
    let scale = 10_i64.pow(u32::from(decimals));
    if decimals == 0 {
        return value.to_string();
    }
    let digits = usize::from(decimals);
    format!("{}.{:0digits$}", value / scale, value % scale)
}

fn steps(scale: Scale) -> impl Iterator<Item = RadioSettingOption> {
    (scale.first..=scale.last).map(move |stored| {
        let label = format!(
            "{} {}",
            decimal(scale.shown(stored), scale.decimals),
            scale.unit
        );
        RadioSettingOption::new(stored, label.trim_end())
    })
}

fn picks(options: &[(i64, &str)]) -> Vec<RadioSettingOption> {
    options
        .iter()
        .map(|(value, label)| RadioSettingOption::new(*value, *label))
        .collect()
}

fn labelled(stored: std::ops::Range<i64>, label: fn(i64) -> Option<String>) -> RadioSettingKind {
    RadioSettingKind::Choice {
        options: stored
            .filter_map(|stored| Some(RadioSettingOption::new(stored, label(stored)?)))
            .collect(),
    }
}

fn kind(field: &Field) -> RadioSettingKind {
    match field.kind {
        Kind::List(labels) => RadioSettingKind::Choice {
            options: labels
                .iter()
                .enumerate()
                .map(|(value, label)| RadioSettingOption::new(value as i64, *label))
                .collect(),
        },
        Kind::Pick(options) => RadioSettingKind::Choice {
            options: picks(options),
        },
        Kind::Steps(options, scale) => RadioSettingKind::Choice {
            options: picks(options).into_iter().chain(steps(scale)).collect(),
        },
        Kind::Number(scale) => RadioSettingKind::Number {
            min: scale.shown(scale.first),
            max: scale.shown(scale.last),
            step: scale.step,
            decimals: scale.decimals,
            unit: scale.unit.to_owned(),
        },
        Kind::Level(min, max) => RadioSettingKind::Level { min, max },
        Kind::Frequency { .. } => RadioSettingKind::Frequency,
        Kind::Text(characters) => RadioSettingKind::Text {
            max_len: max_len(field.store) as u32,
            characters: characters.to_owned(),
        },
        Kind::Entry { list, others, .. } => RadioSettingKind::Entry {
            list,
            others: picks(others),
        },
        Kind::Rows(table) => RadioSettingKind::Rows {
            table: table.to_owned(),
            max: match field.store {
                super::Store::Slots { count, .. } => count as u32,
                _ => 0,
            },
        },
        Kind::Row { table, .. } => RadioSettingKind::Rows {
            table: table.to_owned(),
            max: 1,
        },
        Kind::Ctcss => RadioSettingKind::Choice {
            options: CTCSS_DECIHERTZ
                .iter()
                .enumerate()
                .map(|(value, tone)| {
                    RadioSettingOption::new(
                        value as i64,
                        format!("{} Hz", decimal((*tone).into(), 1)),
                    )
                })
                .collect(),
        },
        Kind::Dcs => labelled(0..1024, dcs_label),
        Kind::Tone => labelled(0..0x4000, tone_label),
    }
}

fn field(field: &Field) -> RadioSettingField {
    RadioSettingField {
        id: field.id.to_owned(),
        label: field.label.to_owned(),
        help: field.help.to_owned(),
        kind: kind(field),
        personal: field.personal,
    }
}

fn table(table: &Table) -> RadioSettingTable {
    RadioSettingTable {
        id: table.id.to_owned(),
        label: table.label.to_owned(),
        columns: table.columns.iter().map(field).collect(),
        max_rows: table.count,
        rows: match table.presence {
            Presence::Fixed(labels) => labels.all(table.count),
            _ => Vec::new(),
        },
        personal: table.personal,
    }
}

fn section(section: &Section) -> RadioSettingSection {
    RadioSettingSection {
        id: section.id.to_owned(),
        label: section.label.to_owned(),
        fields: section.fields.iter().map(field).collect(),
        tables: section.tables.iter().map(table).collect(),
    }
}

#[must_use]
pub fn schema(settings: &Settings) -> RadioSettingsSchema {
    RadioSettingsSchema {
        sections: settings.sections.iter().map(section).collect(),
        channel: settings.channel.iter().map(field).collect(),
        contact: settings.contact.iter().map(field).collect(),
    }
}

/// The new name of every entry of a list, by its old one. What is missing is gone.
#[derive(Default)]
pub struct Links<'a>(HashMap<RadioSettingList, &'a HashMap<String, String>>);

impl<'a> Links<'a> {
    #[must_use]
    pub fn with(mut self, list: RadioSettingList, names: &'a HashMap<String, String>) -> Self {
        self.0.insert(list, names);
        self
    }

    fn follow(&self, field: &RadioSettingField, values: &mut RadioSettingValues) {
        let RadioSettingKind::Entry { list, others } = &field.kind else {
            return;
        };
        let (Some(names), Some(RadioSettingValue::Text(name))) =
            (self.0.get(list), values.get_mut(&field.id))
        else {
            return;
        };
        match (names.get(name), others.first()) {
            (Some(renamed), _) => name.clone_from(renamed),
            (None, Some(none)) => {
                values.insert(field.id.clone(), RadioSettingValue::Number(none.value));
            }
            (None, None) => {
                values.remove(&field.id);
            }
        }
    }
}

fn each_known(
    codeplug: &mut Codeplug,
    mut change: impl FnMut(&RadioSettingsSchema, &mut RadioSettings),
) {
    for (id, settings) in &mut codeplug.radio_settings {
        if let Some(model) = model(id) {
            change(&model.descriptor().settings, settings);
        }
    }
    codeplug
        .radio_settings
        .retain(|_, settings| !settings.is_empty());
}

/// Lets the settings point at the entries under their new names.
pub fn rename(codeplug: &mut Codeplug, links: &Links) {
    each_known(codeplug, |schema, settings| {
        for field in schema.fields() {
            links.follow(field, &mut settings.values);
        }
        for table in schema.tables() {
            for row in settings.tables.get_mut(&table.id).into_iter().flatten() {
                for column in &table.columns {
                    links.follow(column, row);
                }
            }
        }
        let extras = [
            (
                RadioSettingList::Channels,
                &schema.channel,
                &mut settings.channels,
            ),
            (
                RadioSettingList::Contacts,
                &schema.contact,
                &mut settings.contacts,
            ),
        ];
        for (list, fields, extras) in extras {
            let Some(names) = links.0.get(&list) else {
                continue;
            };
            *extras = std::mem::take(extras)
                .into_iter()
                .filter_map(|(name, mut values)| {
                    for field in fields {
                        links.follow(field, &mut values);
                    }
                    Some((names.get(&name)?.clone(), values))
                })
                .collect();
        }
    });
}

/// Leaves out what belongs to whoever carries the radio.
pub fn drop_personal(codeplug: &mut Codeplug) {
    each_known(codeplug, |schema, settings| {
        for field in schema.fields().filter(|field| field.personal) {
            settings.values.remove(&field.id);
        }
        for table in schema.tables() {
            if table.personal {
                settings.tables.remove(&table.id);
            }
        }
    });
}
