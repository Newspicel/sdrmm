use sdrmm_wire::cps::{RadioSettingList, RadioSettingValue, RadioSettings};

use super::*;
use crate::settings::{Kind, Labels, Scale, Section, TENS_OF_HERTZ};

const PLACE_COLUMNS: &[Field] = &[
    Field::new("name", "Name", 2, Kind::Text("")).store(Store::Latin { len: 6, end: 0 }),
    Field::new("frequency", "Frequency", 8, TENS_OF_HERTZ).store(Store::BcdBig),
    Field::on_off("scan", "Scan", 0x90)
        .store(Store::RowBit)
        .aside(0),
];
const TOUR_COLUMNS: &[Field] = &[
    Field::new("name", "Name", 0, Kind::Text("")).store(Store::Latin { len: 6, end: 0 }),
    Field::new("stops", "Stops", 6, Kind::Rows("places"))
        .store(Store::Slots { width: 1, count: 2 }),
];
const SIDE_COLUMNS: &[Field] = &[
    Field::new(
        "zone",
        "Zone",
        0,
        Kind::Entry {
            list: RadioSettingList::Zones,
            first: 1,
            others: &[(0, "None")],
        },
    ),
    Field::new("volume", "Volume", 1, Kind::Level(0, 9)),
];

static SETTINGS: Settings = Settings {
    sections: &[Section {
        id: "main",
        label: "Main",
        base: 0,
        fields: &[
            Field::on_off("beep", "Beep", 0),
            Field::new(
                "timeout",
                "Time-out",
                1,
                Kind::Number(Scale::new(0, 8, "s").times(30)),
            ),
            Field::new("owner", "Owner", 2, Kind::Text(""))
                .store(Store::Latin { len: 4, end: 0 })
                .personal(),
        ],
        tables: &[
            Table::new(
                "places",
                "Places",
                (0x10, 12, 4),
                Presence::Bits(0x08),
                PLACE_COLUMNS,
            ),
            Table::new(
                "tours",
                "Tours",
                (0x60, 8, 2),
                Presence::ZeroBytes(0x0a, 1),
                TOUR_COLUMNS,
            )
            .directory(Directory::Order(0x0c)),
            Table::new(
                "sides",
                "Sides",
                (0xa0, 2, 2),
                Presence::Fixed(Labels::Names(&["A", "B"])),
                SIDE_COLUMNS,
            ),
        ],
    }],
    channel: &[
        Field::flag("mute", "Mute", 1, 3),
        Field::new(
            "place",
            "Place",
            0,
            Kind::Row {
                table: "places",
                none: 0xff,
            },
        ),
    ],
    contact: &[],
};

fn text(value: &str) -> RadioSettingValue {
    RadioSettingValue::Text(value.to_owned())
}

fn zones(names: &[&str]) -> Lists {
    let mut lists = Lists::default();
    for (slot, name) in names.iter().enumerate() {
        lists.zones.remember(slot, name);
    }
    lists
}

fn place(name: &str, hz: i64, scan: i64) -> RadioSettingValues {
    RadioSettingValues::from([
        ("name".to_owned(), text(name)),
        ("frequency".to_owned(), RadioSettingValue::Number(hz)),
        ("scan".to_owned(), RadioSettingValue::Number(scan)),
    ])
}

fn tour(stops: &[&str]) -> RadioSettingValues {
    let stops = stops.iter().map(|stop| (*stop).to_owned()).collect();
    RadioSettingValues::from([
        ("name".to_owned(), text("Tour")),
        ("stops".to_owned(), RadioSettingValue::Names(stops)),
    ])
}

/// A radio that holds two places, a tour of both and a zone on side A.
fn radio() -> Image {
    let mut image = Image::new();
    image.put(0, &[0; 0x100]);
    image.put(0x0a, &[0xff; 6]);
    let wanted = RadioSettings {
        values: RadioSettingValues::from([
            ("beep".to_owned(), RadioSettingValue::Number(1)),
            ("timeout".to_owned(), RadioSettingValue::Number(90)),
            ("owner".to_owned(), text("Ann")),
        ]),
        tables: BTreeMap::from([
            (
                "places".to_owned(),
                vec![
                    place("Port", 118_100_000, 0),
                    place("Tower", 119_000_000, 1),
                ],
            ),
            ("tours".to_owned(), vec![tour(&["Tower", "Port"])]),
            (
                "sides".to_owned(),
                vec![RadioSettingValues::from([("zone".to_owned(), text("Club"))]); 1],
            ),
        ]),
        ..RadioSettings::default()
    };
    let lists = zones(&["Home", "Club"]);
    let held = read(&SETTINGS, &image, &lists);
    let issues = write(&SETTINGS, &mut image, &lists, &held, Some(&wanted));
    assert!(issues.is_empty(), "{issues:?}");
    image
}

fn settings_of(image: &Image) -> RadioSettings {
    read(&SETTINGS, image, &zones(&["Home", "Club"])).into_settings()
}

#[test]
fn settings_are_stored_where_and_how_the_radio_keeps_them() {
    let image = radio();
    assert_eq!(image.get(0, 6), Some(&[1, 3, b'A', b'n', b'n', 0][..]));
    assert_eq!(image.get(8, 1), Some(&[0b11][..]));
    assert_eq!(image.get(0x12, 5), Some(&b"Port\0"[..]));
    assert_eq!(image.get(0x18, 4), Some(&[0x11, 0x81, 0, 0][..]));
    assert_eq!(image.get(0x90, 1), Some(&[0b10][..]));
    assert_eq!(image.get(0x0a, 4), Some(&[0, 0xff, 0, 0xff][..]));
    assert_eq!(image.get(0x66, 2), Some(&[1, 0][..]));
    assert_eq!(image.get(0xa0, 1), Some(&[2][..]));
}

#[test]
fn writing_what_was_read_changes_nothing() {
    let before = radio();
    let lists = zones(&["Home", "Club"]);
    let held = read(&SETTINGS, &before, &lists);
    let wanted = settings_of(&before);
    for wanted in [None, Some(&wanted)] {
        let mut after = before.clone();
        assert!(write(&SETTINGS, &mut after, &lists, &held, wanted).is_empty());
        assert_eq!(after, before);
    }
}

#[test]
fn rows_without_a_name_of_their_own_are_left_as_they_are() {
    let mut before = radio();
    before.put(0x12, &[0; 6]);
    let lists = zones(&["Home", "Club"]);
    let mut wanted = settings_of(&before);
    assert_eq!(wanted.tables["places"][0]["name"], text("Places"));
    let same = tour(&["Tower"]);
    wanted
        .tables
        .insert("tours".to_owned(), vec![same.clone(), same]);
    let held = read(&SETTINGS, &before, &lists);
    let mut after = before.clone();
    assert!(write(&SETTINGS, &mut after, &lists, &held, Some(&wanted)).is_empty());
    assert_eq!(after.get(0x10, 0x20), before.get(0x10, 0x20));
    assert_eq!(settings_of(&after).tables, wanted.tables);

    let held = read(&SETTINGS, &after, &lists);
    let mut again = after.clone();
    assert!(write(&SETTINGS, &mut again, &lists, &held, Some(&wanted)).is_empty());
    assert_eq!(again, after);
}

#[test]
fn a_setting_left_out_stays_as_the_radio_has_it() {
    let mut image = radio();
    let lists = zones(&["Home", "Club"]);
    let held = read(&SETTINGS, &image, &lists);
    let wanted = RadioSettings {
        values: RadioSettingValues::from([("beep".to_owned(), RadioSettingValue::Number(0))]),
        ..RadioSettings::default()
    };
    assert!(write(&SETTINGS, &mut image, &lists, &held, Some(&wanted)).is_empty());
    let after = settings_of(&image);
    assert_eq!(after.values["beep"], RadioSettingValue::Number(0));
    assert_eq!(after.values["timeout"], RadioSettingValue::Number(90));
    assert_eq!(after.tables, settings_of(&radio()).tables);
}

#[test]
fn references_follow_an_entry_to_its_new_place() {
    let mut image = radio();
    let held = read(&SETTINGS, &image, &zones(&["Home", "Club"]));
    let moved = zones(&["Club", "Home"]);
    assert!(write(&SETTINGS, &mut image, &moved, &held, None).is_empty());
    assert_eq!(image.get(0xa0, 1), Some(&[1][..]));

    let issues = write(&SETTINGS, &mut image, &zones(&["Home"]), &held, None);
    assert_eq!(issues.len(), 1);
    assert_eq!(image.get(0xa0, 1), Some(&[0][..]));
}

#[test]
fn a_row_taken_out_closes_the_gap_and_leaves_no_trace() {
    let mut image = radio();
    let lists = zones(&["Home", "Club"]);
    let held = read(&SETTINGS, &image, &lists);
    let mut wanted = settings_of(&image);
    wanted
        .tables
        .insert("places".to_owned(), vec![place("Tower", 119_000_000, 1)]);
    wanted
        .tables
        .insert("tours".to_owned(), vec![tour(&["Tower"])]);
    assert!(write(&SETTINGS, &mut image, &lists, &held, Some(&wanted)).is_empty());
    assert_eq!(settings_of(&image), wanted);
    assert_eq!(image.get(8, 1), Some(&[0b01][..]));
    assert_eq!(image.get(0x90, 1), Some(&[0b01][..]));
    assert_eq!(image.get(0x1c, 12), Some(&[0xff; 12][..]));
    assert_eq!(image.get(0x66, 2), Some(&[0, 0xff][..]));
}

#[test]
fn what_the_radio_cannot_hold_is_refused_and_told() {
    let mut image = radio();
    let before = image.clone();
    let lists = zones(&["Home", "Club"]);
    let held = read(&SETTINGS, &image, &lists);
    let wanted = RadioSettings {
        values: RadioSettingValues::from([
            ("beep".to_owned(), RadioSettingValue::Number(2)),
            ("timeout".to_owned(), RadioSettingValue::Number(31)),
            ("owner".to_owned(), text("Longer")),
        ]),
        ..RadioSettings::default()
    };
    let issues = write(&SETTINGS, &mut image, &lists, &held, Some(&wanted));
    let fields: Vec<_> = issues
        .iter()
        .filter_map(|issue| issue.field.as_deref())
        .collect();
    assert_eq!(fields, ["beep", "timeout", "owner"]);
    assert_eq!(image, before);
}

#[test]
fn a_radio_that_was_not_read_this_far_is_told_apart_from_an_empty_one() {
    let mut image = Image::new();
    let wanted = settings_of(&radio());
    let held = read(&SETTINGS, &image, &Lists::default());
    assert!(held.clone().into_settings().is_empty());
    let issues = write(
        &SETTINGS,
        &mut image,
        &Lists::default(),
        &held,
        Some(&wanted),
    );
    assert_eq!(issues.len(), wanted.values.len() + wanted.tables.len());
}

fn places(names: &[&str]) -> RowNames {
    let mut slots = SlotNames::default();
    for (slot, name) in names.iter().enumerate() {
        slots.remember(slot, name);
    }
    RowNames(Rows::from([("places", slots)]))
}

fn put(record: &mut [u8], after: &RowNames, wanted: &RadioSettingValues) -> Vec<ConversionIssue> {
    let extras = Extras {
        fields: SETTINGS.channel,
        lists: &Lists::default(),
        before: &places(&["Port", "Hill"]),
        after,
    };
    put_extras(&extras, record, (IssueScope::Channel, "Home"), Some(wanted))
}

#[test]
fn a_channel_carries_its_own_settings() {
    let rows = places(&["Port", "Hill"]);
    let mut record = [1, 0b0000_1000];
    let mut values = read_extras(SETTINGS.channel, &record, &Lists::default(), &rows);
    assert_eq!(values["mute"], RadioSettingValue::Number(1));
    assert_eq!(
        values["place"],
        RadioSettingValue::Names(vec!["Hill".to_owned()])
    );
    values.insert("mute".to_owned(), RadioSettingValue::Number(0));
    assert!(put(&mut record, &rows, &values).is_empty());
    assert_eq!(record, [1, 0]);
    values.insert("mute".to_owned(), RadioSettingValue::Number(7));
    let issues = put(&mut record, &rows, &values);
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].field.as_deref(), Some("mute"));
}

#[test]
fn a_channel_follows_its_row_to_a_new_place_and_lets_go_of_a_lost_one() {
    let mut record = [1, 0];
    let moved = places(&["Hill", "Port"]);
    assert!(put(&mut record, &moved, &RadioSettingValues::new()).is_empty());
    assert_eq!(record, [0, 0]);
    let gone = places(&["Hill"]);
    assert_eq!(put(&mut record, &gone, &RadioSettingValues::new()).len(), 1);
    assert_eq!(record, [0xff, 0]);
}
