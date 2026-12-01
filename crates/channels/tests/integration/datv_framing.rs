#![allow(clippy::unwrap_used, clippy::expect_used)]

use num_complex::Complex;
use sdrmm_channels::synth::datv::{Framing, Iscr};
use sdrmm_channels::{DatvParams, DatvStandard};
use sdrmm_channels::{Dvbs2Modulation as Modulation, Dvbs2Rate as Rate, synth};
use sdrmm_decoder::broadcast::BroadcastStatus;
use sdrmm_decoder::{ChannelCtx, ChannelOutputs};
use sdrmm_wire::{BroadcastData, ChannelParams, ChannelSettings};

const BLOCK: usize = 2_048;

/// The last status a DVB-S2 receiver reports for `iq` and the datagrams it handed on.
fn received(iq: &[Complex<f32>]) -> (BroadcastStatus, usize) {
    let params = DatvParams {
        standard: DatvStandard::DvbS2,
        ..synth::datv::params()
    };
    let settings = ChannelSettings {
        frequency_hz: 0.0,
        squelch: sdrmm_wire::Squelch::Off,
        params: ChannelParams::new("datv", &params).expect("datv settings"),
        blanker: Default::default(),
        if_filter: Default::default(),
    };
    let ctx = ChannelCtx::at(sdrmm_decoder::input_rate(&settings.params));
    let mut rx = sdrmm_decoder::create(ctx, &settings).expect("a DATV receiver");
    let mut outputs = ChannelOutputs::default();
    let mut status = None;
    let mut datagrams = 0;
    for block in iq.chunks(BLOCK) {
        outputs.reset();
        rx.process(block, &mut outputs);
        for event in &outputs.events {
            status = event.read::<BroadcastStatus>().or(status);
            datagrams += usize::from(event.read::<BroadcastData>().is_some());
        }
    }
    (status.expect("a status"), datagrams)
}

const CLOCKED: Option<Iscr> = Some(Iscr {
    long: true,
    step: 1_504,
});

#[test]
fn every_transport_framing_reaches_the_program_table() {
    for (short, framing) in [
        (true, Framing::default()),
        (
            false,
            Framing {
                null_deletion: true,
                iscr: CLOCKED,
                ..Framing::default()
            },
        ),
        (
            true,
            Framing {
                high_efficiency: true,
                ..Framing::default()
            },
        ),
        (
            false,
            Framing {
                high_efficiency: true,
                null_deletion: true,
                iscr: CLOCKED,
                stream: Some(4),
            },
        ),
    ] {
        let iq = synth::datv::dvbs2_framed(2, Modulation::Qpsk, Rate::R3_4, short, !short, framing)
            .expect("a synthetic signal");
        let (status, _) = received(&iq);
        let what = format!("{framing:?} short={short}: {status:?}");
        assert!(status.frames_ok >= if short { 56 } else { 12 }, "{what}");
        assert_eq!(status.frames_bad, 0, "{what}");
        assert_eq!(
            status.label.as_deref(),
            Some(synth::datv::PROGRAM_NAME),
            "{what}"
        );
    }
}

#[test]
fn a_very_low_signal_carrier_takes_a_high_efficiency_stream() {
    let framing = Framing {
        high_efficiency: true,
        ..Framing::default()
    };
    let iq = synth::datv::dvbs2_very_low_framed(4, 3, framing).expect("a synthetic signal");
    let (status, _) = received(&iq);
    assert!(status.frames_ok >= 29, "{status:?}");
    assert_eq!(status.frames_bad, 0, "{status:?}");
    assert_eq!(status.label.as_deref(), Some(synth::datv::PROGRAM_NAME));
}

#[test]
fn a_high_efficiency_generic_stream_hands_on_its_datagrams() {
    let iq = synth::datv::dvbs2_generic_high_efficiency(1, &[2]).expect("a synthetic signal");
    let (status, datagrams) = received(&iq);
    assert!(status.frames_ok >= 12, "{status:?}");
    assert_eq!(status.frames_bad, 0, "{status:?}");
    assert!(datagrams >= 12, "{datagrams} datagrams");
}
