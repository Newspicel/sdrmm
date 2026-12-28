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
use sdrmm_engine::{Engine, FinalizedRecording, PcmBlock, PcmPayload};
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

const SPLIT_RATE: f64 = 240_000.0;
const FIRST_HZ: f64 = 100_000_000.0;
const SECOND_HZ: f64 = 101_000_000.0;
const CARRIER_HZ: f64 = 50_000.0;

/// A silent second at the first centre, then a second of AM tone above the second one.
fn write_retuned(stem: &Path) {
    let mut writer = SigmfWriter::create(stem, SPLIT_RATE, FIRST_HZ, "retunes to a tone").unwrap();
    let len = SPLIT_RATE as usize;
    writer
        .write_block(&vec![num_complex::Complex::new(0.0, 0.0); len])
        .unwrap();
    writer.add_capture(SECOND_HZ);
    let tone: Vec<num_complex::Complex<f32>> = (0..len)
        .map(|at| {
            let t = at as f64 / SPLIT_RATE;
            let level = 0.3 * (1.0 + 0.8 * (std::f64::consts::TAU * 1_000.0 * t).sin());
            let phase = std::f64::consts::TAU * CARRIER_HZ * t;
            num_complex::Complex::from_polar(
                level as f32,
                phase.rem_euclid(std::f64::consts::TAU) as f32,
            )
        })
        .collect();
    writer.write_block(&tone).unwrap();
    writer.finalize().unwrap();
}

async fn loudest(rx: &mut tokio::sync::broadcast::Receiver<PcmBlock>, span: Duration) -> f32 {
    let deadline = tokio::time::Instant::now() + span;
    let mut loudest = 0.0f32;
    while let Ok(heard) = tokio::time::timeout_at(deadline, rx.recv()).await {
        if let Ok(PcmBlock {
            payload: PcmPayload::Samples(samples),
            ..
        }) = heard
        {
            loudest = samples
                .iter()
                .fold(loudest, |held, sample| held.max(sample.abs()));
        }
    }
    loudest
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recording_that_retuned_plays_each_part_at_its_own_centre() {
    let dir = TempDir::new().unwrap();
    let engine = recording_engine(dir.path());
    write_retuned(&dir.path().join("retuned"));
    let ds = engine.create_device_set("recording:retuned").unwrap();
    let before = engine.snapshot().device_sets[0].settings.clone();
    let listen = |frequency_hz: f64| {
        let ch = engine
            .add_channel(
                ds,
                0,
                ChannelSettings {
                    frequency_hz,
                    squelch: sdrmm_wire::Squelch::Off,
                    params: ChannelParams::new("am", &sdrmm_channels::AmParams::default())
                        .expect("am settings"),
                    blanker: Default::default(),
                    if_filter: Default::default(),
                },
            )
            .unwrap();
        engine.subscribe_pcm(ds, ch).unwrap()
    };
    let mut on_the_tone = listen(SECOND_HZ + CARRIER_HZ);
    let mut on_the_dial = listen(FIRST_HZ + CARRIER_HZ);
    let mut spectrum = engine.subscribe_spectrum(ds, 0).unwrap();
    let mut centers = std::collections::BTreeSet::new();
    let mut heard = Vec::new();
    let mut known = None;
    let mut missing = std::collections::HashSet::new();
    let span = Duration::from_secs(5);
    let watching = async {
        let deadline = tokio::time::Instant::now() + span;
        while let Ok(frame) = tokio::time::timeout_at(deadline, spectrum.recv()).await {
            if let Ok(frame) = frame {
                centers.insert(frame.center_hz as i64);
            }
            engine.hotplug_tick_for_test(&mut known, &mut missing);
            let set = engine.snapshot().device_sets.remove(0);
            assert_eq!(set.settings, before, "playback rewrote the tuning");
            heard.push(set.heard_center_hz(0));
        }
    };
    let (tone, dial, ()) = tokio::join!(
        loudest(&mut on_the_tone, span),
        loudest(&mut on_the_dial, span),
        watching
    );
    assert!(tone > 0.05, "the tone at its recorded frequency: {tone}");
    assert!(dial < 1e-3, "the tone under the first centre: {dial}");
    assert_eq!(
        centers.into_iter().collect::<Vec<_>>(),
        [FIRST_HZ as i64, SECOND_HZ as i64]
    );
    for center_hz in [FIRST_HZ, SECOND_HZ] {
        assert!(
            heard.contains(&Some(center_hz)),
            "{center_hz} was never told"
        );
    }
    engine.remove_device_set(ds).unwrap();
}
