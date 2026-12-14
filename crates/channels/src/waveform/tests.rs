use num_complex::Complex;
use sdrmm_decoder::encoder::{Encoder, burst};
use sdrmm_dsp::EmissionMeter;
use serde_json::json;

use super::*;

fn modulator(settings: &WaveformSettings) -> WaveformModulator {
    WaveformModulator::new(settings).unwrap()
}

fn played(settings: &WaveformSettings) -> Vec<Complex<f32>> {
    let mut tx = modulator(settings);
    let play = waveform_encoder()
        .compose(&json!({"action": "play"}))
        .unwrap();
    tx.submit(play).unwrap();
    burst(&mut tx)
}

/// The frequency in hertz between two neighbouring samples.
fn frequency(pair: &[Complex<f32>]) -> f64 {
    f64::from((pair[1] * pair[0].conj()).arg()) * RATE / TAU
}

fn steady(iq: &[Complex<f32>]) -> &[Complex<f32>] {
    let ramp = Burst::new(RATE).ramp_len();
    &iq[ramp..iq.len() - ramp]
}

fn power_at(iq: &[Complex<f32>], hz: f64) -> f64 {
    let sum: Complex<f64> = iq
        .iter()
        .enumerate()
        .map(|(n, &x)| {
            Complex::new(f64::from(x.re), f64::from(x.im))
                * Complex::from_polar(1.0, -TAU * hz * n as f64 / RATE)
        })
        .sum();
    (sum / iq.len() as f64).norm_sqr()
}

fn short(settings: WaveformSettings) -> WaveformSettings {
    WaveformSettings {
        duration_s: 0.05,
        ..settings
    }
}

#[test]
fn a_tone_sits_on_its_offset() {
    let settings = short(WaveformSettings {
        offset_hz: -123_456.0,
        ..WaveformSettings::default()
    });
    let iq = played(&settings);
    let tone = steady(&iq);
    let mean = tone.windows(2).map(frequency).sum::<f64>() / (tone.len() - 1) as f64;
    assert!((mean + 123_456.0).abs() < 0.5, "{mean}");
    let level = 10f32.powf(-6.0 / 20.0);
    assert!(tone.iter().all(|s| (s.norm() - level).abs() < 1e-3));
}

#[test]
fn two_tones_share_the_level_evenly() {
    let settings = short(WaveformSettings {
        shape: Shape::TwoTone,
        offset_hz: 10_000.0,
        second_hz: 35_000.0,
        level_db: 0.0,
        ..WaveformSettings::default()
    });
    let iq = played(&settings);
    let tones = steady(&iq);
    for hz in [10_000.0, 35_000.0] {
        let power = power_at(tones, hz);
        assert!((power - 0.25).abs() < 0.01, "{hz}: {power}");
    }
    assert!(power_at(tones, 22_500.0) < 1e-4);
    assert!(tones.iter().all(|s| s.norm() <= 1.0 + 1e-5));
}

#[test]
fn a_sweep_climbs_its_span_at_its_rate_and_starts_again() {
    let settings = short(WaveformSettings {
        shape: Shape::Sweep,
        start_hz: -50_000.0,
        stop_hz: 150_000.0,
        sweep_s: 0.01,
        ..WaveformSettings::default()
    });
    let iq = played(&settings);
    let sweep_len = (0.01 * RATE) as usize;
    let rate_hz_s = 200_000.0 / 0.01;
    for n in [5_000, 9_000, 12_000, 33_333] {
        let expected = -50_000.0 + rate_hz_s * (n % sweep_len) as f64 / RATE;
        let got = frequency(&iq[n..n + 2]);
        assert!((got - expected).abs() < 50.0, "at {n}: {got} vs {expected}");
    }
}

#[test]
fn noise_fills_its_band_and_no_more() {
    let settings = short(WaveformSettings {
        shape: Shape::Noise,
        start_hz: -140_000.0,
        stop_hz: -60_000.0,
        ..WaveformSettings::default()
    });
    let iq = played(&settings);
    let inside = power_at(steady(&iq), -100_000.0);
    let outside = power_at(steady(&iq), 100_000.0);
    assert!(inside > 0.0 && outside < inside, "{inside} {outside}");
    let mut meter = EmissionMeter::new(RATE);
    meter.push(steady(&iq));
    let occupied = meter.occupied_hz().unwrap();
    assert!((68_000.0..=84_000.0).contains(&occupied), "{occupied}");
    assert!(iq.iter().all(|s| s.norm() <= 1.0));
}

#[test]
fn every_shape_stays_inside_the_width_it_declares() {
    for shape in [Shape::Tone, Shape::TwoTone, Shape::Sweep, Shape::Noise] {
        let settings = short(WaveformSettings {
            shape,
            ..WaveformSettings::default()
        });
        let mut meter = EmissionMeter::new(RATE);
        meter.push(steady(&played(&settings)));
        let occupied = meter.occupied_hz().unwrap();
        assert!(occupied <= width_hz(&settings), "{shape:?}: {occupied}");
    }
}

#[test]
fn every_shape_keeps_inside_the_mask_centred_on_it() {
    for shape in [Shape::Tone, Shape::TwoTone, Shape::Sweep, Shape::Noise] {
        let settings = short(WaveformSettings {
            shape,
            ..WaveformSettings::default()
        });
        let mut meter = sdrmm_decoder::encoder::mask_meter(RATE, &mask_of(&settings));
        meter.push(steady(&played(&settings)));
        let judged = meter.mask_margin().expect("a margin");
        assert!(judged.margin_db > 0.0, "{shape:?}: {judged:?}");
    }
}

#[test]
fn once_plays_for_its_time_between_ramps() {
    let settings = short(WaveformSettings::default());
    let iq = played(&settings);
    let ramp = Burst::new(RATE).ramp_len();
    assert_eq!(iq.len(), (0.05 * RATE) as usize + ramp);
    assert!(iq[0].norm() < 0.01);
    assert!(iq[iq.len() - 1].norm() < 0.01);
    let rise: Vec<f32> = iq[..ramp].iter().map(|s| s.norm()).collect();
    assert!(rise.windows(2).all(|pair| pair[1] > pair[0]));
}

#[test]
fn a_loop_runs_until_stop_then_ramps_out() {
    let mut tx = modulator(&WaveformSettings {
        repeat: Repeat::Loop,
        ..WaveformSettings::default()
    });
    let encoder = waveform_encoder();
    tx.submit(encoder.compose(&json!({})).unwrap()).unwrap();
    let mut block = vec![Complex::new(0.0, 0.0); 100_000];
    for _ in 0..30 {
        assert_eq!(tx.generate(&mut block), block.len());
    }
    tx.submit(encoder.compose(&json!({"action": "stop"})).unwrap())
        .unwrap();
    let tail = tx.generate(&mut block);
    assert_eq!(tail, Burst::new(RATE).ramp_len());
    assert!(block[tail - 1].norm() < 0.01);
    assert_eq!(tx.generate(&mut block), 0);
}

#[test]
fn nothing_is_sent_until_play() {
    let mut tx = modulator(&WaveformSettings::default());
    let mut block = [Complex::new(0.0, 0.0); 64];
    assert_eq!(tx.generate(&mut block), 0);
}

#[test]
fn generating_does_not_allocate() {
    for shape in [Shape::Tone, Shape::TwoTone, Shape::Sweep, Shape::Noise] {
        let mut tx = modulator(&WaveformSettings {
            shape,
            repeat: Repeat::Loop,
            ..WaveformSettings::default()
        });
        tx.submit(TxPayload::Frame(vec![PLAY])).unwrap();
        let mut block = vec![Complex::new(0.0, 0.0); 8_192];
        sdrmm_test_support::assert_no_alloc("waveform", || {
            for _ in 0..4 {
                tx.generate(&mut block);
            }
        });
    }
}

#[test]
fn a_signal_past_the_band_or_off_its_form_is_refused() {
    for settings in [
        WaveformSettings {
            shape: Shape::Sweep,
            stop_hz: 500_000.0,
            ..WaveformSettings::default()
        },
        WaveformSettings {
            shape: Shape::Noise,
            start_hz: 1_000.0,
            stop_hz: 5_000.0,
            ..WaveformSettings::default()
        },
        WaveformSettings {
            level_db: 3.0,
            ..WaveformSettings::default()
        },
        WaveformSettings {
            offset_hz: f64::NAN,
            ..WaveformSettings::default()
        },
    ] {
        assert!(matches!(
            WaveformModulator::new(&settings),
            Err(EncoderError::Settings { .. })
        ));
    }
    let mut tx = modulator(&WaveformSettings::default());
    assert!(tx.submit(TxPayload::Frame(vec![7])).is_err());
    assert!(tx.submit(TxPayload::Audio(vec![0.0])).is_err());
}
