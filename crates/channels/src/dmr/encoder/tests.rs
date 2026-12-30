use std::f32::consts::TAU;

use sdrmm_decoder::encoder::{Encoder, Modulator, NativeModulator, TxPayload, burst};
use sdrmm_decoder_test_support::{dominant_tone, frames::decode, rms, settings};
use sdrmm_wire::{ChannelParams, DvFrame, DvFrameKind, VoiceKey};
use serde_json::json;

use super::{
    data::{DmrDataModulator, DmrDataSettings},
    secret::{DmrPrivacy, Secrecy},
    voice::{DmrEncoderSettings, DmrModulator},
    *,
};
use crate::dmr::{DmrChannel, DmrParams, INPUT_RATE_HZ, privacy::scrambler::DmrScrambler};
use sdrmm_decoder::{AUDIO_RATE, Channel, ChannelCtx, ChannelOutputs, NativeChannel};

const ME: u32 = 2_621_001;
const ARC4: &str = "3c9107e25a";
const DES: &str = "3c9107e25a3c9107";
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

fn receiver(params: &DmrParams) -> DmrChannel {
    let params = ChannelParams::new("dmr", params).expect("dmr settings");
    DmrChannel::new(ChannelCtx::at(INPUT_RATE_HZ), settings(params)).expect("dmr channel")
}

fn under(privacy: DmrPrivacy, key: &str) -> Secrecy {
    Secrecy {
        privacy,
        key_id: 4,
        key: key.to_owned(),
        ..Secrecy::default()
    }
}

const SCRAMBLERS: [(DmrScrambler, &str); 10] = [
    (DmrScrambler::AnytoneBasic, "1a2b"),
    (DmrScrambler::BaofengAdvanced, AES_128),
    (DmrScrambler::ConnectSystems, "112233445566778899"),
    (DmrScrambler::HyteraBasic, ARC4),
    (DmrScrambler::HyteraBasic, AES_256),
    (DmrScrambler::Kenwood, "12345"),
    (DmrScrambler::RetevisAdvanced, AES_128),
    (DmrScrambler::TytBasic, "1a2b"),
    (DmrScrambler::TytAdvanced, AES_256),
    (DmrScrambler::TytEnhanced, AES_128),
];

fn scrambled(scrambler: DmrScrambler, key: &str) -> Secrecy {
    Secrecy {
        scrambler,
        ..under(DmrPrivacy::Scrambler, key)
    }
}

fn enhanced(key: &str) -> Secrecy {
    under(DmrPrivacy::Enhanced, key)
}

struct Heard {
    frames: Vec<DvFrame>,
    audio: Vec<f32>,
}

fn hear(keys: Vec<VoiceKey>, iq: &[Sample]) -> Heard {
    hear_with(
        &DmrParams {
            keys,
            ..DmrParams::default()
        },
        iq,
    )
}

fn hear_with(params: &DmrParams, iq: &[Sample]) -> Heard {
    let mut padded = iq.to_vec();
    padded.resize(iq.len() + 4_800, Sample::default());
    let frames = decode(&mut receiver(params), &padded);
    let mut rx = receiver(params);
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
        for secrecy in [Secrecy::default(), enhanced(ARC4)] {
            let settings = DmrEncoderSettings {
                call,
                secrecy,
                ..simplex()
            };
            let heard = said(&settings, Vec::new());
            assert_eq!(heard.frames[0].group_call, Some(group));
            assert_eq!(heard.frames[0].destination, Some(to));
            assert_eq!(heard.frames[0].source, Some(ME));
        }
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
    for (key, name) in [
        (ARC4, "ARC4"),
        (DES, "DES"),
        (AES_128, "AES-128"),
        (AES_256, "AES-256"),
    ] {
        let settings = DmrEncoderSettings {
            secrecy: enhanced(key),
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
fn other_brands_ciphers_are_undone_with_their_key_only() {
    for (scrambler, key) in SCRAMBLERS {
        let mut tx = DmrModulator::new(&DmrEncoderSettings {
            secrecy: scrambled(scrambler, key),
            ..simplex()
        })
        .expect("opens");
        let iq = live(&mut tx, &speech(2.0));
        let with = |scrambler_key: &str| DmrParams {
            scrambler,
            scrambler_key: scrambler_key.to_owned(),
            ..DmrParams::default()
        };
        let heard = hear_with(&with(key), &iq);
        assert_heard(&heard.audio);
        let header = &heard.frames[0];
        assert_eq!((header.source, header.destination), (Some(ME), Some(505)));
        assert_eq!(
            header.cipher.as_deref(),
            Some(sdrmm_wire::SettingChoice::choice_label(scrambler))
        );
        let without = hear(Vec::new(), &iq);
        assert_ne!(without.audio, heard.audio, "{scrambler:?}");
        if matches!(scrambler, DmrScrambler::HyteraBasic | DmrScrambler::Kenwood) {
            let clear = live(
                &mut DmrModulator::new(&simplex()).expect("opens"),
                &speech(2.0),
            );
            assert_heard(&hear_with(&with(key), &clear).audio);
        }
    }
}

#[test]
fn a_text_never_goes_out_under_a_voice_cipher() {
    let settings = DmrDataSettings {
        station: station(DmrMode::Simplex, DmrTxSlot::One),
        secrecy: scrambled(DmrScrambler::Kenwood, "12345"),
    };
    assert!(DmrDataModulator::new(&settings).is_err());
}

#[test]
fn basic_privacy_sends_under_its_key() {
    let settings = DmrEncoderSettings {
        secrecy: under(DmrPrivacy::Basic, "4"),
        ..simplex()
    };
    let heard = said(&settings, Vec::new());
    assert!(
        heard
            .frames
            .iter()
            .any(|frame| frame.cipher.as_deref() == Some("Basic Privacy 4"))
    );
}

#[test]
fn two_keyed_calls_never_share_a_message_indicator() {
    let settings = DmrEncoderSettings {
        secrecy: enhanced(ARC4),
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
        secrecy: under(privacy, key),
        ..simplex()
    };
    let refused = [
        DmrEncoderSettings::default(),
        DmrEncoderSettings { to: 0, ..simplex() },
        key(DmrPrivacy::Basic, ""),
        key(DmrPrivacy::Basic, "0"),
        key(DmrPrivacy::Basic, "256"),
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
    let settings = DmrDataSettings {
        station,
        ..DmrDataSettings::default()
    };
    hear(Vec::new(), &sent(&settings, message)).frames
}

fn sent(settings: &DmrDataSettings, message: &serde_json::Value) -> Vec<Sample> {
    let payload = dmr_data_encoder().compose(message).expect("composes");
    let mut tx = DmrDataModulator::new(settings).expect("opens");
    tx.submit(payload).expect("takes the message");
    burst(&mut tx)
}

const FORMATS: [&str; 4] = ["motorola", "hytera", "standard", "anytone"];
const SAID: &str = "Tor 3 öffnen, bitte";

fn read(frames: &[DvFrame]) -> &DvFrame {
    let last = frames.last().expect("a message");
    assert_eq!(last.crc_verified, Some(true));
    assert_eq!((last.source, last.destination), (Some(ME), Some(91)));
    last
}

#[test]
fn a_text_arrives_whole_in_every_format_mode_and_delivery() {
    for mode in [DmrMode::Simplex, DmrMode::DualSlot, DmrMode::Repeater] {
        for format in FORMATS {
            for (call, delivery, group) in [
                ("group", "unconfirmed", true),
                ("private", "unconfirmed", false),
                ("private", "confirmed", false),
            ] {
                let frames = message(
                    station(mode, DmrTxSlot::Two),
                    &json!({"kind": "text", "call": call, "to": 91, "format": format,
                            "delivery": delivery, "text": SAID}),
                );
                let frames: Vec<_> = frames
                    .into_iter()
                    .filter(|frame| frame.kind == DvFrameKind::Data)
                    .collect();
                let text = read(&frames);
                assert_eq!(text.text.as_deref(), Some(SAID), "{mode:?} {format}");
                assert_eq!(text.group_call, Some(group));
            }
        }
    }
}

#[test]
fn an_encrypted_text_is_read_with_its_key_only() {
    for (key, name) in [(ARC4, "ARC4"), (AES_128, "AES-128"), (AES_256, "AES-256")] {
        let settings = DmrDataSettings {
            station: station(DmrMode::Simplex, DmrTxSlot::One),
            secrecy: enhanced(key),
        };
        let held = VoiceKey {
            key_id: 4,
            key: key.to_owned(),
        };
        for format in FORMATS {
            let iq = sent(
                &settings,
                &json!({"kind": "text", "to": 91, "format": format, "text": SAID}),
            );
            let opened = hear(vec![held.clone()], &iq).frames;
            assert_eq!(read(&opened).text.as_deref(), Some(SAID), "{name} {format}");
            assert_eq!(read(&opened).cipher.as_deref(), Some(name));
            let locked = hear(Vec::new(), &iq).frames;
            assert_eq!(read(&locked).opcode.as_deref(), Some("encrypted data"));
            assert_eq!(read(&locked).text, None);
            assert_eq!(read(&locked).encrypted, Some(true));
        }
    }
}

#[test]
fn a_text_under_a_basic_key_gives_the_key_away() {
    for key in ["1", "4", "255"] {
        for format in FORMATS {
            let settings = DmrDataSettings {
                station: station(DmrMode::Simplex, DmrTxSlot::One),
                secrecy: under(DmrPrivacy::Basic, key),
            };
            let iq = sent(
                &settings,
                &json!({"kind": "text", "to": 91, "format": format, "text": SAID}),
            );
            let frames = hear(Vec::new(), &iq).frames;
            assert_eq!(read(&frames).text.as_deref(), Some(SAID), "{key} {format}");
            let name = format!("Basic Privacy {key}");
            assert_eq!(read(&frames).cipher.as_deref(), Some(name.as_str()));
        }
    }
}

#[test]
fn a_text_under_a_bad_key_is_not_sent_in_the_clear() {
    let settings = DmrDataSettings {
        station: station(DmrMode::Simplex, DmrTxSlot::One),
        secrecy: enhanced("12"),
    };
    let payload = dmr_data_encoder()
        .compose(&json!({"kind": "text", "text": SAID}))
        .expect("composes");
    let mut tx = DmrDataModulator::new(&settings).expect("opens");
    assert!(tx.submit(payload).is_err());
    assert!(burst(&mut tx).is_empty());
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
