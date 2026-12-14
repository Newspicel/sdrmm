use num_complex::Complex;
use sdrmm_decoder::{Channel, ChannelCtx, ChannelOutputs, NativeChannel};
use sdrmm_decoder_test_support::settings;
use sdrmm_wire::ChannelParams;

use super::*;

fn decode(iq: &[Complex<f32>]) -> Vec<Js8Message> {
    decode_from(iq, None)
}

/// What a channel hears in `iq`, its first sample captured at `captured` when given.
fn decode_from(iq: &[Complex<f32>], captured: Option<std::time::SystemTime>) -> Vec<Js8Message> {
    let mut channel = Js8Channel::new(
        ChannelCtx::at(INPUT_RATE_HZ),
        settings(ChannelParams::new("js8", &WsjtParams::default()).expect("js8 settings")),
    )
    .unwrap();
    if let Some(time) = captured {
        channel.captured_at(time);
    }
    let mut out = ChannelOutputs::default();
    for block in iq.chunks(4_096) {
        channel.process(block, &mut out);
        channel.settle(&mut out);
    }
    out.events
        .iter()
        .filter_map(DecoderEvent::read::<Js8Message>)
        .collect()
}

#[test]
fn a_synthetic_heartbeat_decodes_to_its_station() {
    let payload = pack::heartbeat("KN4CRD", "EM73", false, 3);
    let heard = decode(&normal_slot(payload, 1_234.0));
    assert_eq!(heard.len(), 1, "{heard:?}");
    let message = &heard[0];
    assert_eq!(message.text, "KN4CRD: @HB HEARTBEAT EM73");
    assert_eq!(message.speed, "Normal");
    assert!((message.audio_hz - 1_234.0).abs() < 2.0);
    assert!(message.time_offset_s.abs() < 0.2);
}

const RATE: usize = 12_000;

fn fixture(bytes: &[u8], lead_s: usize) -> Vec<Complex<f32>> {
    let mut iq = vec![Complex::default(); lead_s * RATE];
    iq.extend(bytes.as_chunks::<8>().0.iter().map(|sample| {
        Complex::new(
            f32::from_le_bytes([sample[0], sample[1], sample[2], sample[3]]),
            f32::from_le_bytes([sample[4], sample[5], sample[6], sample[7]]),
        )
    }));
    iq.resize(iq.len() + 8 * RATE, Complex::default());
    iq
}

fn texts(messages: &[Js8Message]) -> Vec<&str> {
    let mut texts: Vec<&str> = messages
        .iter()
        .map(|message| message.text.as_str())
        .collect();
    texts.sort_unstable();
    texts
}

fn well_formed(messages: &[Js8Message], speed: &str) {
    for message in messages {
        assert_eq!(message.frame.len(), 12, "{message:?}");
        assert!(
            message
                .frame
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'+'),
            "{message:?}"
        );
        assert_eq!(message.speed, speed);
        assert!(message.time_offset_s.abs() < 2.0, "{message:?}");
    }
}

/// `JS8Call`'s `A_2_5.wav`: its CLI reads five frames at depth 2.
#[test]
fn a_recorded_normal_slot_reads_heartbeat_replies() {
    let heard = decode(&fixture(
        include_bytes!("../../../../../fixtures/js8_normal_heartbeats_12k.sigmf-data"),
        0,
    ));
    well_formed(&heard, "Normal");
    assert_eq!(
        texts(&heard),
        [
            "K0OG: KN4CRD SNR +02",
            "KD8SKZ: KN4CRD HEARTBEAT SNR -14",
            "KG9B: KN4CRD HEARTBEAT SNR -14",
            "KN4ZXG: @HB HEARTBEAT FM16",
            "VA3QR: KN4CRD HEARTBEAT SNR -17",
        ]
    );
    let heartbeat = heard
        .iter()
        .find(|message| message.frame_type == "Heartbeat")
        .expect("a heartbeat");
    assert_eq!(heartbeat.callsign.as_deref(), Some("KN4ZXG"));
    assert_eq!(heartbeat.grid.as_deref(), Some("FM16"));
}

/// `JS8Call`'s `A_2_6.wav`: its CLI reads six frames at depth 2; this reads one more, every
/// reply addressed to the same station.
#[test]
fn a_recorded_normal_slot_reads_a_data_frame() {
    let heard = decode(&fixture(
        include_bytes!("../../../../../fixtures/js8_normal_data_12k.sigmf-data"),
        0,
    ));
    well_formed(&heard, "Normal");
    assert_eq!(
        texts(&heard),
        [
            "K3CHB: AC9BA HEARTBEAT SNR -03",
            "KB1CTC: AC9BA HEARTBEAT SNR -17",
            "KE2KQ: AC9BA HEARTBEAT SNR -06",
            "KX4XT: AC9BA HEARTBEAT SNR -04",
            "N0PHT: AC9BA HEARTBEAT SNR -11",
            "N3RTB: AC9BA HEARTBEAT SNR -13",
            "u3ipItc4eML+",
        ]
    );
    let data = heard
        .iter()
        .find(|message| message.frame_type == "Data")
        .expect("a data frame");
    assert_eq!(data.text, data.frame);
}

/// `JS8Call`'s `A_2_9.wav`: its CLI reads nine frames at depth 2; this reads ten, every one a
/// heartbeat reply to K0EIA.
#[test]
fn a_busy_recorded_normal_slot_reads_every_reply() {
    let heard = decode(&fixture(
        include_bytes!("../../../../../fixtures/js8_normal_busy_12k.sigmf-data"),
        0,
    ));
    well_formed(&heard, "Normal");
    assert_eq!(
        texts(&heard),
        [
            "AC9BA: K0EIA HEARTBEAT SNR -11",
            "K4BYN: K0EIA HEARTBEAT SNR +05",
            "K8KDS: K0EIA HEARTBEAT SNR -11",
            "KB1CTC: K0EIA HEARTBEAT SNR +06",
            "KE2KQ: K0EIA HEARTBEAT SNR +03",
            "KG9PL: K0EIA HEARTBEAT SNR -01",
            "KX4XT: K0EIA HEARTBEAT SNR -10",
            "N5RML: K0EIA HEARTBEAT SNR -13",
            "W9DRR: K0EIA HEARTBEAT SNR -05",
            "WP4OH: K0EIA HEARTBEAT SNR -03",
        ]
    );
}

/// `JS8Call`'s `E_2_1.wav`, one Slow data frame. Slow windows are searched every other hop, so
/// the recording is fed after four seconds of silence, as audio before it would sit in a stream.
#[test]
fn a_recorded_slow_period_reads_its_frame_on_the_utc_grid() {
    let iq = fixture(
        include_bytes!("../../../../../fixtures/js8_slow_12k.sigmf-data"),
        4,
    );
    let period: jiff::Timestamp = "2026-11-07T15:00:00Z".parse().unwrap();
    let captured = std::time::SystemTime::try_from(period).expect("in range")
        - std::time::Duration::from_secs(4);
    let heard = decode_from(&iq, Some(captured));
    well_formed(&heard, "Slow");
    assert_eq!(texts(&heard), ["TrMcT8++++++"]);
    assert_eq!(heard[0].slot.as_deref(), Some("2026-11-07T15:00:00Z"));
}

/// `seconds` of unit white noise holding each `(speed, payload, audio_hz, start_s, snr_db)`
/// frame, its SNR in 2500 Hz as `JS8Call` reports it.
fn stream(seconds: usize, frames: &[(Speed, u128, f64, f64, f32)]) -> Vec<Complex<f32>> {
    let mut audio = super::super::fixture::white(seconds * RATE, 1.0, 0x0758);
    let noise_in_band = 2_500.0 / (RATE as f32 / 2.0);
    for &(speed, payload, audio_hz, start_s, snr_db) in frames {
        let amplitude = (2.0 * noise_in_band * 10f32.powf(snr_db / 10.0)).sqrt();
        let wave = super::super::ftx::waveform(speed.protocol(), payload, audio_hz);
        let begin = (start_s * RATE as f64) as usize;
        for (target, sample) in audio[begin..].iter_mut().zip(wave) {
            *target += amplitude * sample;
        }
    }
    audio
        .into_iter()
        .map(|value| Complex::new(value, 0.0))
        .collect()
}

#[test]
fn fast_and_turbo_frames_decode_through_noise_between_bins() {
    let payload = pack::heartbeat("KN4CRD", "EM73", false, 3);
    for (speed, snr_db) in [(Speed::Fast, -14.0), (Speed::Turbo, -12.0)] {
        let heard = decode(&stream(24, &[(speed, payload, 1_517.3, 12.3, snr_db)]));
        assert_eq!(heard.len(), 1, "{}: {heard:?}", speed.label());
        let message = &heard[0];
        assert_eq!(message.text, "KN4CRD: @HB HEARTBEAT EM73");
        assert_eq!(message.speed, speed.label());
        assert!((message.audio_hz - 1_517.3).abs() < 1.0, "{message:?}");
        assert!((message.snr_db - snr_db).abs() < 4.0, "{message:?}");
    }
}

/// One frame of each speed on its own audio, each on its period's UTC start delay.
#[test]
fn every_speed_decodes_together_on_its_utc_grid() {
    let calls = ["K1ABC", "W2DEF", "N3GHI", "AA4JK"];
    let frames = [
        (Speed::Normal, 700.0, 15.5),
        (Speed::Fast, 1_200.0, 20.2),
        (Speed::Turbo, 1_700.0, 24.1),
        (Speed::Slow, 2_300.0, 30.5),
    ];
    let sent: Vec<(Speed, u128, f64, f64, f32)> = frames
        .iter()
        .zip(calls)
        .map(|(&(speed, audio_hz, start_s), call)| {
            let payload = pack::heartbeat(call, "FN42", false, 3);
            (speed, payload, audio_hz, start_s, -8.0)
        })
        .collect();
    let start: jiff::Timestamp = "2026-11-07T15:00:00Z".parse().unwrap();
    let captured = std::time::SystemTime::try_from(start).expect("in range");
    let heard = decode_from(&stream(66, &sent), Some(captured));
    assert_eq!(heard.len(), frames.len(), "{heard:?}");
    for ((speed, _, start_s), call) in frames.iter().zip(calls) {
        let message = heard
            .iter()
            .find(|message| message.speed == speed.label())
            .unwrap_or_else(|| panic!("no {} frame in {heard:?}", speed.label()));
        assert_eq!(message.callsign.as_deref(), Some(call));
        assert!(message.time_offset_s.abs() < 0.1, "{message:?}");
        let period_s = (start_s - speed.start_delay_s()).round() as i64;
        let slot = start
            .checked_add(jiff::SignedDuration::from_secs(period_s))
            .expect("in range");
        assert_eq!(message.slot.as_deref(), Some(slot.to_string().as_str()));
    }
}

/// Frames sent before a fresh stream's first window reaches its newest part: a Fast frame from
/// the very first sample and Turbo frames on their start delays.
#[test]
fn fast_and_turbo_frames_from_the_start_of_a_stream_decode() {
    let calls = ["K1ABC", "W2DEF", "N3GHI"];
    let frames = [
        (Speed::Fast, 900.0, 0.0),
        (Speed::Turbo, 1_500.0, 0.1),
        (Speed::Turbo, 2_100.0, 6.1),
    ];
    let sent: Vec<(Speed, u128, f64, f64, f32)> = frames
        .iter()
        .zip(calls)
        .map(|(&(speed, audio_hz, start_s), call)| {
            let payload = pack::heartbeat(call, "FN42", false, 3);
            (speed, payload, audio_hz, start_s, -8.0)
        })
        .collect();
    let start: jiff::Timestamp = "2026-11-07T15:00:00Z".parse().unwrap();
    let captured = std::time::SystemTime::try_from(start).expect("in range");
    let heard = decode_from(&stream(16, &sent), Some(captured));
    assert_eq!(heard.len(), frames.len(), "{heard:?}");
    for ((speed, _, start_s), call) in frames.iter().zip(calls) {
        let message = heard
            .iter()
            .find(|message| message.callsign.as_deref() == Some(call))
            .unwrap_or_else(|| panic!("no {call} in {heard:?}"));
        assert_eq!(message.speed, speed.label());
        let late_s = (start_s - speed.start_delay_s()) % speed.period_s();
        assert!(
            (f64::from(message.time_offset_s) - late_s).abs() < 0.1,
            "{message:?}"
        );
    }
}

/// Earlier parts are searched only where no window before looked, so a running stream costs
/// one search per speed and window.
#[test]
fn only_a_fresh_or_broken_stream_searches_earlier_parts() {
    let len = code::NORMAL.slot_samples;
    let hop = HOP_SAMPLES as usize;
    for speed in Speed::IN_WINDOW {
        let newest = len - speed.protocol().slot_samples;
        let running = newest + latest_start(speed) - hop;
        assert_eq!(search_offsets(speed, len, Some(running as u64)), [newest]);
    }
    assert_eq!(search_offsets(Speed::Normal, len, None), [0]);
    assert_eq!(
        search_offsets(Speed::Fast, len, None),
        [0, RATE, 3 * RATE, 5 * RATE]
    );
    assert_eq!(
        search_offsets(Speed::Turbo, len, None),
        [0, RATE, 3 * RATE, 5 * RATE, 7 * RATE, 9 * RATE]
    );
}
