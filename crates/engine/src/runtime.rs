pub(crate) mod capture;
mod channel;
pub(crate) mod clip;
mod clock;
mod command;
mod downconvert;
mod frontend;
mod patches;
mod relief;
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

/// What the larger blocks may last. Every channel pays a fixed cost per block, and a USB radio
/// hands over about this much at once anyway: 8192 samples from an RTL-SDR.
const LONGEST_BLOCK_S: f64 = 0.0041;

pub(crate) fn dsp_block_len(sample_rate: f64) -> usize {
    let within = sample_rate * LONGEST_BLOCK_S;
    [MAX_DSP_BLOCK, 2 * DSP_BLOCK]
        .into_iter()
        .find(|&block| within >= block as f64)
        .unwrap_or(DSP_BLOCK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_grows_with_the_rate_but_not_past_a_few_milliseconds() {
        for (rate, block) in [
            (0.0, 2048),
            (f64::NAN, 2048),
            (250_000.0, 2048),
            (960_000.0, 2048),
            (1_024_000.0, 4096),
            (1_536_000.0, 4096),
            (2_048_000.0, 8192),
            (2_400_000.0, 8192),
            (20_000_000.0, 8192),
        ] {
            assert_eq!(dsp_block_len(rate), block, "{rate} S/s");
        }
    }
}
