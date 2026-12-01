use crate::same::SameBody;
use crate::same::SameLocation;
use crate::same::SameMessage;
use crate::same::SameParams;
use sdrmm_wire::ChannelParams;

use super::*;
use crate::synth;
use sdrmm_decoder_test_support::settings;

const TORNADO: &str = "ZCZC-WXR-TOR-048201-048157+0030-1232200-KEC55/NW-";

fn channel() -> SameChannel {
    let params = ChannelParams::new("same", &SameParams::default()).expect("same settings");
    SameChannel::new(ChannelCtx::at(RATE), settings(params)).expect("opens")
}

fn messages(iq: &[Complex<f32>]) -> (Vec<SameMessage>, u32) {
    let mut channel = sdrmm_decoder_test_support::Tallied::new(channel());
    let mut out = ChannelOutputs::default();
    for block in iq.chunks(4_096) {
        channel.process(block, &mut out);
    }
    let decoded = out
        .events
        .iter()
        .filter_map(sdrmm_wire::DecoderEvent::read::<SameMessage>)
        .collect();
    (decoded, channel.losses().rejected())
}

#[test]
fn a_bit_is_exactly_twenty_four_samples_of_the_audio_rate() {
    assert_eq!(SAMPLES_PER_BIT, 24);
    assert_eq!(AUDIO_RATE, 12_500.0);
}

#[test]
fn the_scope_sees_two_clean_levels_at_the_same_baud_rate() {
    let mut channel = channel();
    let mut out = ChannelOutputs::default();
    out.symbols.set_wanted(true);
    for block in synth::same::burst(TORNADO, RATE).chunks(4_096) {
        channel.process(block, &mut out);
    }
    let tap = &out.symbols;
    assert_eq!(tap.plane, Some(sdrmm_wire::SymbolPlane::Level));
    assert_eq!(tap.reference.len(), 2);
    assert!(tap.symbols.len() > 400, "{} symbols", tap.symbols.len());
    assert_eq!(tap.symbol_rate, SAME_BAUD);
    assert!(tap.evm < 0.2, "EVM {}", tap.evm);
}

#[test]
fn three_matching_bursts_decode_to_one_alert() {
    let (decoded, rejected) = messages(&synth::same::alert(TORNADO, RATE));
    assert_eq!(decoded.len(), 1);
    assert_eq!(rejected, 0);
    let message = &decoded[0];
    assert_eq!(message.raw, TORNADO);
    assert_eq!(message.copies, 2);
    let SameBody::Alert(alert) = &message.body else {
        panic!("expected an alert");
    };
    assert_eq!(alert.event, "TOR");
    assert_eq!(alert.station, "KEC55/NW");
    assert_eq!(
        alert.locations,
        vec![
            SameLocation {
                part: 0,
                state: 48,
                county: 201,
                name: Some("Harris, TX".to_owned()),
            },
            SameLocation {
                part: 0,
                state: 48,
                county: 157,
                name: Some("Fort Bend, TX".to_owned()),
            },
        ]
    );
}

#[test]
fn two_bursts_are_enough_to_settle_a_header() {
    let (decoded, _) = messages(&synth::same::transmission(TORNADO, 2, RATE));
    assert_eq!(decoded.len(), 1);
    assert_eq!(decoded[0].copies, 2);
}

#[test]
fn the_end_of_message_burst_decodes_on_its_own() {
    let (decoded, rejected) = messages(&synth::same::alert("NNNN", RATE));
    assert_eq!(decoded.len(), 1);
    assert_eq!(decoded[0].body, SameBody::EndOfMessage);
    assert_eq!(rejected, 0);
}

#[test]
fn an_alert_survives_noise() {
    let mut iq = synth::same::alert(TORNADO, RATE);
    sdrmm_modem::synth::add_noise(&mut iq, 7, 0.08);
    let (decoded, _) = messages(&iq);
    assert_eq!(decoded.len(), 1);
    assert_eq!(decoded[0].raw, TORNADO);
}

#[test]
fn a_lone_burst_never_settles_and_is_counted_as_rejected() {
    let mut iq = synth::same::transmission(TORNADO, 1, RATE);
    iq.extend(sdrmm_modem::synth::silence(21 * RATE as usize));
    let (decoded, rejected) = messages(&iq);
    assert!(decoded.is_empty());
    assert_eq!(rejected, 1);
}

#[test]
fn two_alerts_in_a_row_both_reach_the_log() {
    let other = "ZCZC-WXR-SVR-048201+0045-1232300-KEC55/NW-";
    let mut iq = synth::same::alert(TORNADO, RATE);
    iq.extend(synth::same::alert(other, RATE));
    let (decoded, rejected) = messages(&iq);
    assert_eq!(
        decoded.iter().map(|m| m.raw.clone()).collect::<Vec<_>>(),
        vec![TORNADO.to_owned(), other.to_owned()]
    );
    assert_eq!(rejected, 0);
}

#[test]
fn silence_decodes_to_nothing() {
    let (decoded, rejected) = messages(&sdrmm_modem::synth::silence(RATE as usize));
    assert!(decoded.is_empty());
    assert_eq!(rejected, 0);
}

#[test]
fn a_bandwidth_outside_the_channel_is_refused() {
    let params = SameParams {
        bandwidth_hz: 1_000.0,
    };
    assert!(
        sdrmm_decoder::Decoder::filter(
            &same_decoder(),
            &ChannelParams::of(&params).expect("settings")
        )
        .is_err()
    );
    assert!(
        SameChannel::new(
            ChannelCtx::at(RATE),
            settings(ChannelParams::of(&params).expect("settings"))
        )
        .is_err()
    );
}

#[test]
fn the_occupied_band_is_the_bandwidth_around_the_carrier() {
    let params = SameParams {
        bandwidth_hz: 25_000.0,
    };
    assert_eq!(occupied_band(&params), (-12_500.0, 12_500.0));
}

#[test]
fn other_params_are_refused() {
    let settings = settings(ChannelParams::bare("nfm"));
    assert!(SameChannel::new(ChannelCtx::at(RATE), settings).is_err());
}
