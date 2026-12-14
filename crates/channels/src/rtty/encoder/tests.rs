use sdrmm_decoder::encoder::burst;
use sdrmm_decoder::{Channel, ChannelCtx, ChannelOutputs, NativeChannel};
use sdrmm_dsp::EmissionMeter;
use sdrmm_wire::{ChannelParams, DecoderEvent};

use super::*;
use crate::rtty::{RttyChannel, RttyText, channel_filter};

const RATE: f64 = 8_000.0;

fn modulator(settings: &RttyEncoderSettings) -> RttyModulator {
    RttyModulator::new(settings).unwrap()
}

fn sent(tx: &mut RttyModulator, text: &str) -> Vec<Complex<f32>> {
    tx.submit(TxPayload::Frame(text.as_bytes().to_vec()))
        .unwrap();
    burst(tx)
}

fn heard(settings: &RttyEncoderSettings, iq: &[Complex<f32>]) -> String {
    let params = settings.heard();
    let mut rx = RttyChannel::new(
        ChannelCtx::at(RATE),
        sdrmm_decoder_test_support::settings(ChannelParams::of(&params).expect("rtty settings")),
    )
    .unwrap();
    let mut padded = iq.to_vec();
    padded.extend(sdrmm_modem::synth::silence(
        (40.0 * RATE / params.baud) as usize,
    ));
    let mut out = ChannelOutputs::default();
    for block in padded.chunks(997) {
        rx.process(block, &mut out);
    }
    out.events
        .iter()
        .filter_map(DecoderEvent::read::<RttyText>)
        .map(|line| line.text)
        .collect()
}

fn mode(baud: f64, shift_hz: f64, stop_bits: RttyStopBits) -> RttyEncoderSettings {
    RttyEncoderSettings {
        baud,
        shift_hz,
        stop_bits,
    }
}

const MODES: [(f64, f64, RttyStopBits); 6] = [
    (45.45, 170.0, RttyStopBits::OneAndHalf),
    (50.0, 170.0, RttyStopBits::One),
    (50.0, 425.0, RttyStopBits::OneAndHalf),
    (50.0, 450.0, RttyStopBits::One),
    (75.0, 850.0, RttyStopBits::Two),
    (45.45, 850.0, RttyStopBits::OneAndHalf),
];

#[test]
fn text_round_trips_through_the_rtty_decoder_at_every_speed_and_shift() {
    for (baud, shift_hz, stop_bits) in MODES {
        let settings = mode(baud, shift_hz, stop_bits);
        let iq = sent(&mut modulator(&settings), "CQ CQ DE DL1ABC 599 73 K");
        assert_eq!(
            heard(&settings, &iq),
            "CQ CQ DE DL1ABC 599 73 K",
            "{baud} baud / {shift_hz} Hz"
        );
    }
}

#[test]
fn text_reads_through_noise() {
    let settings = RttyEncoderSettings::default();
    let mut iq = sent(&mut modulator(&settings), "CQ DE DL1ABC");
    sdrmm_modem::synth::add_noise(&mut iq, 0xabad_1dea, 0.5);
    let mut selected = Vec::new();
    sdrmm_decoder_test_support::built_filter(channel_filter(&settings.heard()), RATE)
        .process(&iq, &mut selected);
    assert_eq!(heard(&settings, &selected), "CQ DE DL1ABC");
}

#[test]
fn figures_and_lower_case_come_back_through_the_shifts() {
    let settings = RttyEncoderSettings::default();
    let iq = sent(&mut modulator(&settings), "qth 52.5n/13.4e, 1-2-3?");
    assert_eq!(heard(&settings, &iq), "QTH 52.5N/13.4E, 1-2-3?");
}

#[test]
fn messages_sent_back_to_back_read_as_one_stream() {
    let settings = RttyEncoderSettings::default();
    let mut tx = modulator(&settings);
    tx.submit(TxPayload::Frame(b"CQ CQ ".to_vec())).unwrap();
    let mut iq = vec![Complex::new(0.0, 0.0); 4_000];
    assert_eq!(tx.generate(&mut iq), 4_000);
    iq.extend(sent(&mut tx, "DE DL1ABC"));
    assert_eq!(heard(&settings, &iq), "CQ CQ DE DL1ABC");
}

#[test]
fn the_tones_sit_half_the_shift_either_side_with_a_steady_envelope() {
    let settings = mode(45.45, 170.0, RttyStopBits::OneAndHalf);
    let mut tx = modulator(&settings);
    let iq = sent(&mut tx, "RY");
    let ramp = Burst::new(RATE).ramp_len();
    for s in &iq[ramp..iq.len() - ramp] {
        assert!((s.norm() - 1.0).abs() < 1e-3, "magnitude {}", s.norm());
    }
    let turn = f64::from((iq[200] * iq[199].conj()).arg()) * RATE / TAU;
    assert!((turn - 85.0).abs() < 0.5, "mark at {turn} Hz");
    let turns: Vec<f64> = iq
        .windows(2)
        .map(|p| f64::from((p[1] * p[0].conj()).arg()) * RATE / TAU)
        .collect();
    let lowest = turns.iter().copied().fold(f64::MAX, f64::min);
    assert!((lowest + 85.0).abs() < 0.5, "space at {lowest} Hz");
    let steps = turns.windows(2).map(|p| (p[1] - p[0]).abs());
    let steepest = steps.fold(0.0, f64::max);
    assert!(steepest < 10.0, "a tone turns {steepest} Hz in one sample");
}

#[test]
fn every_mode_stays_inside_its_declared_width() {
    for (baud, shift_hz, stop_bits) in MODES {
        let settings = mode(baud, shift_hz, stop_bits);
        let iq = sent(
            &mut modulator(&settings),
            "THE QUICK BROWN FOX 0123456789 RYRYRY",
        );
        let mut meter = EmissionMeter::new(RATE);
        meter.push(&iq);
        let occupied = meter.occupied_hz().expect("a measured burst");
        let width = rtty_width_hz(&settings);
        assert!(
            occupied <= width,
            "{baud} baud / {shift_hz} Hz occupies {occupied} Hz of {width}"
        );
    }
}

#[test]
fn nothing_keys_until_text_comes_and_bad_text_is_refused() {
    let mut tx = modulator(&RttyEncoderSettings::default());
    let mut block = [Complex::new(9.0, 9.0); 16];
    assert_eq!(tx.generate(&mut block), 0);
    for text in ["", "50%", "grüße"] {
        let refused = tx.submit(TxPayload::Frame(text.as_bytes().to_vec()));
        assert!(
            matches!(refused, Err(EncoderError::Message { .. })),
            "{text:?}"
        );
    }
    let long = "RYRYRYRY ".repeat(50);
    assert!(matches!(
        tx.submit(TxPayload::Frame(long.into_bytes())),
        Err(EncoderError::Backlog(_))
    ));
    assert_eq!(tx.generate(&mut block), 0);
}

#[test]
fn settings_off_the_form_are_refused() {
    for settings in [
        mode(5.0, 170.0, RttyStopBits::One),
        mode(45.45, 5_000.0, RttyStopBits::One),
        mode(f64::NAN, 170.0, RttyStopBits::One),
    ] {
        assert!(
            matches!(
                RttyModulator::new(&settings),
                Err(EncoderError::Settings { .. })
            ),
            "{settings:?}"
        );
    }
}
