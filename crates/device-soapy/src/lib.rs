use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use sdrmm_device::{
    Claim, DeviceDriver, DeviceError, DuplexState, Faults, RxSink, Sample, SdrDevice, TxStream,
    Worker, lock,
};
use sdrmm_wire::{
    AgcSetting, BandwidthSetting, Capabilities, ChannelCapabilities, DeviceBackend, DeviceInfo,
    DeviceSettings, Direction as WireDirection, DirectionalCapabilities, DoctorCheck, GainValue,
    StreamSettings, units::sample_rate,
};
use soapy::{Direction, ErrorCode};

mod caps;
mod capture;
mod probe;
mod runtime;
mod soapy;
mod watchdog;

use capture::{Quiesce, RxPlan};
pub use probe::enable_isolated_probes;
pub use runtime::{RuntimeInfo, runtime_info};

const DRIVER_ID: DeviceBackend = DeviceBackend::SOAPY;

#[cfg(test)]
#[global_allocator]
static ALLOC: sdrmm_test_support::CountingAlloc = sdrmm_test_support::CountingAlloc::new();

static ENUMERATE_LOCK: Mutex<()> = Mutex::new(());

fn enumerate_serialized(filter: &str) -> Result<Vec<soapy::Args>, soapy::Error> {
    let _guard = ENUMERATE_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    soapy::enumerate(filter)
}

const BUSY_HINTS: [&str; 4] = ["busy", "in use", "claim", "unable to open"];

const PERMISSION_HINTS: [&str; 4] = [
    "access denied",
    "libusb_error_access",
    "permission denied",
    "insufficient permissions",
];

fn reads_as(message: &str, hints: &[&str]) -> bool {
    let message = message.to_ascii_lowercase();
    hints.iter().any(|hint| message.contains(hint))
}

#[expect(clippy::needless_pass_by_value, reason = "used as a map_err fn")]
fn map_err(error: soapy::Error) -> DeviceError {
    let message = error.to_string();
    match error.code {
        ErrorCode::NotSupported => DeviceError::Unsupported(message),
        _ if reads_as(&message, &PERMISSION_HINTS) => DeviceError::PermissionDenied(message),
        _ if reads_as(&message, &BUSY_HINTS) => DeviceError::InUse(message),
        _ => DeviceError::Io(message),
    }
}

fn args_key(args: &soapy::Args) -> String {
    args.get("serial").map_or_else(
        || args.to_string(),
        |serial| match args.get("mode") {
            Some(mode) => format!("{serial}@{mode}"),
            None => serial.to_string(),
        },
    )
}

fn device_info(args: &soapy::Args) -> DeviceInfo {
    let serial = args.get("serial").map(str::to_string);
    let label = args.get("label").map_or_else(
        || {
            let driver = args.get("driver").unwrap_or(DRIVER_ID.as_str());
            serial
                .as_ref()
                .map_or_else(|| driver.to_string(), |serial| format!("{driver} {serial}"))
        },
        str::to_string,
    );
    DeviceInfo {
        driver: DRIVER_ID,
        key: args_key(args),
        label,
        serial,
        profile: None,
    }
}

#[derive(Clone, Debug)]
struct ProbeIdentity {
    filter: String,
    key: String,
    hidden: Vec<String>,
}

impl ProbeIdentity {
    fn from_args(args: &soapy::Args, hidden: &[String]) -> Self {
        let filter = match (args.get("driver"), args.get("serial"), args.get("mode")) {
            (Some(driver), Some(serial), Some(mode)) => {
                format!("driver={driver},serial={serial},mode={mode}")
            }
            (Some(driver), Some(serial), None) => format!("driver={driver},serial={serial}"),
            (Some(driver), None, _) => format!("driver={driver}"),
            _ => args.to_string(),
        };
        Self {
            filter,
            key: args_key(args),
            hidden: hidden.to_vec(),
        }
    }

    fn is_present(&self) -> Result<bool, DeviceError> {
        let modules = probe::allowed_modules(&self.hidden, probe::Scope::Deep);
        Ok(probe::devices(&self.filter, modules)?
            .iter()
            .any(|found| found.info.key == self.key))
    }
}

#[derive(Default)]
pub struct SoapyDriver {
    excluded: Vec<String>,
    /// How each radio the last searches found reopens, by key.
    reopens: Mutex<BTreeMap<String, String>>,
}

impl SoapyDriver {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn excluding<S: Into<String>>(drivers: impl IntoIterator<Item = S>) -> Self {
        Self {
            excluded: drivers.into_iter().map(Into::into).collect(),
            ..Self::default()
        }
    }

    fn hides(&self, found: &probe::Found) -> bool {
        self.excluded.iter().any(|driver| found.is_driver(driver))
    }

    fn visible(&self, scope: probe::Scope) -> Result<Vec<probe::Found>, DeviceError> {
        let found: Vec<probe::Found> =
            probe::devices("", probe::allowed_modules(&self.excluded, scope))?
                .into_iter()
                .filter(|found| !self.hides(found))
                .collect();
        let mut reopens = lock(&self.reopens);
        if scope == probe::Scope::Deep {
            reopens.clear();
        }
        reopens.extend(
            found
                .iter()
                .map(|found| (found.info.key.clone(), found.args.clone())),
        );
        Ok(found)
    }

    fn known(&self, key: &str) -> Option<String> {
        lock(&self.reopens).get(key).cloned()
    }

    fn listed(&self, scope: probe::Scope) -> Vec<DeviceInfo> {
        match self.visible(scope) {
            Ok(found) => found.into_iter().map(|found| found.info).collect(),
            Err(error) => {
                tracing::warn!("soapy enumerate failed: {error}");
                Vec::new()
            }
        }
    }
}

impl DeviceDriver for SoapyDriver {
    fn id(&self) -> DeviceBackend {
        DRIVER_ID
    }

    fn spec(&self) -> sdrmm_wire::BackendSpec {
        sdrmm_wire::BackendSpec::new(DRIVER_ID, "SoapySDR", sdrmm_wire::BackendReach::Local).usb([
            sdrmm_wire::UsbIdentity::new(0x1d50, Some(0x6108), "LimeSDR Mini"),
            sdrmm_wire::UsbIdentity::new(0x0403, Some(0x601f), "LimeSDR-USB"),
            sdrmm_wire::UsbIdentity::new(0x2cf0, Some(0x5246), "bladeRF x40/x115"),
            sdrmm_wire::UsbIdentity::new(0x2cf0, Some(0x5250), "bladeRF 2.0 micro"),
        ])
    }

    fn probe(&self) -> Vec<DeviceInfo> {
        self.listed(probe::Scope::Fast)
    }

    fn probe_deep(&self) -> Vec<DeviceInfo> {
        self.listed(probe::Scope::Deep)
    }

    fn health(&self) -> Option<DoctorCheck> {
        Some(runtime::health(&runtime_info()))
    }

    fn open(&self, info: &DeviceInfo) -> Result<Box<dyn SdrDevice>, DeviceError> {
        let search = || {
            self.visible(probe::Scope::Deep)?;
            Ok(self.known(&info.key))
        };
        let (device, args) = reopen(self.known(&info.key), search, |args| {
            soapy::Device::new(soapy::Args::from(args)).map_err(map_err)
        })?
        .ok_or_else(|| DeviceError::NotFound(info.id()))?;
        let identity = ProbeIdentity::from_args(&soapy::Args::from(args.as_str()), &self.excluded);
        Ok(Box::new(SoapyDevice::from_device(device, identity)?))
    }
}

/// Opens by the arguments of the last search and searches again only where there are none or they
/// went stale. A radio in use or out of bounds would not open by a fresh search either.
fn reopen<T>(
    known: Option<String>,
    search: impl FnOnce() -> Result<Option<String>, DeviceError>,
    open: impl Fn(&str) -> Result<T, DeviceError>,
) -> Result<Option<(T, String)>, DeviceError> {
    if let Some(args) = known {
        match open(&args) {
            Ok(opened) => return Ok(Some((opened, args))),
            Err(error @ (DeviceError::InUse(_) | DeviceError::PermissionDenied(_))) => {
                return Err(error);
            }
            Err(error) => {
                tracing::debug!("soapy: searching again, the last arguments fail: {error}");
            }
        }
    }
    let Some(args) = search()? else {
        return Ok(None);
    };
    open(&args).map(|opened| Some((opened, args)))
}

fn args_map(args: &soapy::Args) -> BTreeMap<String, String> {
    args.iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

fn optional<T: Default>(label: &str, result: Result<T, soapy::Error>) -> T {
    match result {
        Ok(value) => value,
        Err(error) => {
            tracing::debug!(capability = label, "soapy capability unavailable: {error}");
            T::default()
        }
    }
}

fn optional_value<T>(label: &str, result: Result<T, soapy::Error>) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(error) => {
            tracing::debug!(capability = label, "soapy capability unavailable: {error}");
            None
        }
    }
}

fn query_channel(
    device: &soapy::Device,
    direction: Direction,
    channel: usize,
) -> Result<ChannelCapabilities, DeviceError> {
    let rate_ranges = device
        .get_sample_rate_range(direction, channel)
        .map_err(map_err)?;
    let (sample_rates, sample_rate_ranges) = caps::rate_capabilities(&rate_ranges);
    let mut gains = Vec::new();
    for name in device.list_gains(direction, channel).map_err(map_err)? {
        let range = device
            .gain_element_range(direction, channel, name.as_str())
            .map_err(map_err)?;
        gains.push(caps::gain_stage(&name, caps::ranges(&[range])[0]));
    }
    let frequency_components = optional(
        "frequency components",
        device.list_frequencies(direction, channel),
    );
    let info = args_map(&device.channel_info(direction, channel).map_err(map_err)?);
    let formats = optional("stream formats", device.stream_formats(direction, channel));
    let native = optional_value(
        "native stream format",
        device.native_stream_format(direction, channel),
    );
    Ok(ChannelCapabilities {
        channel: u32::try_from(channel).map_err(|_| {
            DeviceError::Unsupported(format!("Soapy channel index {channel} exceeds u32"))
        })?,
        freq_ranges: caps::ranges(
            &device
                .frequency_range(direction, channel)
                .map_err(map_err)?,
        ),
        sample_rates,
        sample_rate_ranges,
        bandwidth_ranges: caps::ranges(
            &device
                .bandwidth_range(direction, channel)
                .map_err(map_err)?,
        ),
        gains,
        antennas: device.antennas(direction, channel).map_err(map_err)?,
        gain_mode: optional("gain mode", device.has_gain_mode(direction, channel)),
        dc_offset_mode: optional(
            "dc offset mode",
            device.has_dc_offset_mode(direction, channel),
        ),
        iq_balance: optional("IQ balance", device.has_iq_balance(direction, channel)),
        full_duplex: optional("full duplex", device.full_duplex(direction, channel)),
        stream_formats: formats.iter().map(ToString::to_string).collect(),
        native_stream_format: native.map(|(format, _)| format),
        stream_args: caps::argument_infos(&optional(
            "stream arguments",
            device.stream_args_info(direction, channel),
        )),
        frequency_args: caps::argument_infos(&optional(
            "frequency arguments",
            device.frequency_args_info(direction, channel),
        )),
        frequency_components,
        settings: caps::argument_infos(&optional(
            "channel settings",
            device.channel_setting_info(direction, channel),
        )),
        info,
    })
}

fn query_direction(
    device: &soapy::Device,
    direction: Direction,
) -> Result<Vec<ChannelCapabilities>, DeviceError> {
    let count = device.num_channels(direction).map_err(map_err)?;
    (0..count)
        .map(|channel| query_channel(device, direction, channel))
        .collect()
}

fn query_capabilities(device: &soapy::Device) -> Result<Capabilities, DeviceError> {
    let rx = query_direction(device, Direction::Rx)?;
    let tx = query_direction(device, Direction::Tx)?;
    if rx.is_empty() && tx.is_empty() {
        return Err(DeviceError::Unsupported(
            "Soapy device reports no RX or TX channels".to_string(),
        ));
    }
    let hardware_time = optional("hardware time", device.has_hardware_time(None));
    let directional = DirectionalCapabilities {
        rx,
        tx,
        device_settings: caps::argument_infos(&device.setting_info().map_err(map_err)?),
        clock_sources: optional("clock sources", device.list_clock_sources()),
        time_sources: optional("time sources", device.list_time_sources()),
        clock_source: device
            .get_clock_source()
            .ok()
            .filter(|value| !value.is_empty()),
        time_source: device
            .get_time_source()
            .ok()
            .filter(|value| !value.is_empty()),
        hardware_time,
        hardware_time_ns: hardware_time
            .then(|| device.get_hardware_time(None).ok())
            .flatten(),
        master_clock_rate: device.get_master_clock_rate().ok(),
        hardware_info: args_map(&device.hardware_info().map_err(map_err)?),
    };
    Ok(caps::capabilities(directional))
}

trait RxChannels {
    fn frequency(&self, channel: usize) -> Result<f64, soapy::Error>;
    fn sample_rate(&self, channel: usize) -> Result<f64, soapy::Error>;
    fn antenna(&self, channel: usize) -> Result<String, soapy::Error>;
    fn bandwidth(&self, channel: usize) -> Result<f64, soapy::Error>;
    fn gain(&self, channel: usize, stage: &str) -> Result<f64, soapy::Error>;
    fn set_frequency(&self, channel: usize, hz: f64) -> Result<(), soapy::Error>;
    fn set_sample_rate(&self, channel: usize, rate: f64) -> Result<(), soapy::Error>;
    fn set_correction(&self, channel: usize, ppm: f64) -> Result<(), soapy::Error>;
    fn set_gain(&self, channel: usize, stage: &str, value_db: f64) -> Result<(), soapy::Error>;
    fn set_antenna(&self, channel: usize, antenna: &str) -> Result<(), soapy::Error>;
    fn set_bandwidth(&self, channel: usize, hz: f64) -> Result<(), soapy::Error>;
}

impl RxChannels for soapy::Device {
    fn frequency(&self, channel: usize) -> Result<f64, soapy::Error> {
        self.frequency(Direction::Rx, channel)
    }

    fn sample_rate(&self, channel: usize) -> Result<f64, soapy::Error> {
        self.sample_rate(Direction::Rx, channel)
    }

    fn antenna(&self, channel: usize) -> Result<String, soapy::Error> {
        self.antenna(Direction::Rx, channel)
    }

    fn bandwidth(&self, channel: usize) -> Result<f64, soapy::Error> {
        self.bandwidth(Direction::Rx, channel)
    }

    fn gain(&self, channel: usize, stage: &str) -> Result<f64, soapy::Error> {
        self.gain_element(Direction::Rx, channel, stage)
    }

    fn set_frequency(&self, channel: usize, hz: f64) -> Result<(), soapy::Error> {
        self.set_frequency(Direction::Rx, channel, hz, ())
    }

    fn set_sample_rate(&self, channel: usize, rate: f64) -> Result<(), soapy::Error> {
        self.set_sample_rate(Direction::Rx, channel, rate)
    }

    fn set_correction(&self, channel: usize, ppm: f64) -> Result<(), soapy::Error> {
        self.set_component_frequency(Direction::Rx, channel, "CORR", ppm, ())
    }

    fn set_gain(&self, channel: usize, stage: &str, value_db: f64) -> Result<(), soapy::Error> {
        self.set_gain_element(Direction::Rx, channel, stage, value_db)
    }

    fn set_antenna(&self, channel: usize, antenna: &str) -> Result<(), soapy::Error> {
        self.set_antenna(Direction::Rx, channel, antenna)
    }

    fn set_bandwidth(&self, channel: usize, hz: f64) -> Result<(), soapy::Error> {
        self.set_bandwidth(Direction::Rx, channel, hz)
    }
}

fn offered<T>(
    declared: bool,
    read: impl FnOnce() -> Result<T, soapy::Error>,
) -> Result<Option<T>, DeviceError> {
    if !declared {
        return Ok(None);
    }
    read().map(Some).map_err(map_err)
}

fn read_channel_settings(
    radio: &impl RxChannels,
    channel: &ChannelCapabilities,
) -> Result<DeviceSettings, DeviceError> {
    let index = channel.channel as usize;
    let rates = !channel.sample_rates.is_empty() || !channel.sample_rate_ranges.is_empty();
    let mut settings = DeviceSettings {
        center_hz: Some(radio.frequency(index).map_err(map_err)?),
        sample_rate: offered(rates, || radio.sample_rate(index))?,
        antenna: offered(!channel.antennas.is_empty(), || radio.antenna(index))?,
        bandwidth: offered(!channel.bandwidth_ranges.is_empty(), || {
            radio.bandwidth(index)
        })?
        .filter(|bandwidth| *bandwidth > 0.0)
        .map(|hz| BandwidthSetting::Manual { hz }),
        ..DeviceSettings::default()
    };
    for stage in &channel.gains {
        settings.gains.push(GainValue {
            stage: stage.name.clone(),
            value_db: radio.gain(index, stage.name.as_str()).map_err(map_err)?,
        });
    }
    Ok(settings)
}

fn rx_streams(
    radio: &impl RxChannels,
    capabilities: &Capabilities,
) -> Result<Vec<StreamSettings>, DeviceError> {
    let scope = capabilities.per_stream;
    let Some(directional) = &capabilities.directional else {
        return Ok(Vec::new());
    };
    let mut streams = Vec::new();
    for channel in directional.rx.iter().skip(1) {
        let read = read_channel_settings(radio, channel)?;
        let stream = StreamSettings {
            stream: channel.channel,
            center_hz: read.center_hz.filter(|_| scope.tuning),
            tuning: None,
            gains: if scope.gain { read.gains } else { Vec::new() },
            antenna: read.antenna.filter(|_| scope.antenna),
            agc: None,
        };
        if stream.center_hz.is_some() || !stream.gains.is_empty() || stream.antenna.is_some() {
            streams.push(stream);
        }
    }
    Ok(streams)
}

fn apply_rx_settings(
    radio: &impl RxChannels,
    capabilities: &Capabilities,
    delta: &DeviceSettings,
) -> Result<(), DeviceError> {
    let Some(directional) = &capabilities.directional else {
        return Ok(());
    };
    for channel in &directional.rx {
        let index = channel.channel as usize;
        let settings = delta.for_stream(channel.channel, &capabilities.per_stream);
        if let Some(frequency) = settings.center_hz {
            radio.set_frequency(index, frequency).map_err(map_err)?;
        }
        if let Some(rate) = settings.sample_rate {
            radio.set_sample_rate(index, rate).map_err(map_err)?;
        }
        if let Some(ppm) = settings.ppm {
            radio.set_correction(index, ppm).map_err(map_err)?;
        }
        for gain in &settings.gains {
            radio
                .set_gain(index, gain.stage.as_str(), gain.value_db)
                .map_err(map_err)?;
        }
        if let Some(antenna) = &settings.antenna {
            radio
                .set_antenna(index, antenna.as_str())
                .map_err(map_err)?;
        }
        if let Some(bandwidth) = settings.bandwidth.and_then(BandwidthSetting::hz) {
            radio.set_bandwidth(index, bandwidth).map_err(map_err)?;
        }
    }
    Ok(())
}

fn read_settings(
    device: &soapy::Device,
    capabilities: &Capabilities,
) -> Result<DeviceSettings, DeviceError> {
    let Some(directional) = &capabilities.directional else {
        return Ok(DeviceSettings::default());
    };
    let Some(primary) = directional.rx.first() else {
        return Ok(DeviceSettings::default());
    };
    let mut settings = read_channel_settings(device, primary)?;
    settings.agc = capabilities
        .agc
        .offered()
        .then(|| AgcSetting::switched(device.gain_mode(Direction::Rx, 0).unwrap_or(false)));
    settings.bias_tee = caps::bias_tee_key(capabilities)
        .and_then(|key| device.read_setting(key).ok())
        .map(|value| caps::is_true(&value));
    settings.streams = rx_streams(device, capabilities)?;
    for stage in &capabilities.gains {
        if let Some(element) = caps::tx_element(&stage.name) {
            settings.gains.push(GainValue {
                stage: stage.name.clone(),
                value_db: device
                    .gain_element(Direction::Tx, 0, element)
                    .map_err(map_err)?,
            });
        }
    }
    for extra in &capabilities.extra {
        let name = extra.name();
        if let Ok(value) = device.read_setting(name) {
            let value = match extra {
                sdrmm_wire::ExtraSetting::Bool { .. } => {
                    serde_json::Value::Bool(caps::is_true(&value))
                }
                sdrmm_wire::ExtraSetting::Range { .. } => value.parse::<f64>().map_or_else(
                    |_| serde_json::Value::String(value),
                    serde_json::Value::from,
                ),
                _ => serde_json::Value::String(value),
            };
            settings.extra.push(sdrmm_wire::ExtraValue {
                name: name.to_string(),
                value,
            });
        }
    }
    Ok(settings)
}

const RATE_COERCION_TOLERANCE: f64 = 1e-6;

fn rate_was_coerced(requested: f64, actual: f64) -> bool {
    requested.is_finite() && actual.is_finite() && requested != 0.0 && {
        ((actual - requested) / requested).abs() > RATE_COERCION_TOLERANCE
    }
}

fn warn_coerced_rate(requested: Option<f64>, actual: Option<f64>) {
    let (Some(requested), Some(actual)) = (requested, actual) else {
        return;
    };
    if rate_was_coerced(requested, actual) {
        tracing::warn!(
            requested_hz = requested,
            actual_hz = actual,
            "device would not take the requested sample rate; \
             the rate it reports is the one everything downstream is built on"
        );
    }
}

fn seed_sample_rates(
    device: &soapy::Device,
    capabilities: &Capabilities,
) -> Result<(), DeviceError> {
    let Some(directional) = &capabilities.directional else {
        return Ok(());
    };
    for (direction, channels) in [
        (Direction::Rx, &directional.rx),
        (Direction::Tx, &directional.tx),
    ] {
        seed_channel_rates(
            channels,
            |channel| device.sample_rate(direction, channel),
            |channel, rate| device.set_sample_rate(direction, channel, rate),
        )?;
    }
    Ok(())
}

/// Sets every transmit channel's gain elements alike.
fn write_tx_gains(
    channels: &[usize],
    gains: &[(String, f64)],
    mut write: impl FnMut(usize, &str, f64) -> Result<(), soapy::Error>,
) -> Result<(), DeviceError> {
    for &channel in channels {
        for (element, db) in gains {
            write(channel, element, *db).map_err(|error| {
                DeviceError::Io(format!(
                    "tx channel {channel}: set {element} to {db} dB: {error}"
                ))
            })?;
        }
    }
    Ok(())
}

/// Puts every transmit channel's oscillator where the receiver's sits, so a transmitter is
/// placed against the centre the rest of the program already works from.
fn tune_transmitters(
    receiver_hz: Result<f64, soapy::Error>,
    channels: &[usize],
    mut write: impl FnMut(usize, f64) -> Result<(), soapy::Error>,
) -> Result<(), DeviceError> {
    let hz = receiver_hz.map_err(map_err)?;
    for &channel in channels {
        write(channel, hz).map_err(|error| {
            DeviceError::Io(format!("tx channel {channel}: tune to {hz} Hz: {error}"))
        })?;
    }
    Ok(())
}

/// Runs every transmit channel at the receiver's rate, the one the samples to send are made at.
/// Those that cannot take it get back the rate they had.
fn rate_transmitters(
    receiver: impl Fn() -> Result<f64, soapy::Error>,
    channels: &[usize],
    read: impl Fn(usize) -> Result<f64, soapy::Error>,
    mut write: impl FnMut(usize, f64) -> Result<(), soapy::Error>,
) -> Result<(), DeviceError> {
    let before: Vec<Option<f64>> = channels.iter().map(|&at| read(at).ok()).collect();
    let moved = move_transmitters(receiver, channels, &read, &mut write);
    if moved.is_err() {
        for (&channel, rate) in channels.iter().zip(before) {
            let Some(rate) = rate.filter(|rate| caps::rate_is_set(*rate)) else {
                continue;
            };
            if read(channel).is_ok_and(|held| !rate_was_coerced(rate, held)) {
                continue;
            }
            if let Err(error) = write(channel, rate) {
                tracing::warn!(channel, "failed to restore a Soapy transmit rate: {error}");
            }
        }
    }
    moved
}

/// A radio that ties both rates together may move the receiver instead, so it is read again.
fn move_transmitters(
    receiver: impl Fn() -> Result<f64, soapy::Error>,
    channels: &[usize],
    read: &impl Fn(usize) -> Result<f64, soapy::Error>,
    write: &mut impl FnMut(usize, f64) -> Result<(), soapy::Error>,
) -> Result<(), DeviceError> {
    let rate = receiver().map_err(map_err)?;
    for &channel in channels {
        if read(channel).is_ok_and(|held| !rate_was_coerced(rate, held)) {
            continue;
        }
        write(channel, rate).map_err(|error| {
            DeviceError::Io(format!(
                "tx channel {channel}: set {}: {error}",
                sample_rate(rate)
            ))
        })?;
    }
    for &channel in channels {
        let held = read(channel).map_err(map_err)?;
        refuse_other_rate(&format!("tx channel {channel}"), rate, held)?;
    }
    refuse_other_rate("the receiver", rate, receiver().map_err(map_err)?)
}

/// The frequency and rate `delta` replaced, as they were `before`.
fn tuned_back(delta: &DeviceSettings, before: &DeviceSettings) -> DeviceSettings {
    DeviceSettings {
        center_hz: delta.center_hz.and(before.center_hz),
        sample_rate: delta.sample_rate.and(before.sample_rate),
        ..DeviceSettings::default()
    }
}

fn refuse_other_rate(what: &str, wanted: f64, held: f64) -> Result<(), DeviceError> {
    if rate_was_coerced(wanted, held) {
        return Err(DeviceError::Unsupported(format!(
            "{what} runs at {}, not the {} both directions need",
            sample_rate(held),
            sample_rate(wanted)
        )));
    }
    Ok(())
}

/// Every channel gets a rate written, even one that already reports a rate: some drivers
/// (`SoapyLMS7`) report the hardware clock but refuse to stream until `setSampleRate` ran.
fn seed_channel_rates(
    channels: &[ChannelCapabilities],
    read: impl Fn(usize) -> Result<f64, soapy::Error>,
    mut write: impl FnMut(usize, f64) -> Result<(), soapy::Error>,
) -> Result<(), DeviceError> {
    for channel in channels {
        let index = channel.channel as usize;
        if let Some(current) = read(index).ok().filter(|rate| caps::rate_is_set(*rate)) {
            match write(index, current) {
                Ok(()) => continue,
                Err(error) => tracing::warn!(
                    channel = index,
                    rate_hz = current,
                    "soapy: radio refused its own sample rate, using default: {error}"
                ),
            }
        }
        let Some(rate) = caps::default_sample_rate(channel) else {
            continue;
        };
        tracing::info!(
            channel = index,
            rate_hz = rate,
            "soapy: no sample rate set, using default"
        );
        write(index, rate).map_err(map_err)?;
    }
    Ok(())
}

struct Undo {
    extras: Vec<(String, String)>,
    automatic_gain: Option<bool>,
    capabilities: Capabilities,
}

pub struct SoapyDevice {
    device: soapy::Device,
    capabilities: Capabilities,
    settings: DeviceSettings,
    identity: ProbeIdentity,
    worker: Worker,
    duplex: Arc<Mutex<DuplexState>>,
    quiesce: Arc<Quiesce>,
}

impl SoapyDevice {
    fn from_device(device: soapy::Device, identity: ProbeIdentity) -> Result<Self, DeviceError> {
        let capabilities = query_capabilities(&device)?;
        seed_sample_rates(&device, &capabilities)?;
        let settings = read_settings(&device, &capabilities)?;
        let duplex = Arc::new(Mutex::new(DuplexState::new(capabilities.duplex)));
        Ok(Self {
            device,
            capabilities,
            settings,
            identity,
            worker: Worker::new(),
            duplex,
            quiesce: Arc::new(Quiesce::default()),
        })
    }

    fn read_extra(&self, key: &str) -> Result<String, DeviceError> {
        self.device.read_setting(key).map_err(map_err)
    }

    fn write_extra(&self, key: &str, value: &str) -> Result<(), DeviceError> {
        self.device.write_setting(key, value).map_err(map_err)
    }

    fn set_automatic_gain(&self, on: bool) -> Result<(), DeviceError> {
        let count = self.device.num_channels(Direction::Rx).map_err(map_err)?;
        for channel in 0..count {
            self.device
                .set_gain_mode(Direction::Rx, channel, on)
                .map_err(map_err)?;
            let echoed = self
                .device
                .gain_mode(Direction::Rx, channel)
                .map_err(map_err)?;
            if echoed != on {
                return Err(DeviceError::Unsupported(format!(
                    "agc: driver did not apply {on} on channel {channel} (reads back {echoed})"
                )));
            }
        }
        Ok(())
    }

    fn write_extras(
        &self,
        writes: &[(String, String)],
    ) -> Result<Vec<(String, String)>, DeviceError> {
        let mut originals = Vec::new();
        for (key, value) in writes {
            let original = match self.read_extra(key) {
                Ok(value) => value,
                Err(error) => {
                    self.restore_extras(&originals);
                    return Err(error);
                }
            };
            originals.push((key.clone(), original));
            if let Err(error) = self.write_extra(key, value) {
                self.restore_extras(&originals);
                return Err(error);
            }
            let echoed = match self.read_extra(key) {
                Ok(value) => value,
                Err(error) => {
                    self.restore_extras(&originals);
                    return Err(error);
                }
            };
            if !caps::read_back_confirms(value, &echoed) {
                self.restore_extras(&originals);
                return Err(DeviceError::Unsupported(format!(
                    "extra setting {key}: driver did not apply {value:?} (reads back {echoed:?})"
                )));
            }
        }
        Ok(originals)
    }

    fn restore_extras(&self, originals: &[(String, String)]) {
        for (key, value) in originals.iter().rev() {
            if let Err(error) = self.write_extra(key, value) {
                tracing::warn!(setting = key, "failed to restore Soapy setting: {error}");
            }
        }
    }

    fn undo(&mut self, undo: Undo) {
        if let Some(on) = undo.automatic_gain
            && let Err(error) = self.set_automatic_gain(on)
        {
            tracing::warn!("failed to restore Soapy gain mode: {error}");
        }
        self.restore_extras(&undo.extras);
        self.capabilities = query_capabilities(&self.device).unwrap_or(undo.capabilities);
        match read_settings(&self.device, &self.capabilities) {
            Ok(settings) => self.settings = settings,
            Err(error) => tracing::warn!("soapy settings could not be read back: {error}"),
        }
    }

    fn follow_receiver(&self, channels: &[usize]) -> Result<(), DeviceError> {
        rate_transmitters(
            || self.device.sample_rate(Direction::Rx, 0),
            channels,
            |channel| self.device.sample_rate(Direction::Tx, channel),
            |channel, rate| self.device.set_sample_rate(Direction::Tx, channel, rate),
        )?;
        tune_transmitters(
            self.device.frequency(Direction::Rx, 0),
            channels,
            |channel, hz| self.device.set_frequency(Direction::Tx, channel, hz, ()),
        )
    }

    /// Has the running transmitters follow what `delta` did to the receiver. When they cannot, the
    /// receiver goes back to `before`, so both directions keep one rate.
    fn carry_transmitters(
        &mut self,
        delta: &DeviceSettings,
        before: &DeviceSettings,
    ) -> Result<(), DeviceError> {
        let channels: Vec<usize> = (0..self.capabilities.tx_streams as usize).collect();
        let Err(refused) = self.follow_receiver(&channels) else {
            return Ok(());
        };
        let back = tuned_back(delta, before);
        let restored = apply_rx_settings(&self.device, &self.capabilities, &back)
            .and_then(|()| self.follow_receiver(&channels))
            .and_then(|()| read_settings(&self.device, &self.capabilities));
        match restored {
            Ok(actual) => self.settings.merge_from(&actual),
            Err(error) => tracing::warn!("failed to restore the Soapy receiver: {error}"),
        }
        Err(refused)
    }

    fn automatic_gain_is_on(&self) -> bool {
        self.capabilities
            .directional
            .as_ref()
            .and_then(|directional| directional.rx.first())
            .is_some_and(|channel| channel.gain_mode)
            && self.device.gain_mode(Direction::Rx, 0).unwrap_or(false)
    }
}

impl SdrDevice for SoapyDevice {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    fn settings(&self) -> &DeviceSettings {
        &self.settings
    }

    fn apply(&mut self, delta: &DeviceSettings) -> Result<(), DeviceError> {
        let (delta, tx_gains) = caps::split_tx_gains(delta, &self.capabilities)?;
        let delta = &delta;
        let writes = caps::setting_writes(delta, &self.capabilities)?;
        let _paused = caps::reshapes_the_stream(delta)
            .then(|| self.quiesce.pause(self.worker.is_running()))
            .flatten();
        let mut undo = Undo {
            extras: Vec::new(),
            automatic_gain: None,
            capabilities: self.capabilities.clone(),
        };
        undo.extras = self.write_extras(&writes)?;
        if !writes.is_empty() {
            match query_capabilities(&self.device) {
                Ok(capabilities) => self.capabilities = capabilities,
                Err(error) => {
                    self.undo(undo);
                    return Err(error);
                }
            }
        }
        if let Err(error) = caps::validate(delta, &self.capabilities) {
            self.undo(undo);
            return Err(error);
        }
        if let Some(agc) = &delta.agc {
            undo.automatic_gain = Some(self.automatic_gain_is_on());
            if let Err(error) = self.set_automatic_gain(agc.on) {
                self.undo(undo);
                return Err(error);
            }
        }
        if caps::gain_needs_manual_mode(delta, self.automatic_gain_is_on()) {
            self.undo(undo);
            return Err(DeviceError::Unsupported(
                "gain: this radio sets its own while automatic gain control is on; turn \
                 agc off to set it by hand"
                    .to_string(),
            ));
        }
        if let Err(error) = apply_rx_settings(&self.device, &self.capabilities, delta) {
            self.undo(undo);
            return Err(error);
        }
        if caps::automatic_gain_to_reassert(delta)
            && let Err(error) = self.set_automatic_gain(true)
        {
            self.undo(undo);
            return Err(error);
        }
        let tx_channels: Vec<usize> = (0..self.capabilities.tx_streams as usize).collect();
        write_tx_gains(&tx_channels, &tx_gains, |channel, element, db| {
            self.device
                .set_gain_element(Direction::Tx, channel, element, db)
        })?;
        let before = self.settings.clone();
        self.settings.merge_from(delta);
        let actual = read_settings(&self.device, &self.capabilities)?;
        warn_coerced_rate(delta.sample_rate, actual.sample_rate);
        self.settings.merge_from(&actual);
        if lock(&self.duplex).is_active(WireDirection::Tx) {
            self.carry_transmitters(delta, &before)?;
        }
        Ok(())
    }

    fn rx_start(&mut self, sinks: Vec<RxSink>) -> Result<(), DeviceError> {
        let channels: Vec<usize> = (0..self.capabilities.rx_streams as usize).collect();
        if sinks.len() != channels.len() {
            return Err(DeviceError::Unsupported(format!(
                "this device has {} rx streams, got {} sinks",
                channels.len(),
                sinks.len()
            )));
        }
        lock(&self.duplex).claim(WireDirection::Rx)?;
        let plan = RxPlan::new(self.device.clone(), channels);
        let armed = match plan.arm() {
            Ok(armed) => armed,
            Err(error) => {
                lock(&self.duplex).release(WireDirection::Rx);
                return Err(error);
            }
        };
        let identity = self.identity.clone();
        let duplex = self.duplex.clone();
        let quiesce = self.quiesce.clone();
        let faults = Faults::of(&sinks);
        if let Err(error) = self.worker.start("sdrmm-soapy-rx", faults, move |running| {
            let _receiving = Claim::new(|| lock(&duplex).release(WireDirection::Rx));
            capture::run(&plan, armed, &identity, &quiesce, running, sinks);
        }) {
            lock(&self.duplex).release(WireDirection::Rx);
            return Err(error);
        }
        Ok(())
    }

    fn rx_stop(&mut self) {
        self.worker.stop();
        lock(&self.duplex).release(WireDirection::Rx);
    }

    fn tx_start_channels(&mut self, channels: &[u32]) -> Result<Box<dyn TxStream>, DeviceError> {
        if channels.is_empty() {
            return Err(DeviceError::Unsupported(
                "a transmit stream needs at least one channel".to_string(),
            ));
        }
        let available = self.capabilities.tx_streams;
        let mut native = Vec::with_capacity(channels.len());
        for channel in channels {
            if *channel >= available {
                return Err(DeviceError::Unsupported(format!(
                    "tx channel {channel}: this device has {available}"
                )));
            }
            if native.contains(&(*channel as usize)) {
                return Err(DeviceError::Unsupported(format!(
                    "tx channel {channel} was requested twice"
                )));
            }
            native.push(*channel as usize);
        }
        self.follow_receiver(&native)?;
        lock(&self.duplex).claim(WireDirection::Tx)?;
        let mut stream = match self.device.tx_stream::<Sample>(&native) {
            Ok(stream) => stream,
            Err(error) => {
                lock(&self.duplex).release(WireDirection::Tx);
                return Err(map_err(error));
            }
        };
        if let Err(error) = stream.activate(None) {
            lock(&self.duplex).release(WireDirection::Tx);
            return Err(map_err(error));
        }
        Ok(Box::new(SoapyTx::new(
            Box::new(stream),
            native.len(),
            self.duplex.clone(),
        )))
    }
}

trait TxIo: Send {
    fn write(
        &mut self,
        buffers: &[&[Sample]],
        end_burst: bool,
        timeout_us: i64,
    ) -> Result<usize, soapy::Error>;
    fn read_status(&mut self, timeout_us: i64) -> Result<TxStatus, soapy::Error>;
    fn deactivate(&mut self) -> Result<(), soapy::Error>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TxStatus {
    channels: usize,
    flags: i32,
    time_ns: i64,
    elements: usize,
}

impl TxIo for soapy::TxStream<Sample> {
    fn write(
        &mut self,
        buffers: &[&[Sample]],
        end_burst: bool,
        timeout_us: i64,
    ) -> Result<usize, soapy::Error> {
        self.write(buffers, None, end_burst, timeout_us)
    }

    fn read_status(&mut self, timeout_us: i64) -> Result<TxStatus, soapy::Error> {
        let mut channels = 0;
        let mut flags = 0;
        let mut time_ns = 0;
        let elements = self.read_status(&mut channels, &mut flags, &mut time_ns, timeout_us)?;
        Ok(TxStatus {
            channels,
            flags,
            time_ns,
            elements,
        })
    }

    fn deactivate(&mut self) -> Result<(), soapy::Error> {
        self.deactivate(None)
    }
}

struct SoapyTx {
    io: Option<Box<dyn TxIo>>,
    channels: usize,
    duplex: Arc<Mutex<DuplexState>>,
    underflows: u64,
}

impl SoapyTx {
    fn new(io: Box<dyn TxIo>, channels: usize, duplex: Arc<Mutex<DuplexState>>) -> Self {
        Self {
            io: Some(io),
            channels,
            duplex,
            underflows: 0,
        }
    }

    /// The radio's report on the samples handed to it. An underflow means the host fed it late,
    /// which the transmission survives, so it is counted and logged rather than ending it.
    fn status(io: &mut dyn TxIo, underflows: &mut u64) -> Result<(), DeviceError> {
        match io.read_status(0) {
            Ok(status) => {
                tracing::debug!(
                    channels = status.channels,
                    flags = status.flags,
                    time_ns = status.time_ns,
                    elements = status.elements,
                    "soapy tx status"
                );
                Ok(())
            }
            Err(error) if error.code == ErrorCode::Timeout => Ok(()),
            Err(error) if error.code == ErrorCode::Underflow => {
                *underflows += 1;
                if underflows.is_power_of_two() {
                    tracing::warn!(underflows = *underflows, "soapy tx underflow: {error}");
                }
                Ok(())
            }
            Err(error) => Err(DeviceError::Io(format!("tx status failed: {error}"))),
        }
    }
}

impl TxStream for SoapyTx {
    fn write_channels(
        &mut self,
        channels: &[&[Sample]],
        timeout: Duration,
        end_burst: bool,
    ) -> Result<usize, DeviceError> {
        if channels.len() != self.channels {
            return Err(DeviceError::Unsupported(format!(
                "this tx stream has {} channels, got {} buffers",
                self.channels,
                channels.len()
            )));
        }
        let length = channels.first().map_or(0, |samples| samples.len());
        if channels.iter().any(|samples| samples.len() != length) {
            return Err(DeviceError::Unsupported(
                "all tx channel buffers must have the same length".to_string(),
            ));
        }
        let io = self
            .io
            .as_deref_mut()
            .ok_or_else(|| DeviceError::Io("tx stream is stopped".to_string()))?;
        let micros = i64::try_from(timeout.as_micros().min(i64::MAX as u128)).unwrap_or(i64::MAX);
        let written = match io.write(channels, end_burst, micros) {
            Ok(written) => written,
            Err(error) if error.code == ErrorCode::Timeout => 0,
            Err(error) => return Err(DeviceError::Io(format!("tx write failed: {error}"))),
        };
        Self::status(io, &mut self.underflows)?;
        Ok(written)
    }

    fn stop(&mut self) -> Result<(), DeviceError> {
        let Some(mut io) = self.io.take() else {
            return Ok(());
        };
        let status = Self::status(io.as_mut(), &mut self.underflows);
        let deactivate = io
            .deactivate()
            .map_err(|error| DeviceError::Io(format!("tx deactivate failed: {error}")));
        lock(&self.duplex).release(WireDirection::Tx);
        status.and(deactivate)
    }

    fn underflows(&self) -> u64 {
        self.underflows
    }
}

impl Drop for SoapyTx {
    fn drop(&mut self) {
        if let Err(error) = self.stop() {
            tracing::warn!("failed to stop Soapy TX stream: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::VecDeque,
        sync::atomic::{AtomicBool, Ordering},
    };

    use sdrmm_wire::Duplex;

    use super::*;

    #[test]
    fn a_listed_radio_opens_without_another_search() {
        let opened = reopen(
            Some("driver=lime".to_string()),
            || panic!("the arguments are known"),
            |args| Ok(args.len()),
        );
        assert_eq!(opened.unwrap(), Some((11, "driver=lime".to_string())));
    }

    #[test]
    fn stale_arguments_cost_one_search_and_a_busy_radio_none() {
        let fresh = || Ok(Some("driver=lime,serial=2".to_string()));
        let open = |args: &str| {
            args.contains("serial=2")
                .then_some(())
                .ok_or_else(|| failed("no such device"))
        };
        for known in [None, Some("driver=lime,serial=1".to_string())] {
            let ((), args) = reopen(known, fresh, open).unwrap().unwrap();
            assert_eq!(args, "driver=lime,serial=2");
        }
        let gone = reopen(Some("serial=1".to_string()), || Ok(None), open);
        assert!(gone.unwrap().is_none());
        let busy = reopen(
            Some("serial=2".to_string()),
            || panic!("a search does not free it"),
            |_| Err::<(), _>(failed("device busy")),
        );
        assert!(matches!(busy, Err(DeviceError::InUse(_))));
    }

    struct MockTx {
        writes: VecDeque<Result<usize, soapy::Error>>,
        statuses: VecDeque<Result<TxStatus, soapy::Error>>,
        deactivated: Arc<AtomicBool>,
    }

    impl TxIo for MockTx {
        fn write(
            &mut self,
            _buffers: &[&[Sample]],
            _end_burst: bool,
            _timeout_us: i64,
        ) -> Result<usize, soapy::Error> {
            self.writes.pop_front().expect("mock write")
        }

        fn read_status(&mut self, _timeout_us: i64) -> Result<TxStatus, soapy::Error> {
            self.statuses.pop_front().unwrap_or_else(|| {
                Err(soapy::Error {
                    code: ErrorCode::Timeout,
                    message: "none".to_string(),
                })
            })
        }

        fn deactivate(&mut self) -> Result<(), soapy::Error> {
            self.deactivated.store(true, Ordering::SeqCst);
            Ok(())
        }
    }

    fn tx(
        writes: Vec<Result<usize, soapy::Error>>,
        statuses: Vec<Result<TxStatus, soapy::Error>>,
    ) -> (SoapyTx, Arc<AtomicBool>, Arc<Mutex<DuplexState>>) {
        let deactivated = Arc::new(AtomicBool::new(false));
        let duplex = Arc::new(Mutex::new(DuplexState::new(Duplex::Half)));
        lock(&duplex).claim(WireDirection::Tx).unwrap();
        (
            SoapyTx::new(
                Box::new(MockTx {
                    writes: writes.into(),
                    statuses: statuses.into(),
                    deactivated: deactivated.clone(),
                }),
                1,
                duplex.clone(),
            ),
            deactivated,
            duplex,
        )
    }

    fn error(code: ErrorCode) -> soapy::Error {
        soapy::Error {
            code,
            message: format!("{code:?}"),
        }
    }

    fn failed(message: &str) -> DeviceError {
        map_err(soapy::Error {
            code: ErrorCode::Other,
            message: message.to_string(),
        })
    }

    #[derive(Default)]
    struct FakeRadio {
        gains: Mutex<BTreeMap<(usize, String), f64>>,
        antennas: Mutex<BTreeMap<usize, String>>,
        frequencies: Mutex<BTreeMap<usize, f64>>,
        faulty: Option<&'static str>,
    }

    impl FakeRadio {
        fn faulting(control: &'static str) -> Self {
            Self {
                faulty: Some(control),
                ..Self::default()
            }
        }

        fn fault(&self, control: &str) -> Result<(), soapy::Error> {
            if self.faulty == Some(control) {
                return Err(error(ErrorCode::Other));
            }
            Ok(())
        }
    }

    impl RxChannels for FakeRadio {
        fn frequency(&self, channel: usize) -> Result<f64, soapy::Error> {
            self.fault("frequency")?;
            Ok(lock(&self.frequencies)
                .get(&channel)
                .copied()
                .unwrap_or(100e6))
        }

        fn sample_rate(&self, _channel: usize) -> Result<f64, soapy::Error> {
            self.fault("sample_rate")?;
            Ok(2.4e6)
        }

        fn antenna(&self, channel: usize) -> Result<String, soapy::Error> {
            self.fault("antenna")?;
            Ok(lock(&self.antennas)
                .get(&channel)
                .cloned()
                .unwrap_or_else(|| "RX1".to_string()))
        }

        fn bandwidth(&self, _channel: usize) -> Result<f64, soapy::Error> {
            Ok(0.0)
        }

        fn gain(&self, channel: usize, stage: &str) -> Result<f64, soapy::Error> {
            Ok(lock(&self.gains)
                .get(&(channel, stage.to_string()))
                .copied()
                .unwrap_or(0.0))
        }

        fn set_frequency(&self, channel: usize, hz: f64) -> Result<(), soapy::Error> {
            lock(&self.frequencies).insert(channel, hz);
            Ok(())
        }

        fn set_sample_rate(&self, _channel: usize, _rate: f64) -> Result<(), soapy::Error> {
            Ok(())
        }

        fn set_correction(&self, _channel: usize, _ppm: f64) -> Result<(), soapy::Error> {
            Ok(())
        }

        fn set_gain(&self, channel: usize, stage: &str, value_db: f64) -> Result<(), soapy::Error> {
            lock(&self.gains).insert((channel, stage.to_string()), value_db);
            Ok(())
        }

        fn set_antenna(&self, channel: usize, antenna: &str) -> Result<(), soapy::Error> {
            lock(&self.antennas).insert(channel, antenna.to_string());
            Ok(())
        }

        fn set_bandwidth(&self, _channel: usize, _hz: f64) -> Result<(), soapy::Error> {
            Ok(())
        }
    }

    fn two_channel_capabilities() -> Capabilities {
        let channel = |index: u32| ChannelCapabilities {
            channel: index,
            freq_ranges: vec![sdrmm_wire::Range {
                min: 10e6,
                max: 3.8e9,
                step: None,
            }],
            sample_rates: vec![2.4e6],
            gains: vec![caps::gain_stage(
                "LNA",
                sdrmm_wire::Range {
                    min: 0.0,
                    max: 30.0,
                    step: None,
                },
            )],
            antennas: vec!["RX1".to_string(), "RX2".to_string()],
            ..ChannelCapabilities::default()
        };
        caps::capabilities(DirectionalCapabilities {
            rx: vec![channel(0), channel(1)],
            hardware_info: std::iter::once(("name".to_string(), "LimeSDR-USB".to_string()))
                .collect(),
            ..DirectionalCapabilities::default()
        })
    }

    #[test]
    fn per_channel_gain_round_trips() {
        let capabilities = two_channel_capabilities();
        assert_eq!(capabilities.coherence, sdrmm_wire::Coherence::PhaseCoherent);
        let radio = FakeRadio::default();
        let delta = DeviceSettings {
            gains: vec![gain("LNA", 10.0)],
            streams: vec![StreamSettings {
                stream: 1,
                gains: vec![gain("LNA", 20.0)],
                antenna: Some("RX2".to_string()),
                ..StreamSettings::default()
            }],
            ..DeviceSettings::default()
        };
        caps::validate(&delta, &capabilities).expect("a per-channel gain and antenna");
        apply_rx_settings(&radio, &capabilities, &delta).expect("applied");
        assert_eq!(radio.gain(0, "LNA").expect("read"), 10.0);
        assert_eq!(radio.gain(1, "LNA").expect("read"), 20.0);
        assert_eq!(radio.antenna(0).expect("read"), "RX1");
        assert_eq!(radio.antenna(1).expect("read"), "RX2");

        let published = rx_streams(&radio, &capabilities).expect("published");
        assert_eq!(
            published,
            vec![StreamSettings {
                stream: 1,
                gains: vec![gain("LNA", 20.0)],
                antenna: Some("RX2".to_string()),
                ..StreamSettings::default()
            }]
        );
        let echoed = DeviceSettings {
            gains: read_channel_settings(
                &radio,
                &two_channel_capabilities().directional.unwrap().rx[0],
            )
            .expect("read")
            .gains,
            streams: published,
            ..DeviceSettings::default()
        };
        caps::validate(&echoed, &capabilities).expect("what is published is accepted back");
        let other = FakeRadio::default();
        apply_rx_settings(&other, &capabilities, &echoed).expect("applied again");
        assert_eq!(other.gain(0, "LNA").expect("read"), 10.0);
        assert_eq!(other.gain(1, "LNA").expect("read"), 20.0);
        assert_eq!(other.antenna(1).expect("read"), "RX2");
    }

    #[test]
    fn a_channel_cannot_be_tuned_on_its_own() {
        let capabilities = two_channel_capabilities();
        let delta = DeviceSettings {
            streams: vec![StreamSettings {
                stream: 1,
                center_hz: Some(433.92e6),
                ..StreamSettings::default()
            }],
            ..DeviceSettings::default()
        };
        assert!(matches!(
            caps::validate(&delta, &capabilities),
            Err(DeviceError::Unsupported(message)) if message.contains("center_hz")
        ));
        let radio = FakeRadio::default();
        radio.set_frequency(1, 433.92e6).expect("set");
        assert!(
            rx_streams(&radio, &capabilities)
                .expect("published")
                .iter()
                .all(|stream| stream.center_hz.is_none()),
            "a tuning the radio would refuse is never published"
        );
    }

    #[test]
    fn a_control_the_radio_lacks_reads_as_none_and_a_fault_on_one_it_has_surfaces() {
        let bare = ChannelCapabilities {
            channel: 0,
            ..ChannelCapabilities::default()
        };
        let read = read_channel_settings(&FakeRadio::faulting("antenna"), &bare)
            .expect("a radio that offers no antenna is never asked for one");
        assert_eq!(read.sample_rate, None);
        assert_eq!(read.antenna, None);
        assert_eq!(read.bandwidth, None);
        assert_eq!(read.center_hz, Some(100e6));

        let offered = two_channel_capabilities().directional.unwrap().rx.remove(0);
        for control in ["frequency", "sample_rate", "antenna"] {
            let error =
                read_channel_settings(&FakeRadio::faulting(control), &offered).expect_err(control);
            assert!(matches!(error, DeviceError::Io(_)), "{control}: {error}");
        }
        assert!(
            read_channel_settings(&FakeRadio::faulting("frequency"), &bare).is_err(),
            "every radio has a frequency, so a fault reading it is a fault"
        );
        assert!(read_channel_settings(&FakeRadio::default(), &offered).is_ok());
    }

    fn gain(stage: &str, value_db: f64) -> GainValue {
        GainValue {
            stage: stage.to_string(),
            value_db,
        }
    }

    #[test]
    fn a_driver_that_cannot_claim_the_hardware_reads_as_in_use() {
        for message in [
            "SoapySDR::Device::make() failed: Unable to open RTL-SDR device",
            "usb_claim_interface error -6",
            "Device or resource busy",
            "the device is in use",
        ] {
            assert!(
                matches!(failed(message), DeviceError::InUse(_)),
                "{message} must name the radio as taken, not as a plain I/O fault"
            );
        }
    }

    #[test]
    fn a_node_the_user_may_not_open_is_not_blamed_on_another_program() {
        for message in [
            "LIBUSB_ERROR_ACCESS",
            "libusb_open() failed: Access denied (insufficient permissions)",
            "Permission denied",
        ] {
            assert!(
                matches!(failed(message), DeviceError::PermissionDenied(_)),
                "{message} is a permission fault, not a busy radio"
            );
        }
    }

    #[test]
    fn any_other_fault_stays_an_io_error() {
        for message in ["stream setup failed", "no such antenna", "timeout"] {
            assert!(
                matches!(failed(message), DeviceError::Io(_)),
                "{message} must not be blamed on another program"
            );
        }
        assert!(matches!(
            map_err(error(ErrorCode::NotSupported)),
            DeviceError::Unsupported(_)
        ));
    }

    #[test]
    fn every_channel_has_a_rate_written_before_it_streams() {
        let channel = |index: u32| ChannelCapabilities {
            channel: index,
            sample_rate_ranges: vec![sdrmm_wire::Range {
                min: 100e3,
                max: 61.44e6,
                step: None,
            }],
            ..ChannelCapabilities::default()
        };
        let current = [0.0, 8e6];
        let mut written = Vec::new();
        seed_channel_rates(
            &[channel(0), channel(1)],
            |index| Ok(current[index]),
            |index, rate| {
                written.push((index, rate));
                Ok(())
            },
        )
        .expect("seeded");
        assert_eq!(written, vec![(0, 2_048_000.0), (1, 8e6)]);
    }

    #[test]
    fn a_reported_rate_the_radio_refuses_falls_back_to_the_default() {
        let channel = ChannelCapabilities {
            sample_rates: vec![2.4e6],
            ..ChannelCapabilities::default()
        };
        let mut written = Vec::new();
        seed_channel_rates(
            &[channel],
            |_| Ok(30.72e6),
            |index, rate| {
                written.push((index, rate));
                if rate == 30.72e6 {
                    Err(error(ErrorCode::Other))
                } else {
                    Ok(())
                }
            },
        )
        .expect("seeded");
        assert_eq!(written, vec![(0, 30.72e6), (0, 2.4e6)]);
    }

    #[test]
    fn a_transmit_gain_is_written_to_every_transmit_channel() {
        let gains = vec![("PAD".to_owned(), 30.0), ("IAMP".to_owned(), 6.0)];
        let mut written = Vec::new();
        write_tx_gains(&[0, 1], &gains, |channel, element, db| {
            written.push((channel, element.to_owned(), db));
            Ok(())
        })
        .expect("written");
        assert_eq!(
            written,
            vec![
                (0, "PAD".to_owned(), 30.0),
                (0, "IAMP".to_owned(), 6.0),
                (1, "PAD".to_owned(), 30.0),
                (1, "IAMP".to_owned(), 6.0),
            ]
        );
        match write_tx_gains(&[1], &gains, |_, _, _| Err(error(ErrorCode::NotSupported))) {
            Err(DeviceError::Io(reason)) => {
                assert!(reason.contains("tx channel 1: set PAD"), "{reason}");
            }
            other => panic!("a refused gain must name its channel, got {other:?}"),
        }
    }

    #[test]
    fn transmit_channels_are_tuned_to_where_the_receiver_sits() {
        let mut tuned = Vec::new();
        tune_transmitters(Ok(433.92e6), &[0, 1], |channel, hz| {
            tuned.push((channel, hz));
            Ok(())
        })
        .expect("tuned");
        assert_eq!(tuned, vec![(0, 433.92e6), (1, 433.92e6)]);

        let unread = tune_transmitters(Err(error(ErrorCode::Other)), &[0], |_, _| Ok(()));
        assert!(unread.is_err(), "an unreadable receiver tunes nothing");
        match tune_transmitters(Ok(1e9), &[1], |_, _| Err(error(ErrorCode::NotSupported))) {
            Err(DeviceError::Io(reason)) => assert!(reason.contains("tx channel 1"), "{reason}"),
            other => panic!("a refused tune must name its channel, got {other:?}"),
        }
    }

    #[test]
    fn a_rate_the_radio_refuses_fails_the_open() {
        let channel = ChannelCapabilities {
            sample_rates: vec![2.4e6],
            ..ChannelCapabilities::default()
        };
        let outcome = seed_channel_rates(
            &[channel],
            |_| Err(error(ErrorCode::NotSupported)),
            |_, _| Err(error(ErrorCode::Other)),
        );
        assert!(outcome.is_err());
    }

    #[test]
    fn transmitters_take_the_receivers_rate_when_the_two_are_independent() {
        let tx = std::cell::RefCell::new(vec![1e6, 2e6]);
        let writes = std::cell::Cell::new(0);
        rate_transmitters(
            || Ok(2e6),
            &[0, 1],
            |channel| Ok(tx.borrow()[channel]),
            |channel, rate| {
                writes.set(writes.get() + 1);
                tx.borrow_mut()[channel] = rate;
                Ok(())
            },
        )
        .expect("both follow");
        assert_eq!(*tx.borrow(), [2e6, 2e6]);
        assert_eq!(writes.get(), 1, "a channel already there is left alone");
    }

    #[test]
    fn a_transmitter_that_keeps_another_rate_is_refused() {
        let tx = std::cell::RefCell::new([1e6, 1.5e6]);
        let kept = rate_transmitters(
            || Ok(2e6),
            &[0, 1],
            |channel| Ok(tx.borrow()[channel]),
            |channel, rate| {
                let takes = channel == 0 || rate < 2e6;
                tx.borrow_mut()[channel] = if takes { rate } else { 1.8e6 };
                Ok(())
            },
        );
        assert!(matches!(kept, Err(DeviceError::Unsupported(_))), "{kept:?}");
        assert_eq!(*tx.borrow(), [1e6, 1.5e6], "each has its own rate back");
    }

    #[test]
    fn only_what_a_change_replaced_goes_back() {
        let before = DeviceSettings {
            center_hz: Some(100e6),
            sample_rate: Some(2e6),
            ..DeviceSettings::default()
        };
        let delta = DeviceSettings {
            sample_rate: Some(4e6),
            ..DeviceSettings::default()
        };
        let back = tuned_back(&delta, &before);
        assert_eq!((back.center_hz, back.sample_rate), (None, Some(2e6)));
    }

    #[test]
    fn a_transmitter_that_drags_the_receiver_along_is_refused() {
        let rx = std::cell::Cell::new(2e6);
        let tx = std::cell::Cell::new(1e6);
        let moved = rate_transmitters(
            || Ok(rx.get()),
            &[0],
            |_| Ok(tx.get()),
            |_, rate| {
                tx.set(rate);
                rx.set(4e6);
                Ok(())
            },
        );
        assert!(
            matches!(&moved, Err(DeviceError::Unsupported(message)) if message.contains("receiver")),
            "{moved:?}"
        );
    }

    #[test]
    fn only_a_substituted_sample_rate_counts_as_coerced() {
        assert!(!rate_was_coerced(2_048_000.0, 2_048_000.0));
        assert!(!rate_was_coerced(2_048_000.0, 2_048_000.001));
        assert!(rate_was_coerced(2_048_000.0, 2_286_826.0));
        assert!(rate_was_coerced(2_400_000.0, 2_048_000.0));
        assert!(!rate_was_coerced(0.0, 2_048_000.0));
        assert!(!rate_was_coerced(2_048_000.0, f64::NAN));
    }

    fn found(args: &str) -> probe::Found {
        let args = soapy::Args::from(args);
        probe::Found {
            info: device_info(&args),
            args: args.to_string(),
        }
    }

    #[test]
    fn a_driver_this_build_speaks_to_natively_is_hidden_from_soapy() {
        let driver = SoapyDriver::excluding(["rtlsdr", "hackrf"]);
        assert!(driver.hides(&found("driver=rtlsdr, serial=00000001")));
        assert!(driver.hides(&found("driver=hackrf, serial=675c62dc3b2d4b8b")));
    }

    #[test]
    fn every_other_driver_stays_visible() {
        let driver = SoapyDriver::excluding(["rtlsdr", "hackrf"]);
        for args in [
            "driver=airspy, serial=644064dc2e19a5b",
            "driver=lime, serial=1D3AC4",
            "driver=uhd, serial=31C9245",
            "driver=sdrplay, serial=1809131409",
        ] {
            assert!(!driver.hides(&found(args)), "{args}");
        }
    }

    #[test]
    fn a_driver_that_excludes_nothing_hides_nothing() {
        assert!(!SoapyDriver::new().hides(&found("driver=rtlsdr, serial=00000001")));
    }

    #[test]
    fn a_label_that_merely_names_a_driver_is_not_matched() {
        let driver = SoapyDriver::excluding(["rtlsdr"]);
        assert!(
            !driver.hides(&found("driver=airspy, serial=1, label=not an rtlsdr")),
            "the driver key decides, not a substring of the label"
        );
    }

    #[test]
    fn the_driver_key_is_matched_regardless_of_case() {
        assert!(SoapyDriver::excluding(["rtlsdr"]).hides(&found("driver=RTLSDR, serial=1")));
    }

    #[test]
    fn info_prefers_label_and_serial_key() {
        let args = soapy::Args::from("driver=rtlsdr, serial=00000001, label=Generic RTL2832U");
        let info = device_info(&args);
        assert_eq!(info.driver, DeviceBackend::SOAPY);
        assert_eq!(info.key, "00000001");
        assert_eq!(info.label, "Generic RTL2832U");
    }

    #[test]
    fn a_watchdog_probe_hides_the_drivers_the_enumeration_hides() {
        let driver = SoapyDriver::excluding(["rtlsdr", "airspy"]);
        let args = soapy::Args::from("driver=uhd, serial=123456");
        let identity = ProbeIdentity::from_args(&args, &driver.excluded);
        assert_eq!(identity.hidden, driver.excluded);
        assert!(
            !identity.hidden.is_empty(),
            "a stall on one radio must not enumerate the natively handled ones"
        );
    }

    #[test]
    fn modes_of_one_serial_have_distinct_keys_and_probe_filters() {
        let single =
            soapy::Args::from("driver=example, serial=123456, mode=ST, label=Single Tuner");
        let dual = soapy::Args::from("driver=example, serial=123456, mode=DT, label=Dual Tuner");

        assert_eq!(device_info(&single).key, "123456@ST");
        assert_eq!(device_info(&dual).key, "123456@DT");
        assert_eq!(
            ProbeIdentity::from_args(&dual, &[]).filter,
            "driver=example,serial=123456,mode=DT"
        );
    }

    #[test]
    fn partial_tx_writes_are_returned_to_the_caller() {
        let (mut tx, _, _) = tx(vec![Ok(3)], vec![Err(error(ErrorCode::Timeout))]);
        let samples = vec![Sample::new(0.0, 0.0); 8];
        assert_eq!(
            tx.write(&samples, Duration::from_millis(10), false)
                .unwrap(),
            3
        );
    }

    #[test]
    fn tx_timeout_is_a_short_zero_write() {
        let (mut tx, _, _) = tx(vec![Err(error(ErrorCode::Timeout))], Vec::new());
        let samples = vec![Sample::new(0.0, 0.0); 8];
        assert_eq!(
            tx.write(&samples, Duration::from_millis(1), false).unwrap(),
            0
        );
    }

    #[test]
    fn a_tx_underflow_keeps_the_samples_written_and_is_counted() {
        let (mut tx, _, _) = tx(
            vec![Ok(8), Ok(8)],
            vec![
                Err(error(ErrorCode::Underflow)),
                Err(error(ErrorCode::Underflow)),
            ],
        );
        let samples = vec![Sample::new(0.0, 0.0); 8];
        for _ in 0..2 {
            assert_eq!(
                tx.write(&samples, Duration::from_millis(1), false).unwrap(),
                8
            );
        }
        assert_eq!(TxStream::underflows(&tx), 2);
    }

    #[test]
    fn a_tx_stream_fault_still_ends_the_write() {
        let (mut tx, _, _) = tx(vec![Ok(8)], vec![Err(error(ErrorCode::StreamError))]);
        let samples = vec![Sample::new(0.0, 0.0); 8];
        let failure = tx.write(&samples, Duration::from_millis(1), false);
        assert!(matches!(failure, Err(DeviceError::Io(message)) if message.contains("tx status")));
    }

    #[test]
    fn stopping_deactivates_and_releases_duplex_claim() {
        let (mut tx, deactivated, duplex) = tx(Vec::new(), Vec::new());
        tx.stop().unwrap();
        assert!(deactivated.load(Ordering::SeqCst));
        assert!(!lock(&duplex).is_active(WireDirection::Tx));
        lock(&duplex).claim(WireDirection::Rx).unwrap();
    }

    #[test]
    fn multichannel_tx_never_falls_back_to_channel_zero() {
        let deactivated = Arc::new(AtomicBool::new(false));
        let duplex = Arc::new(Mutex::new(DuplexState::new(Duplex::Full)));
        lock(&duplex).claim(WireDirection::Tx).unwrap();
        let mut tx = SoapyTx::new(
            Box::new(MockTx {
                writes: vec![Ok(2)].into(),
                statuses: VecDeque::new(),
                deactivated,
            }),
            2,
            duplex,
        );
        let samples = vec![Sample::new(0.0, 0.0); 2];
        assert!(matches!(
            tx.write(&samples, Duration::ZERO, false),
            Err(DeviceError::Unsupported(_))
        ));
        assert_eq!(
            tx.write_channels(&[&samples, &samples], Duration::ZERO, false)
                .unwrap(),
            2
        );
    }
}
