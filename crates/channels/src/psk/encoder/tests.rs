use sdrmm_decoder::encoder::burst;
use sdrmm_decoder::{Channel, ChannelCtx, ChannelOutputs, NativeChannel};
use sdrmm_decoder_test_support::settings;
use sdrmm_dsp::EmissionMeter;
use sdrmm_wire::{ChannelParams, DecoderEvent};

use super::*;
use crate::psk::{PskChannel, PskText};

fn modulator(baud: PskBaud) -> PskModulator {
    PskModulator::new(&PskEncoderSettings {
        baud,
        ..PskEncoderSettings::default()
    })
    .unwrap()
}

fn qpsk_modulator(baud: PskBaud) -> PskModulator {
    PskModulator::new(&PskEncoderSettings {
        baud,
        modulation: PskModulation::Qpsk,
    })
    .unwrap()
}

fn sent(tx: &mut PskModulator, text: &str) -> Vec<Complex<f32>> {
    tx.submit(TxPayload::Frame(text.as_bytes().to_vec()))
        .unwrap();
    burst(tx)
}

fn noise(seconds: f64, seed: u32) -> Vec<Complex<f32>> {
    let mut iq = sdrmm_modem::synth::silence((seconds * INPUT_RATE_HZ) as usize);
    sdrmm_modem::synth::add_noise(&mut iq, seed, 0.1);
    iq
}

fn heard(baud: PskBaud, iq: &[Complex<f32>]) -> String {
    heard_as(
        PskParams {
            baud,
            ..PskParams::default()
        },
        iq,
    )
}

fn heard_qpsk(baud: PskBaud, iq: &[Complex<f32>]) -> String {
    heard_as(
        PskParams {
            baud,
            modulation: PskModulation::Qpsk,
            invert: false,
        },
        iq,
    )
}

fn heard_as(params: PskParams, iq: &[Complex<f32>]) -> String {
    let mut rx = PskChannel::new(
        ChannelCtx::at(INPUT_RATE_HZ),
        settings(ChannelParams::of(&params).expect("psk settings")),
    )
    .unwrap();
    let mut padded = noise(1.0, 0x1234_5678);
    padded.extend_from_slice(iq);
    padded.extend(sdrmm_modem::synth::silence((8.0 * INPUT_RATE_HZ) as usize));
    let mut out = ChannelOutputs::default();
    for block in padded.chunks(997) {
        rx.process(block, &mut out);
    }
    out.events
        .iter()
        .filter_map(DecoderEvent::read::<PskText>)
        .map(|line| line.text)
        .collect()
}

#[test]
fn text_round_trips_through_the_psk_decoder_at_every_rate() {
    for baud in PskBaud::ALL {
        let iq = sent(&mut modulator(baud), "CQ CQ de DL1ABC pse k\n");
        assert_eq!(heard(baud, &iq), "CQ CQ de DL1ABC pse k\n", "{baud:?}");
    }
}

#[test]
fn an_over_reads_through_noise() {
    let mut iq = sent(&mut modulator(PskBaud::Psk31), "CQ CQ de DL1ABC pse k\n");
    sdrmm_modem::synth::add_noise(&mut iq, 0xabad_1dea, 0.3);
    assert_eq!(heard(PskBaud::Psk31, &iq), "CQ CQ de DL1ABC pse k\n");
}

#[test]
fn an_over_without_a_line_break_still_reads_whole() {
    let iq = sent(&mut modulator(PskBaud::Psk31), "73 Tnx fer QSO");
    assert_eq!(heard(PskBaud::Psk31, &iq), "73 Tnx fer QSO");
}

#[test]
fn messages_sent_back_to_back_after_noise_read_as_one_over_at_every_rate() {
    for modulation in PskModulation::ALL {
        for baud in PskBaud::ALL {
            let mut tx = PskModulator::new(&PskEncoderSettings { baud, modulation }).unwrap();
            tx.submit(TxPayload::Frame(b"CQ CQ ".to_vec())).unwrap();
            let mut iq = vec![Complex::new(0.0, 0.0); 8_000];
            assert_eq!(tx.generate(&mut iq), 8_000);
            iq.extend(sent(&mut tx, "de DL1ABC\n"));
            let params = PskParams {
                baud,
                modulation,
                invert: false,
            };
            assert_eq!(
                heard_as(params, &iq),
                "CQ CQ de DL1ABC\n",
                "{modulation:?} {baud:?}"
            );
        }
    }
}

#[test]
fn the_preamble_lasts_as_long_at_every_rate() {
    assert_eq!(
        PskBaud::ALL.map(preamble_symbols),
        [PREAMBLE_SYMBOLS, 64, 128, 256]
    );
}

#[test]
fn reversals_dip_through_zero_and_the_over_fades_in_and_out() {
    let mut tx = modulator(PskBaud::Psk31);
    let iq = sent(&mut tx, "e");
    let symbol = 256;
    let level: Vec<f32> = iq.iter().map(|s| s.re).collect();
    assert!(iq.iter().all(|s| s.im == 0.0));
    assert!(level[0].abs() < 1e-3, "first {}", level[0]);
    assert!(level[level.len() - 1].abs() < 1e-6, "last");
    assert!((level[2 * symbol - 1].abs() - 1.0).abs() < 1e-6);
    assert!(level[2 * symbol + symbol / 2].abs() < 0.02, "a reversal");
    assert_eq!(
        level[symbol - 1].signum(),
        -level[2 * symbol - 1].signum(),
        "preamble reverses every symbol"
    );
    let carrier = &level[level.len() - 20 * symbol..level.len() - symbol];
    assert!(
        carrier.iter().all(|&v| (v.abs() - 1.0).abs() < 1e-6),
        "postamble"
    );
    let symbols = 1 + PREAMBLE_SYMBOLS + 2 + 2 + POSTAMBLE_SYMBOLS;
    assert_eq!(iq.len(), symbols * symbol);
}

#[test]
fn every_rate_stays_inside_its_declared_width() {
    for baud in PskBaud::ALL {
        let iq = sent(
            &mut modulator(baud),
            "The quick brown fox jumps over the lazy dog 0123456789\n",
        );
        let mut meter = EmissionMeter::new(INPUT_RATE_HZ);
        meter.push(&iq);
        let occupied = meter.occupied_hz().expect("a measured burst");
        let width = psk_width_hz(&PskEncoderSettings {
            baud,
            ..PskEncoderSettings::default()
        });
        assert!(
            occupied <= width,
            "{baud:?} occupies {occupied} Hz of {width}"
        );
    }
}

#[test]
fn nothing_keys_until_text_comes_and_bad_text_is_refused() {
    let mut tx = modulator(PskBaud::Psk31);
    let mut block = [Complex::new(9.0, 9.0); 16];
    assert_eq!(tx.generate(&mut block), 0);
    for text in ["", "73 de Jürgen"] {
        let refused = tx.submit(TxPayload::Frame(text.as_bytes().to_vec()));
        assert!(
            matches!(refused, Err(EncoderError::Message { .. })),
            "{text:?}"
        );
    }
    let long = "x".repeat(400);
    assert!(matches!(
        tx.submit(TxPayload::Frame(long.into_bytes())),
        Err(EncoderError::Backlog(_))
    ));
    assert_eq!(tx.generate(&mut block), 0);
}

#[test]
fn qpsk_text_round_trips_at_every_rate() {
    for baud in PskBaud::ALL {
        let iq = sent(&mut qpsk_modulator(baud), "CQ CQ de DL1ABC pse k\n");
        assert_eq!(heard_qpsk(baud, &iq), "CQ CQ de DL1ABC pse k\n", "{baud:?}");
    }
}

#[test]
fn a_qpsk_over_reads_through_heavier_noise() {
    let text = "CQ CQ de DL1ABC pse k\n";
    let mut iq = sent(&mut qpsk_modulator(PskBaud::Psk31), text);
    sdrmm_modem::synth::add_noise(&mut iq, 0xabad_1dea, 0.6);
    assert_eq!(heard_qpsk(PskBaud::Psk31, &iq), text);
}

#[test]
fn qpsk_without_a_line_break_still_reads_whole() {
    let iq = sent(&mut qpsk_modulator(PskBaud::Psk31), "73 Tnx fer QSO");
    assert_eq!(heard_qpsk(PskBaud::Psk31, &iq), "73 Tnx fer QSO");
}

#[test]
fn qpsk_on_the_lower_sideband_reads_only_when_inverted() {
    let text = "CQ CQ de DL1ABC pse k\n";
    let iq: Vec<Complex<f32>> = sent(&mut qpsk_modulator(PskBaud::Psk31), text)
        .iter()
        .map(Complex::conj)
        .collect();
    let lsb = PskParams {
        baud: PskBaud::Psk31,
        modulation: PskModulation::Qpsk,
        invert: true,
    };
    assert_eq!(heard_as(lsb, &iq), text);
    assert_ne!(heard_qpsk(PskBaud::Psk31, &iq), text);
}

#[test]
fn qpsk_idles_on_reversals_and_turns_by_quarters() {
    let iq = sent(&mut qpsk_modulator(PskBaud::Psk31), "e");
    let symbol = 256;
    let ends: Vec<Complex<f32>> = (1..iq.len() / symbol).map(|n| iq[n * symbol - 1]).collect();
    assert!(ends.iter().all(|s| (s.norm() - 1.0).abs() < 1e-5));
    assert!(
        ends[..PREAMBLE_SYMBOLS]
            .windows(2)
            .all(|pair| (pair[0] + pair[1]).norm() < 1e-5),
        "preamble reverses"
    );
    assert!(
        ends.windows(2)
            .any(|pair| (pair[1] * pair[0].conj()).re.abs() < 1e-5),
        "a quarter turn"
    );
    let symbols = 1 + PREAMBLE_SYMBOLS + 2 + 2 + QPSK_POSTAMBLE_SYMBOLS;
    assert_eq!(iq.len(), symbols * symbol);
}

#[test]
fn qpsk_stays_inside_its_declared_width() {
    for baud in PskBaud::ALL {
        let iq = sent(
            &mut qpsk_modulator(baud),
            "The quick brown fox jumps over the lazy dog 0123456789\n",
        );
        let mut meter = EmissionMeter::new(INPUT_RATE_HZ);
        meter.push(&iq);
        let occupied = meter.occupied_hz().expect("a measured burst");
        let width = psk_width_hz(&PskEncoderSettings {
            baud,
            modulation: PskModulation::Qpsk,
        });
        assert!(
            occupied <= width,
            "{baud:?} occupies {occupied} Hz of {width}"
        );
    }
}
