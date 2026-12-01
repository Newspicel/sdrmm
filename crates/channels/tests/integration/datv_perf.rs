#![allow(clippy::unwrap_used, clippy::expect_used)]

use num_complex::Complex;
use sdrmm_channels::DatvParams;
use sdrmm_channels::DatvStandard;
use sdrmm_channels::{Dvbs2Modulation as Modulation, Dvbs2Rate as Rate, synth};
use sdrmm_decoder::{ChannelCtx, ChannelOutputs};
use sdrmm_modem_test_support::ber::perf::measure_throughput;
use sdrmm_wire::{ChannelParams, ChannelSettings};

const BLOCK: usize = 2_048;
const SECONDS: usize = 1;

struct Row {
    mode: &'static str,
    msamples_per_s: f64,
    realtime_factor: f64,
    frames_ok: u64,
}

fn settings(standard: DatvStandard) -> ChannelSettings {
    ChannelSettings {
        frequency_hz: 0.0,
        squelch: sdrmm_wire::Squelch::Off,
        params: ChannelParams::new(
            "datv",
            &DatvParams {
                standard,
                ..synth::datv::params()
            },
        )
        .expect("datv settings"),
        blanker: Default::default(),
        if_filter: Default::default(),
    }
}

fn drive(
    rx: &mut dyn sdrmm_decoder::Channel,
    iq: &[Complex<f32>],
    outputs: &mut ChannelOutputs,
) -> u64 {
    let mut frames_ok = 0;
    for block in iq.chunks(BLOCK) {
        outputs.reset();
        rx.process(block, outputs);
        for status in outputs
            .events
            .iter()
            .filter_map(sdrmm_wire::DecoderEvent::read::<sdrmm_decoder::broadcast::BroadcastStatus>)
        {
            frames_ok = frames_ok.max(u64::from(status.frames_ok));
        }
    }
    frames_ok
}

fn measure(mode: &'static str, standard: DatvStandard, iq: &[Complex<f32>]) -> Row {
    let input_rate = sdrmm_decoder::input_rate(&settings(standard).params);
    let ctx = ChannelCtx::at(input_rate);
    let mut rx = sdrmm_decoder::create(ctx, &settings(standard)).expect("a DATV receiver");
    let mut outputs = ChannelOutputs::default();
    let frames_ok = drive(rx.as_mut(), iq, &mut outputs);
    assert!(
        frames_ok > 0,
        "{mode}: the receiver never locked, so this would time the search path"
    );
    let msamples_per_s = measure_throughput(1, iq.len() as u64, || {
        drive(rx.as_mut(), iq, &mut outputs);
    });
    Row {
        mode,
        msamples_per_s,
        realtime_factor: msamples_per_s * 1e6 / input_rate,
        frames_ok,
    }
}

#[test]
#[ignore = "throughput survey; run in release: cargo test -p sdrmm-channels --release --test integration datv_perf:: -- --ignored --nocapture"]
fn dvb_s2_modes_against_the_realtime_budget() {
    if cfg!(debug_assertions) {
        eprintln!("skipping the survey: throughput is only meaningful in release");
        return;
    }
    let rows = vec![
        measure(
            "dvbs_qpsk_3/4",
            DatvStandard::DvbS,
            &synth::datv::dvbs(SECONDS),
        ),
        measure(
            "dvbs2_qpsk_3/4_short",
            DatvStandard::DvbS2,
            &synth::datv::dvbs2_mode(SECONDS, Modulation::Qpsk, Rate::R3_4, true, false)
                .expect("a synthetic signal"),
        ),
        measure(
            "dvbs2_qpsk_3/4_normal",
            DatvStandard::DvbS2,
            &synth::datv::dvbs2_mode(SECONDS, Modulation::Qpsk, Rate::R3_4, false, true)
                .expect("a synthetic signal"),
        ),
        measure(
            "dvbs2_qpsk_1/4_normal",
            DatvStandard::DvbS2,
            &synth::datv::dvbs2_mode(SECONDS, Modulation::Qpsk, Rate::R1_4, false, true)
                .expect("a synthetic signal"),
        ),
        measure(
            "dvbs2_8psk_3/4_normal",
            DatvStandard::DvbS2,
            &synth::datv::dvbs2_mode(SECONDS, Modulation::Psk8, Rate::R3_4, false, true)
                .expect("a synthetic signal"),
        ),
        measure(
            "dvbs2_16apsk_3/4_normal",
            DatvStandard::DvbS2,
            &synth::datv::dvbs2_mode(SECONDS, Modulation::Apsk16, Rate::R3_4, false, true)
                .expect("a synthetic signal"),
        ),
        measure(
            "dvbs2_32apsk_5/6_normal",
            DatvStandard::DvbS2,
            &synth::datv::dvbs2_mode(SECONDS, Modulation::Apsk32, Rate::R5_6, false, true)
                .expect("a synthetic signal"),
        ),
    ];
    println!(
        "{:<26} {:>12} {:>11} {:>10}",
        "mode", "MS/s", "realtime", "frames"
    );
    for row in &rows {
        println!(
            "{:<26} {:>12.2} {:>10.2}x {:>10}",
            row.mode, row.msamples_per_s, row.realtime_factor, row.frames_ok
        );
    }
}
