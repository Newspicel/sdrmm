use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use sdrmm_device::{
    Capture, CaptureConfig, DeviceDriver, DeviceError, Direction, DuplexState, RxSink, SdrDevice,
    TxStream, lock,
    net::{Adopted, Endpoint},
};
use sdrmm_wire::{
    AgcGain, Capabilities, DeviceBackend, DeviceInfo, DeviceSettings, Duplex, GainKind, Readout,
    ReadoutValue, StreamSettings,
};

use crate::{
    caps::{Front, parse_range},
    convert::IqConverter,
    discovery::{Identity, USB_PREFIX},
    iio::{Client, DEFAULT_PORT, Direction as Way, UsbBus},
    layout::{FREQUENCY, HARDWAREGAIN, Layout, RF_PORT_SELECT, TX_LO, available},
    lo::{Lo, POWERDOWN, Synths},
    pace::LiveRate,
    rx::{RxRadio, fan_out},
    source::Source,
    tx::Ad936xTx,
};

mod apply;
mod caps;
mod chip;
mod convert;
mod discovery;
mod fastlock;
mod fir;
mod iio;
mod iqlink;
mod layout;
mod lo;
mod pace;
mod readouts;
mod rx;
mod source;
mod tone;
mod tx;

const DRIVER_ID: DeviceBackend = DeviceBackend::AD936X;

const SINK_BLOCK_SAMPLES: usize = 32_768;

const SWEEP_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Debug)]
pub struct Ad936xDriver {
    adopted: Adopted,
    identities: Mutex<BTreeMap<Endpoint, Identity>>,
    well_known: Vec<Endpoint>,
    swept: Mutex<Option<Instant>>,
}

impl Default for Ad936xDriver {
    fn default() -> Self {
        Self::new()
    }
}

impl Ad936xDriver {
    #[must_use]
    pub fn new() -> Self {
        Self::searching(
            discovery::WELL_KNOWN
                .iter()
                .map(std::string::ToString::to_string),
        )
    }

    #[must_use]
    pub fn searching(hosts: impl IntoIterator<Item = String>) -> Self {
        Self {
            adopted: Adopted::default(),
            identities: Mutex::new(BTreeMap::new()),
            well_known: discovery::endpoints(hosts),
            swept: Mutex::new(None),
        }
    }

    fn endpoints(&self, listed: &[DeviceInfo]) -> Vec<DeviceInfo> {
        let identities = lock(&self.identities);
        let mut known: Vec<String> = listed
            .iter()
            .filter_map(|info| info.serial.clone())
            .collect();
        self.adopted
            .list()
            .into_iter()
            .filter_map(|endpoint| {
                let identity = identities.get(&endpoint).cloned().unwrap_or_default();
                if let Some(serial) = &identity.serial {
                    if known.contains(serial) {
                        return None;
                    }
                    known.push(serial.clone());
                }
                Some(net_info(&endpoint, identity))
            })
            .collect()
    }

    fn remember(&self, endpoint: Endpoint, identity: Identity) {
        if identity != Identity::default() {
            lock(&self.identities).insert(endpoint, identity);
        }
    }

    fn due_for_a_sweep(&self) -> bool {
        let mut swept = lock(&self.swept);
        if swept.is_some_and(|at| at.elapsed() < SWEEP_INTERVAL) {
            return false;
        }
        *swept = Some(Instant::now());
        true
    }
}

fn net_info(endpoint: &Endpoint, identity: Identity) -> DeviceInfo {
    let name = identity.name.as_deref().unwrap_or("AD936x");
    DeviceInfo {
        driver: DRIVER_ID,
        key: endpoint.to_string(),
        label: format!("{name} {endpoint}"),
        serial: identity.serial,
        profile: None,
    }
}

fn usb_info(radio: &discovery::UsbRadio) -> DeviceInfo {
    DeviceInfo {
        driver: DRIVER_ID,
        key: radio.key.clone(),
        label: radio.label.clone(),
        serial: radio.serial.clone(),
        profile: None,
    }
}

impl DeviceDriver for Ad936xDriver {
    fn id(&self) -> DeviceBackend {
        DRIVER_ID
    }

    fn spec(&self) -> sdrmm_wire::BackendSpec {
        sdrmm_wire::BackendSpec::new(
            DRIVER_ID,
            "AntSDR / Pluto",
            sdrmm_wire::BackendReach::Network,
        )
        .soapy_module("plutosdr")
        .address_hint("192.168.1.10:30431")
        .usb([sdrmm_wire::UsbIdentity::new(
            0x0456,
            Some(0xb673),
            "AD936x board",
        )])
    }

    fn probe(&self) -> Vec<DeviceInfo> {
        let mut found: Vec<DeviceInfo> = discovery::usb_radios().iter().map(usb_info).collect();
        found.extend(self.endpoints(&found));
        found
    }

    fn probe_deep(&self) -> Vec<DeviceInfo> {
        if self.due_for_a_sweep() {
            let known = self.adopted.list();
            let untried: Vec<Endpoint> = self
                .well_known
                .iter()
                .filter(|endpoint| !known.contains(endpoint))
                .cloned()
                .collect();
            for found in discovery::sweep(untried) {
                tracing::info!(endpoint = %found.endpoint, "found an AD936x radio at a well-known address");
                self.adopted.adopt(found.endpoint.clone());
                self.remember(found.endpoint, found.identity);
            }
        }
        self.probe()
    }

    fn open(&self, info: &DeviceInfo) -> Result<Box<dyn SdrDevice>, DeviceError> {
        let device = Ad936xDevice::open(source(&info.key)?)?;
        if let Source::Net(endpoint) = &device.source {
            self.remember(endpoint.clone(), device.identity.clone());
        }
        Ok(Box::new(device))
    }

    fn resolve(&self, key: &str) -> Option<DeviceInfo> {
        if key.starts_with(USB_PREFIX) {
            return discovery::attached(key).map(|radio| usb_info(&radio));
        }
        let endpoint = Endpoint::parse(key, DEFAULT_PORT)
            .inspect_err(|e| tracing::warn!("ad936x endpoint: {e}"))
            .ok()?;
        if !self.adopted.adopt(endpoint.clone()) {
            tracing::warn!(%endpoint, "too many ad936x endpoints; refusing to adopt another");
            return None;
        }
        let identity = lock(&self.identities)
            .get(&endpoint)
            .cloned()
            .unwrap_or_default();
        Some(net_info(&endpoint, identity))
    }

    fn adopted(&self) -> Vec<String> {
        self.adopted.keys()
    }

    fn forget(&self, key: &str) -> bool {
        self.adopted.forget(key)
    }
}

fn split_gains(delta: &DeviceSettings) -> (DeviceSettings, DeviceSettings) {
    let front = DeviceSettings {
        gains: Vec::new(),
        streams: delta
            .streams
            .iter()
            .map(|stream| StreamSettings {
                gains: Vec::new(),
                ..stream.clone()
            })
            .filter(|stream| *stream != lane_only(stream.stream))
            .collect(),
        ..delta.clone()
    };
    let gains = DeviceSettings {
        gains: delta.gains.clone(),
        streams: delta
            .streams
            .iter()
            .filter(|stream| !stream.gains.is_empty())
            .map(|stream| StreamSettings {
                gains: stream.gains.clone(),
                ..lane_only(stream.stream)
            })
            .collect(),
        ..DeviceSettings::default()
    };
    (front, gains)
}

fn synths(client: &Client, front: &Front, layout: &Layout, settings: &DeviceSettings) -> Synths {
    let tx = |attr: &str| {
        client
            .read_channel_attr(&layout.phy, Way::Out, TX_LO, attr)
            .inspect_err(|e| tracing::debug!("{TX_LO}.{attr}: {e}"))
            .ok()
    };
    let tx_hz = tx(FREQUENCY).and_then(|hz| hz.trim().parse::<u64>().ok());
    let tx_on = !front.synths.powerdown || tx(POWERDOWN).is_some_and(|off| off.trim() == "0");
    let mut synths = Synths::new(front.synths, tx_hz, tx_on);
    follow_external(&mut synths, settings);
    synths
}

fn follow_external(synths: &mut Synths, settings: &DeviceSettings) {
    for extra in &settings.extra {
        let lo = match extra.name.as_str() {
            chip::RX_LO_EXTERNAL => Lo::Rx,
            chip::TX_LO_EXTERNAL => Lo::Tx,
            _ => continue,
        };
        if let Some(external) = extra.value.as_bool() {
            synths.set_external(lo, external);
        }
    }
}

fn lane_only(stream: u32) -> StreamSettings {
    StreamSettings {
        stream,
        ..StreamSettings::default()
    }
}

fn source(key: &str) -> Result<Source, DeviceError> {
    if key.starts_with(USB_PREFIX) {
        let info = discovery::find_usb(key)?;
        return Ok(Source::Usb(UsbBus::open(&info)?));
    }
    Ok(Source::Net(Endpoint::parse(key, DEFAULT_PORT)?))
}

pub struct Ad936xDevice {
    client: Arc<Client>,
    source: Source,
    identity: Identity,
    layout: Layout,
    front: Front,
    capabilities: Capabilities,
    settings: DeviceSettings,
    duplex: Arc<Mutex<DuplexState>>,
    capture: Capture<RxRadio>,
    rate: LiveRate,
    synths: Synths,
    celsius: Mutex<Option<f64>>,
}

impl Ad936xDevice {
    fn open(source: Source) -> Result<Self, DeviceError> {
        let client = Client::open(&source)?;
        match client.version() {
            Ok(version) => tracing::debug!(%version, "iiod answered"),
            Err(e) => tracing::debug!("iiod version: {e}"),
        }
        let context = client.context()?;
        let layout = Layout::read(&context)?;
        let front = Front::read(&client, &context, &layout)?;
        let mut capabilities = caps::capabilities(&front, &layout);
        if capabilities.duplex == Duplex::Full && !source.full_duplex() {
            capabilities.duplex = Duplex::Half;
        }
        let mut settings = apply::read_settings(&client, &capabilities, &front, &layout);
        settings.rx_inputs = (!capabilities.rx_inputs.is_empty()).then(|| vec![0]);
        let synths = synths(&client, &front, &layout, &settings);
        tracing::info!(
            radio = context
                .attribute("hw_model")
                .unwrap_or(context.description.as_str()),
            at = %source,
            rx = capabilities.rx_streams,
            tx = capabilities.tx_streams,
            "opened an AD936x radio"
        );
        let mut device = Self {
            duplex: Arc::new(Mutex::new(DuplexState::new(capabilities.duplex))),
            client: Arc::new(client),
            source,
            identity: Identity::of(&context),
            layout,
            front,
            capabilities,
            rate: LiveRate::new(settings.sample_rate),
            settings,
            capture: Capture::new(),
            synths,
            celsius: Mutex::new(None),
        };
        device.settle_tx()?;
        Ok(device)
    }

    fn settle_tx(&mut self) -> Result<(), DeviceError> {
        self.execute_resolved(Vec::new(), self.tx_wanted(&self.settings.clone()))
    }

    fn tx_wanted(&self, next: &DeviceSettings) -> bool {
        tone::any_on(next) || lock(&self.duplex).is_active(Direction::Tx)
    }

    fn execute_resolved(
        &mut self,
        planned: Vec<apply::Write>,
        tx_wanted: bool,
    ) -> Result<(), DeviceError> {
        let now = Instant::now();
        let celsius = *lock(&self.celsius);
        let resolved = self.synths.resolve(planned, tx_wanted, now, celsius);
        match apply::execute(&self.client, &self.layout.phy, &resolved.writes) {
            Ok(()) => {
                self.synths.commit(&resolved, now, celsius);
                Ok(())
            }
            Err(e) => {
                self.synths.forget();
                Err(e)
            }
        }
    }

    fn apply_all(&mut self, settings: &DeviceSettings) -> Result<(), DeviceError> {
        if let Some(inputs) = &settings.rx_inputs {
            self.receive_on(inputs)?;
        }
        let (front, gains) = split_gains(settings);
        self.apply_planned(&front)?;
        if settings.center_hz.is_some() {
            self.follow_band();
        }
        if gains != DeviceSettings::default() {
            self.apply_planned(&gains)?;
        }
        Ok(())
    }

    fn apply_planned(&mut self, delta: &DeviceSettings) -> Result<(), DeviceError> {
        let (next, writes) = apply::plan(
            delta,
            &self.capabilities,
            &self.front,
            &self.layout,
            &self.settings,
        )?;
        let tx_wanted = self.tx_wanted(&next);
        match self.execute_resolved(writes, tx_wanted) {
            Ok(()) => {
                if delta.ppm.is_some() {
                    self.synths.forget();
                }
                follow_external(&mut self.synths, delta);
                self.settings = next;
                Ok(())
            }
            Err(e) => {
                self.reread();
                Err(e)
            }
        }
    }

    fn reread(&mut self) {
        let mut held =
            apply::read_settings(&self.client, &self.capabilities, &self.front, &self.layout);
        if let Some(hz) = self.synths.rx_hz() {
            held.center_hz = Some(hz as f64);
        }
        self.settings.merge_from(&held);
    }

    fn follow_band(&mut self) {
        let Some(port) = self.layout.port(false, 0).map(str::to_string) else {
            return;
        };
        if self.front.rx_port_locked {
            self.follow_port(&port);
        }
        let range = self
            .client
            .read_channel_attr(&self.layout.phy, Way::In, &port, &available(HARDWAREGAIN))
            .inspect_err(|e| tracing::debug!("{port} gain range: {e}"))
            .ok()
            .and_then(|text| parse_range(&text));
        let Some(stage) = self
            .capabilities
            .gains
            .iter_mut()
            .find(|stage| stage.kind == GainKind::Tuner)
        else {
            return;
        };
        if let Some(range) = range.filter(|range| *range != stage.range) {
            stage.range = range;
            self.front.rx_gain = range;
            self.reread();
        }
    }

    fn follow_port(&mut self, port: &str) {
        let Some(picked) = self
            .client
            .read_channel_attr(&self.layout.phy, Way::In, port, RF_PORT_SELECT)
            .inspect_err(|e| tracing::debug!("{port} input: {e}"))
            .ok()
            .map(|picked| picked.trim().to_string())
            .filter(|picked| !picked.is_empty())
        else {
            return;
        };
        if self.capabilities.antennas != [picked.as_str()] {
            self.front.rx_ports = vec![picked.clone()];
            self.capabilities.antennas = vec![picked.clone()];
            self.settings.antenna = Some(picked);
        }
    }

    fn read_gain(&self, lane: usize) -> Result<f64, DeviceError> {
        let port = self.layout.port(false, lane).ok_or_else(|| {
            DeviceError::Unsupported(format!("this radio has no receive lane {lane}"))
        })?;
        let text = self
            .client
            .read_channel_attr(&self.layout.phy, Way::In, port, HARDWAREGAIN)?;
        text.split_whitespace()
            .next()
            .and_then(|value| value.parse().ok())
            .ok_or_else(|| DeviceError::Io(format!("{port} gain reads {text:?}")))
    }

    fn receive_on(&mut self, inputs: &[u32]) -> Result<(), DeviceError> {
        if self.settings.rx_inputs.as_deref() == Some(inputs) {
            return Ok(());
        }
        let first = inputs.first().copied().unwrap_or_default();
        let contiguous = inputs
            .iter()
            .copied()
            .eq(first..first + inputs.len() as u32);
        if !self.capabilities.admits_rx_inputs(inputs) || !contiguous {
            return Err(DeviceError::Unsupported(format!(
                "this radio receives on {:?}, got inputs {inputs:?}",
                self.capabilities.rx_inputs
            )));
        }
        let lanes = inputs.len() as u32;
        caps::stream_lanes(&mut self.capabilities, lanes, &self.layout);
        self.layout.rx_input = first as usize;
        self.settings.rx_inputs = Some(inputs.to_vec());
        self.settings.streams.retain(|lane| lane.stream < lanes);
        self.reread();
        Ok(())
    }

    fn lanes(&self, output: bool, wanted: usize) -> Result<usize, DeviceError> {
        let have = if output {
            self.capabilities.tx_streams
        } else {
            self.capabilities.rx_streams
        } as usize;
        if wanted == 0 || wanted > have {
            return Err(DeviceError::Unsupported(format!(
                "this radio has {have} {} streams, got {wanted}",
                if output { "tx" } else { "rx" }
            )));
        }
        Ok(wanted)
    }
}

impl SdrDevice for Ad936xDevice {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    fn settings(&self) -> &DeviceSettings {
        &self.settings
    }

    fn in_flight_samples(&self) -> u64 {
        self.layout.rx.as_ref().map_or(0, |stream| {
            rx::in_flight_samples(
                self.settings.sample_rate.unwrap_or(0.0),
                stream.sample_bytes(self.layout.rx_streams()),
            )
        })
    }

    fn apply(&mut self, settings: &DeviceSettings) -> Result<(), DeviceError> {
        let applied = self.apply_all(settings);
        self.rate.set(self.settings.sample_rate);
        applied
    }

    fn readouts(&self) -> Result<Vec<Readout>, DeviceError> {
        let readouts = self.front.probes.sample(
            &self.client,
            &self.layout,
            self.capabilities.rx_streams as usize,
        )?;
        if let Some(celsius) = readouts.iter().find_map(|readout| match &readout.value {
            ReadoutValue::Number { value, .. } if readout.name == readouts::TEMPERATURE => {
                Some(*value)
            }
            _ => None,
        }) {
            *lock(&self.celsius) = Some(celsius);
        }
        Ok(readouts)
    }

    fn agc_gains(&self) -> Result<Vec<AgcGain>, DeviceError> {
        let mut gains = Vec::new();
        for lane in 0..self.capabilities.rx_streams as usize {
            let resolved = self
                .settings
                .for_stream(lane as u32, &self.capabilities.per_stream);
            if resolved.agc.as_ref().is_some_and(|agc| agc.on) {
                gains.push(AgcGain {
                    stream: lane as u32,
                    value_db: self.read_gain(lane)?,
                });
            }
        }
        Ok(gains)
    }

    fn rx_start(&mut self, sinks: Vec<RxSink>) -> Result<(), DeviceError> {
        let lanes = self.lanes(false, sinks.len())?;
        let stream =
            self.layout.rx.clone().ok_or_else(|| {
                DeviceError::Unsupported("this radio does not receive".to_string())
            })?;
        let format = stream.format;
        lock(&self.duplex).claim(Direction::Rx)?;
        let radio = Arc::new(RxRadio::new(
            self.source.clone(),
            stream,
            self.layout.rx_input,
            lanes,
            self.rate.clone(),
        ));
        let converter = IqConverter::new(format, radio.buffer_samples() * lanes);
        let started = self.capture.start(
            radio,
            converter,
            fan_out(sinks, SINK_BLOCK_SAMPLES),
            CaptureConfig {
                block_samples: SINK_BLOCK_SAMPLES * lanes,
                ..CaptureConfig::new("sdrmm-ad936x-rx", DRIVER_ID.as_str())
                    .with_sample_rate(self.settings.sample_rate.map(|rate| rate * lanes as f64))
            },
        );
        if started.is_err() {
            lock(&self.duplex).release(Direction::Rx);
        }
        started
    }

    fn rx_stop(&mut self) {
        self.capture.stop();
        lock(&self.duplex).release(Direction::Rx);
    }

    fn tx_start_channels(&mut self, channels: &[u32]) -> Result<Box<dyn TxStream>, DeviceError> {
        let lanes = self.lanes(true, channels.len())?;
        if channels.iter().copied().ne(0..lanes as u32) {
            return Err(DeviceError::Unsupported(format!(
                "this radio transmits on its lanes in order, got channels {channels:?}"
            )));
        }
        let stream =
            self.layout.tx.clone().ok_or_else(|| {
                DeviceError::Unsupported("this radio does not transmit".to_string())
            })?;
        let rate = self.settings.sample_rate.unwrap_or(0.0);
        let bytes = stream.sample_bytes(lanes);
        let samples = tx::buffer_samples(rate, bytes, rx::buffer_samples(rate, bytes));
        lock(&self.duplex).claim(Direction::Tx)?;
        if let Err(e) = self.execute_resolved(Vec::new(), true) {
            lock(&self.duplex).release(Direction::Tx);
            return Err(e);
        }
        match Ad936xTx::open(
            &self.source,
            &stream,
            lanes,
            samples,
            rate,
            self.duplex.clone(),
        ) {
            Ok(stream) => Ok(Box::new(stream)),
            Err(e) => {
                lock(&self.duplex).release(Direction::Tx);
                Err(e)
            }
        }
    }
}

impl Drop for Ad936xDevice {
    fn drop(&mut self) {
        self.capture.stop();
        self.client.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_driver_offers_nothing_until_it_finds_or_is_told_about_a_radio() {
        let driver = Ad936xDriver::new();
        assert_eq!(driver.id(), DRIVER_ID);
        assert!(
            driver
                .probe()
                .iter()
                .all(|found| found.key.starts_with(USB_PREFIX)),
            "only attached radios appear before an address is given"
        );
    }

    #[test]
    fn an_address_is_adopted_and_then_listed_under_the_iiod_port() {
        let driver = Ad936xDriver::new();
        let info = driver.resolve("192.168.1.10").expect("addressable");
        assert_eq!(info.id(), "ad936x:192.168.1.10:30431");
        assert_eq!(info.label, "AD936x 192.168.1.10:30431");
        assert!(driver.probe().contains(&info));
        assert_eq!(
            driver.resolve("192.168.1.10:30431"),
            Some(info),
            "two spellings of one address are one radio"
        );
    }

    #[test]
    fn a_key_that_addresses_nothing_is_not_adopted() {
        let driver = Ad936xDriver::new();
        assert!(driver.resolve("192.168.1.10:not-a-port").is_none());
        assert!(driver.resolve("usb-nothing-is-plugged-in-here").is_none());
    }

    #[test]
    fn two_addresses_that_answered_with_one_serial_are_listed_as_one_radio() {
        let driver = Ad936xDriver::searching([]);
        let by_name = driver.resolve("pluto.local").expect("addressable");
        let by_address = driver.resolve("192.168.2.1").expect("addressable");
        let identity = Identity {
            serial: Some("1044734c960500111e002e0041984fc267".to_string()),
            name: Some("PlutoSDR AD9363".to_string()),
        };
        driver.remember(
            Endpoint::parse("pluto.local", DEFAULT_PORT).expect("endpoint"),
            identity.clone(),
        );
        driver.remember(
            Endpoint::parse("192.168.2.1", DEFAULT_PORT).expect("endpoint"),
            identity,
        );
        let listed = driver.endpoints(&[]);
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert_eq!(
            listed[0].serial.as_deref(),
            Some("1044734c960500111e002e0041984fc267")
        );
        assert!(
            listed[0].label.starts_with("PlutoSDR AD9363 "),
            "{listed:?}"
        );
        assert!(
            driver.resolve(&by_name.key).is_some() && driver.resolve(&by_address.key).is_some(),
            "either spelling still opens the radio"
        );
    }

    #[test]
    fn gains_are_set_apart_from_the_rest_so_they_land_in_the_new_bands_limits() {
        let delta = DeviceSettings {
            center_hz: Some(5.8e9),
            gains: vec![sdrmm_wire::GainValue::new(GainKind::Tuner, 70.0)],
            streams: vec![
                StreamSettings {
                    stream: 1,
                    gains: vec![sdrmm_wire::GainValue::new(GainKind::Tuner, 60.0)],
                    ..lane_only(1)
                },
                StreamSettings {
                    agc: Some(sdrmm_wire::AgcSetting::off()),
                    ..lane_only(0)
                },
            ],
            ..DeviceSettings::default()
        };
        let (front, gains) = split_gains(&delta);
        assert_eq!(front.center_hz, Some(5.8e9));
        assert!(front.gains.is_empty());
        assert_eq!(
            front.streams.len(),
            1,
            "a lane left with nothing is dropped"
        );
        assert_eq!(front.streams[0].stream, 0);
        assert_eq!(gains.center_hz, None);
        assert_eq!(gains.gains, delta.gains);
        assert_eq!(gains.streams.len(), 1);
        assert_eq!(gains.streams[0].gains[0].value_db, 60.0);
        assert_eq!(gains.streams[0].agc, None);
    }

    #[test]
    fn a_search_leaves_the_network_alone_for_a_while_after_trying_it() {
        let driver = Ad936xDriver::searching([]);
        assert!(driver.due_for_a_sweep());
        assert!(!driver.due_for_a_sweep(), "one search per interval");
    }

    #[test]
    fn a_key_says_which_way_the_radio_is_reached() {
        assert!(matches!(
            source("192.168.1.10").expect("an address"),
            Source::Net(_)
        ));
        assert!(
            source("usb-0000deadbeef").is_err(),
            "a usb key names a radio that has to be attached"
        );
    }
}
