use crate::eot::EotArming;
use crate::eot::EotBattery;
use crate::eot::EotStatus;
use crate::eot::HotCommand;
use crate::eot::HotRequest;
use sdrmm_wire::ChannelParams;

use super::*;
use crate::synth;
use sdrmm_decoder_test_support::settings;

pub(crate) fn status() -> EotStatus {
    EotStatus {
        message_type: 2,
        arming: EotArming::Normal,
        pressure_psig: 87,
        battery: EotBattery::Ok,
        battery_charge_pct: 80,
        valve_ok: true,
        confirmed: false,
        turbine: true,
        motion: true,
        marker_light: true,
        marker_battery_low: false,
        discretionary: false,
        chaining: 3,
    }
}

fn rear() -> synth::eot::Rear {
    synth::eot::Rear {
        unit_address: 23_456,
        status: status(),
    }
}

fn channel() -> EotChannel {
    EotChannel::new(
        ChannelCtx { input_rate: RATE },
        settings(ChannelParams::new("eot", &EotParams::default()).expect("eot settings")),
    )
    .unwrap()
}

fn eot(out: ChannelOutputs) -> Vec<EotMessage> {
    out.events
        .into_iter()
        .filter_map(|event| event.read::<EotMessage>())
        .collect()
}

fn run(iq: &[Complex<f32>]) -> (Vec<EotMessage>, u32) {
    let mut channel = channel();
    let mut out = ChannelOutputs::default();
    for chunk in iq.chunks(991) {
        channel.process(chunk, &mut out);
    }
    let rejected = out.losses().rejected();
    (eot(out), rejected)
}

#[test]
fn the_scope_reads_a_rear_report_as_two_tight_levels() {
    let iq = synth::eot::rear_transmission(&rear(), RATE);
    let mut channel = channel();
    let mut out = ChannelOutputs::default();
    out.symbols.set_wanted(true);
    let mut cleanest = f32::INFINITY;
    for chunk in iq.chunks(4_800) {
        out.reset();
        channel.process(chunk, &mut out);
        let tap = &out.symbols;
        assert_eq!(tap.plane, Some(sdrmm_wire::SymbolPlane::Level));
        assert_eq!(tap.reference.len(), 2);
        assert!(!tap.symbols.is_empty());
        assert_eq!(tap.symbol_rate, TONES.baud);
        cleanest = cleanest.min(tap.evm);
    }
    assert!(cleanest < 0.15, "EVM {cleanest}");
}

fn messages(iq: &[Complex<f32>]) -> Vec<EotMessage> {
    run(iq).0
}

fn bit_run(bits: impl IntoIterator<Item = bool>) -> (Vec<EotMessage>, u32) {
    let mut channel = channel();
    let mut out = ChannelOutputs::default();
    for bit in bits {
        channel.symbol(if bit { 1.0 } else { -1.0 }, &mut out);
    }
    let rejected = out.losses().rejected();
    (eot(out), rejected)
}

fn bit_messages(bits: impl IntoIterator<Item = bool>) -> Vec<EotMessage> {
    bit_run(bits).0
}

#[test]
fn decodes_a_rear_unit_burst_once_despite_its_repeat() {
    let got = messages(&synth::eot::rear_transmission(&rear(), RATE));
    assert_eq!(
        got,
        [EotMessage {
            unit_address: 23_456,
            report: EotReport::Rear(status()),
            errors_corrected: 0,
        }]
    );
}

#[test]
fn decodes_a_head_unit_emergency() {
    let head = synth::eot::Head {
        unit_address: 98_765,
        code: 0xAA,
    };
    let got = messages(&synth::eot::head_transmission(head, RATE));
    assert_eq!(
        got,
        [EotMessage {
            unit_address: 98_765,
            report: EotReport::Head(HotRequest {
                command: HotCommand::Emergency,
                code: 0xAA,
                copies: 3,
            }),
            errors_corrected: 0,
        }]
    );
}

#[test]
fn decodes_through_noise_at_an_offset() {
    let mut iq = synth::eot::rear_transmission(&rear(), RATE);
    sdrmm_modem::synth::shift(&mut iq, 400.0, RATE);
    sdrmm_modem::synth::add_noise(&mut iq, 0xE07, 0.6);
    let got = messages(&iq);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].report, EotReport::Rear(status()));
}

#[test]
fn inverted_tones_still_decode() {
    let bits = synth::eot::rear_bits(&rear()).into_iter().map(|bit| !bit);
    let got = bit_messages(bits);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].unit_address, 23_456);
}

#[test]
fn a_broken_block_is_counted_not_emitted() {
    let mut bits = synth::eot::rear_bits(&rear());
    let half = bits.len() / 2;
    for at in [100, 110, 120] {
        bits[at] = !bits[at];
        bits[half + at] = !bits[half + at];
    }
    bits.extend([false; 400]);
    let (got, rejected) = bit_run(bits);
    assert!(got.is_empty(), "{got:?}");
    assert_eq!(rejected, 2);
}

#[test]
fn corrected_bits_are_reported() {
    let mut bits = synth::eot::rear_bits(&rear());
    let half = bits.len() / 2;
    bits.truncate(half);
    bits[90] = !bits[90];
    let got = bit_messages(bits);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].errors_corrected, 1);
}

#[test]
fn noise_alone_emits_and_rejects_nothing() {
    let mut iq = sdrmm_modem::synth::silence(RATE as usize * 20);
    sdrmm_modem::synth::add_noise(&mut iq, 0xBAD, 1.0);
    assert_eq!(run(&iq), (Vec::new(), 0));
}

fn weak_copies(sync_lost: bool) -> (Vec<EotMessage>, u32) {
    let bits = synth::eot::rear_bits(&rear());
    let half = bits.len() / 2;
    let mut symbols = bits
        .iter()
        .map(|&bit| if bit { 1.0 } else { -1.0 })
        .collect::<Vec<f32>>();
    for (copy, positions) in [(0, [90, 100, 110]), (half, [95, 105, 115])] {
        for at in positions {
            symbols[copy + at] *= -0.2;
        }
    }
    if sync_lost {
        for at in [half + 70, half + 72, half + 74] {
            symbols[at] = -symbols[at];
        }
    }
    symbols.extend([-1.0; 200]);
    let mut channel = channel();
    let mut out = ChannelOutputs::default();
    for symbol in symbols {
        channel.symbol(symbol, &mut out);
    }
    let rejected = out.losses().rejected();
    (eot(out), rejected)
}

#[test]
fn two_weak_copies_add_up_to_one_good_frame() {
    let (got, rejected) = weak_copies(false);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].report, EotReport::Rear(status()));
    assert_eq!(rejected, 0);
}

#[test]
fn a_repeat_that_never_syncs_still_joins_the_first_copy() {
    let (got, _) = weak_copies(true);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].report, EotReport::Rear(status()));
}

fn wav_audio(wav: &[u8]) -> Vec<f32> {
    let data = wav
        .windows(4)
        .position(|tag| tag == b"data")
        .map_or(wav.len(), |at| at + 8);
    wav[data..]
        .iter()
        .map(|&byte| (f32::from(byte) - 128.0) / 128.0)
        .collect()
}

struct Heard {
    pressure_psig: u8,
    motion: bool,
    marker_light: bool,
    turbine: bool,
    battery_charge_pct: u8,
}

fn off_air(heard: &Heard) -> EotStatus {
    EotStatus {
        message_type: 0,
        arming: EotArming::Normal,
        pressure_psig: heard.pressure_psig,
        battery: EotBattery::Ok,
        battery_charge_pct: heard.battery_charge_pct,
        valve_ok: true,
        confirmed: false,
        turbine: heard.turbine,
        motion: heard.motion,
        marker_light: heard.marker_light,
        marker_battery_low: true,
        discretionary: false,
        chaining: 3,
    }
}

#[test]
fn decodes_three_rear_units_from_an_off_air_recording() {
    let audio = wav_audio(include_bytes!(
        "../../../../fixtures/eot/pyeot_demo3_48k.wav"
    ));
    let peak = audio
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    let audio = audio.iter().map(|sample| sample / peak).collect::<Vec<_>>();
    let got = messages(&sdrmm_modem::synth::fm_modulate(&audio, DEVIATION_HZ, RATE));
    let reports = got
        .iter()
        .map(|message| {
            (
                message.unit_address,
                message.report.clone(),
                message.errors_corrected,
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        reports,
        [
            (
                39_572,
                EotReport::Rear(off_air(&Heard {
                    pressure_psig: 89,
                    motion: false,
                    marker_light: true,
                    turbine: true,
                    battery_charge_pct: 83,
                })),
                0
            ),
            (
                10_690,
                EotReport::Rear(off_air(&Heard {
                    pressure_psig: 66,
                    motion: false,
                    marker_light: false,
                    turbine: false,
                    battery_charge_pct: 91,
                })),
                0
            ),
            (
                19_472,
                EotReport::Rear(off_air(&Heard {
                    pressure_psig: 89,
                    motion: true,
                    marker_light: false,
                    turbine: true,
                    battery_charge_pct: 71,
                })),
                0
            ),
        ]
    );
}
