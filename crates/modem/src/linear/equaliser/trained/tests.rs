use sdrmm_modem_test_support::ber::perf::assert_no_alloc;

use super::*;
use crate::{
    constellation::{Constellation, tables},
    linear::{
        LinearMod,
        equaliser::tests::{add_noise, params, smear},
        testutil::{SPS, rotate},
    },
    testutil::draws,
};

const SPAN_SYMBOLS: usize = 8;
const SYMBOLS: usize = 4_000;
const TRAINING: usize = 500;
const TRAINING_STEP: f32 = 0.2;
const DECISION_STEP: f32 = 0.05;
const ES_N0_DB: f64 = 20.0;
const TURN_CYCLES_PER_SAMPLE: f64 = 1e-5;

#[derive(Clone, Copy, PartialEq)]
enum Steer {
    Never,
    TrainingOnly,
    TrainingThenDecisions,
}

fn qpsk() -> Constellation {
    tables::qam_square(4).unwrap()
}

fn sent() -> Vec<u32> {
    draws(SYMBOLS, 4, 0x7e)
}

/// The shaped burst of `sent`, unfiltered at the receiver, so the equaliser is the matched
/// filter too.
fn heard(sent: &[u32], channel: &[(usize, Complex<f32>)]) -> Vec<Complex<f32>> {
    let mut wave = smear(&LinearMod::transmission(&params(&qpsk()), sent), channel);
    add_noise(&mut wave, ES_N0_DB, 0x5eed);
    wave
}

fn clear_path() -> Vec<(usize, Complex<f32>)> {
    vec![(0, ONE)]
}

fn echo() -> Vec<(usize, Complex<f32>)> {
    vec![(0, ONE), (SPS, Complex::from_polar(0.5, 2.0))]
}

/// Symbol errors past training, reading `wave` `late` samples after each symbol's instant.
fn errors(wave: &[Complex<f32>], sent: &[u32], late: usize, steer: Steer) -> usize {
    let table = qpsk();
    let centre = params(&table).pulse().len() / 2;
    let mut eq = TrainedEqualiser::new(SPAN_SYMBOLS).unwrap();
    let delay = eq.delay_symbols();
    let mut errors = 0;
    for k in 0..sent.len() {
        let instant = k * SPS + centre + late;
        eq.push(wave[instant - SPS / 2], wave[instant]);
        let Some(index) = k.checked_sub(delay) else {
            continue;
        };
        let y = eq.output();
        if index < TRAINING {
            if steer != Steer::Never {
                let known = table.points()[table.index_of(sent[index]).unwrap()];
                eq.adapt(known, y, TRAINING_STEP);
            }
            continue;
        }
        errors += usize::from(table.hard_slice(y) != sent[index]);
        if steer == Steer::TrainingThenDecisions {
            eq.adapt(table.nearest(y), y, DECISION_STEP);
        }
    }
    errors
}

#[test]
fn a_fresh_equaliser_hands_on_the_on_time_sample() {
    let mut eq = TrainedEqualiser::new(3).unwrap();
    assert_eq!(eq.span_symbols(), 3);
    assert_eq!(eq.delay_symbols(), 1);
    for k in 0..6u8 {
        eq.push(Complex::new(-1.0, 1.0), Complex::new(f32::from(k), 0.0));
        if let Some(before) = k.checked_sub(1) {
            assert_eq!(eq.output(), Complex::new(f32::from(before), 0.0));
        }
    }
}

#[test]
fn no_span_is_refused() {
    assert_eq!(TrainedEqualiser::new(0).err(), Some(EqualiserError::NoSpan));
}

#[test]
fn training_absorbs_any_timing_miss() {
    let sent = sent();
    let wave = heard(&sent, &clear_path());
    for late in 0..SPS {
        let errors = errors(&wave, &sent, late, Steer::TrainingThenDecisions);
        assert_eq!(errors, 0, "{late} samples late");
    }
    let unsteered = errors(&wave, &sent, SPS / 2, Steer::Never);
    assert!(
        unsteered > SYMBOLS / 20,
        "half a symbol late only cost {unsteered} errors"
    );
}

#[test]
fn training_cancels_an_echo() {
    let sent = sent();
    let wave = heard(&sent, &echo());
    assert_eq!(errors(&wave, &sent, 0, Steer::TrainingThenDecisions), 0);
    let unsteered = errors(&wave, &sent, 0, Steer::Never);
    assert!(unsteered > SYMBOLS / 20, "the echo only cost {unsteered}");
}

#[test]
fn decisions_follow_a_channel_that_turns() {
    let sent = sent();
    let mut wave = heard(&sent, &clear_path());
    rotate(&mut wave, TURN_CYCLES_PER_SAMPLE, 0.0);
    assert_eq!(errors(&wave, &sent, 0, Steer::TrainingThenDecisions), 0);
    let frozen = errors(&wave, &sent, 0, Steer::TrainingOnly);
    assert!(frozen > SYMBOLS / 20, "the turn only cost {frozen}");
}

#[test]
fn reset_forgets_the_channel() {
    let sent = sent();
    let wave = heard(&sent, &echo());
    let table = qpsk();
    let mut eq = TrainedEqualiser::new(SPAN_SYMBOLS).unwrap();
    let fresh = eq.taps().to_vec();
    for (k, pair) in wave.as_chunks::<SPS>().0.iter().take(TRAINING).enumerate() {
        eq.push(pair[0], pair[SPS / 2]);
        let y = eq.output();
        let known = table.points()[table.index_of(sent[k]).unwrap()];
        eq.adapt(known, y, TRAINING_STEP);
    }
    assert_ne!(eq.taps(), fresh);
    eq.reset();
    assert_eq!(eq.taps(), fresh);
    assert_eq!(eq.output(), ZERO);
}

#[test]
fn a_sample_that_is_not_a_number_leaves_the_taps_whole() {
    let mut eq = TrainedEqualiser::new(SPAN_SYMBOLS).unwrap();
    for _ in 0..SPAN_SYMBOLS {
        eq.push(
            Complex::new(f32::NAN, 0.0),
            Complex::new(0.0, f32::INFINITY),
        );
        eq.push(ONE, ONE);
        let y = eq.output();
        eq.adapt(ONE, y, TRAINING_STEP);
    }
    assert!(
        eq.taps()
            .iter()
            .all(|w| w.re.is_finite() && w.im.is_finite())
    );
}

#[test]
fn a_symbol_allocates_nothing() {
    let mut eq = TrainedEqualiser::new(SPAN_SYMBOLS).unwrap();
    assert_no_alloc("TrainedEqualiser symbol", || {
        eq.push(ONE, ONE);
        let y = eq.output();
        eq.adapt(ONE, y, TRAINING_STEP);
    });
}
