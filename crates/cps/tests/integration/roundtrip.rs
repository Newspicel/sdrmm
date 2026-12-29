#![allow(clippy::unwrap_used, clippy::expect_used)]

use sdrmm_cps::{Image, RadioModel, models};
use sdrmm_wire::cps::{
    Admit, Bandwidth, Channel, ChannelMode, Codeplug, Contact, ContactKind, DmrChannel, FmChannel,
    GroupList, Power, RadioId, ScanList, ScanTarget, TimeSlot, Tone, Zone,
};

fn sample() -> Codeplug {
    let mut codeplug = Codeplug::empty();
    codeplug.radio_ids = vec![RadioId {
        name: "Home".to_owned(),
        number: 2_628_001,
    }];
    codeplug.settings.default_radio_id = Some("Home".to_owned());
    codeplug.contacts = vec![
        Contact {
            name: "Austria".to_owned(),
            kind: ContactKind::Group,
            number: 232,
            ring: false,
        },
        Contact {
            name: "Worldwide".to_owned(),
            kind: ContactKind::Group,
            number: 91,
            ring: false,
        },
        Contact {
            name: "OE1ABC".to_owned(),
            kind: ContactKind::Private,
            number: 2_320_123,
            ring: false,
        },
    ];
    codeplug.group_lists = vec![GroupList {
        name: "Regional".to_owned(),
        contacts: vec!["Austria".to_owned(), "Worldwide".to_owned()],
    }];
    codeplug.channels = vec![
        Channel {
            name: "OE1XUU".to_owned(),
            rx_hz: 438_950_000,
            tx_hz: 431_350_000,
            power: Power::High,
            rx_only: false,
            timeout_s: None,
            scan_list: None,
            mode: ChannelMode::Fm(FmChannel {
                bandwidth: Bandwidth::Wide,
                rx_tone: Some(Tone::Ctcss { decihertz: 1230 }),
                tx_tone: Some(Tone::Ctcss { decihertz: 1230 }),
                squelch: None,
                admit: Admit::ChannelFree,
            }),
        },
        Channel {
            name: "OE1XDS DMR".to_owned(),
            rx_hz: 438_500_000,
            tx_hz: 430_900_000,
            power: Power::Low,
            rx_only: false,
            timeout_s: None,
            scan_list: None,
            mode: ChannelMode::Dmr(DmrChannel {
                color_code: 1,
                time_slot: TimeSlot::Two,
                contact: Some("Austria".to_owned()),
                group_list: Some("Regional".to_owned()),
                radio_id: None,
                admit: Admit::ColorCodeFree,
            }),
        },
        Channel {
            name: "Calling".to_owned(),
            rx_hz: 145_500_000,
            tx_hz: 145_500_000,
            power: Power::High,
            rx_only: false,
            timeout_s: None,
            scan_list: None,
            mode: ChannelMode::Fm(FmChannel {
                bandwidth: Bandwidth::Wide,
                rx_tone: None,
                tx_tone: None,
                squelch: None,
                admit: Admit::Always,
            }),
        },
    ];
    codeplug.zones = vec![Zone {
        name: "Vienna".to_owned(),
        channels_a: vec!["OE1XUU".to_owned(), "OE1XDS DMR".to_owned()],
        channels_b: Vec::new(),
    }];
    codeplug.scan_lists = vec![ScanList {
        name: "Vienna scan".to_owned(),
        channels: vec!["OE1XUU".to_owned(), "Calling".to_owned()],
        primary: Some(ScanTarget::Selected),
        secondary: Some(ScanTarget::Channel {
            name: "Calling".to_owned(),
        }),
        revert: sdrmm_wire::cps::ScanRevert::LastUsed,
        dwell_ms: Some(2900),
        hang_ms: Some(2900),
    }];
    codeplug
}

fn sample_led_by_all_call() -> Codeplug {
    let mut codeplug = sample();
    codeplug.contacts.insert(
        0,
        Contact {
            name: "All Call".to_owned(),
            kind: ContactKind::All,
            number: sdrmm_wire::cps::ALL_CALL_NUMBER,
            ring: false,
        },
    );
    codeplug
}

fn round_trip(model: &dyn RadioModel, source: &Codeplug) -> Codeplug {
    let mut image = model.blank_image();
    let report = model.encode(source, &mut image).expect("encode");
    let unexpected: Vec<_> = report
        .issues
        .iter()
        .filter(|issue| issue.severity == sdrmm_wire::cps::IssueSeverity::Dropped)
        .filter(|issue| {
            !(issue.scope == sdrmm_wire::cps::IssueScope::ScanList
                && model.limits().scan_lists == 0)
        })
        .collect();
    assert!(
        unexpected.is_empty(),
        "{:?} dropped entries: {unexpected:?}",
        model.descriptor().id
    );
    model.decode(&image).expect("decode")
}

#[test]
fn every_model_reproduces_what_it_was_given() {
    for model in models().iter() {
        let source = sample_led_by_all_call();
        let decoded = round_trip(model, &source);
        let id = model.descriptor().id;
        assert_eq!(decoded.contacts, source.contacts, "contacts on {id}");
        assert_eq!(
            decoded.group_lists, source.group_lists,
            "group lists on {id}"
        );
        assert_eq!(
            decoded.channels.len(),
            source.channels.len(),
            "channel count on {id}"
        );
        assert_eq!(
            decoded.channels.iter().map(|c| &c.name).collect::<Vec<_>>(),
            source.channels.iter().map(|c| &c.name).collect::<Vec<_>>(),
            "channel names on {id}"
        );
        assert_eq!(decoded.zones, source.zones, "zones on {id}");
        assert_eq!(
            decoded.radio_ids.first().map(|item| item.number),
            source.radio_ids.first().map(|item| item.number),
            "radio id on {id}"
        );
    }
}

#[test]
fn the_anytone_codec_keeps_every_channel_field() {
    let model = models()
        .get("anytone-d890uv")
        .expect("the D890UV is registered");
    let source = sample();
    let decoded = round_trip(model, &source);
    assert_eq!(decoded.channels, source.channels);
    assert_eq!(decoded.scan_lists, source.scan_lists);
    assert_eq!(decoded.settings.default_radio_id, Some("Home".to_owned()));
}

#[test]
fn the_radtel_codec_keeps_the_fields_that_radio_has() {
    let model = models().get("radtel-rt4d").expect("the RT4D is registered");
    let source = sample();
    let decoded = round_trip(model, &source);
    assert!(decoded.scan_lists.is_empty());
    for (decoded, source) in decoded.channels.iter().zip(source.channels.iter()) {
        assert_eq!(decoded.rx_hz, source.rx_hz);
        assert_eq!(decoded.tx_hz, source.tx_hz);
        assert_eq!(decoded.mode.kind(), source.mode.kind());
    }
}

#[test]
fn a_codeplug_moves_between_two_different_radios() {
    let anytone = models().get("anytone-d890uv").expect("D890UV");
    let radtel = models().get("radtel-rt4d").expect("RT4D");

    let mut image = anytone.blank_image();
    anytone
        .encode(&sample_led_by_all_call(), &mut image)
        .expect("encode");
    let read_back = anytone.decode(&image).expect("decode");

    let mut target = radtel.blank_image();
    let report = radtel.encode(&read_back, &mut target).expect("re-encode");
    let landed = radtel.decode(&target).expect("decode on the target");

    assert_eq!(landed.channels.len(), read_back.channels.len());
    assert_eq!(landed.contacts, read_back.contacts);
    assert_eq!(report.target_model, "radtel-rt4d");
    assert_eq!(report.source_model.as_deref(), Some("anytone-d890uv"));
    assert!(
        report
            .issues
            .iter()
            .any(|issue| issue.scope == sdrmm_wire::cps::IssueScope::ScanList),
        "the RT4D has no scan lists, so the report must say so: {:?}",
        report.issues
    );
}

#[test]
fn the_anytone_report_flags_the_one_field_no_radio_has_confirmed() {
    let model = models().get("anytone-d890uv").expect("D890UV");
    let mut image = model.blank_image();
    let report = model.encode(&sample(), &mut image).expect("encode");
    let shift = report
        .issues
        .iter()
        .find(|issue| issue.field.as_deref() == Some("tx_hz"))
        .expect("a channel with a transmit shift must carry the warning");
    assert_eq!(shift.severity, sdrmm_wire::cps::IssueSeverity::Note);
    assert!(
        shift
            .message
            .contains("never been checked against hardware")
    );

    let mut simplex = sample();
    simplex
        .channels
        .retain(|channel| channel.tx_hz == channel.rx_hz);
    let mut image = model.blank_image();
    let report = model.encode(&simplex, &mut image).expect("encode");
    assert!(
        !report
            .issues
            .iter()
            .any(|issue| issue.field.as_deref() == Some("tx_hz")),
        "a simplex-only codeplug must not carry the warning"
    );
}

fn erase(image: &mut Image, addr: u32, len: usize) {
    image.get_mut(addr, len).expect("a written slot").fill(0xff);
}

#[test]
fn anytone_links_follow_slots_across_gaps() {
    let model = models().get("anytone-d890uv").expect("D890UV");
    let mut source = sample();
    let ChannelMode::Dmr(dmr) = &mut source.channels[1].mode else {
        panic!("the second channel is DMR");
    };
    dmr.contact = Some("Worldwide".to_owned());
    let mut second = source.channels[1].clone();
    second.name = "Second".to_owned();
    let ChannelMode::Dmr(dmr) = &mut second.mode else {
        panic!("a clone stays DMR");
    };
    dmr.contact = Some("Austria".to_owned());
    source.channels.push(second);
    source.channels.swap(0, 1);
    source.channels.swap(1, 2);
    source.zones[0].channels_a = vec!["Calling".to_owned(), "Second".to_owned()];
    source.scan_lists[0].channels = vec!["OE1XUU".to_owned(), "Second".to_owned()];
    source.scan_lists[0].secondary = Some(ScanTarget::Channel {
        name: "OE1XUU".to_owned(),
    });
    let mut image = model.blank_image();
    model.encode(&source, &mut image).expect("encode");
    erase(&mut image, 0x03a0_0000, 0xc8);
    erase(&mut image, 0x0100_0080, 0x80);

    let decoded = model.decode(&image).expect("decode");
    let names: Vec<_> = decoded.channels.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["OE1XDS DMR", "OE1XUU", "Second"]);
    let contact = |index: usize| match &decoded.channels[index].mode {
        ChannelMode::Dmr(dmr) => dmr.contact.clone(),
        ChannelMode::Fm(_) => None,
    };
    assert_eq!(contact(0).as_deref(), Some("Worldwide"));
    assert_eq!(contact(2).as_deref(), Some("Missing contact 1"));
    assert_eq!(
        decoded.group_lists[0].contacts,
        ["Missing contact 1", "Worldwide"]
    );
    assert_eq!(decoded.zones[0].channels_a, ["Missing channel 2", "Second"]);
    assert_eq!(decoded.scan_lists[0].channels, ["OE1XUU", "Second"]);
    assert_eq!(
        decoded.scan_lists[0].secondary,
        source.scan_lists[0].secondary
    );

    let report = model.encode(&decoded, &mut image).expect("re-encode");
    assert!(report.issues.iter().any(|issue| {
        issue.item.as_deref() == Some("Second") && issue.field.as_deref() == Some("contact")
    }));
    let again = model.decode(&image).expect("decode");
    assert_eq!(again.group_lists[0].contacts, ["Worldwide"]);
    assert_eq!(again.zones[0].channels_a, ["Second"]);
}

#[test]
fn an_anytone_channel_moved_into_a_gap_keeps_its_unknown_settings() {
    const UNKNOWN: u32 = 0x30;
    let model = models().get("anytone-d890uv").expect("D890UV");
    let mut image = model.blank_image();
    model.encode(&sample(), &mut image).expect("encode");
    let at = |index: u32| 0x0100_0000 + index * 0x80 + UNKNOWN;
    for (index, marker) in [(0, 0x11), (1, 0x22), (2, 0x33)] {
        image.get_mut(at(index), 1).expect("a channel")[0] = marker;
    }
    erase(&mut image, 0x0100_0080, 0x80);

    let mut read = model.decode(&image).expect("decode");
    let mut added = read.channels[0].clone();
    added.name = "New".to_owned();
    read.channels.push(added);
    model.encode(&read, &mut image).expect("re-encode");
    let marker = |index: u32| image.get(at(index), 1).expect("a channel")[0];
    assert_eq!([marker(0), marker(1), marker(2)], [0x11, 0x33, 0]);
}

#[test]
fn channels_a_radio_names_alike_stay_apart_and_keep_their_settings() {
    const NAME: u32 = 0x44;
    const UNKNOWN: u32 = 0x30;
    let model = models().get("anytone-d890uv").expect("D890UV");
    let mut source = sample();
    source.channels[0].name = "Vienna relay 70A".to_owned();
    source.channels[1].name = "Vienna relay 70B".to_owned();
    source.zones.clear();
    source.scan_lists.clear();
    let mut image = model.blank_image();
    model.encode(&source, &mut image).expect("encode");
    let at = |index: u32| 0x0100_0000 + index * 0x80;
    image.get_mut(at(1) + NAME + 30, 1).expect("a name")[0] = b'A';
    for (index, marker) in [(0, 0x11), (1, 0x22)] {
        image.get_mut(at(index) + UNKNOWN, 1).expect("a channel")[0] = marker;
    }

    let read = model.decode(&image).expect("decode");
    assert_eq!(read.channels[0].name, "Vienna relay 70A");
    assert_eq!(read.channels[1].name, "Vienna relay (2)");
    model.encode(&read, &mut image).expect("re-encode");
    let marker = |index: u32| image.get(at(index) + UNKNOWN, 1).expect("a channel")[0];
    assert_eq!([marker(0), marker(1)], [0x11, 0x22]);
    let again = model.decode(&image).expect("decode");
    assert_eq!(again.channels, read.channels);
}

#[test]
fn a_second_custom_tone_on_an_anytone_channel_is_reported() {
    let model = models().get("anytone-d890uv").expect("D890UV");
    let mut source = sample();
    let ChannelMode::Fm(fm) = &mut source.channels[0].mode else {
        panic!("the first channel is FM");
    };
    fm.rx_tone = Some(Tone::Ctcss { decihertz: 1234 });
    fm.tx_tone = Some(Tone::Ctcss { decihertz: 1500 });
    let mut image = model.blank_image();
    let report = model.encode(&source, &mut image).expect("encode");
    assert!(report.issues.iter().any(|issue| {
        issue.item.as_deref() == Some("OE1XUU") && issue.field.as_deref() == Some("rx_tone")
    }));
    let decoded = model.decode(&image).expect("decode");
    let ChannelMode::Fm(fm) = &decoded.channels[0].mode else {
        panic!("still an FM channel");
    };
    assert_eq!(fm.rx_tone, Some(Tone::Ctcss { decihertz: 1230 }));
    assert_eq!(fm.tx_tone, Some(Tone::Ctcss { decihertz: 1500 }));
}

#[test]
fn the_primary_id_keeps_its_own_name_only_while_the_default_id_stays() {
    const PRIMARY_NAME: u32 = 0x0368_4004;
    let model = models().get("anytone-d890uv").expect("D890UV");
    let mut image = model.blank_image();
    model.encode(&sample(), &mut image).expect("encode");
    image.get_mut(PRIMARY_NAME, 1).expect("a name")[0] = b'D';
    let read = model.decode(&image).expect("decode");
    let written = |codeplug: &Codeplug| {
        let mut image = image.clone();
        model.encode(codeplug, &mut image).expect("re-encode");
        image.get(PRIMARY_NAME, 1).expect("a name")[0]
    };
    assert_eq!(written(&read), b'D');

    let mut renumbered = read.clone();
    renumbered.radio_ids[0].number = 2_628_099;
    assert_eq!(written(&renumbered), b'H');

    let mut renamed = read;
    renamed.radio_ids[0].name = "Portable".to_owned();
    renamed.settings.default_radio_id = Some("Portable".to_owned());
    assert_eq!(written(&renamed), b'P');
}

#[test]
fn an_anytone_reads_every_entry_that_points_at_another() {
    let model = models().get("anytone-d890uv").expect("D890UV");
    for region in model.regions() {
        let points = !matches!(region.name, "radio IDs" | "primary radio ID" | "contacts");
        assert!(
            !points || region.kind == sdrmm_cps::RegionKind::Fixed,
            "{}",
            region.name
        );
    }
}

#[test]
fn anytone_radio_id_and_list_links_follow_slots_across_gaps() {
    let model = models().get("anytone-d890uv").expect("D890UV");
    let mut source = sample();
    source.radio_ids.push(RadioId {
        name: "Club".to_owned(),
        number: 2_628_002,
    });
    source.settings.default_radio_id = Some("Club".to_owned());
    source.group_lists.push(GroupList {
        name: "Second".to_owned(),
        contacts: vec!["Austria".to_owned()],
    });
    source.scan_lists.push(ScanList {
        name: "Second scan".to_owned(),
        ..ScanList::default()
    });
    source.channels[1].scan_list = Some("Second scan".to_owned());
    let ChannelMode::Dmr(dmr) = &mut source.channels[1].mode else {
        panic!("the second channel is DMR");
    };
    dmr.radio_id = Some("Club".to_owned());
    dmr.group_list = Some("Second".to_owned());
    let mut image = model.blank_image();
    model.encode(&source, &mut image).expect("encode");
    erase(&mut image, 0x0368_0000, 0x40);
    erase(&mut image, 0x0378_0000, 0x200);
    erase(&mut image, 0x0210_0000, 0x200);

    let decoded = model.decode(&image).expect("decode");
    assert_eq!(decoded.radio_ids.len(), 1);
    assert_eq!(decoded.channels[1], source.channels[1]);
}

#[test]
fn a_receive_only_channel_is_reported_when_the_radio_would_unlock_it() {
    let model = models().get("anytone-d890uv").expect("D890UV");
    let mut source = sample();
    source.channels[2].rx_only = true;
    let mut image = model.blank_image();
    let report = model.encode(&source, &mut image).expect("encode");
    assert!(report.issues.iter().any(|issue| {
        issue.item.as_deref() == Some("Calling") && issue.field.as_deref() == Some("rx_only")
    }));
}

#[test]
fn an_empty_image_decodes_to_an_empty_codeplug_rather_than_failing() {
    for model in models().iter() {
        let image = Image::new();
        let decoded = model.decode(&image).expect("decode an unread image");
        assert!(decoded.channels.is_empty());
        assert!(decoded.contacts.is_empty());
    }
}
