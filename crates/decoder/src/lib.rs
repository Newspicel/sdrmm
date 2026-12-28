//! The one decoder API: what a decoder declares, how a channel runs, and the registries that
//! open both. Built-in decoders and plugins implement the same traits.

use std::{sync::Arc, thread};

use num_complex::Complex;
use sdrmm_wire::{ChannelDescriptor, ChannelSettings, ChannelStatus, DecoderEvent, PositionFix};

pub mod aircraft;
mod asked;
pub mod audio_chain;
pub mod broadcast;
pub mod catalog;
pub mod encoder;
mod filter;
mod front;
pub mod helper;
pub mod if_stage;
pub mod link;
pub mod offload;
pub mod pacer;
mod picture;
pub mod registry;
pub mod signal_id;
pub mod symbols;
mod tally;
pub mod trim;
pub mod voice;

pub use asked::{reshape, shaped};
pub use audio_chain::{AudioChain, ClickProfile, DenoiseNets, click_profile};
pub use encoder::Encoder;
pub use filter::ChannelFilter;
pub use front::ChannelFront;
use picture::Pictures;
pub use picture::{DecodedImage, Lines, Look, Pacing, PictureFeed, Progress, Redraw, VideoPicture};
pub use registry::{
    ChannelLayout, Decoder, Follow, Native, Registry, Retune, TrunkGrant, TrunkPlacement, Trunking,
    Tuned, announced_placements, audio_channels, channel_band, channel_filter, check, create,
    default_settings, descriptor, descriptors, input_rate, install_plugin_kinds, install_plugins,
    layout, normalize, occupied_band, plugin_refusal, recipe, recipes, registry, retune_of,
    signal_catalog, trunking, tune,
};
/// How a decoder's own worker thread is woken, for one that keeps its own.
pub use sdrmm_dsp::math::workers::{IDLE_PARK, Waker};
pub use symbols::SymbolTap;
pub use tally::Tally;

pub const AUDIO_RATE: u32 = sdrmm_wire::audio::AUDIO_RATE_HZ;

/// Makes `decoders` and `encoders` what this build compiles in. Startup calls it before anything
/// reads either registry; the first call wins, so tests may call it as often as they like.
pub fn install(decoders: fn() -> Vec<Arc<dyn Decoder>>, encoders: fn() -> Vec<Arc<dyn Encoder>>) {
    registry::install_built_ins(decoders);
    encoder::install_built_ins(encoders);
}

/// A channel's settings as its decoder's struct, refusing another decoder's.
pub fn settings_of<P: sdrmm_wire::DecoderSettings>(
    settings: &ChannelSettings,
) -> Result<P, ChannelError> {
    settings
        .params
        .decode()
        .map_err(ChannelError::InvalidSettings)
}

/// A channel's settings as its decoder's struct, checked against `form` first. For a channel's
/// own constructor and `apply`, which a caller can reach without going through its decoder.
pub fn settings_within<P: sdrmm_wire::DecoderSettings>(
    settings: &ChannelSettings,
    form: fn() -> Vec<sdrmm_wire::SettingField>,
) -> Result<P, ChannelError> {
    settings
        .params
        .check_form(&form())
        .map_err(ChannelError::InvalidSettings)?;
    settings_of(settings)
}

/// The narrowest of `widths_hz` that holds `wanted_hz`, or the widest when none does: where a
/// width measured off the air lands on a form that offers only some.
#[must_use]
pub fn fitting_width(widths_hz: &[f64], wanted_hz: f64) -> f64 {
    let widest = widths_hz.iter().copied().fold(0.0, f64::max);
    widths_hz
        .iter()
        .copied()
        .filter(|&width| width >= wanted_hz)
        .fold(widest, f64::min)
}

/// A serde default for a setting that starts on.
#[must_use]
pub const fn default_true() -> bool {
    true
}

/// The gain control that brings decoded voice to a steady listening level.
#[must_use]
pub fn voice_leveller() -> sdrmm_dsp::Agc {
    sdrmm_dsp::Agc::new(f64::from(AUDIO_RATE), 0.25, 0.005, 0.5, 100.0)
}

#[derive(Debug, thiserror::Error)]
pub enum ChannelError {
    #[error("unknown channel type: {0}")]
    UnknownType(String),
    #[error("invalid settings: {0}")]
    InvalidSettings(String),
    #[error("invalid payload: {0}")]
    InvalidPayload(String),
    #[error("{0}")]
    Refused(&'static str),
    #[error("{0}")]
    Unsupported(String),
    #[error("type {0} is already built in")]
    BuiltIn(String),
    #[error("type {0} is loaded twice")]
    LoadedTwice(String),
}

#[derive(Clone, Copy, Debug)]
pub struct ChannelCtx {
    pub input_rate: f64,
    /// The most samples one `process` call carries. A channel holds room for it from the
    /// start, so no block grows a buffer on the DSP thread. A longer block still decodes.
    pub largest_block: usize,
}

impl ChannelCtx {
    /// A channel fed at `input_rate` in blocks of no set length, as a file or a test feeds it.
    #[must_use]
    pub const fn at(input_rate: f64) -> Self {
        Self {
            input_rate,
            largest_block: 0,
        }
    }

    /// Whether heavy work gains from a thread beside the DSP thread: on a live path, with a
    /// core to spare. A file or a test takes its results in the call that made them.
    #[must_use]
    pub fn beside(&self) -> bool {
        self.largest_block > 0 && thread::available_parallelism().is_ok_and(|cores| cores.get() > 1)
    }

    /// An empty buffer with room for one block.
    #[must_use]
    pub fn block<T>(&self) -> Vec<T> {
        Vec::with_capacity(self.largest_block)
    }

    /// An empty buffer with room for what one block becomes at `rate`.
    #[must_use]
    pub fn block_at<T>(&self, rate: f64) -> Vec<T> {
        Vec::with_capacity(self.largest_block_at(rate))
    }

    /// The most samples one block becomes at `rate`.
    #[must_use]
    pub fn largest_block_at(&self, rate: f64) -> usize {
        if self.largest_block == 0 || self.input_rate <= 0.0 {
            return 0;
        }
        (self.largest_block as f64 * rate / self.input_rate).ceil() as usize + 1
    }
}

#[derive(Default)]
pub struct ChannelOutputs {
    pub audio_pcm: Vec<f32>,
    pub audio_rate: u32,
    /// The timeslot the audio is from, on a carrier that has several.
    pub audio_slot: Option<u8>,
    pub events: Vec<DecoderEvent>,
    pub symbols: SymbolTap,
    pub status: Option<ChannelStatus>,
    pictures: Pictures,
    losses: Tally,
}

/// What a block's outputs held at one moment, to go back to.
#[derive(Clone, Copy, Debug)]
pub struct Mark {
    audio: usize,
    audio_rate: u32,
    audio_slot: Option<u8>,
    events: usize,
    pictures: picture::Mark,
    status: bool,
    losses: Tally,
}

impl ChannelOutputs {
    /// What the outputs hold now, for [`Self::rewind`].
    #[must_use]
    pub fn mark(&self) -> Mark {
        Mark {
            audio: self.audio_pcm.len(),
            audio_rate: self.audio_rate,
            audio_slot: self.audio_slot,
            events: self.events.len(),
            pictures: self.pictures.mark(),
            status: self.status.is_some(),
            losses: self.losses,
        }
    }

    /// Drops what was written since `mark`, for a block that is lost: what a retune or a
    /// settings change handed out before it stays. A status written over an earlier one stays
    /// too, the earlier one being gone.
    pub fn rewind(&mut self, mark: &Mark) {
        self.audio_pcm.truncate(mark.audio);
        self.audio_rate = mark.audio_rate;
        self.audio_slot = mark.audio_slot;
        self.events.truncate(mark.events);
        self.pictures.rewind(mark.pictures);
        self.symbols.clear();
        if !mark.status {
            self.status = None;
        }
        self.losses = mark.losses;
    }

    /// Moves the events, pictures and losses held here to `next`, the outputs of the channel
    /// that takes over. Audio, symbols and status stay: they are the old channel's own.
    pub fn leave_to(&mut self, next: &mut Self) {
        next.events.append(&mut self.events);
        self.pictures.leave_to(&mut next.pictures);
        next.losses += std::mem::take(&mut self.losses);
    }

    /// Books `count` frames that failed their checks in this block.
    pub const fn reject(&mut self, count: u32) {
        self.losses.reject(count);
    }

    /// Books `count` blocks or frames this block dropped unread.
    pub const fn skip(&mut self, count: u32) {
        self.losses.skip(count);
    }

    /// Books what a part counted lost since it last booked, and empties its count, for a part
    /// whose losses turn up deep in its own calls.
    pub fn book(&mut self, pending: &mut Tally) {
        self.losses += std::mem::take(pending);
    }

    /// Books as rejected what a part's own running count of failed frames grew by in this
    /// block, for a part that keeps that count for a report of its own.
    pub const fn reject_growth(&mut self, before: u32, now: u32) {
        self.reject(now.saturating_sub(before));
    }

    /// What this block lost so far.
    #[must_use]
    pub const fn losses(&self) -> Tally {
        self.losses
    }

    /// Where a part of the decoder books what it loses.
    pub const fn losses_mut(&mut self) -> &mut Tally {
        &mut self.losses
    }

    pub fn reset(&mut self) {
        self.losses = Tally::default();
        self.audio_pcm.clear();
        self.audio_rate = 0;
        self.audio_slot = None;
        self.events.clear();
        self.pictures.reset();
        self.symbols.clear();
        self.status = None;
    }
}

/// A channel whose decoder is built with [`Native`]: its static descriptor and how to open it.
pub trait NativeChannel: Channel + Sized {
    fn descriptor() -> &'static ChannelDescriptor;

    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError>;
}

/// A running decoder channel, built in or loaded as a plugin.
pub trait Channel: Send {
    /// Takes new settings on the running channel. What the change cuts short, a picture or a
    /// line read so far, goes into `out`, which the next block hands on.
    fn apply(
        &mut self,
        settings: ChannelSettings,
        out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError>;

    /// The channel's run of input ends: the radio moved under it, its input jumped, its source
    /// played out, or new settings replace it. What that cuts short goes into `out`, which the
    /// next block hands on, or the end itself where none follows, so no decoder holds it back
    /// for its next `process`. Only a decoder that declares
    /// [`Retune::Keeps`] hears more, and only after a move; any other channel is then dropped
    /// for a fresh one, so this only hands out and never resets.
    fn retuned(&mut self, _out: &mut ChannelOutputs) {}

    /// `samples` of input never came: the radio's stream stalled and its host dropped them.
    /// True when the decoder picks up after the gap itself, keeping what it learned of the
    /// signal; false and the host swaps in a fresh one, as it does by default.
    fn skipped(&mut self, _samples: u64, _out: &mut ChannelOutputs) -> bool {
        false
    }

    fn position_changed(&mut self, _fix: Option<&PositionFix>) {}

    /// When the first sample of the next `process` call was captured, by the wall clock. Called
    /// only while the source's clock is known.
    fn captured_at(&mut self, _time: std::time::SystemTime) {}

    /// Where the receiver's own LO artifact falls in this channel's baseband, if it falls in it.
    ///
    /// A zero-IF front end's DC term is a carrier like any other and cannot be told apart from a
    /// real one by its shape, so anything measuring the passband has to be told to disregard it.
    fn lo_artifact_at(&mut self, _offset_hz: Option<f64>) {}

    fn needs_gated_input(&self) -> bool {
        true
    }

    /// Decodes one block. What the block loses, frames failing their checks and input dropped
    /// unread, is booked in `out` with [`ChannelOutputs::reject`] and [`ChannelOutputs::skip`]:
    /// that is the only way a loss reaches the operator.
    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs);
}

/// Refuses an input rate other than the one `descriptor` declares.
pub fn check_input_rate(
    ctx: ChannelCtx,
    descriptor: &ChannelDescriptor,
) -> Result<(), ChannelError> {
    check_rate(ctx, descriptor, descriptor.input_rate_hz)
}

/// Refuses an input rate other than `expected`.
pub fn check_rate(
    ctx: ChannelCtx,
    descriptor: &ChannelDescriptor,
    expected: f64,
) -> Result<(), ChannelError> {
    if ctx.input_rate == expected {
        Ok(())
    } else {
        Err(ChannelError::InvalidSettings(format!(
            "{} expects {expected} Hz input, engine supplied {} Hz",
            descriptor.type_id, ctx.input_rate
        )))
    }
}

#[cfg(test)]
mod tests;
