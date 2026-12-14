use sdrmm_decoder::encoder::burst;
use sdrmm_decoder::{Channel, ChannelCtx, ChannelOutputs, NativeChannel};
use sdrmm_decoder_test_support::settings;
use sdrmm_dsp::EmissionMeter;
use sdrmm_wire::{ChannelParams, DecoderEvent};

use super::*;
use crate::morse::{MorseChannel, MorseParams, MorseText};

const RATE: f64 = 8_000.0;

fn modulator(wpm: f32, farnsworth_wpm: Option<f32>) -> CwModulator {
    CwModulator::new(&CwEncoderSettings {
        wpm,
        farnsworth_wpm,
    })
    .unwrap()
}

fn sent(tx: &mut CwModulator, text: &str) -> Vec<Complex<f32>> {
    tx.submit(TxPayload::Frame(text.as_bytes().to_vec()))
        .unwrap();
    burst(tx)
}

fn heard(iq: &[Complex<f32>], wpm: Option<f32>) -> String {
    let params = MorseParams {
        bandwidth_hz: 400.0,
        wpm,
    };
    let mut rx = MorseChannel::new(
        ChannelCtx::at(RATE),
        settings(ChannelParams::of(&params).expect("morse settings")),
    )
    .unwrap();
    let mut padded = sdrmm_modem::synth::silence((0.5 * RATE) as usize);
    padded.extend_from_slice(iq);
    padded.extend(sdrmm_modem::synth::silence((3.5 * RATE) as usize));
    let mut out = ChannelOutputs::default();
    for block in padded.chunks(997) {
        rx.process(block, &mut out);
    }
    out.events
        .iter()
        .filter_map(DecoderEvent::read::<MorseText>)
        .map(|chunk| chunk.text)
        .collect()
}

#[test]
fn a_call_round_trips_through_the_morse_decoder() {
    for wpm in [12.0, 20.0, 35.0] {
        let iq = sent(&mut modulator(wpm, None), "CQ CQ DE DL1ABC K");
        assert_eq!(heard(&iq, Some(wpm)), "CQ CQ DE DL1ABC K", "{wpm} wpm");
    }
    let iq = sent(&mut modulator(20.0, None), "VVV VVV CQ CQ DE DL1ABC K");
    assert_eq!(heard(&iq, None), "VVV VVV CQ CQ DE DL1ABC K", "auto speed");
}

#[test]
fn prosigns_read_back_as_their_signs() {
    let iq = sent(&mut modulator(20.0, None), "TEST <BT> 73 <AR> <SK>");
    assert_eq!(heard(&iq, Some(20.0)), "TEST = 73 + SK");
}

#[test]
fn mild_farnsworth_spacing_still_reads_as_words() {
    let iq = sent(&mut modulator(20.0, Some(18.0)), "CQ DE DL1ABC K");
    assert_eq!(heard(&iq, Some(20.0)), "CQ DE DL1ABC K");
}

#[test]
fn farnsworth_spacing_slows_the_text_to_the_overall_speed() {
    let mut tx = modulator(20.0, Some(10.0));
    let iq = sent(&mut tx, "PARIS PARIS");
    let word_s = Spacing::farnsworth(20.0, 10.0).word * PARIS_DOT_S / 20.0;
    let want = (2.0 * 60.0 / 10.0 - word_s) * RATE + tx.shaper.ramp() as f64;
    assert!(
        (iq.len() as f64 - want).abs() <= 2.0,
        "{} samples, want {want}",
        iq.len()
    );
}

#[test]
fn edges_rise_and_fall_over_a_raised_cosine() {
    let mut tx = modulator(20.0, None);
    let ramp = tx.shaper.ramp();
    assert_eq!(ramp, 40);
    let iq = sent(&mut tx, "E");
    assert_eq!(iq.len(), 480 + ramp);
    let level: Vec<f32> = iq.iter().map(|s| s.norm()).collect();
    assert!(level[0] < 0.01, "first {}", level[0]);
    assert!(level[..ramp].windows(2).all(|p| p[1] > p[0]), "rise");
    assert!(level[ramp..480].iter().all(|&v| (v - 1.0).abs() < 1e-6));
    assert!(level[480..].windows(2).all(|p| p[1] < p[0]), "fall");
    assert!(level[level.len() - 1] < 1e-6);
}

#[test]
fn the_keyed_carrier_stays_inside_its_declared_width() {
    for wpm in [5.0, 10.0, 20.0, 30.0, 40.0, 60.0] {
        let settings = CwEncoderSettings {
            wpm,
            farnsworth_wpm: None,
        };
        let iq = sent(
            &mut modulator(wpm, None),
            "CQ CQ DE DL1ABC DL1ABC K 5NN TU 73",
        );
        let mut meter = EmissionMeter::new(RATE);
        meter.push(&iq);
        let occupied = meter.occupied_hz().expect("a measured burst");
        let width = cw_width_hz(&settings);
        assert!(
            occupied <= width,
            "{wpm} wpm occupies {occupied} Hz of {width}"
        );
    }
}

#[test]
fn a_second_message_waits_a_word_gap_behind_the_first() {
    let mut tx = modulator(20.0, None);
    tx.submit(TxPayload::Frame(b"E".to_vec())).unwrap();
    let mut first = [Complex::new(0.0, 0.0); 100];
    assert_eq!(tx.generate(&mut first), 100);
    let mut iq = first.to_vec();
    iq.extend(sent(&mut tx, "E"));
    let keyed: Vec<bool> = iq.iter().map(|s| s.norm() >= 0.5).collect();
    let gap = keyed.iter().skip_while(|&&on| !on).skip_while(|&&on| on);
    let gap = gap.take_while(|&&on| !on).count();
    assert!(gap.abs_diff(7 * 480) <= 1, "gap of {gap} samples");
}

#[test]
fn nothing_keys_until_text_comes_and_bad_text_is_refused() {
    let mut tx = modulator(20.0, None);
    let mut block = [Complex::new(9.0, 9.0); 16];
    assert_eq!(tx.generate(&mut block), 0);
    for text in ["", "  ", "50%", "<AR"] {
        let refused = tx.submit(TxPayload::Frame(text.as_bytes().to_vec()));
        assert!(
            matches!(refused, Err(EncoderError::Message { .. })),
            "{text:?}"
        );
    }
    assert!(matches!(
        tx.submit(TxPayload::Audio(vec![0.0])),
        Err(EncoderError::WrongPayload { .. })
    ));
    let long = "PARIS ".repeat(40);
    assert!(matches!(
        tx.submit(TxPayload::Frame(long.into_bytes())),
        Err(EncoderError::Backlog(_))
    ));
    assert_eq!(tx.generate(&mut block), 0);
}

#[test]
fn speeds_off_the_form_are_refused() {
    for wpm in [4.0, 61.0, f32::NAN] {
        let built = CwModulator::new(&CwEncoderSettings {
            wpm,
            farnsworth_wpm: None,
        });
        assert!(matches!(built, Err(EncoderError::Settings { .. })), "{wpm}");
    }
}

#[test]
fn compose_checks_the_text_against_the_morse_table() {
    let ok = compose(&serde_json::json!({"text": "cq de dl1abc <sk>"})).unwrap();
    assert_eq!(ok, TxPayload::Frame(b"cq de dl1abc <sk>".to_vec()));
    assert!(compose(&serde_json::json!({"text": "#"})).is_err());
}
