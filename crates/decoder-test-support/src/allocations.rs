//! What a channel allocates on the DSP thread, block by block. A binary that measures it runs
//! `sdrmm_test_support::CountingAlloc` as its allocator.

use std::fmt;

use num_complex::Complex;
use sdrmm_decoder::{AUDIO_RATE, Channel, ChannelOutputs};
use sdrmm_test_support::{measure_allocs, measure_growth};
use sdrmm_wire::ChannelStatus;

/// The samples the engine holds on top of the block it cuts.
pub const SLACK: usize = 64;

/// The longest block the engine hands a channel fed at `rate`: the one it cuts for a radio
/// running at that same rate, and the slack it holds on top.
#[must_use]
pub fn longest_block(rate: f64) -> usize {
    let cut = if rate >= 8_192_000.0 {
        8_192
    } else if rate >= 4_096_000.0 {
        4_096
    } else {
        2_048
    };
    cut + SLACK
}

/// The bytes one more channel holds once `open` built it. One of its kind is open already, so
/// the tables they share are not counted.
pub fn reserved<T>(mut open: impl FnMut() -> T) -> i64 {
    let shares = open();
    let mut opened = None;
    let reserved = measure_growth(|| opened = Some(open()));
    drop((shares, opened));
    reserved
}

/// Outputs with the room the engine holds for a block of `block` samples at `rate`.
#[must_use]
pub fn host_outputs(block: usize, rate: f64) -> ChannelOutputs {
    let frames = (block as f64 * f64::from(AUDIO_RATE) / rate).ceil() as usize + SLACK;
    let mut out = ChannelOutputs::default();
    out.audio_pcm.reserve(2 * frames);
    out.events.reserve(16);
    out
}

/// Whether the block handed out an event or a picture, which it may allocate for freely.
#[must_use]
pub fn spoke(out: &ChannelOutputs) -> bool {
    !out.events.is_empty() || !out.images().is_empty() || !out.video().is_empty()
}

/// The allocations a status takes to hand out: one for each list and text it carries.
#[must_use]
pub fn status_cost(status: Option<&ChannelStatus>) -> u64 {
    status.map_or(0, |status| {
        measure_allocs(|| {
            std::hint::black_box(status.clone());
        })
    })
}

/// What reading a signal once allocated.
#[derive(Clone, Copy, Debug, Default)]
pub struct Reading {
    /// Allocations in the blocks that handed out nothing, a status aside.
    pub quiet: u64,
    /// Allocations in all blocks.
    pub total: u64,
    /// Bytes the channel holds after the read that it did not hold before: scratch that grew.
    pub grown: i64,
    /// Events, pictures and blocks of audio handed out.
    pub handed_out: usize,
}

impl fmt::Display for Reading {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} allocations, {} of them quiet, {} bytes grown, {} handed out",
            self.total, self.quiet, self.grown, self.handed_out
        )
    }
}

/// Reads `blocks` at `rate` through `channel` with a viewer watching, into outputs with the
/// room the engine holds, and counts what the channel allocates and keeps.
pub fn read(channel: &mut dyn Channel, blocks: &[Vec<Complex<f32>>], rate: f64) -> Reading {
    let largest = blocks.iter().map(Vec::len).max().unwrap_or(0);
    let mut reading = Reading::default();
    reading.grown = measure_growth(|| {
        let mut out = host_outputs(largest, rate);
        out.set_video_wanted(true);
        for block in blocks {
            out.reset();
            let allocations = measure_allocs(|| channel.process(block, &mut out));
            let allocations = allocations.saturating_sub(status_cost(out.status.as_ref()));
            let audio = usize::from(!out.audio_pcm.is_empty());
            let pictures = out.images().len() + out.video().len();
            reading.total += allocations;
            reading.handed_out += out.events.len() + pictures + audio;
            if !spoke(&out) && audio == 0 {
                reading.quiet += allocations;
            }
        }
    });
    reading
}

/// Fails unless a channel that read a signal twice, `first` fresh and then `again`, allocated
/// only for what it handed out: nothing in a block that handed out nothing, and nothing it
/// still holds once the signal is read.
pub fn assert_first_find_holds(id: &str, first: &Reading, again: &Reading) {
    assert_eq!(
        first.quiet + again.quiet,
        0,
        "{id} allocated in a block that said nothing: {first}, then {again}"
    );
    assert!(
        first.grown <= 0 && again.grown <= 0,
        "{id} grew reading a signal: {first}, then {again}"
    );
}
