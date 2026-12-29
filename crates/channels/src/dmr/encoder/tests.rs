use std::f32::consts::TAU;

use sdrmm_decoder::encoder::{Encoder, Modulator, NativeModulator, TxPayload, burst};
use sdrmm_decoder_test_support::{dominant_tone, frames::decode, rms, settings};
use sdrmm_wire::{ChannelParams, DvFrame, DvFrameKind, VoiceKey};
use serde_json::json;

use super::{
    data::{DmrDataModulator, DmrDataSettings},
    voice::{DmrEncoderSettings, DmrModulator, DmrPrivacy},
    *,
};
use crate::dmr::{DmrChannel, DmrParams, INPUT_RATE_HZ};
use sdrmm_decoder::{AUDIO_RATE, Channel, ChannelCtx, ChannelOutputs, NativeChannel};

const ME: u32 = 2_621_001;
const ARC4: &str = "3c9107e25a";
const AES_128: &str = "3c9107e25a3c9107e25a3c9107e25a00";
const AES_256: &str = "0000000189bfc7516484c74a89e612fffd9ca2db290e725ba437cf9ee85a8fa8";

fn station(mode: DmrMode, slot: DmrTxSlot) -> Station {
    Station {
        mode,
        slot,
        color_code: 7,
        my_id: ME,
    }
}

fn simplex() -> DmrEncoderSettings {
    DmrEncoderSettings {
        station: station(DmrMode::Simplex, DmrTxSlot::One),
        to: 505,
        ..DmrEncoderSettings::default()
    }
}

/// A voice around 150 Hz whose second harmonic stands out, three syllables a second. A steady one
/// the vocoder takes for background noise.
fn speech(seconds: f32) -> Vec<f32> {
    let rate = AUDIO_RATE as f32;
    let mut turn = 0.0;
    (0..(seconds * rate) as usize)
        .map(|i| {
            let t = i as f32 / rate;
            turn = (turn + (150.0 + 3.0 * (TAU * 2.0 * t).sin()) / rate) % 1.0;
            let syllable = 0.5 - 0.5 * (TAU * 3.0 * t).cos();
            let hum: f32 = (1..=8).map(|k| 0.06 * (TAU * turn * k as f32).sin()).sum();
            syllable * (hum + 0.3 * (TAU * turn * 2.0).sin())
        })
        .collect()
}

/// Feeds `pcm` the way the encoder thread does, never ahead of real time by more than its lead.
fn live(tx: &mut DmrModulator, pcm: &[f32]) -> Vec<Sample> {
    const LEAD: usize = 2_880;
    const BLOCK: usize = 960;
    let mut iq = Vec::new();
    let mut block = vec![Sample::default(); BLOCK];
    tx.submit(TxPayload::Audio(pcm[..LEAD].to_vec()))
        .expect("the lead");
    for chunk in pcm[LEAD..].chunks(BLOCK) {
        assert_eq!(tx.generate(&mut block), BLOCK, "the call broke off");
        iq.extend_from_slice(&block);
        tx.submit(TxPayload::Audio(chunk.to_vec())).expect("speech");
    }
    iq.extend(burst(tx));
    iq
}

fn receiver(keys: Vec<VoiceKey>) -> DmrChannel {
    let params = DmrParams {
        keys,
        ..DmrParams::default()
    };
    let params = ChannelParams::new("dmr", &params).expect("dmr settings");
    DmrChannel::new(ChannelCtx::at(INPUT_RATE_HZ), settings(params)).expect("dmr channel")
}

struct Heard {
    frames: Vec<DvFrame>,
    audio: Vec<f32>,
}

fn hear(keys: Vec<VoiceKey>, iq: &[Sample]) -> Heard {
    let mut padded = iq.to_vec();
    padded.resize(iq.len() + 4_800, Sample::default());
    let frames = decode(&mut receiver(keys.clone()), &padded);
    let mut rx = receiver(keys);
    let mut audio = Vec::new();
    for block in padded.chunks(960) {
        let mut out = ChannelOutputs::default();
        rx.process(block, &mut out);
        audio.extend_from_slice(&out.audio_pcm);
    }
    Heard { frames, audio }
}

fn said(settings: &DmrEncoderSettings, keys: Vec<VoiceKey>) -> Heard {
    let mut tx = DmrModulator::new(settings).expect("opens");
    hear(keys, &live(&mut tx, &speech(2.0)))
}

fn assert_heard(audio: &[f32]) {
    let middle = &audio[audio.len() / 4..audio.len() * 3 / 4];
    let (frequency, _) = dominant_tone(middle, f64::from(AUDIO_RATE));
    assert!((frequency - 300.0).abs() < 15.0, "heard {frequency} Hz");
    let level = rms(middle);
    assert!((0.09..0.36).contains(&level), "heard at rms {level}");
}

fn count(heard: &Heard, kind: DvFrameKind) -> usize {
    heard.frames.iter().filter(|f| f.kind == kind).count()
}

#[test]
fn a_simplex_call_is_heard_from_its_header_to_its_terminator() {
    let heard = said(&simplex(), Vec::new());
    assert_eq!(count(&heard, DvFrameKind::Header), 2);
    assert_eq!(count(&heard, DvFrameKind::Terminator), 1);
    for frame in &heard.frames {
        assert_eq!(frame.color_code, Some(7));
        assert_eq!(frame.source, Some(ME));
        assert_eq!(frame.destination, Some(505));
        assert_eq!(frame.group_call, Some(true));
        assert_eq!(frame.errors_corrected, 0);
        assert_eq!(frame.slot, None);
    }
    assert_heard(&heard.audio);
}

#[test]
fn dual_slot_and_repeater_calls_arrive_on_their_slot() {
    for mode in [DmrMode::DualSlot, DmrMode::Repeater] {
        for (slot, number) in [(DmrTxSlot::One, 1), (DmrTxSlot::Two, 2)] {
            let settings = DmrEncoderSettings {
                station: station(mode, slot),
                ..simplex()
            };
            let heard = said(&settings, Vec::new());
            let ends = heard
                .frames
                .iter()
                .filter(|f| f.kind == DvFrameKind::Terminator && f.slot == Some(number));
            assert_eq!(ends.count(), 1, "{mode:?} {slot:?}");
            assert_heard(&heard.audio);
        }
    }
}

#[test]
fn a_repeater_announces_the_call_and_never_drops_its_carrier() {
    let settings = DmrEncoderSettings {
        station: station(DmrMode::Repeater, DmrTxSlot::Two),
        ..simplex()
    };
    let mut tx = DmrModulator::new(&settings).expect("opens");
    let iq = live(&mut tx, &speech(1.0));
    let ramp = 100;
    assert!(iq[0].norm() < 0.01 && iq[iq.len() - 1].norm() < 0.01);
    assert!(
        iq[ramp..iq.len() - ramp]
            .iter()
            .all(|s| (s.norm() - 1.0).abs() < 1e-3)
    );
    let heard = hear(Vec::new(), &iq);
    let active = heard
        .frames
        .iter()
        .flat_map(|frame| &frame.slot_activity)
        .collect::<Vec<_>>();
    assert!(!active.is_empty(), "no activity was announced");
    assert!(
        active
            .iter()
            .all(|slot| slot.slot == 2 && slot.activity == "group voice")
    );
}

#[test]
fn private_and_all_calls_carry_their_address() {
    for (call, group, to) in [
        (DmrCallType::Private, false, 505),
        (DmrCallType::All, true, MAX_ADDRESS),
    ] {
        let heard = said(&DmrEncoderSettings { call, ..simplex() }, Vec::new());
        assert_eq!(heard.frames[0].group_call, Some(group));
        assert_eq!(heard.frames[0].destination, Some(to));
    }
}

#[test]
fn an_alias_is_read_whole() {
    for alias in ["DL1ABC", "Leitstelle Nord, Kanal 4", "Jürgen Köln"] {
        let settings = DmrEncoderSettings {
            alias: alias.to_owned(),
            ..simplex()
        };
        let heard = said(&settings, Vec::new());
        assert!(
            heard
                .frames
                .iter()
                .any(|frame| frame.talker_alias.as_deref() == Some(alias)),
            "{alias} was never read"
        );
    }
}

#[test]
fn every_cipher_is_undone_with_its_key_only() {
    for (key, name) in [(ARC4, "ARC4"), (AES_128, "AES-128"), (AES_256, "AES-256")] {
        let settings = DmrEncoderSettings {
            privacy: DmrPrivacy::Enhanced,
            key_id: 4,
            key: key.to_owned(),
            ..simplex()
        };
        let held = vec![VoiceKey {
            key_id: 4,
            key: key.to_owned(),
        }];
        let heard = said(&settings, held);
        assert!(
            heard
                .frames
                .iter()
                .any(|frame| frame.cipher.as_deref() == Some(name))
        );
        assert_heard(&heard.audio);
        assert_eq!(rms(&said(&settings, Vec::new()).audio), 0.0, "{name}");
    }
}

#[test]
fn basic_privacy_sends_under_its_key() {
    let settings = DmrEncoderSettings {
        privacy: DmrPrivacy::Basic,
        key: "2503".to_owned(),
        ..simplex()
    };
    let heard = said(&settings, Vec::new());
    assert!(
        heard
            .frames
            .iter()
            .any(|frame| frame.cipher.as_deref() == Some("Basic Privacy 2503"))
    );
}

#[test]
fn two_keyed_calls_never_share_a_message_indicator() {
    let settings = DmrEncoderSettings {
        privacy: DmrPrivacy::Enhanced,
        key: ARC4.to_owned(),
        ..simplex()
    };
    let mut tx = DmrModulator::new(&settings).expect("opens");
    let mut iq = live(&mut tx, &speech(0.2));
    iq.extend(live(&mut tx, &speech(0.2)));
    let heard = hear(Vec::new(), &iq);
    let seen: Vec<_> = heard
        .frames
        .iter()
        .filter_map(|frame| frame.message_indicator.clone())
        .collect();
    assert_eq!(seen.len(), 2);
    assert_ne!(seen[0], seen[1]);
}

#[test]
fn a_speaker_back_before_the_terminator_goes_on_in_the_same_call() {
    let mut tx = DmrModulator::new(&simplex()).expect("opens");
    tx.submit(TxPayload::Audio(speech(0.1))).expect("speech");
    let mut iq = vec![Sample::default(); 10_000];
    assert_eq!(tx.generate(&mut iq), iq.len());
    tx.submit(TxPayload::Audio(speech(0.5))).expect("more");
    iq.extend(burst(&mut tx));
    let heard = hear(Vec::new(), &iq);
    assert_eq!(count(&heard, DvFrameKind::Terminator), 1);
}

#[test]
fn a_station_that_may_not_send_stays_off_the_air() {
    let key = |privacy, key: &str| DmrEncoderSettings {
        privacy,
        key: key.to_owned(),
        ..simplex()
    };
    let refused = [
        DmrEncoderSettings::default(),
        DmrEncoderSettings { to: 0, ..simplex() },
        key(DmrPrivacy::Basic, "12"),
        key(DmrPrivacy::Basic, "+123"),
        key(DmrPrivacy::Enhanced, "1234"),
        DmrEncoderSettings {
            alias: "ü".repeat(20),
            ..simplex()
        },
    ];
    for settings in refused {
        let mut tx = DmrModulator::new(&settings).expect("opens");
        assert!(
            tx.submit(TxPayload::Audio(speech(0.1))).is_err(),
            "{settings:?}"
        );
        assert!(burst(&mut tx).is_empty());
    }
}

fn message(station: Station, message: &serde_json::Value) -> Vec<DvFrame> {
    let payload = dmr_data_encoder().compose(message).expect("composes");
    let mut tx = DmrDataModulator::new(&DmrDataSettings { station }).expect("opens");
    tx.submit(payload).expect("takes the message");
    hear(Vec::new(), &burst(&mut tx)).frames
}

#[test]
fn a_text_arrives_whole_in_both_formats_and_every_mode() {
    for mode in [DmrMode::Simplex, DmrMode::DualSlot, DmrMode::Repeater] {
        for format in ["motorola", "standard"] {
            for (call, group) in [("group", true), ("private", false)] {
                let frames = message(
                    station(mode, DmrTxSlot::Two),
                    &json!({"kind": "text", "call": call, "to": 91, "format": format,
                            "text": "Tor 3 öffnen, bitte"}),
                );
                let text = frames
                    .iter()
                    .find(|frame| frame.opcode.as_deref() == Some("text message"))
                    .expect("a text message");
                let read = text.text.as_deref().expect("text");
                assert_eq!(
                    read.trim_start(),
                    "Tor 3 öffnen, bitte",
                    "{mode:?} {format}"
                );
                assert_eq!(text.group_call, Some(group));
                assert_eq!((text.source, text.destination), (Some(ME), Some(91)));
            }
        }
    }
}

#[test]
fn call_alert_and_radio_check_name_both_radios() {
    for (kind, name) in [("call_alert", "call alert"), ("radio_check", "radio check")] {
        let frames = message(
            station(DmrMode::Simplex, DmrTxSlot::One),
            &json!({"kind": kind, "to": 2_621_002}),
        );
        let preambles = frames
            .iter()
            .filter(|frame| frame.opcode.as_deref() == Some("preamble"));
        assert_eq!(preambles.count(), 8);
        let request = frames.last().expect("a request");
        assert_eq!(request.opcode.as_deref(), Some(name));
        assert_eq!(request.crc_verified, Some(true));
        assert_eq!(request.source, Some(ME));
        assert_eq!(request.destination, Some(2_621_002));
    }
}

#[test]
fn a_message_that_cannot_be_sent_is_refused() {
    let encoder = dmr_data_encoder();
    for message in [
        json!({"kind": "text", "text": " "}),
        json!({"kind": "text", "text": "x".repeat(141)}),
        json!({"kind": "text", "text": "x", "to": 0}),
        json!({"kind": "stun", "to": 1}),
    ] {
        assert!(encoder.compose(&message).is_err(), "{message}");
    }
    let mut tx = DmrDataModulator::new(&DmrDataSettings::default()).expect("opens");
    let payload = encoder
        .compose(&json!({"kind": "text", "text": "x"}))
        .expect("composes");
    assert!(tx.submit(payload).is_err(), "sent without an ID");
}
