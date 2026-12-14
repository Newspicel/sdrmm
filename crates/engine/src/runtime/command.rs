use sdrmm_wire::PositionFix;

use super::{ChannelHost, subbands::Subbands};
use crate::{
    audio_recording::AudioTaps, network_export::NetworkExportTap,
    publishing::recording::RecordingPublisher, recording::RecorderTap,
    time_machine::TimeMachineTap,
};

pub(crate) enum DspCommand {
    AddMonitor {
        id: u64,
        tap: Box<crate::monitor::MonitorTap>,
    },
    RemoveMonitor {
        id: u64,
    },
    SetSubbands(Box<Subbands>),
    AddChannel {
        id: u32,
        host: Box<ChannelHost>,
        reset_state: bool,
    },
    RemoveChannel {
        id: u32,
    },
    RetuneChannel {
        id: u32,
        frequency_hz: f64,
        /// The decoder that takes over at the new frequency, built off the DSP thread.
        fresh: Option<Box<dyn sdrmm_decoder::Channel>>,
    },
    PositionChanged {
        id: u32,
        fix: Option<PositionFix>,
    },
    SteerChannel {
        id: u32,
        doppler: crate::Doppler,
    },
    StartRecording {
        tap: RecorderTap,
        publisher: RecordingPublisher,
    },
    StopRecording,
    SetChannelRecordings {
        id: u32,
        taps: Option<AudioTaps>,
    },
    StartBasebandRecording {
        id: u32,
        tap: RecorderTap,
    },
    StopBasebandRecording {
        id: u32,
    },
    StartBasebandExport {
        id: u32,
        tap: NetworkExportTap,
    },
    StopBasebandExport {
        id: u32,
    },
    StartNetworkExport {
        tap: NetworkExportTap,
    },
    StopNetworkExport,
    StartTransmitFeed {
        tap: crate::transmit::TxFeedTap,
    },
    StopTransmitFeed,
    /// Lets a calibrating transmit array hear this lane until it lets go.
    StartProbe {
        tap: crate::transmit::ProbeTap,
    },
    StartChannelTransmitFeed {
        id: u32,
        tap: crate::transmit::TxFeedTap,
    },
    StopChannelTransmitFeed {
        id: u32,
    },
    StartTimeMachine {
        tap: Box<TimeMachineTap>,
    },
    StopTimeMachine,
    #[cfg(test)]
    Hold(Box<dyn FnOnce() + Send>),
}
