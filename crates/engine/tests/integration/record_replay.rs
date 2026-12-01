#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use crate::common::{assert_tone_dominates, settle_then_collect_second};
use sdrmm_channels::{InmarsatAeroParams, NfmParams};
use sdrmm_device::DeviceRegistry;
use sdrmm_device_recording::{LOOP_SETTING, RecordingDriver};
use sdrmm_device_virtual::{NFM_CARRIER_OFFSET_HZ, VirtualDriver};
use sdrmm_engine::{Engine, FinalizedRecording};
use sdrmm_recorder::{BYTES_PER_SAMPLE, SigmfReader, SigmfWriter};
use sdrmm_wire::{
    ChannelParams, ChannelSettings, DeviceSettings, ExtraValue, GainKind, GainValue,
    PlaybackAction, PlaybackRequest,
};
use tempfile::TempDir;

const TEST_RATE: f64 = 2_400_000.0;
const RECORD_SAMPLES: u64 = (2.0 * TEST_RATE) as u64;

fn recording_engine(dir: &Path) -> Arc<Engine> {
    let mut registry = DeviceRegistry::new();
    registry.register(10, Box::new(VirtualDriver::new()));
    registry.register(10, Box::new(RecordingDriver::new(Some(dir.to_path_buf()))));
    Engine::with_registry(registry, Some(dir.to_path_buf()))
}

async fn record_siggen(engine: &Engine, rate: f64, min_samples: u64) -> FinalizedRecording {
    let ds = engine.create_device_set("virtual:band").unwrap();
    engine
        .patch_device(
            ds,
            DeviceSettings {
                sample_rate: Some(rate),
                ..Default::default()
            },
        )
        .unwrap();
    engine.start_recording(ds, 0, None).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let snap = engine.snapshot();
        let recording = snap.device_sets[0].recording.clone();
        if recording.as_ref().is_some_and(|r| r.samples >= min_samples) {
            break;
        }
        assert!(
            recording.as_ref().is_none_or(|r| r.error.is_none()),
            "recording failed at {recording:?}"
        );
        assert!(
            Instant::now() < deadline,
            "recording stalled at {recording:?}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let finalized = engine.stop_recording(ds).unwrap();
    engine.remove_device_set(ds).unwrap();
    assert_eq!(finalized.error, None);
    finalized
}

#[tokio::test]
async fn recorded_siggen_replays_and_demodulates() {
    let dir = TempDir::new().unwrap();
    let engine = recording_engine(dir.path());
    let finalized = record_siggen(&engine, TEST_RATE, RECORD_SAMPLES).await;

    assert!(finalized.samples >= RECORD_SAMPLES);
    assert_eq!(finalized.bytes, finalized.samples * BYTES_PER_SAMPLE);
    let reader = SigmfReader::open(&finalized.stem).unwrap();
    assert_eq!(reader.meta().global.sample_rate, Some(TEST_RATE));
    assert_eq!(reader.total_samples(), finalized.samples);

    let playback_id = format!(
        "recording:{}",
        finalized.stem.file_name().unwrap().display()
    );
    assert!(
        engine.probe_devices().iter().any(|d| d.id() == playback_id),
        "finalized recording must probe as a playback device"
    );
    let ds = engine.create_device_set(&playback_id).unwrap();
    let ch = engine
        .add_channel(
            ds,
            0,
            ChannelSettings {
                frequency_hz: 100_000_000.0 + NFM_CARRIER_OFFSET_HZ,
                squelch: sdrmm_wire::Squelch::Off,
                params: ChannelParams::new("nfm", &NfmParams::default()).expect("nfm settings"),
                blanker: Default::default(),
                if_filter: Default::default(),
            },
        )
        .unwrap();
    let mut rx = engine.subscribe_audio(ds, ch).unwrap();
    assert_tone_dominates(&settle_then_collect_second(&mut rx).await);
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn a_recording_takes_back_the_settings_a_receiver_left_on_the_node() {
    let dir = TempDir::new().unwrap();
    let engine = recording_engine(dir.path());
    let finalized = record_siggen(&engine, TEST_RATE, TEST_RATE as u64 / 4).await;

    let ds = engine
        .create_device_set(&format!(
            "recording:{}",
            finalized.stem.file_name().unwrap().display()
        ))
        .unwrap();
    let left_by_a_receiver = DeviceSettings {
        center_hz: Some(100_000_000.0),
        sample_rate: Some(2_048_000.0),
        gains: vec![GainValue::new(GainKind::Tuner, 30.0)],
        bias_tee: Some(true),
        ..DeviceSettings::default()
    };

    engine
        .patch_device(ds, left_by_a_receiver.clone())
        .expect_err("a patch naming a bias tee this source has no such thing as must be refused");

    let capabilities = engine.capabilities(ds).expect("the recording is open");
    engine
        .patch_device(ds, left_by_a_receiver.supported_by(&capabilities))
        .expect("what the recording cannot take is dropped, not refused");

    let set = &engine.snapshot().device_sets[0];
    assert_eq!(set.settings.center_hz, Some(100_000_000.0));
    assert_eq!(set.settings.sample_rate, Some(TEST_RATE));
    assert!(set.settings.gains.is_empty());
    assert_eq!(
        set.settings.bias_tee, None,
        "the receiver's bias tee followed the node onto the recording"
    );
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn playback_streams_spectrum_frames() {
    let dir = TempDir::new().unwrap();
    let engine = recording_engine(dir.path());
    let finalized = record_siggen(&engine, TEST_RATE, TEST_RATE as u64 / 4).await;

    let ds = engine
        .create_device_set(&format!(
            "recording:{}",
            finalized.stem.file_name().unwrap().display()
        ))
        .unwrap();
    let mut rx = engine.subscribe_spectrum(ds, 0).unwrap();
    let snap = tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .expect("spectrum within timeout")
        .expect("snapshot");
    assert_eq!(snap.center_hz, 100_000_000.0);
    assert_eq!(snap.span_hz, TEST_RATE as f32);

    let mut sorted = snap.db.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let median = sorted[sorted.len() / 2];
    let peak = *sorted.last().unwrap();
    assert!(
        peak - median > 20.0,
        "recorded tones must be visible in the playback spectrum (peak {peak}, median {median})"
    );
    engine.remove_device_set(ds).unwrap();
}

const AERO_RATE: f64 = 48_000.0;
const AERO_HZ: f64 = 1_545_000_000.0;

/// An Aero P channel frame is handed out once the frame after it arrives. This recording ends
/// on its one frame, so only the end of the recording can hand it out.
#[tokio::test]
async fn a_recording_that_plays_out_hands_out_what_its_decoder_held_back() {
    let dir = TempDir::new().unwrap();
    let engine = recording_engine(dir.path());
    let iq: Vec<num_complex::Complex<f32>> =
        include_bytes!("../../../../fixtures/inmarsat_aero_offair_48k.sigmf-data")
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&[i0, i1, q0, q1]| {
                num_complex::Complex::new(
                    f32::from(i16::from_le_bytes([i0, i1])) / 32_768.0,
                    f32::from(i16::from_le_bytes([q0, q1])) / 32_768.0,
                )
            })
            .collect();
    let mut writer = SigmfWriter::create(
        &dir.path().join("aero"),
        AERO_RATE,
        AERO_HZ,
        "ends on a frame",
    )
    .unwrap();
    writer.write_block(&iq).unwrap();
    writer.finalize().unwrap();

    let ds = engine.create_device_set("recording:aero").unwrap();
    engine
        .patch_device(
            ds,
            DeviceSettings {
                extra: vec![ExtraValue {
                    name: LOOP_SETTING.to_string(),
                    value: serde_json::Value::Bool(false),
                }],
                ..DeviceSettings::default()
            },
        )
        .unwrap();
    let mut decoded = engine.subscribe_decoded();
    let ch = engine
        .add_channel(
            ds,
            0,
            ChannelSettings {
                frequency_hz: AERO_HZ,
                squelch: sdrmm_wire::Squelch::Off,
                params: ChannelParams::new("inmarsat_aero", &InmarsatAeroParams::default())
                    .expect("aero settings"),
                blanker: Default::default(),
                if_filter: Default::default(),
            },
        )
        .unwrap();
    engine
        .control_playback(
            ds,
            &PlaybackRequest {
                action: PlaybackAction::Seek,
                position_samples: Some(0),
            },
        )
        .unwrap();
    let heard = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match decoded.recv().await {
                Ok(record) if record.device_set == ds && record.channel == ch => return,
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    panic!("decoded stream closed")
                }
            }
        }
    })
    .await;
    engine.remove_device_set(ds).unwrap();
    heard.expect("the frame the recording ends on");
}
