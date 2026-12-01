#![allow(clippy::unwrap_used, clippy::expect_used)]
//! A channel reading a signal allocates only for what it hands out: events, pictures and
//! decoded speech. A block that hands out nothing allocates nothing, and once the signal is
//! read the channel holds no more than before, so no scratch grows on the DSP thread when a
//! decoder first finds something. Every decoder reads its own fixture this way in
//! `builtin::finds`; these are captures off the air and signals those fixtures do not carry.

use num_complex::Complex;
use sdrmm_decoder::ChannelCtx;
use sdrmm_decoder_test_support::allocations::{
    assert_first_find_holds, host_outputs, read, spoke, status_cost,
};
use sdrmm_dsp::Ddc;
use sdrmm_test_support::measure_allocs;
use sdrmm_wire::ChannelSettings;

/// Samples of a capture the radio hands over at once.
const BLOCK: usize = 2_048;

const M17_RATE: f64 = 48_000.0;

const VOICE_RATE: f64 = 48_000.0;
const TETRA_RATE: f64 = 72_000.0;
const AERO_RATE: f64 = 48_000.0;
/// How long an Aero frame waits on the next before it is handed out, and a second.
const AERO_WAIT_S: f64 = 2.0;
const QUIET_AMPLITUDE: f32 = 0.01;

/// A capture and the decoder that reads it.
struct Capture {
    type_id: &'static str,
    rate: f64,
    /// Where the decoder is tuned, for one that reads its channel number off its frequency.
    tuned_hz: Option<f64>,
    iq: fn() -> Vec<Complex<f32>>,
}

impl Capture {
    const fn of(type_id: &'static str, rate: f64, iq: fn() -> Vec<Complex<f32>>) -> Self {
        Self {
            type_id,
            rate,
            tuned_hz: None,
            iq,
        }
    }

    const fn tuned(mut self, hz: f64) -> Self {
        self.tuned_hz = Some(hz);
        self
    }
}

const CAPTURES: [Capture; 9] = [
    Capture::of("m17", M17_RATE, m17_calls),
    Capture::of("adsb", 2_000_000.0, || {
        cf32(include_bytes!(
            "../../../../fixtures/adsb_offair_2m.sigmf-data"
        ))
    }),
    Capture::of("vdl2", 48_000.0, || {
        cf32(include_bytes!(
            "../../../../fixtures/vdl2_offair_48k.sigmf-data"
        ))
    }),
    Capture::of("hfdl", 12_000.0, || {
        cf32(include_bytes!(
            "../../../../fixtures/hfdl_offair_12k.sigmf-data"
        ))
    }),
    Capture::of("nxdn", 12_000.0, || {
        cf32(include_bytes!(
            "../../../../fixtures/nxdn48_offair_12k.sigmf-data"
        ))
    }),
    Capture::of("ysf", VOICE_RATE, ysf_call),
    Capture::of("tetra", TETRA_RATE, || {
        sdrmm_channels::synth::tetra::sample(sdrmm_channels::synth::tetra::Cell::default())
            .modulate()
    }),
    Capture::of("gsm", 1_625_000.0 / 3.0, || {
        cf32(include_bytes!(
            "../../../../fixtures/gsm_dcs1800_arfcn725_541k.sigmf-data"
        ))
    })
    .tuned(1_847_800_000.0),
    Capture::of("inmarsat_aero", AERO_RATE, aero_frame),
];

fn ysf_call() -> Vec<Complex<f32>> {
    use sdrmm_channels::synth::ysf::{Call, Fich, transmission_with_callsigns};
    let call = transmission_with_callsigns(&Fich::default(), &Call::default(), VOICE_RATE);
    sdrmm_modem::synth::spaced([call], 0.3, VOICE_RATE)
}

/// The recorded P channel frame, then the quiet a receiver hears while the frame waits for one
/// to follow.
fn aero_frame() -> Vec<Complex<f32>> {
    let mut iq = ci16(include_bytes!(
        "../../../../fixtures/inmarsat_aero_offair_48k.sigmf-data"
    ));
    let recorded = iq.len();
    iq.resize(
        recorded + (AERO_WAIT_S * AERO_RATE) as usize,
        Complex::default(),
    );
    sdrmm_modem::synth::add_noise(&mut iq[recorded..], 0x7A11, QUIET_AMPLITUDE);
    iq
}

fn ci16(bytes: &[u8]) -> Vec<Complex<f32>> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&[i0, i1, q0, q1]| {
            Complex::new(
                f32::from(i16::from_le_bytes([i0, i1])) / 32_768.0,
                f32::from(i16::from_le_bytes([q0, q1])) / 32_768.0,
            )
        })
        .collect()
}

fn m17_calls() -> Vec<Complex<f32>> {
    let calls = ["DL1ABA", "DL1ABB", "DL1ABC"]
        .into_iter()
        .map(|caller| sdrmm_channels::synth::m17::transmission("ALL", caller, M17_RATE));
    sdrmm_modem::synth::spaced(calls, 0.3, M17_RATE)
}

fn cf32(bytes: &[u8]) -> Vec<Complex<f32>> {
    bytes
        .as_chunks::<8>()
        .0
        .iter()
        .map(|s| {
            Complex::new(
                f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
                f32::from_le_bytes([s[4], s[5], s[6], s[7]]),
            )
        })
        .collect()
}

impl Capture {
    fn settings(&self) -> ChannelSettings {
        let settings = sdrmm_decoder::default_settings(self.type_id).unwrap();
        ChannelSettings {
            frequency_hz: self.tuned_hz.unwrap_or(settings.frequency_hz),
            ..settings
        }
    }

    /// The capture as the engine hands it to the channel: at the decoder's rate, through its
    /// filter, block by block.
    fn blocks(&self, settings: &ChannelSettings) -> Vec<Vec<Complex<f32>>> {
        let rate = sdrmm_decoder::input_rate(&settings.params);
        let mut ddc = Ddc::new(self.rate, rate, 0.0).unwrap();
        let mut filter = sdrmm_decoder::channel_filter(&settings.params).unwrap();
        let mut narrow = Vec::new();
        (self.iq)()
            .chunks(BLOCK)
            .map(|block| {
                let mut filtered = Vec::new();
                ddc.process(block, &mut narrow);
                filter.process(&narrow, &mut filtered);
                filtered
            })
            .collect()
    }
}

#[test]
fn a_first_find_allocates_only_for_what_it_hands_out() {
    for capture in &CAPTURES {
        let settings = capture.settings();
        let blocks = capture.blocks(&settings);
        let rate = sdrmm_decoder::input_rate(&settings.params);
        let largest = blocks.iter().map(Vec::len).max().unwrap();
        let ctx = ChannelCtx {
            input_rate: rate,
            largest_block: largest,
        };
        let mut channel = sdrmm_decoder::create(ctx, &settings).unwrap();
        let first = read(channel.as_mut(), &blocks, rate);
        let again = read(channel.as_mut(), &blocks, rate);
        let id = capture.type_id;
        assert!(first.handed_out > 0, "{id} read nothing");
        assert_first_find_holds(id, &first, &again);
    }
}

/// A block that hands out speech and nothing else allocates nothing: the vocoder synthesizes
/// in place and the host holds the room.
#[test]
fn m17_speech_alone_allocates_nothing() {
    let capture = &CAPTURES[0];
    let settings = capture.settings();
    let blocks = capture.blocks(&settings);
    let rate = sdrmm_decoder::input_rate(&settings.params);
    let largest = blocks.iter().map(Vec::len).max().unwrap();
    let ctx = ChannelCtx {
        input_rate: rate,
        largest_block: largest,
    };
    let mut channel = sdrmm_decoder::create(ctx, &settings).unwrap();
    let mut out = host_outputs(largest, rate);
    let mut speech_alone = 0;
    for block in &blocks {
        out.reset();
        let allocations = measure_allocs(|| channel.process(block, &mut out));
        if !spoke(&out) && !out.audio_pcm.is_empty() {
            speech_alone += 1;
            assert_eq!(allocations, status_cost(out.status.as_ref()));
        }
    }
    assert!(speech_alone > 0, "no block carried speech alone");
}

/// A DATV channel set to DVB-S2 reads a carrier of null packets, which its frames carry and
/// nothing hands out: no codec and no frame scratch is built when the first frame arrives,
/// and no frame allocates.
#[test]
fn a_dvb_s2_carrier_is_first_found_without_allocating() {
    use sdrmm_channels::{DatvParams, DatvStandard, synth};

    let params = DatvParams {
        standard: DatvStandard::DvbS2,
        ..synth::datv::params()
    };
    let settings = ChannelSettings {
        params: sdrmm_wire::ChannelParams::new("datv", &params).unwrap(),
        ..sdrmm_decoder::default_settings("datv").unwrap()
    };
    let rate = sdrmm_decoder::input_rate(&settings.params);
    let iq = synth::datv::dvbs2_idle(2).unwrap();
    let blocks: Vec<Vec<Complex<f32>>> = iq.chunks(BLOCK).map(<[_]>::to_vec).collect();
    let ctx = ChannelCtx {
        input_rate: rate,
        largest_block: BLOCK,
    };
    let mut channel = sdrmm_decoder::create(ctx, &settings).unwrap();
    let first = read(channel.as_mut(), &blocks, rate);
    let again = read(channel.as_mut(), &blocks, rate);
    assert!(first.handed_out > 0, "DVB-S2 read nothing");
    assert_first_find_holds("datv dvb-s2", &first, &again);
    let mut out = host_outputs(BLOCK, rate);
    let mut frames = 0;
    for block in &blocks {
        out.reset();
        channel.process(block, &mut out);
        for status in out
            .events
            .iter()
            .filter_map(sdrmm_wire::DecoderEvent::read::<sdrmm_decoder::broadcast::BroadcastStatus>)
        {
            frames = frames.max(status.frames_ok);
        }
    }
    assert!(frames >= 30, "{frames} frames read in three passes");
}

/// A DVB-S and a DVB-S2 carrier with a programme on them: its tables, its sound and its
/// pictures. The channel allocates for the sound and the pictures it hands out and for
/// nothing else, and holds no more once the carrier is read.
#[test]
fn a_programme_carrying_carrier_allocates_only_for_what_it_hands_out() {
    use sdrmm_channels::{DatvParams, DatvStandard, Dvbs2Modulation, Dvbs2Rate, synth};

    let carriers = [
        (DatvStandard::DvbS, synth::datv::dvbs(3)),
        (
            DatvStandard::DvbS2,
            synth::datv::dvbs2_mode(3, Dvbs2Modulation::Qpsk, Dvbs2Rate::R3_4, false, true)
                .unwrap(),
        ),
    ];
    for (standard, iq) in carriers {
        let params = DatvParams {
            standard,
            ..synth::datv::params()
        };
        let settings = ChannelSettings {
            params: sdrmm_wire::ChannelParams::new("datv", &params).unwrap(),
            ..sdrmm_decoder::default_settings("datv").unwrap()
        };
        let rate = sdrmm_decoder::input_rate(&settings.params);
        let blocks: Vec<Vec<Complex<f32>>> = iq.chunks(BLOCK).map(<[_]>::to_vec).collect();
        let ctx = ChannelCtx {
            input_rate: rate,
            largest_block: BLOCK,
        };
        let mut channel = sdrmm_decoder::create(ctx, &settings).unwrap();
        let first = read(channel.as_mut(), &blocks, rate);
        let again = read(channel.as_mut(), &blocks, rate);
        let id = format!("datv {standard:?}");
        assert!(first.handed_out > 0, "{id} read nothing");
        assert_first_find_holds(&id, &first, &again);
    }
}
