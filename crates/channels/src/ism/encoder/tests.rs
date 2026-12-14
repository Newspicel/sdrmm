use num_complex::Complex;
use sdrmm_decoder::encoder::{Encoder, burst};
use sdrmm_decoder::{Channel, ChannelCtx, ChannelOutputs, NativeChannel};
use sdrmm_modem::de_bruijn::DeBruijn;
use sdrmm_wire::{ChannelParams, ChannelSettings};
use serde_json::{Value, json};

use super::*;
use crate::ism::{
    IsmChannel, IsmMessage, IsmParams, UNKNOWN_MODEL,
    bits::Bits,
    pulse::{Detector, Package},
    slicer::{Timing, slice},
};

const LEAD: usize = 4_096;
const TAIL: usize = 60_000;
const RESET_US: u32 = 1_000_000;

fn keyed(settings: &IsmEncoderSettings, message: &Value) -> Vec<Complex<f32>> {
    let payload = ism_encoder().compose(message).unwrap();
    let mut tx = IsmModulator::new(settings).unwrap();
    let mut iq = sdrmm_modem::synth::silence(LEAD);
    iq.extend(sdrmm_decoder::encoder::play(&mut tx, payload).unwrap());
    iq.extend(sdrmm_modem::synth::silence(TAIL));
    sdrmm_modem::synth::add_noise(&mut iq, 0x15A, 0.01);
    iq
}

fn ook(message: &Value) -> Vec<Complex<f32>> {
    keyed(&IsmEncoderSettings::default(), message)
}

fn decoded(iq: &[Complex<f32>]) -> Vec<IsmMessage> {
    let settings = ChannelSettings {
        params: ChannelParams::new("ism", &IsmParams { unknown: true }).unwrap(),
        ..sdrmm_decoder::default_settings("ism").unwrap()
    };
    let mut rx = IsmChannel::new(ChannelCtx::at(RATE), settings).unwrap();
    let mut out = ChannelOutputs::default();
    for block in iq.chunks(2_048) {
        rx.process(block, &mut out);
    }
    out.events
        .into_iter()
        .filter_map(|event| event.read::<IsmMessage>())
        .collect()
}

fn only(iq: &[Complex<f32>]) -> IsmMessage {
    let mut messages = decoded(iq);
    assert_eq!(messages.len(), 1, "{messages:?}");
    messages.remove(0)
}

/// Every pulse and gap the detector measured, in microseconds.
fn measured(iq: &[Complex<f32>]) -> Vec<(Vec<u32>, Vec<u32>)> {
    let mut detector = Detector::new();
    let mut seen = Vec::new();
    detector.process(iq, &mut |package: &Package<'_>| {
        let us = |values: &[u32]| values.iter().map(|samples| samples * 4).collect();
        seen.push((us(package.pulses), us(package.gaps)));
    });
    seen
}

fn rows(coding: IsmCoding, timing: Timing, iq: &[Complex<f32>]) -> Vec<String> {
    let mut detector = Detector::new();
    let mut bits = Bits::new();
    let mut seen = Vec::new();
    detector.process(iq, &mut |package| {
        slice(coding, timing, package, &mut bits, &mut |bits| {
            for row in 0..bits.rows() {
                seen.push(
                    (0..bits.len(row))
                        .map(|at| if bits.bit(row, at) { '1' } else { '0' })
                        .collect(),
                );
            }
        });
    });
    seen
}

fn near(got: Option<u16>, want: u16) -> bool {
    got.is_some_and(|got| got.abs_diff(want) <= want / 10)
}

#[test]
fn a_logged_unknown_code_replays_as_the_same_code() {
    let logged = IsmMessage {
        model: UNKNOWN_MODEL.to_owned(),
        coding: IsmCoding::Pwm,
        short_us: Some(400),
        long_us: Some(1_200),
        bits: 20,
        raw: "a5c3e0".to_owned(),
        ..IsmMessage::default()
    };
    let heard = only(&ook(&serde_json::to_value(&logged).unwrap()));
    assert_eq!(heard.model, UNKNOWN_MODEL);
    assert_eq!(
        (heard.coding, heard.bits, heard.raw.as_str()),
        (IsmCoding::Pwm, 20, "a5c3e0")
    );
    assert_eq!(heard.modulation, IsmModulation::Ook);
    assert!(
        near(heard.short_us, 400) && near(heard.long_us, 1_200),
        "{heard:?}"
    );

    let again = only(&ook(&serde_json::to_value(&heard).unwrap()));
    assert_eq!((again.bits, again.raw), (heard.bits, heard.raw));
}

#[test]
fn a_ppm_code_replays_with_its_pulse_length() {
    let message = json!({
        "coding": "ppm", "short_us": 1_000, "long_us": 2_000, "pulse_us": 500,
        "raw": "b38e5", "bits": 20,
    });
    let heard = only(&ook(&message));
    assert_eq!(
        (heard.coding, heard.bits, heard.raw.as_str()),
        (IsmCoding::Ppm, 20, "b38e50")
    );
    assert!(
        near(heard.short_us, 1_000) && near(heard.long_us, 2_000),
        "{heard:?}"
    );
}

#[test]
fn an_nrz_code_replays_in_whole_units() {
    let message = json!({"coding": "pcm", "short_us": 500, "raw": "b38e5a6c9d4b"});
    let heard = only(&ook(&message));
    assert_eq!(heard.coding, IsmCoding::Pcm);
    assert!(near(heard.short_us, 500), "{heard:?}");
    assert!(heard.raw.starts_with("b38e5a6c9d4b"), "{heard:?}");
}

#[test]
fn a_manchester_code_slices_back_to_its_bits() {
    let message = json!({"coding": "manchester", "short_us": 500, "raw": "4b2d", "repeats": 2});
    let timing = Timing::new(500, 0, 2_400);
    let rows = rows(IsmCoding::Manchester, timing, &ook(&message));
    assert!(
        rows.iter().any(|row| row.starts_with("0100101100101101")),
        "{rows:?}"
    );
}

#[test]
fn a_fsk_code_replays_between_its_two_tones() {
    let settings = IsmEncoderSettings {
        modulation: IsmModulation::Fsk,
        deviation_hz: 30_000.0,
    };
    let message = json!({"short_us": 200, "long_us": 600, "raw": "a5c3e", "repeats": 4});
    let heard = only(&keyed(&settings, &message));
    assert_eq!(heard.modulation, IsmModulation::Fsk);
    assert_eq!(
        (heard.coding, heard.bits, heard.raw.as_str()),
        (IsmCoding::Pwm, 20, "a5c3e0")
    );
}

#[test]
fn timings_replay_pulse_for_pulse() {
    let timings = [400, 800, 1_200, 400, 800, 800, 2_000, 400];
    let text = timings.map(|us| us.to_string()).join(" ");
    let iq = ook(&json!({"source": "timings", "timings": text, "repeats": 1}));
    let packages = measured(&iq);
    let [(pulses, gaps)] = packages.as_slice() else {
        panic!("{packages:?}");
    };
    assert_eq!(pulses.len(), 4);
    for (k, (&pulse, &gap)) in pulses.iter().zip(gaps).enumerate() {
        assert!(pulse.abs_diff(timings[2 * k]) <= 12, "pulse {k}: {pulse}");
        if k + 1 < pulses.len() {
            assert!(gap.abs_diff(timings[2 * k + 1]) <= 12, "gap {k}: {gap}");
        }
    }
}

#[test]
fn a_de_bruijn_train_carries_every_code_once() {
    let message = json!({
        "source": "de_bruijn", "order": 8, "short_us": 200, "long_us": 600, "repeats": 1,
    });
    let timing = Timing::new(200, 600, RESET_US);
    let rows = rows(IsmCoding::Pwm, timing, &ook(&message));
    let sent: String = DeBruijn::new(2, 8)
        .unwrap()
        .linear()
        .map(|symbol| if symbol == 1 { '1' } else { '0' })
        .collect();
    assert_eq!(rows, [sent]);
}

#[test]
fn the_carrier_starts_and_ends_at_rest() {
    for modulation in [IsmModulation::Ook, IsmModulation::Fsk] {
        let settings = IsmEncoderSettings {
            modulation,
            ..IsmEncoderSettings::default()
        };
        let mut tx = IsmModulator::new(&settings).unwrap();
        let payload = ism_encoder()
            .compose(&json!({"raw": "ff00", "short_us": 300, "long_us": 900}))
            .unwrap();
        tx.submit(payload).unwrap();
        let iq = burst(&mut tx);
        assert!(iq[0].norm() < 0.4, "{modulation:?} first {}", iq[0].norm());
        let last = iq[iq.len() - 1].norm();
        assert!(last < 0.4, "{modulation:?} last {last}");
        let steps = iq
            .windows(2)
            .map(|pair| (pair[1].norm() - pair[0].norm()).abs());
        assert!(steps.fold(0.0f32, f32::max) < 0.4, "{modulation:?} jumps");
        let mut block = [Complex::new(0.0, 0.0); 16];
        assert_eq!(tx.generate(&mut block), 0);
    }
}

#[test]
fn a_backlog_past_the_bound_is_refused() {
    let mut tx = IsmModulator::new(&IsmEncoderSettings::default()).unwrap();
    let message = json!({"raw": "ff", "short_us": 300, "long_us": 900});
    for _ in 0..MAX_QUEUED {
        tx.submit(ism_encoder().compose(&message).unwrap()).unwrap();
    }
    let refused = tx.submit(ism_encoder().compose(&message).unwrap());
    assert!(matches!(refused, Err(EncoderError::Message { .. })));
}

#[test]
fn keying_a_train_does_not_allocate() {
    let mut tx = IsmModulator::new(&IsmEncoderSettings::default()).unwrap();
    let message = json!({"source": "de_bruijn", "order": 10, "short_us": 100, "long_us": 300});
    tx.submit(ism_encoder().compose(&message).unwrap()).unwrap();
    let mut block = vec![Complex::new(0.0, 0.0); 4_096];
    let mut first = true;
    sdrmm_test_support::assert_no_alloc("ism encoder", || {
        while tx.generate(&mut block) == block.len() {
            first = false;
        }
    });
    assert!(!first);
}

#[test]
fn the_width_follows_the_deviation() {
    let fsk = IsmEncoderSettings {
        modulation: IsmModulation::Fsk,
        deviation_hz: 40_000.0,
    };
    assert_eq!(width_hz(&fsk), 80_000.0 + PULSE_WIDTH_HZ);
    assert_eq!(width_hz(&IsmEncoderSettings::default()), PULSE_WIDTH_HZ);
    let off_form = IsmEncoderSettings {
        deviation_hz: 500_000.0,
        ..fsk
    };
    assert!(IsmModulator::new(&off_form).is_err());
}
