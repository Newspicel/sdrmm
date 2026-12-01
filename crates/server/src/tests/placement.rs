use std::sync::Arc;

use sdrmm_wire::{ChannelParams, ChannelSettings, DeviceSettings, Tuning};

use sdrmm_channels::NfmParams;

use super::*;

fn app() -> AppState {
    let mut registry = sdrmm_device::DeviceRegistry::new();
    registry.register(1, Box::new(sdrmm_device_virtual::VirtualDriver::new()));
    AppState::new(
        sdrmm_engine::Engine::with_registry(registry, None),
        Arc::new(crate::store::Store::open(None).unwrap()),
    )
}

#[test]
fn a_failed_move_keeps_the_original_decoder() {
    let app = app();
    let a = app.engine.create_device_set("virtual:band").unwrap();
    let b = app.engine.create_device_set("virtual:halfduplex").unwrap();
    for (id, center) in [(a, 100e6), (b, 400e6)] {
        app.engine
            .patch_device(
                id,
                DeviceSettings {
                    center_hz: Some(center),
                    tuning: Some(Tuning::Manual),
                    ..Default::default()
                },
            )
            .unwrap();
    }
    let settings = ChannelSettings {
        frequency_hz: 100e6,
        ..sdrmm_decoder::default_settings("nfm").unwrap()
    };
    let channel = app
        .engine
        .add_channel_for(a, 0, settings.clone(), Some("voice"))
        .unwrap();
    let lane = Lane {
        device_set: a,
        stream: 0,
    };
    let plan = Plan {
        slots: vec![Slot {
            decoder: Placeable {
                node: "voice".to_owned(),
                settings: ChannelSettings {
                    frequency_hz: 400e6,
                    params: ChannelParams::new(
                        "nfm",
                        &NfmParams {
                            bandwidth_hz: -1.0,
                            ..Default::default()
                        },
                    )
                    .expect("nfm settings"),
                    ..settings.clone()
                },
                lanes: vec![
                    lane,
                    Lane {
                        device_set: b,
                        stream: 0,
                    },
                ],
                held: Some(lane),
                pinned: false,
            },
            carried: Some(Carried { lane, channel }),
            fixed: false,
        }],
        refused: Vec::new(),
    };
    let mut report = PatchApplyReport::default();
    let mut refusals = Refusals::default();
    settle(
        &app,
        &plan,
        &mut Placing {
            report: &mut report,
            refusals: &mut refusals,
        },
    );
    assert_eq!(refusals.len(), 1, "{refusals:?}");
    assert_eq!(report.closed, 0);
    assert!(report.placement.is_none());
    let snapshot = app.engine.snapshot();
    let original = snapshot.device_sets.iter().find(|set| set.id == a).unwrap();
    assert_eq!(original.channels.len(), 1);
    assert_eq!(original.channels[0].id, channel);
    assert_eq!(original.channels[0].settings, settings);
}

#[test]
fn an_exporting_decoder_is_pinned_until_the_export_stops() {
    let app = app();
    let set = app.engine.create_device_set("virtual:band").unwrap();
    let id = app
        .engine
        .add_channel(set, 0, sdrmm_decoder::default_settings("nfm").unwrap())
        .unwrap();
    let snapshot = app.engine.snapshot();
    let set = snapshot
        .device_sets
        .iter()
        .find(|candidate| candidate.id == set)
        .unwrap();
    let channel = set
        .channels
        .iter()
        .find(|channel| channel.id == id)
        .unwrap();
    assert!(!holds_channel(set, channel));
    let mut channel = channel.clone();
    channel.network_export = Some(sdrmm_wire::NetworkExportStatus {
        node: "export".to_owned(),
        stream: 0,
        settings: Default::default(),
        sample_rate: 48_000,
        center_hz: 100_000_000,
        samples: 0,
        bytes: 0,
        packets: 0,
        clients: 0,
        overruns: 0,
        error: None,
    });
    assert!(holds_channel(set, &channel));
}

#[test]
fn a_refused_re_placement_shows_on_its_node_until_it_places() {
    let app = app();
    let mut applied = Refusals::default();
    applied.refuse("fixed", "Lane busy");
    PLACEMENT.settle(&app, &applied);
    let plan = |carried: Option<Carried>| Plan {
        slots: vec![Slot {
            decoder: Placeable {
                node: "voice".to_owned(),
                settings: sdrmm_decoder::default_settings("nfm").unwrap(),
                lanes: Vec::new(),
                held: None,
                pinned: false,
            },
            carried,
            fixed: false,
        }],
        refused: Vec::new(),
    };
    let stranded = Carried {
        lane: Lane {
            device_set: 9,
            stream: 0,
        },
        channel: 0,
    };
    place(&app, &plan(Some(stranded)));
    assert_eq!(
        app.problems.of("voice"),
        ["no wired receive stream is available"]
    );
    place(&app, &plan(None));
    assert!(app.problems.of("voice").is_empty());
    assert_eq!(
        app.problems.of("fixed"),
        ["Lane busy"],
        "a re-placement spoke for a decoder it did not place"
    );
}
