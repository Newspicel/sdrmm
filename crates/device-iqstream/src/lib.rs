//! IQ samples another program sends over the network, taken as a radio. The sender has the
//! receiver, so this end only receives.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use sdrmm_device::{
    Capture, CaptureConfig, CaptureRadio, DeviceDriver, DeviceError, RxSink, SdrDevice,
    net::Adopted, single_rx_sink,
};
use sdrmm_wire::{
    BackendReach, BackendSpec, Capabilities, DeviceBackend, DeviceInfo, DeviceSettings,
};

use crate::{
    caps::GAIN,
    source::Source,
    stream::{FloatConverter, Framing, Gain, IqStream},
};

mod caps;
#[cfg(feature = "fuzzing")]
pub mod fuzzing;
mod pacer;
mod proto;
mod source;
mod stream;
#[cfg(test)]
mod tests;

const DRIVER_ID: DeviceBackend = DeviceBackend::new("iqstream");
const FIRST_PACKET: Duration = Duration::from_secs(5);
/// A sender held by its squelch sends nothing for as long as it likes, so silence is waited out
/// rather than taken for a dead stream.
const SILENCE: Duration = Duration::from_secs(u32::MAX as u64);

#[derive(Debug, Default)]
pub struct IqStreamDriver {
    adopted: Adopted<Source>,
}

impl IqStreamDriver {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

fn device_info(source: &Source) -> DeviceInfo {
    DeviceInfo {
        driver: DRIVER_ID,
        key: source.to_string(),
        label: format!("IQ stream {source}"),
        serial: None,
        profile: None,
    }
}

impl DeviceDriver for IqStreamDriver {
    fn id(&self) -> DeviceBackend {
        DRIVER_ID
    }

    fn spec(&self) -> BackendSpec {
        BackendSpec::new(DRIVER_ID, "IQ stream", BackendReach::Network)
            .address_hint("192.168.1.5:12000 or udp://0.0.0.0:12000")
    }

    fn probe(&self) -> Vec<DeviceInfo> {
        self.adopted.list().iter().map(device_info).collect()
    }

    fn open(&self, info: &DeviceInfo) -> Result<Box<dyn SdrDevice>, DeviceError> {
        Ok(Box::new(IqStreamDevice::open(Source::parse(&info.key)?)?))
    }

    fn resolve(&self, key: &str) -> Option<DeviceInfo> {
        let source = Source::parse(key)
            .inspect_err(|e| tracing::warn!("IQ stream address: {e}"))
            .ok()?;
        if !self.adopted.adopt(source.clone()) {
            tracing::warn!(%source, "too many IQ streams; refusing to adopt another");
            return None;
        }
        Some(device_info(&source))
    }

    fn adopted(&self) -> Vec<String> {
        self.adopted.keys()
    }

    fn forget(&self, key: &str) -> bool {
        self.adopted.forget(key)
    }
}

struct Radio {
    source: Source,
    framing: Framing,
    moved: Arc<AtomicBool>,
}

impl CaptureRadio for Radio {
    type Stream = IqStream;

    fn arm(&self) -> Result<IqStream, DeviceError> {
        Ok(IqStream::open(&self.source, self.framing)?.reporting(self.moved.clone()))
    }
}

pub struct IqStreamDevice {
    radio: Arc<Radio>,
    capabilities: Capabilities,
    settings: DeviceSettings,
    gain: Arc<Gain>,
    capture: Capture<Radio>,
}

impl IqStreamDevice {
    /// A stream with a header is listened to until it says where it is. One without is only
    /// reached, since nothing it sends can be checked.
    fn open(source: Source) -> Result<Self, DeviceError> {
        let framing = match source.bare {
            Some(bare) => {
                drop(IqStream::open(&source, Framing::Bare(bare))?);
                Framing::Bare(bare)
            }
            None => Framing::Packets(Some(stream::learn(&source, FIRST_PACKET)?)),
        };
        tracing::info!(%source, ?framing, "opened IQ stream");
        Ok(Self {
            capabilities: caps::capabilities(framing),
            settings: caps::settings(framing),
            radio: Arc::new(Radio {
                source,
                framing,
                moved: Arc::default(),
            }),
            gain: Arc::new(Gain::default()),
            capture: Capture::new(),
        })
    }

    fn keep_tuning(&mut self, delta: &DeviceSettings) {
        let bare = matches!(self.radio.framing, Framing::Bare(_));
        if bare && delta.center_hz.is_some() {
            self.settings.center_hz = delta.center_hz;
        }
        let center_moved = !bare
            && delta
                .center_hz
                .is_some_and(|hz| Some(hz) != self.settings.center_hz);
        let rate_moved = delta
            .sample_rate
            .is_some_and(|rate| Some(rate) != self.settings.sample_rate);
        if center_moved || rate_moved {
            tracing::info!(
                source = %self.radio.source,
                center_hz = ?self.settings.center_hz,
                sample_rate = ?self.settings.sample_rate,
                "the sender has the tuner; the stream stays where it is"
            );
        }
    }
}

impl SdrDevice for IqStreamDevice {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    fn settings(&self) -> &DeviceSettings {
        &self.settings
    }

    fn apply(&mut self, delta: &DeviceSettings) -> Result<(), DeviceError> {
        caps::validate(delta, &self.capabilities)?;
        if let Some(db) = delta.gain(GAIN) {
            self.gain.set_db(db);
            self.settings.gains = vec![caps::gain(db)];
        }
        self.keep_tuning(delta);
        Ok(())
    }

    fn rx_start(&mut self, sinks: Vec<RxSink>) -> Result<(), DeviceError> {
        let config = CaptureConfig {
            silence_timeout: SILENCE,
            ..CaptureConfig::new("sdrmm-iqstream-rx", "IQ stream")
        }
        .with_sample_rate(self.settings.sample_rate);
        self.capture.start(
            self.radio.clone(),
            FloatConverter::new(self.gain.clone()),
            single_rx_sink(sinks)?,
            config,
        )
    }

    fn rx_stop(&mut self) {
        self.capture.stop();
    }

    fn moved(&self) -> bool {
        self.radio.moved.load(Ordering::Acquire)
    }
}

impl Drop for IqStreamDevice {
    fn drop(&mut self) {
        self.capture.stop();
    }
}
