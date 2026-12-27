#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::time::{Duration, Instant};

use sdrmm_receiver::{Radios, Receiver, modes, start_engine};

const SILENT: f32 = 0.0;

fn open() -> Receiver {
    open_on(&start_engine(Radios::Demo))
}

fn open_on(engine: &std::sync::Arc<sdrmm_receiver::Engine>) -> Receiver {
    let band = engine
        .probe_devices()
        .into_iter()
        .find(|device| device.id() == "virtual:band")
        .expect("the synthetic band radio");
    let mode = modes::modes().remove(0);
    Receiver::open(engine, &band, 100_000_000.0, &mode.type_id, SILENT).expect("opens")
}

#[test]
fn tunes_and_follows_with_the_radio() {
    let mut receiver = open();
    receiver.tune(100_300_000.0).expect("tunes");
    assert_eq!(receiver.frequency_hz(), 100_300_000.0);
    assert!(receiver.band().is_some());
}

#[test]
fn switches_mode_and_shapes_its_settings() {
    let mut receiver = open();
    let other = modes::cycle(receiver.mode(), 1).expect("a second mode");
    receiver.set_mode(&other.type_id).expect("switches");
    assert_eq!(receiver.mode(), other.type_id);
    assert!(receiver.settings().is_object());
}

#[test]
fn squelch_sets_and_clears() {
    let mut receiver = open();
    receiver.set_squelch(Some(-60.0)).expect("sets");
    assert_eq!(receiver.squelch_db(), Some(-60.0));
    receiver.set_squelch(None).expect("clears");
    assert_eq!(receiver.squelch_db(), None);
}

#[test]
fn the_spectrum_streams() {
    let receiver = open();
    let mut spectrum = receiver.spectrum().expect("subscribes");
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if let Ok(snapshot) = spectrum.try_recv() {
            assert!(!snapshot.db.is_empty());
            assert!(snapshot.span_hz > 0.0);
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("no spectrum within ten seconds");
}

#[test]
fn controls_drive_the_receiver() {
    use sdrmm_receiver::{ControlId, Kind};
    let mut receiver = open();
    let controls = receiver.controls();
    assert_eq!(controls[0].id, ControlId::Family);
    assert_eq!(controls[1].id, ControlId::Mode);
    assert!(
        controls
            .iter()
            .any(|control| control.id == ControlId::Volume)
    );
    let mode = controls[1].stepped(1).expect("a next mode");
    receiver
        .set_control(&ControlId::Mode, mode.clone())
        .expect("sets the mode");
    assert_eq!(receiver.mode(), mode.as_str().unwrap());
    receiver
        .set_control(&ControlId::Squelch, serde_json::Value::from(-50.0))
        .expect("sets squelch");
    let squelch = receiver
        .controls()
        .into_iter()
        .find(|control| control.id == ControlId::Squelch)
        .expect("squelch");
    assert!(matches!(squelch.kind, Kind::Level { value, .. } if value == -50.0));
}

#[test]
fn a_group_picks_its_first_decoder() {
    use sdrmm_receiver::ControlId;
    let mut receiver = open();
    let family = modes::families().pop().expect("a group");
    receiver
        .set_control(&ControlId::Family, serde_json::Value::from(family.clone()))
        .expect("sets the group");
    assert_eq!(receiver.mode(), modes::in_family(&family)[0].type_id);
}

#[test]
fn every_decoder_runs() {
    let mut receiver = open();
    let mut decodes = receiver.decodes();
    let refused: Vec<String> = modes::modes()
        .into_iter()
        .filter_map(|mode| {
            receiver
                .set_mode(&mode.type_id)
                .err()
                .map(|error| format!("{}: {error}", mode.type_id))
        })
        .collect();
    decodes.drain();
    assert!(refused.is_empty(), "{refused:#?}");
}

#[test]
fn the_journal_takes_only_its_own_channel() {
    use sdrmm_wire::{DecodedRecord, DecoderEvent, EventKind};
    let engine = start_engine(Radios::Demo);
    let receiver = open_on(&engine);
    let mut decodes = receiver.decodes();
    let (ds, ch) = receiver.ids();
    let record = |channel| DecodedRecord {
        origin: None,
        device_set: ds,
        channel,
        at: "2026-12-20T16:51:54.000000000Z".to_owned(),
        freq_hz: 100e6,
        event: DecoderEvent::tagged(EventKind::new("probe"), &serde_json::json!({})),
        sinks: Vec::new(),
        view: None,
        callsign: None,
    };
    engine.publish_decoded(record(ch));
    engine.publish_decoded(record(ch + 1));
    assert!(decodes.drain());
    let entries = &decodes.journal.entries;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].time, "16:51:54");
    assert_eq!(entries[0].kind, "probe");
}

#[test]
fn an_unknown_mode_is_refused() {
    let mut receiver = open();
    assert!(receiver.set_mode("no-such-mode").is_err());
}
