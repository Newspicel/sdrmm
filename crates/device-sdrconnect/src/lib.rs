use std::{
    sync::{Arc, Mutex, atomic::AtomicBool},
    time::Instant,
};

use sdrmm_device::{
    Capture, CaptureConfig, CaptureRadio, DeviceDriver, DeviceError, OutsideTuning, RxSink,
    SdrDevice, lock,
    net::{Adopted, Pins, WebSocket, while_running},
    single_rx_sink,
};
use sdrmm_wire::{Capabilities, DeviceBackend, DeviceInfo as WireDeviceInfo, DeviceSettings};

use crate::{
    caps::Remote,
    proto::{Address, Command, Property},
    session::Snapshot,
    stream::{IqConverter, SdrConnectStream},
};

mod caps;
#[cfg(feature = "fuzzing")]
pub mod fuzzing;
mod proto;
mod session;
mod stream;

const DRIVER_ID: DeviceBackend = DeviceBackend::SDRCONNECT;

#[derive(Debug, Default)]
pub struct SdrConnectDriver {
    adopted: Adopted<Address>,
    pins: Pins,
}

impl SdrConnectDriver {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Holds servers to the TLS keys in `pins`.
    #[must_use]
    pub fn with_pins(self, pins: Pins) -> Self {
        Self { pins, ..self }
    }
}

fn device_info(address: &Address) -> WireDeviceInfo {
    WireDeviceInfo {
        driver: DRIVER_ID,
        key: address.to_string(),
        label: format!("SDRconnect {}", address.place()),
        serial: None,
        profile: None,
    }
}

impl DeviceDriver for SdrConnectDriver {
    fn id(&self) -> DeviceBackend {
        DRIVER_ID
    }

    fn spec(&self) -> sdrmm_wire::BackendSpec {
        sdrmm_wire::BackendSpec::new(DRIVER_ID, "SDRconnect", sdrmm_wire::BackendReach::Network)
            .address_hint("192.168.1.5:5454")
    }

    fn probe(&self) -> Vec<WireDeviceInfo> {
        self.adopted.list().iter().map(device_info).collect()
    }

    fn open(&self, info: &WireDeviceInfo) -> Result<Box<dyn SdrDevice>, DeviceError> {
        Ok(Box::new(SdrConnectDevice::open(
            Address::parse(&info.key)?,
            self.pins.clone(),
        )?))
    }

    fn resolve(&self, key: &str) -> Option<WireDeviceInfo> {
        let address = Address::parse(key)
            .inspect_err(|e| tracing::warn!("sdrconnect endpoint: {e}"))
            .ok()?;
        if !self.adopted.adopt(address.clone()) {
            tracing::warn!(address = %address.place(), "too many SDRconnect endpoints; refusing to adopt another");
            return None;
        }
        Some(device_info(&address))
    }

    fn adopted(&self) -> Vec<String> {
        self.adopted.keys()
    }

    fn forget(&self, key: &str) -> bool {
        if let Ok(address) = Address::parse(key)
            && let Err(e) = self.pins.forget(&address.endpoint)
        {
            tracing::warn!(address = %address.place(), "keeping the known TLS key: {e}");
        }
        self.adopted.forget(key)
    }
}

#[derive(Debug)]
struct SdrConnectRadio {
    address: Address,
    pins: Pins,
    socket: Mutex<Option<Arc<WebSocket>>>,
    remote: Mutex<Remote>,
    outside: Arc<Mutex<OutsideTuning>>,
}

impl SdrConnectRadio {
    /// Sends `batch` now, or leaves it to the replay when the stream starts next.
    fn send(&self, batch: &[Command]) -> Result<(), DeviceError> {
        let socket = lock(&self.socket).clone();
        let Some(socket) = socket else {
            if !batch.is_empty() {
                lock(&self.remote).theirs = false;
            }
            return Ok(());
        };
        session::send(&socket, batch, self.address.tuner)
    }
}

impl CaptureRadio for SdrConnectRadio {
    type Stream = SdrConnectStream;

    fn arm(&self) -> Result<SdrConnectStream, DeviceError> {
        self.stream(&AtomicBool::new(true))
    }

    /// A link that broke may mean a server that started over, so everything is told again.
    fn rearm(&self, running: &AtomicBool) -> Result<SdrConnectStream, DeviceError> {
        lock(&self.remote).theirs = false;
        self.stream(running)
    }

    fn disarm(&self) {
        let socket = lock(&self.socket).take();
        if let Some(socket) = socket {
            let stop = lock(&self.remote).stop();
            let _ = session::send(&socket, &stop, self.address.tuner);
            socket.close();
        }
    }
}

impl SdrConnectRadio {
    fn stream(&self, running: &AtomicBool) -> Result<SdrConnectStream, DeviceError> {
        let tuner = self.address.tuner;
        let (address, pins) = (self.address.clone(), self.pins.clone());
        let socket = Arc::new(while_running(running, move || {
            session::connect(&address, &pins)
        })?);
        session::send(&socket, &session::focus(tuner), tuner)?;
        let mut held = lock(&self.socket);
        let start = lock(&self.remote).start();
        *lock(&self.outside) = OutsideTuning::asked_all(Instant::now());
        session::send(&socket, &start, tuner)?;
        *held = Some(socket.clone());
        drop(held);
        tracing::debug!(address = %self.address.place(), "SDRconnect stream armed");
        Ok(SdrConnectStream::new(socket, tuner, self.outside.clone()))
    }
}

pub struct SdrConnectDevice {
    radio: Arc<SdrConnectRadio>,
    snapshot: Snapshot,
    capabilities: Capabilities,
    settings: DeviceSettings,
    capture: Capture<SdrConnectRadio>,
}

impl SdrConnectDevice {
    fn open(address: Address, pins: Pins) -> Result<Self, DeviceError> {
        let socket = session::connect(&address, &pins)?;
        let snapshot = session::interrogate(&socket, address.tuner)?;
        socket.close();
        let capabilities = caps::capabilities(&snapshot);
        let remote = Remote::new(&snapshot);
        tracing::info!(
            address = %address.place(),
            api = snapshot.text(Property::ApiVersion).unwrap_or("unknown"),
            receiver = snapshot.text(Property::ActiveDevice).unwrap_or("unnamed"),
            steerable = snapshot.boolean(Property::CanControl).unwrap_or(true),
            "opened an SDRconnect receiver"
        );
        Ok(Self {
            settings: remote.wire(&capabilities),
            capabilities,
            radio: Arc::new(SdrConnectRadio {
                address,
                pins,
                socket: Mutex::new(None),
                remote: Mutex::new(remote),
                outside: Arc::default(),
            }),
            snapshot,
            capture: Capture::new(),
        })
    }

    fn follow(&mut self) {
        let Some(moved) = self.retuned() else {
            return;
        };
        if let Some(hz) = moved.center_hz {
            self.snapshot
                .put(Property::DeviceCenterFrequency, hz.to_string());
        }
        if let Some(rate) = moved.sample_rate {
            self.snapshot
                .put(Property::DeviceSampleRate, rate.to_string());
        }
        self.capabilities = caps::capabilities(&self.snapshot);
        let mut remote = lock(&self.radio.remote);
        remote.follow(&moved);
        self.settings = remote.wire(&self.capabilities);
    }
}

impl SdrDevice for SdrConnectDevice {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    fn settings(&self) -> &DeviceSettings {
        &self.settings
    }

    fn apply(&mut self, settings: &DeviceSettings) -> Result<(), DeviceError> {
        self.follow();
        let mut remote = lock(&self.radio.remote);
        let (next, batch) = caps::validate(settings, &self.capabilities, &remote)?;
        *remote = next;
        self.settings = remote.wire(&self.capabilities);
        drop(remote);
        lock(&self.radio.outside).ask(settings, Instant::now());
        self.radio.send(&batch)
    }

    fn retuned(&self) -> Option<DeviceSettings> {
        lock(&self.radio.outside).beyond(&self.settings, Instant::now())
    }

    fn rx_start(&mut self, sinks: Vec<RxSink>) -> Result<(), DeviceError> {
        self.capture.start(
            self.radio.clone(),
            IqConverter::default(),
            single_rx_sink(sinks)?,
            CaptureConfig::new("sdrmm-sdrconnect-rx", DRIVER_ID.as_str())
                .with_sample_rate(self.settings.sample_rate),
        )
    }

    fn rx_stop(&mut self) {
        self.capture.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::Tuner;

    #[test]
    fn the_driver_probes_nothing_until_it_is_told_about_an_endpoint() {
        let driver = SdrConnectDriver::new();
        assert_eq!(driver.id(), DRIVER_ID);
        assert!(driver.probe().is_empty());

        let info = driver.resolve("rsp.local").expect("addressable");
        assert_eq!(
            info.id(),
            "sdrconnect:rsp.local:5454",
            "SDRconnect's own port, not SpyServer's"
        );
        assert_eq!(info.label, "SDRconnect rsp.local:5454");
        assert!(info.serial.is_none());
        assert_eq!(driver.probe(), vec![info]);
    }

    #[test]
    fn the_second_tuner_of_a_dual_tuner_receiver_is_a_device_of_its_own() {
        let driver = SdrConnectDriver::new();
        let primary = driver.resolve("rsp.local:5454").expect("addressable");
        let secondary = driver
            .resolve("rsp.local:5454/secondary")
            .expect("addressable");
        assert_ne!(primary.key, secondary.key);
        assert_eq!(secondary.label, "SDRconnect rsp.local:5454/secondary");
        assert_eq!(driver.probe().len(), 2);
    }

    #[test]
    fn a_login_stays_out_of_the_label() {
        let info = SdrConnectDriver::new()
            .resolve("wss://ned:hush@nrsp.local")
            .expect("addressable");
        assert_eq!(info.label, "SDRconnect nrsp.local:5454");
    }

    #[test]
    fn a_key_that_is_not_an_endpoint_is_not_adopted() {
        let driver = SdrConnectDriver::new();
        assert!(driver.resolve("rsp.local:port").is_none());
        assert!(driver.resolve("rsp.local/third").is_none());
        assert!(driver.probe().is_empty());
    }

    #[test]
    fn the_capture_thread_reads_the_tuner_the_key_names() {
        assert_eq!(
            Address::parse("rsp.local").expect("parses").tuner,
            Tuner::Primary
        );
        assert_eq!(
            Address::parse("rsp.local/secondary").expect("parses").tuner,
            Tuner::Secondary
        );
    }
}
