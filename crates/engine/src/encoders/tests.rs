use std::{collections::HashSet, time::Duration};

use super::*;

fn spec(type_id: &str) -> EncoderSpec {
    EncoderSpec {
        params: EncoderParams::bare(type_id),
        audio: AudioProcessing::default(),
    }
}

fn running(dir: &tempfile::TempDir) -> Arc<Engine> {
    let engine = Engine::new(Some(dir.path().to_path_buf()));
    engine.run_encoder("enc", &spec("nfm")).expect("encoder");
    engine
}

#[test]
fn an_encoder_records_its_baseband_with_no_transmitter() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let engine = running(&dir);
    engine
        .start_encoder_baseband_recording("enc")
        .expect("recording");
    assert!(engine.start_encoder_baseband_recording("enc").is_err());
    engine
        .encoder_audio("enc", 1, vec![0.25; 4_800])
        .expect("audio taken");
    std::thread::sleep(Duration::from_millis(150));
    let live = engine.snapshot();
    assert_eq!(live.node_streams[0].node, "enc");
    assert!(live.node_streams[0].baseband_recording.is_some());
    let done = engine
        .stop_encoder_baseband_recording("enc")
        .expect("stopped");
    assert!(done.samples > 0, "{done:?}");
    assert_eq!(done.error, None);
    assert!(engine.snapshot().node_streams.is_empty());
}

#[test]
fn a_take_the_encoder_cannot_attach_leaves_no_files() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let engine = running(&dir);
    let (gone, _) = mpsc::channel();
    engine
        .encoders()
        .running_mut("enc")
        .expect("running")
        .commands = gone;
    assert!(matches!(
        engine.start_encoder_baseband_recording("enc"),
        Err(EngineError::EncoderNotRunning(_))
    ));
    std::thread::sleep(Duration::from_millis(100));
    let left: Vec<_> = std::fs::read_dir(dir.path())
        .expect("recordings dir")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name())
        .filter(|name| name.to_string_lossy().contains("bb_enc"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn an_encoder_streams_its_baseband_to_the_network() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let engine = running(&dir);
    let receiver = std::net::UdpSocket::bind("127.0.0.1:0").expect("receiver");
    receiver
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("timeout");
    let settings = NetworkExportSettings {
        address: receiver.local_addr().expect("address").to_string(),
        transport: sdrmm_wire::NetworkTransport::Udp,
        format: sdrmm_wire::NetworkSampleFormat::Cf32Le,
    };
    engine
        .start_encoder_network_export("enc", "net".to_owned(), settings)
        .expect("exporting");
    let mut packet = [0u8; 2_048];
    assert!(receiver.recv(&mut packet).expect("a packet") > 0);
    let stopped = engine
        .stop_encoder_network_export("enc", "net")
        .expect("stopped");
    assert!(stopped.samples > 0);
}

#[test]
fn a_stopped_encoder_takes_nothing_more() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let engine = running(&dir);
    assert!(engine.runs_encoder("enc"));
    engine.retain_encoders(&HashSet::new());
    assert!(!engine.runs_encoder("enc"));
    assert!(matches!(
        engine.encoder_audio("enc", 1, vec![0.0; 960]),
        Err(EngineError::EncoderNotRunning(_))
    ));
}

#[test]
fn new_settings_retune_in_place_and_a_new_mode_starts_over() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let engine = running(&dir);
    engine
        .start_encoder_baseband_recording("enc")
        .expect("recording");
    let louder = EncoderSpec {
        audio: AudioProcessing {
            auto_notch: true,
            ..AudioProcessing::default()
        },
        ..spec("nfm")
    };
    engine.run_encoder("enc", &louder).expect("retuned");
    assert!(
        engine.snapshot().node_streams[0]
            .baseband_recording
            .is_some()
    );
    engine.run_encoder("enc", &spec("aprs")).expect("restarted");
    assert!(engine.snapshot().node_streams.is_empty());
}

fn fail_take(engine: &Engine, fault: &str) {
    let mut hub = engine.encoders();
    let running = hub.running_mut("enc").expect("running");
    let recording = running.recording.as_ref().expect("recording");
    recording.take.shared.fail(fault.to_owned());
}

fn ended(fault: &str) -> crate::EndedTake {
    crate::EndedTake {
        taken: Taken::EncoderBaseband("enc".to_owned()),
        fault: Some(fault.to_owned()),
    }
}

#[test]
fn an_encoder_that_halts_tells_how_its_take_ended() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let engine = running(&dir);
    engine
        .start_encoder_baseband_recording("enc")
        .expect("recording");
    fail_take(&engine, "cut by a new mode");
    engine.run_encoder("enc", &spec("aprs")).expect("restarted");
    assert_eq!(engine.take_ended(), [ended("cut by a new mode")]);

    engine
        .start_encoder_baseband_recording("enc")
        .expect("recording");
    fail_take(&engine, "cut by its node going");
    engine.retain_encoders(&HashSet::new());
    assert_eq!(engine.take_ended(), [ended("cut by its node going")]);

    engine.run_encoder("enc", &spec("nfm")).expect("encoder");
    engine.retain_encoders(&HashSet::new());
    assert!(
        engine.take_ended().is_empty(),
        "an encoder with no take told one"
    );
}

#[test]
fn an_encoder_that_halts_tells_how_its_export_ended() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let engine = running(&dir);
    let receiver = std::net::UdpSocket::bind("127.0.0.1:0").expect("receiver");
    let settings = NetworkExportSettings {
        address: receiver.local_addr().expect("address").to_string(),
        transport: sdrmm_wire::NetworkTransport::Udp,
        format: sdrmm_wire::NetworkSampleFormat::Cf32Le,
    };
    engine
        .start_encoder_network_export("enc", "net".to_owned(), settings)
        .expect("exporting");
    {
        let mut hub = engine.encoders();
        let running = hub.running_mut("enc").expect("running");
        let export = running.export.as_ref().expect("export");
        export.shared.fail("peer gone".to_owned());
    }

    engine.retain_encoders(&HashSet::new());
    assert_eq!(
        engine.take_ended(),
        [crate::EndedTake {
            taken: Taken::NetworkExport {
                node: "net".to_owned(),
            },
            fault: Some("peer gone".to_owned()),
        }]
    );
}

#[test]
fn a_message_the_encoder_refuses_shows_as_its_fault() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let engine = Engine::new(Some(dir.path().to_path_buf()));
    engine.run_encoder("enc", &spec("ft8")).expect("encoder");
    let told = engine.subscribe_encoder_faults();
    assert_eq!(engine.encoder_fault("enc"), None);
    let message = serde_json::json!({"text": "CQ K1ABC FN42"});
    for _ in 0..7 {
        engine.encoder_message("enc", &message).expect("queued");
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while engine.encoder_fault("enc").is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "the refusal went unsaid"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(told.has_changed().expect("the engine runs"));
}

#[test]
fn an_encoder_of_two_streams_refuses_a_take_and_an_export() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let engine = Engine::new(Some(dir.path().to_path_buf()));
    engine
        .run_encoder("enc", &spec("mimo_link"))
        .expect("encoder");
    let take = engine.start_encoder_baseband_recording("enc");
    assert!(
        matches!(&take, Err(EngineError::Recording(why)) if why == ONE_STREAM_ONLY),
        "{take:?}"
    );
    let settings = NetworkExportSettings {
        address: "127.0.0.1:9".to_owned(),
        transport: sdrmm_wire::NetworkTransport::Udp,
        format: sdrmm_wire::NetworkSampleFormat::Cf32Le,
    };
    let export = engine.start_encoder_network_export("enc", "net".to_owned(), settings);
    assert!(
        matches!(&export, Err(EngineError::NetworkExport(why)) if why == ONE_STREAM_ONLY),
        "{export:?}"
    );
    assert!(engine.snapshot().node_streams.is_empty());
}
