pub(crate) mod capture;
mod channel;
pub(crate) mod clip;
mod clock;
mod command;
mod downconvert;
mod frontend;
mod patches;
pub(crate) mod retire;
mod shift;
mod spectrum;
mod subbands;
mod worker;

pub use capture::CaptureRuntime;
pub(crate) use capture::VirtualLaneSink;
pub(crate) use capture::ring_capacity;
#[cfg(test)]
pub(crate) use channel::tests::sinks as test_sinks;
pub(crate) use channel::{
    ChannelHost, ChannelSinks, Decoded, DecodedSink, RawDecoded, RawImage, reaches,
};
pub(crate) use command::DspCommand;
pub use frontend::DspMeta;
pub(crate) use patches::DeviceRuntime;
pub(crate) use shift::LaneShift;
pub(crate) use spectrum::ScanPaceClaim;
pub use spectrum::{BackgroundSpectrum, OverlapClaim, SpectrumSnapshot, SpectrumTap};
pub(crate) use spectrum::{Watch, Watching, spectrum_size};
pub(crate) use worker::Waker;

pub(crate) const DSP_BLOCK: usize = 2048;
pub(crate) const MAX_DSP_BLOCK: usize = 8192;
pub(crate) const MAX_LANE_CHANNELS: usize = sdrmm_wire::MAX_CHANNELS_PER_RADIO;
pub(crate) const MAX_LANE_MONITORS: usize = sdrmm_wire::MAX_MONITORS_PER_RADIO;

pub(crate) fn dsp_block_len(sample_rate: f64) -> usize {
    if sample_rate >= MAX_DSP_BLOCK as f64 * 1000.0 {
        MAX_DSP_BLOCK
    } else if sample_rate >= (2 * DSP_BLOCK) as f64 * 1000.0 {
        2 * DSP_BLOCK
    } else {
        DSP_BLOCK
    }
}
