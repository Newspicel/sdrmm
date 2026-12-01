#![allow(clippy::unwrap_used, clippy::expect_used)]
//! A channel reading a signal allocates only for what it hands out: events, pictures and
//! decoded speech. A block that hands out nothing allocates nothing, and the first signal a
//! fresh channel reads costs no more than the same signal read again, so no scratch grows on
//! the DSP thread when a decoder first finds something.

use num_complex::Complex;
use sdrmm_decoder::{Channel, ChannelCtx, ChannelOutputs};
use sdrmm_dsp::Ddc;
use sdrmm_test_support::measure_allocs;
use sdrmm_wire::ChannelSettings;

use super::first_block::{host_outputs, spoke};

/// Samples of a capture the radio hands over at once.
const BLOCK: usize = 2_048;

const M17_RATE: f64 = 48_000.0;

/// A capture and the decoder that reads it.
struct Capture {
    type_id: &'static str,
    rate: f64,
    iq: fn() -> Vec<Complex<f32>>,
}

const CAPTURES: [Capture; 4] = [
    Capture {
        type_id: "m17",
        rate: M17_RATE,
        iq: m17_calls,
    },
    Capture {
        type_id: "adsb",
        rate: 2_000_000.0,
        iq: || {
            cf32(include_bytes!(
                "../../../../fixtures/adsb_offair_2m.sigmf-data"
            ))
        },
    },
    Capture {
        type_id: "vdl2",
        rate: 48_000.0,
        iq: || {
            cf32(include_bytes!(
                "../../../../fixtures/vdl2_offair_48k.sigmf-data"
            ))
        },
    },
    Capture {
        type_id: "hfdl",
        rate: 12_000.0,
        iq: || {
            cf32(include_bytes!(
                "../../../../fixtures/hfdl_offair_12k.sigmf-data"
            ))
        },
    },
];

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
        sdrmm_decoder::default_settings(self.type_id).unwrap()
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

/// What reading a capture once allocated: in the blocks that handed out nothing, and in all.
#[derive(Debug, Default)]
struct Read {
    quiet: u64,
    total: u64,
    events: usize,
}

fn read(channel: &mut dyn Channel, blocks: &[Vec<Complex<f32>>], out: &mut ChannelOutputs) -> Read {
    let mut read = Read::default();
    for block in blocks {
        out.reset();
        let allocations = measure_allocs(|| channel.process(block, out));
        read.total += allocations;
        read.events += out.events.len();
        if !spoke(out) && out.audio_pcm.is_empty() {
            read.quiet += allocations;
        }
    }
    read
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
        let mut out = host_outputs(largest, rate);
        let first = read(channel.as_mut(), &blocks, &mut out);
        let again = read(channel.as_mut(), &blocks, &mut out);
        let id = capture.type_id;
        assert!(first.events > 0, "{id} read nothing");
        assert_eq!(
            first.quiet, 0,
            "{id} allocated in a block that said nothing"
        );
        assert_eq!(
            again.quiet, 0,
            "{id} allocated in a block that said nothing"
        );
        assert!(
            first.total <= again.total,
            "{id} allocated to find its first signal: {first:?}, then {again:?}"
        );
    }
}
