use super::*;
use crate::ended::{EndedTake, Taken};

const INJECTED: &str = "recording write failed: injected";

#[tokio::test]
async fn a_baseband_take_cut_by_its_channel_going_tells_how_its_file_ended() {
    let dir = tempfile::TempDir::new().unwrap();
    let engine = recording_engine(dir.path());
    let ds = engine.create_device_set("virtual:band").unwrap();
    let ch = engine.add_channel(ds, 0, nfm_settings(0.0)).unwrap();
    engine.start_channel_baseband_recording(ds, ch).unwrap();
    wait_for_baseband_samples(&engine, ds, ch, 480).await;
    engine.lock().device_sets[&ds].baseband_recordings[&ch]
        .take
        .shared
        .fail(INJECTED.to_owned());
    let waiting = engine.ended_waiting();
    assert!(!*waiting.borrow());

    engine.remove_channel(ds, ch).unwrap();
    assert!(*waiting.borrow(), "nothing told that a take waits");
    assert_eq!(
        engine.take_ended(),
        [EndedTake {
            taken: Taken::ChannelBaseband {
                device_set: ds,
                channel: ch,
            },
            fault: Some(INJECTED.to_owned()),
        }]
    );
    assert!(!*waiting.borrow());
    assert!(engine.take_ended().is_empty(), "a take was told twice");
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn a_take_the_engine_ends_cleanly_is_told_with_no_fault() {
    let dir = tempfile::TempDir::new().unwrap();
    let engine = recording_engine(dir.path());
    let ds = engine.create_device_set("virtual:band").unwrap();
    let ch = engine.add_channel(ds, 0, nfm_settings(0.0)).unwrap();
    engine.start_channel_baseband_recording(ds, ch).unwrap();
    wait_for_baseband_samples(&engine, ds, ch, 480).await;

    engine.remove_channel(ds, ch).unwrap();
    assert_eq!(
        engine.take_ended(),
        [EndedTake {
            taken: Taken::ChannelBaseband {
                device_set: ds,
                channel: ch,
            },
            fault: None,
        }]
    );
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn a_stop_the_caller_asked_for_is_not_told_again() {
    let dir = tempfile::TempDir::new().unwrap();
    let engine = recording_engine(dir.path());
    let ds = engine.create_device_set("virtual:band").unwrap();
    let ch = engine.add_channel(ds, 0, nfm_settings(0.0)).unwrap();
    engine.start_channel_baseband_recording(ds, ch).unwrap();
    engine.stop_channel_baseband_recording(ds, ch).unwrap();
    engine.remove_channel(ds, ch).unwrap();
    assert!(engine.take_ended().is_empty());
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn an_audio_take_cut_by_its_channel_going_tells_its_recorder() {
    let dir = tempfile::TempDir::new().unwrap();
    let engine = recording_engine(dir.path());
    let ds = engine.create_device_set("virtual:band").unwrap();
    let ch = engine.add_channel(ds, 0, nfm_settings(0.0)).unwrap();
    engine
        .start_audio_recording("tape", &sdrmm_wire::AudioRoute::channel(ds, ch), false)
        .unwrap();
    for recording in engine.lock().device_sets[&ds].audio_recordings.values() {
        recording.take.shared.fail(INJECTED.to_owned());
    }

    engine.remove_channel(ds, ch).unwrap();
    assert_eq!(
        engine.take_ended(),
        [EndedTake {
            taken: Taken::Audio {
                recorder: "tape".to_owned(),
            },
            fault: Some(INJECTED.to_owned()),
        }]
    );
    engine.remove_device_set(ds).unwrap();
}

fn udp_export() -> (std::net::UdpSocket, sdrmm_wire::NetworkExportSettings) {
    let receiver = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let settings = sdrmm_wire::NetworkExportSettings {
        address: receiver.local_addr().unwrap().to_string(),
        transport: sdrmm_wire::NetworkTransport::Udp,
        format: sdrmm_wire::NetworkSampleFormat::Cf32Le,
    };
    (receiver, settings)
}

fn ended(taken: Taken) -> EndedTake {
    EndedTake {
        taken,
        fault: Some(INJECTED.to_owned()),
    }
}

#[tokio::test]
async fn a_removed_radio_tells_how_each_of_its_takes_and_exports_ended() {
    let dir = tempfile::TempDir::new().unwrap();
    let engine = recording_engine(dir.path());
    let ds = engine.create_device_set("virtual:band").unwrap();
    let ch = engine.add_channel(ds, 0, nfm_settings(0.0)).unwrap();
    let (_receiver, settings) = udp_export();
    engine.start_recording(ds, 0, Some("tape")).unwrap();
    engine.start_channel_baseband_recording(ds, ch).unwrap();
    engine
        .start_audio_recording("voice", &sdrmm_wire::AudioRoute::channel(ds, ch), false)
        .unwrap();
    engine
        .start_network_export(ds, "net", 0, &settings)
        .unwrap();
    engine
        .start_channel_network_export(ds, ch, "narrow".to_owned(), settings)
        .unwrap();
    {
        let inner = engine.lock();
        let state = &inner.device_sets[&ds];
        let fail = INJECTED.to_owned();
        state
            .recording
            .as_ref()
            .unwrap()
            .take
            .shared
            .fail(fail.clone());
        state.baseband_recordings[&ch]
            .take
            .shared
            .fail(fail.clone());
        for recording in state.audio_recordings.values() {
            recording.take.shared.fail(fail.clone());
        }
        state
            .network_export
            .as_ref()
            .unwrap()
            .shared
            .fail(fail.clone());
        state.channel_exports[&ch].shared.fail(fail);
    }

    engine.remove_device_set(ds).unwrap();
    let told = engine.take_ended();
    let expected = [
        Taken::Iq {
            recorder: Some("tape".to_owned()),
        },
        Taken::Audio {
            recorder: "voice".to_owned(),
        },
        Taken::ChannelBaseband {
            device_set: ds,
            channel: ch,
        },
        Taken::NetworkExport {
            node: "narrow".to_owned(),
        },
        Taken::NetworkExport {
            node: "net".to_owned(),
        },
    ];
    assert_eq!(told, expected.map(ended));
}

#[tokio::test]
async fn a_removed_radio_tells_how_its_pre_roll_capture_ended() {
    let dir = tempfile::TempDir::new().unwrap();
    let engine = recording_engine(dir.path());
    let ds = engine.create_device_set("virtual:band").unwrap();
    engine.arm_pre_roll(ds, "history", 0, 1).unwrap();
    engine.start_pre_roll_capture(ds, "history").unwrap();
    engine.lock().device_sets[&ds]
        .pre_roll
        .as_ref()
        .unwrap()
        .handle
        .shared()
        .fail(INJECTED.to_owned());

    engine.remove_device_set(ds).unwrap();
    let recorder = Some("history".to_owned());
    assert_eq!(engine.take_ended(), [ended(Taken::Iq { recorder })]);
}

#[tokio::test]
async fn a_pre_roll_that_laid_down_no_capture_tells_nothing_when_its_radio_goes() {
    let dir = tempfile::TempDir::new().unwrap();
    let engine = recording_engine(dir.path());
    let ds = engine.create_device_set("virtual:band").unwrap();
    engine.arm_pre_roll(ds, "history", 0, 1).unwrap();
    engine.remove_device_set(ds).unwrap();
    assert!(engine.take_ended().is_empty());
}

#[tokio::test]
async fn a_channel_export_cut_by_its_channel_going_tells_its_node() {
    let engine = virtual_engine();
    let ds = engine.create_device_set("virtual:band").unwrap();
    let ch = engine.add_channel(ds, 0, nfm_settings(0.0)).unwrap();
    let (_receiver, settings) = udp_export();
    engine
        .start_channel_network_export(ds, ch, "narrow".to_owned(), settings)
        .unwrap();
    engine.lock().device_sets[&ds].channel_exports[&ch]
        .shared
        .fail(INJECTED.to_owned());

    engine.remove_channel(ds, ch).unwrap();
    let node = "narrow".to_owned();
    assert_eq!(engine.take_ended(), [ended(Taken::NetworkExport { node })]);
    engine.remove_device_set(ds).unwrap();
}
