#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashSet;

use sdrmm_cps::{Image, RadioModel, models};
use sdrmm_wire::cps::{
    Channel, ChannelMode, Codeplug, Contact, ContactKind, DmrChannel, RadioId, RadioSettingField,
    RadioSettingKind, RadioSettingList, RadioSettingTable, RadioSettingValue, RadioSettingValues,
    RadioSettings, Zone,
};

/// The radio may move where it starts to what it holds.
const SETTLED: [&str; 4] = [
    "startup_zone_a",
    "startup_zone_b",
    "startup_channel_a",
    "startup_channel_b",
];

/// Told only where a channel sends another color code than it hears.
const TX_COLOR_CODE: &str = "tx_color_code";

fn sample() -> Codeplug {
    let mut codeplug = Codeplug::empty();
    codeplug.radio_ids = vec![RadioId {
        name: "Me".to_owned(),
        number: 1,
    }];
    codeplug.contacts = vec![
        Contact {
            name: "All Call".to_owned(),
            kind: ContactKind::All,
            number: 16_777_215,
            ring: false,
        },
        Contact {
            name: "Team".to_owned(),
            kind: ContactKind::Group,
            number: 9,
            ring: false,
        },
    ];
    codeplug.channels = ["One", "Two"]
        .map(|name| Channel {
            name: name.to_owned(),
            rx_hz: 446_006_250,
            tx_hz: 446_006_250,
            mode: ChannelMode::Dmr(DmrChannel {
                contact: Some("Team".to_owned()),
                ..DmrChannel::default()
            }),
            ..Channel::default()
        })
        .to_vec();
    codeplug.zones = ["Home", "Away"]
        .map(|name| Zone {
            name: name.to_owned(),
            channels_a: vec!["One".to_owned(), "Two".to_owned()],
            channels_b: Vec::new(),
            ..Zone::default()
        })
        .to_vec();
    codeplug
}

/// Channels without an NXDN contact take the first there is.
fn stand_on_first_contact(settings: &mut RadioSettings) {
    let first = settings
        .tables
        .get("nxdn_contacts")
        .and_then(|rows| rows.first()?.get("name").cloned());
    let names = match first {
        Some(RadioSettingValue::Text(name)) => vec![name],
        _ => Vec::new(),
    };
    for channel in settings.channels.values_mut() {
        if let Some(contact) = channel.get_mut("nx_contact") {
            *contact = RadioSettingValue::Names(names.clone());
        }
    }
}

/// A hot key calls a contact of the kind its call is of.
fn drop_unused_contact(row: &mut RadioSettingValues) {
    let Some(RadioSettingValue::Number(call)) = row.get("dmr_call") else {
        return;
    };
    let unused = if (6..=9).contains(call) {
        "contact"
    } else {
        "nx_contact"
    };
    row.remove(unused);
}

struct Bench {
    model: &'static dyn RadioModel,
    id: String,
    image: Image,
    codeplug: Codeplug,
}

impl Bench {
    fn new(model: &'static dyn RadioModel) -> Self {
        let mut image = model.blank_image();
        for region in model.listed(&image) {
            image.allocate(region.addr, region.len, model.erased_byte());
        }
        model.encode(&sample(), &mut image).expect("encode");
        let codeplug = model.decode(&image).expect("decode");
        Self {
            model,
            id: model.descriptor().id,
            image,
            codeplug,
        }
    }

    fn held(&self) -> &RadioSettings {
        &self.codeplug.radio_settings[&self.id]
    }

    /// Changes the settings as asked and expects to read back that and nothing else.
    fn change(&mut self, what: &str, change: impl FnOnce(&mut RadioSettings)) {
        let mut wanted = self.codeplug.clone();
        let settings = wanted.radio_settings.get_mut(&self.id).expect("settings");
        change(settings);
        stand_on_first_contact(settings);
        let report = self.model.encode(&wanted, &mut self.image).expect("encode");
        assert!(report.is_clean(), "{} {what}: {:?}", self.id, report.issues);
        self.codeplug = self.model.decode(&self.image).expect("decode");
        let (got, wanted) = (self.held(), &wanted.radio_settings[&self.id]);
        for (id, value) in &wanted.values {
            assert_eq!(got.values.get(id), Some(value), "{} {what}: {id}", self.id);
        }
        assert_eq!(got.values.len(), wanted.values.len(), "{} {what}", self.id);
        for (id, rows) in &wanted.tables {
            assert_eq!(got.tables.get(id), Some(rows), "{} {what}: {id}", self.id);
        }
        assert_eq!(got.channels, wanted.channels, "{} {what}", self.id);
    }
}

fn number_values(min: i64, max: i64, step: i64) -> Vec<RadioSettingValue> {
    [max, min, min + (max - min) / step / 2 * step]
        .map(RadioSettingValue::Number)
        .to_vec()
}

fn examples(field: &RadioSettingField, seed: usize) -> Vec<RadioSettingValue> {
    match &field.kind {
        RadioSettingKind::Choice { options } => [options.len() - 1, 0, options.len() / 2]
            .map(|at| RadioSettingValue::Number(options[at].value))
            .to_vec(),
        RadioSettingKind::Number { min, max, step, .. } => number_values(*min, *max, *step),
        RadioSettingKind::Level { min, max } => number_values(*min, *max, 1),
        RadioSettingKind::Frequency => vec![RadioSettingValue::Number(
            18_000_000 + seed as i64 * 100_000,
        )],
        RadioSettingKind::Text {
            max_len,
            characters,
        } => {
            let from = if characters.is_empty() {
                "ABCDEFGH"
            } else {
                characters
            };
            let text = from
                .chars()
                .skip(seed % 8)
                .take(*max_len as usize)
                .collect();
            vec![RadioSettingValue::Text(text)]
        }
        RadioSettingKind::Entry { list, others } => {
            let name = match list {
                RadioSettingList::Channels => "Two",
                RadioSettingList::Contacts => "Team",
                RadioSettingList::Zones => "Away",
                RadioSettingList::ScanLists => return Vec::new(),
            };
            others
                .iter()
                .map(|option| RadioSettingValue::Number(option.value))
                .chain([RadioSettingValue::Text(name.to_owned())])
                .collect()
        }
        RadioSettingKind::Rows { .. } => vec![RadioSettingValue::Names(Vec::new())],
    }
}

fn row(table: &RadioSettingTable, seed: usize) -> RadioSettingValues {
    table
        .columns
        .iter()
        .filter_map(|column| {
            let values = examples(column, seed);
            Some((
                column.id.clone(),
                values.get(seed % values.len().max(1))?.clone(),
            ))
        })
        .collect()
}

fn try_table(bench: &mut Bench, table: &RadioSettingTable) {
    if !table.rows.is_empty() {
        for seed in 0..3 {
            bench.change(&table.id, |settings| {
                let rows = settings.tables.get_mut(&table.id).expect("the table");
                assert_eq!(rows.len(), table.rows.len());
                for (at, held) in rows.iter_mut().enumerate() {
                    held.extend(row(table, seed + at));
                    drop_unused_contact(held);
                }
            });
        }
        return;
    }
    for rows in [
        vec![0, 1, 2],
        vec![0, 2],
        (0..table.max_rows as usize).collect(),
        vec![],
    ] {
        bench.change(&table.id, |settings| {
            let mut rows: Vec<_> = rows.iter().map(|seed| row(table, *seed)).collect();
            for (at, values) in rows.iter_mut().enumerate() {
                if let Some(name @ RadioSettingValue::Text(_)) = values.get_mut("name") {
                    *name = RadioSettingValue::Text(format!("N{at}"));
                }
            }
            settings.tables.insert(table.id.clone(), rows);
        });
    }
}

#[test]
fn every_setting_of_every_radio_is_stored_without_touching_another() {
    for model in models().iter() {
        let mut bench = Bench::new(model);
        let schema = model.descriptor().settings;
        for field in schema.fields() {
            if SETTLED.contains(&field.id.as_str()) {
                continue;
            }
            for value in examples(field, 0) {
                bench.change(&field.id, |settings| {
                    settings.values.insert(field.id.clone(), value);
                });
            }
        }
        for table in schema.tables() {
            try_table(&mut bench, table);
        }
        for field in &schema.channel {
            if field.id == TX_COLOR_CODE {
                continue;
            }
            for value in examples(field, 0) {
                bench.change(&field.id, |settings| {
                    let channel = settings.channels.get_mut("Two").expect("the channel");
                    channel.insert(field.id.clone(), value);
                });
            }
        }
    }
}

fn cells<const N: usize>(cells: [(&str, RadioSettingValue); N]) -> RadioSettingValues {
    cells.map(|(id, value)| (id.to_owned(), value)).into()
}

fn text(value: &str) -> RadioSettingValue {
    RadioSettingValue::Text(value.to_owned())
}

fn d890uv() -> Bench {
    Bench::new(models().get("anytone-d890uv").expect("D890UV"))
}

#[test]
fn tone_decoders_are_stored_where_the_vendor_program_puts_them() {
    let mut bench = d890uv();
    bench.change("decoders", |settings| {
        let actions = settings.tables.get_mut("tone5_actions").expect("actions");
        actions[1].extend(cells([
            ("does", RadioSettingValue::Number(4)),
            ("response", RadioSettingValue::Number(1)),
            ("id", text("12345")),
            ("name", text("Stun")),
        ]));
        settings.tables.insert(
            "tone2_decodes".to_owned(),
            vec![cells([
                ("first", RadioSettingValue::Number(10_000)),
                ("second", RadioSettingValue::Number(12_000)),
                ("name", text("Gate")),
                ("response", RadioSettingValue::Number(1)),
            ])],
        );
    });
    let action = bench.image.get(0x0348_1a40, 0x40).expect("the action");
    assert_eq!(action[..8], [4, 1, 5, 1, 2, 3, 4, 5]);
    assert_eq!(action[0x10..0x14], [b'S', 0, b't', 0]);
    let decode = bench.image.get(0x0348_2400, 0x40).expect("the decoder");
    assert_eq!(decode[..8], [0x10, 0x27, 0xe0, 0x2e, b'G', 0, b'a', 0]);
    assert_eq!(decode[0x26], 1);
}

#[test]
fn a_list_that_names_a_missing_entry_is_left_as_it_is() {
    let mut bench = d890uv();
    bench.change("a list", |settings| {
        settings.tables.insert(
            "nxdn_groups".to_owned(),
            vec![cells([
                ("name", text("List")),
                ("contacts", RadioSettingValue::Names(Vec::new())),
            ])],
        );
    });
    let list = bench.image.get_mut(0x04b8_0000, 4).expect("the list");
    list.fill(0);
    let before = bench.image.clone();
    bench.codeplug = bench.model.decode(&bench.image).expect("decode");
    bench.change("nothing", |_| {});
    assert_eq!(bench.image, before);
}

#[test]
fn a_new_channel_starts_as_the_factory_leaves_it() {
    let bench = d890uv();
    let channel = &bench.held().channels["One"];
    assert_eq!(channel["nx_group"], RadioSettingValue::Names(Vec::new()));
    assert_eq!(channel["nx_bandwidth"], RadioSettingValue::Number(1));
    assert_eq!(channel["no_data_ack"], RadioSettingValue::Number(1));
}

#[test]
fn a_hot_key_that_turns_to_nxdn_forgets_its_dmr_contact() {
    let mut bench = d890uv();
    bench.change("a DMR call", |settings| {
        let key = &mut settings.tables.get_mut("hot_keys").expect("hot keys")[0];
        key.insert("dmr_call".to_owned(), RadioSettingValue::Number(1));
        key.insert("contact".to_owned(), text("Team"));
    });
    bench.change("an NXDN call", |settings| {
        let key = &mut settings.tables.get_mut("hot_keys").expect("hot keys")[0];
        key.insert("dmr_call".to_owned(), RadioSettingValue::Number(7));
        key.remove("contact");
        key.insert(
            "nx_contact".to_owned(),
            RadioSettingValue::Names(Vec::new()),
        );
    });
    let mut wanted = bench.codeplug.clone();
    let settings = wanted.radio_settings.get_mut(&bench.id).expect("settings");
    let key = &mut settings.tables.get_mut("hot_keys").expect("hot keys")[0];
    key.insert("dmr_call".to_owned(), RadioSettingValue::Number(0));
    key.remove("nx_contact");
    bench
        .model
        .encode(&wanted, &mut bench.image)
        .expect("encode");
    let key = bench.image.get(0x0370_1000, 8).expect("the hot key");
    assert_eq!(key[3..8], [0, 0xff, 0xff, 0xff, 0xff]);
}

#[test]
fn every_setting_has_its_own_name_and_a_short_label() {
    for model in models().iter() {
        let schema = model.descriptor().settings;
        let sets = [
            schema
                .sections
                .iter()
                .map(|item| &item.id)
                .collect::<Vec<_>>(),
            schema.fields().map(|item| &item.id).collect(),
            schema.tables().map(|item| &item.id).collect(),
            schema.channel.iter().map(|item| &item.id).collect(),
        ];
        for ids in sets {
            let unique: HashSet<_> = ids.iter().collect();
            assert_eq!(unique.len(), ids.len(), "{ids:?}");
        }
        for field in schema.fields().chain(&schema.channel) {
            assert!(
                (1..=28).contains(&field.label.chars().count()),
                "{}",
                field.label
            );
        }
    }
}

#[test]
fn shared_settings_leave_out_what_belongs_to_one_person() {
    for model in models().iter() {
        let mut bench = Bench::new(model);
        let schema = model.descriptor().settings;
        let personal: Vec<_> = schema.fields().filter(|field| field.personal).collect();
        assert!(!personal.is_empty());
        for field in &personal {
            let value = examples(field, 0).remove(0);
            bench.change(&field.id, |settings| {
                settings.values.insert(field.id.clone(), value);
            });
        }
        let owner = sdrmm_cps::group::Person {
            name: "Ann".to_owned(),
            dmr_id: 5,
        };
        let shared = sdrmm_cps::group::personal(&bench.codeplug, &owner, &[]);
        let left = &shared.radio_settings[&bench.id];
        assert!(!left.values.is_empty());
        assert!(
            personal
                .iter()
                .all(|field| !left.values.contains_key(&field.id))
        );
    }
}

#[test]
fn a_channel_that_sends_another_color_code_keeps_it() {
    let mut bench = Bench::new(models().get("anytone-d890uv").expect("D890UV"));
    let held = |bench: &Bench| bench.held().channels["Two"].get(TX_COLOR_CODE).cloned();
    assert_eq!(held(&bench), None);
    bench.change(TX_COLOR_CODE, |settings| {
        let channel = settings.channels.get_mut("Two").expect("the channel");
        channel.insert(TX_COLOR_CODE.to_owned(), RadioSettingValue::Number(7));
    });
    let ChannelMode::Dmr(dmr) = &mut bench.codeplug.channels[1].mode else {
        panic!("the channel is DMR");
    };
    dmr.color_code = 3;
    bench.change("color code", |_| {});
    assert_eq!(held(&bench), Some(RadioSettingValue::Number(7)));
}

#[test]
fn settings_follow_a_zone_that_is_renamed_to_fit() {
    let model = models().get("radtel-rt4d").expect("RT-4D");
    let mut bench = Bench::new(model);
    let long = "A zone with a very long name";
    bench.codeplug.zones[1].name = long.to_owned();
    let settings = bench.codeplug.radio_settings.get_mut("radtel-rt4d");
    settings.expect("settings").values.insert(
        "zone_a".to_owned(),
        RadioSettingValue::Text(long.to_owned()),
    );
    model
        .encode(&bench.codeplug, &mut bench.image)
        .expect("encode");
    let decoded = model.decode(&bench.image).expect("decode");
    assert_eq!(
        decoded.radio_settings["radtel-rt4d"].values["zone_a"],
        RadioSettingValue::Text(decoded.zones[1].name.clone())
    );
}
