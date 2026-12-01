use std::{
    sync::{Arc, Mutex, MutexGuard, mpsc::RecvTimeoutError},
    time::Duration,
};

use convert::samples_to_cs8;
use driver::{
    BurstQueue, DeviceDescriptor, FilterWidth, HackRf, SWEEP_BLOCK_BYTES, SweepBlocks,
    TX_TRANSFER_SIZE,
};
pub use driver::{SweepPlan, SweepRange, SweepStyle};
use sdrmm_device::{
    ByteConverter, Capture, CaptureConfig, CaptureRadio, DeviceDriver, DeviceError, Direction,
    DuplexState, Faults, RxHold, RxSink, Sample, SampleConverter, SdrDevice, SweepSink, TxStream,
    TxTurn, Worker, lock, single_rx_sink,
};
use sdrmm_usb_stream::{NusbBulkOut, RxStream, StreamError};
use sdrmm_wire::{Capabilities, DeviceBackend, DeviceInfo, DeviceSettings};

mod caps;
mod convert;
mod driver;

const DRIVER_ID: DeviceBackend = DeviceBackend::HACKRF;
const SWEEP_READ_TIMEOUT: Duration = Duration::from_millis(100);
const RX_YIELD_TIMEOUT: Duration = Duration::from_secs(2);
const SWEEP_MAX_RANGES: usize = 10;
const NOSERIAL_KEY_PREFIX: &str = "noserial-";

#[expect(clippy::needless_pass_by_value, reason = "used as a map_err fn")]
fn map_err(err: driver::Error) -> DeviceError {
    let text = err.to_string();
    if err.is_disconnected() {
        return DeviceError::Disconnected(text);
    }
    if err.is_permission_denied() {
        return DeviceError::PermissionDenied(text);
    }
    if err.is_busy() {
        return DeviceError::InUse(text);
    }
    match err {
        driver::Error::DeviceNotFound => DeviceError::NotFound(text),
        driver::Error::InvalidConfig { .. } => DeviceError::Unsupported(text),
        _ => DeviceError::Io(text),
    }
}

fn full_serial(serial: u128) -> String {
    format!("{serial:032x}")
}

fn short_serial(serial: u128) -> String {
    format!("{:016x}", serial as u64)
}

fn device_label(descriptor: &DeviceDescriptor) -> String {
    let name = descriptor
        .product_string
        .as_deref()
        .unwrap_or(descriptor.description);
    match descriptor.serial {
        Some(serial) => format!("{name} {}", short_serial(serial)),
        None => name.to_string(),
    }
}

/// A radio with no serial is keyed by its bus/address pair rather than its enumeration index:
/// the pair is stable while the radio stays in the same port, where an index moves as soon as
/// another device is plugged or unplugged and would rebind a stored workspace to a different
/// radio.
fn device_info(descriptor: &DeviceDescriptor) -> DeviceInfo {
    let serial = descriptor.serial.map(full_serial);
    let location = format!("{}/{}", descriptor.bus, descriptor.address);
    DeviceInfo {
        driver: DRIVER_ID,
        key: serial
            .clone()
            .unwrap_or_else(|| format!("{NOSERIAL_KEY_PREFIX}{location}")),
        label: device_label(descriptor),
        serial,
        profile: Some(caps::capabilities().profile()),
    }
}

fn key_serial(key: &str) -> Option<u128> {
    u128::from_str_radix(key, 16).ok()
}

fn key_location(key: &str) -> Option<(String, u8)> {
    let (bus, address) = key.strip_prefix(NOSERIAL_KEY_PREFIX)?.rsplit_once('/')?;
    Some((bus.to_string(), address.parse().ok()?))
}

#[derive(Default)]
pub struct HackRfDriver;

impl HackRfDriver {
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

impl DeviceDriver for HackRfDriver {
    fn id(&self) -> DeviceBackend {
        DRIVER_ID
    }

    fn spec(&self) -> sdrmm_wire::BackendSpec {
        sdrmm_wire::BackendSpec::new(DRIVER_ID, "HackRF", sdrmm_wire::BackendReach::Local)
            .soapy_module("hackrf")
            .usb([
                sdrmm_wire::UsbIdentity::new(0x1d50, Some(0x604b), "HackRF Jawbreaker"),
                sdrmm_wire::UsbIdentity::new(0x1d50, Some(0x6089), "HackRF One"),
                sdrmm_wire::UsbIdentity::new(0x1d50, Some(0xcc15), "rad1o"),
            ])
    }

    fn probe(&self) -> Vec<DeviceInfo> {
        match HackRf::list() {
            Ok(found) => found.iter().map(device_info).collect(),
            Err(e) => {
                tracing::warn!("hackrf enumerate failed: {e}");
                Vec::new()
            }
        }
    }

    fn open(&self, info: &DeviceInfo) -> Result<Box<dyn SdrDevice>, DeviceError> {
        Ok(Box::new(self.open_device(info)?))
    }
}

impl HackRfDriver {
    /// Opening "the first `HackRF`" would be the wrong radio as soon as two are attached, and on
    /// this device that means driving the wrong transmitter.
    pub fn open_device(&self, info: &DeviceInfo) -> Result<HackRfDevice, DeviceError> {
        let device = match (key_serial(&info.key), key_location(&info.key)) {
            (Some(serial), _) => HackRf::open_serial(serial),
            (None, Some((bus, address))) => HackRf::open_at(bus, address),
            (None, None) => {
                return Err(DeviceError::NotFound(format!(
                    "hackrf key {} names neither a serial nor a bus location",
                    info.key
                )));
            }
        }
        .map_err(map_err)?;
        Ok(HackRfDevice::new(device))
    }
}

struct HackRfRadio {
    device: Mutex<HackRf>,
}

impl HackRfRadio {
    fn lock(&self) -> MutexGuard<'_, HackRf> {
        lock(&self.device)
    }
}

impl CaptureRadio for HackRfRadio {
    type Stream = RxStream;

    fn arm(&self) -> Result<RxStream, DeviceError> {
        let mut device = self.lock();
        device
            .set_mode_off()
            .and_then(|()| device.start_rx())
            .map_err(map_err)
    }

    fn disarm(&self) {
        let stopped = self.lock().set_mode_off();
        if let Err(e) = stopped {
            tracing::debug!("hackrf stop failed: {e}");
        }
    }
}

pub struct HackRfDevice {
    radio: Arc<HackRfRadio>,
    capabilities: Capabilities,
    settings: DeviceSettings,
    duplex: Arc<Mutex<DuplexState>>,
    capture: Capture<HackRfRadio>,
    sweeper: Worker,
}

impl HackRfDevice {
    fn new(device: HackRf) -> Self {
        let settings = caps::settings_from_config(device.config());
        let capabilities = caps::capabilities();
        Self {
            radio: Arc::new(HackRfRadio {
                device: Mutex::new(device),
            }),
            duplex: Arc::new(Mutex::new(DuplexState::new(capabilities.duplex))),
            capabilities,
            settings,
            capture: Capture::new(),
            sweeper: Worker::new(),
        }
    }
}

/// The firmware sweeps in whole megahertz, so a band is widened to the megahertz boundaries that
/// contain it rather than silently losing the edges the caller asked for. The firmware also holds
/// ten ranges at most, so the narrowest gaps are swallowed until the list fits: sweeping a little
/// spectrum nobody asked for beats refusing the plan.
fn firmware_ranges(plan: &sdrmm_device::SweepPlan) -> Result<Vec<SweepRange>, DeviceError> {
    plan.check()?;
    let mut ranges: Vec<SweepRange> = Vec::with_capacity(plan.bands.len());
    for band in &plan.bands {
        let start_mhz = (band.start_hz / 1e6).floor().max(1.0);
        let stop_mhz = (band.stop_hz / 1e6).ceil().max(start_mhz + 1.0);
        ranges.push(SweepRange {
            start_hz: (start_mhz as u64) * 1_000_000,
            stop_hz: (stop_mhz as u64) * 1_000_000,
        });
    }
    ranges.sort_by_key(|range| range.start_hz);
    while ranges.len() > SWEEP_MAX_RANGES {
        let seam = (1..ranges.len())
            .min_by_key(|&i| ranges[i].start_hz.saturating_sub(ranges[i - 1].stop_hz))
            .unwrap_or(1);
        let absorbed = ranges.remove(seam);
        ranges[seam - 1].stop_hz = ranges[seam - 1].stop_hz.max(absorbed.stop_hz);
    }
    Ok(ranges)
}

fn write_to_hardware(device: &mut HackRf, applied: &caps::Applied) -> Result<(), DeviceError> {
    if let Some(hz) = applied.frequency_hz {
        device.set_frequency_hz(hz).map_err(map_err)?;
    }
    if let Some(rate) = applied.sample_rate_hz {
        device.set_sample_rate_hz(rate).map_err(map_err)?;
    }
    match applied.filter {
        Some(FilterWidth::Hz(hz)) => device.set_filter_width_hz(hz).map_err(map_err)?,
        Some(FilterWidth::MatchRate) => device.set_filter_to_match_rate().map_err(map_err)?,
        None => {}
    }
    if let Some(db) = applied.lna_gain_db {
        device.set_lna_gain_db(db).map_err(map_err)?;
    }
    if let Some(db) = applied.vga_gain_db {
        device.set_vga_gain_db(db).map_err(map_err)?;
    }
    if let Some(db) = applied.tx_vga_gain_db {
        device.set_tx_vga_gain_db(db).map_err(map_err)?;
    }
    if let Some(enabled) = applied.amp {
        device.set_amp_enable(enabled).map_err(map_err)?;
    }
    if let Some(enabled) = applied.bias_tee {
        device.set_bias_tee(enabled).map_err(map_err)?;
    }
    Ok(())
}

impl SdrDevice for HackRfDevice {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    fn settings(&self) -> &DeviceSettings {
        &self.settings
    }

    fn apply(&mut self, settings: &DeviceSettings) -> Result<(), DeviceError> {
        let applied = caps::validate(settings, &self.capabilities)?;
        let (result, config) = {
            let mut device = self.radio.lock();
            let result = write_to_hardware(&mut device, &applied);
            (result, *device.config())
        };
        self.settings = caps::settings_from_config(&config);
        result
    }

    fn rx_start(&mut self, sinks: Vec<RxSink>) -> Result<(), DeviceError> {
        let sink = single_rx_sink(sinks)?;
        lock(&self.duplex).claim(Direction::Rx)?;
        let started = self.capture.start(
            self.radio.clone(),
            convert::converter(),
            sink,
            CaptureConfig::new("sdrmm-hackrf-rx", DRIVER_ID.as_str())
                .with_sample_rate(self.settings.sample_rate),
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

    fn sweep_start(
        &mut self,
        plan: &sdrmm_device::SweepPlan,
        mut sink: SweepSink,
    ) -> Result<(), DeviceError> {
        let ranges = firmware_ranges(plan)?;
        let rate = u32::try_from(plan.sample_rate_hz.round() as i64).map_err(|_| {
            DeviceError::Unsupported(format!("sweep sample rate {} Hz", plan.sample_rate_hz))
        })?;
        let firmware = SweepPlan::interleaved(ranges, rate & !3);
        let mut sweep = self.start_sweep_at(&firmware, Some(rate))?;
        let faults = Faults::of_sweep(&sink);
        self.sweeper
            .start("sdrmm-hackrf-sweep", faults, move |running| {
                while running.load(std::sync::atomic::Ordering::Acquire) {
                    match sweep.read(SWEEP_READ_TIMEOUT, |capture| {
                        sink.push(capture.tuned_hz as f64, capture.samples);
                    }) {
                        Ok(_) => sink.missed(sweep.take_missed()),
                        Err(e) => {
                            sink.fail(e);
                            return;
                        }
                    }
                }
            })
            .inspect_err(|_| self.sweep_stop())
    }

    fn sweep_stop(&mut self) {
        self.sweeper.stop();
    }

    fn tx_start_channels(&mut self, channels: &[u32]) -> Result<Box<dyn TxStream>, DeviceError> {
        if channels != [0] {
            return Err(DeviceError::Unsupported(format!(
                "this device has 1 tx stream, got channels {channels:?}"
            )));
        }
        let turn = lock(&self.duplex).claim_tx()?;
        let mut stream = HackRfTx {
            radio: self.radio.clone(),
            duplex: self.duplex.clone(),
            queue: None,
            hold: (turn == TxTurn::Alternating).then(|| self.capture.hold_handle()),
            stopped: false,
            bytes: Vec::with_capacity(TX_TRANSFER_SIZE),
        };
        if turn == TxTurn::Free
            && let Err(error) = stream.key()
        {
            stream.stopped = true;
            lock(&self.duplex).release(Direction::Tx);
            return Err(error);
        }
        Ok(Box::new(stream))
    }
}

impl HackRfDevice {
    pub fn sweep_start(&mut self, plan: &SweepPlan) -> Result<HackRfSweep, DeviceError> {
        self.start_sweep_at(plan, None)
    }

    /// Claims the front end before the radio is touched, so a sweep refused by a running
    /// receiver leaves its sample rate alone. A sweep at its own `rate` hands the radio back at
    /// the rate it found when it stops.
    fn start_sweep_at(
        &mut self,
        plan: &SweepPlan,
        rate: Option<u32>,
    ) -> Result<HackRfSweep, DeviceError> {
        lock(&self.duplex).claim(Direction::Rx)?;
        let started = {
            let mut device = self.radio.lock();
            let found_hz = device.config().sample_rate_hz;
            let started = start_sweep_stream(&mut device, plan, rate);
            if started.is_err()
                && rate.is_some()
                && let Err(e) = device.set_sample_rate_hz(found_hz)
            {
                tracing::debug!("hackrf sample rate restore failed: {e}");
            }
            started.map(|stream| (stream, found_hz))
        };
        match started {
            Ok((stream, found_hz)) => Ok(HackRfSweep {
                radio: self.radio.clone(),
                duplex: self.duplex.clone(),
                stream: Some(stream),
                decoder: SweepDecoder::new(u64::from(plan.offset_hz)),
                restore_hz: rate.map(|_| found_hz),
            }),
            Err(e) => {
                lock(&self.duplex).release(Direction::Rx);
                Err(map_err(e))
            }
        }
    }
}

fn start_sweep_stream(
    device: &mut HackRf,
    plan: &SweepPlan,
    rate: Option<u32>,
) -> Result<RxStream, driver::Error> {
    if let Some(rate) = rate {
        device.set_sample_rate_hz(rate)?;
    }
    device.start_rx_sweep(plan)
}

/// A sweep stream that ended reads as an unplugged radio when the bus says so, as on receive.
fn sweep_ended(error: Option<&StreamError>) -> DeviceError {
    match error {
        Some(error) if error.is_disconnected() => {
            DeviceError::Disconnected(format!("sweep stream failed: {error}"))
        }
        Some(error) => DeviceError::Io(format!("sweep stream failed: {error}")),
        None => DeviceError::Io("sweep stream ended".to_string()),
    }
}

#[derive(Debug)]
pub struct SweepCapture<'a> {
    pub stamp_hz: u64,
    pub tuned_hz: u64,
    pub samples: &'a [Sample],
}

struct SweepDecoder {
    converter: ByteConverter,
    offset_hz: u64,
    skipped: u64,
    missed: u64,
}

impl SweepDecoder {
    fn new(offset_hz: u64) -> Self {
        Self {
            converter: convert::sweep_converter(),
            offset_hz,
            skipped: 0,
            missed: 0,
        }
    }

    /// Books the bytes the USB stream dropped before a transfer as the blocks they held.
    fn lost_bytes(&mut self, bytes: u64) {
        self.missed += bytes.div_ceil(SWEEP_BLOCK_BYTES as u64);
    }

    const fn take_missed(&mut self) -> u64 {
        std::mem::replace(&mut self.missed, 0)
    }

    fn decode(&mut self, transfer: &[u8], mut visit: impl FnMut(SweepCapture<'_>)) -> usize {
        let mut delivered = 0;
        let mut blocks = SweepBlocks::new(transfer, self.offset_hz);
        for block in blocks.by_ref() {
            visit(SweepCapture {
                stamp_hz: block.stamp_hz,
                tuned_hz: block.tuned_hz,
                samples: self.converter.convert(block.iq),
            });
            delivered += 1;
        }
        let skipped = blocks.skipped();

        if skipped > 0 {
            self.skipped += skipped as u64;
            self.missed += skipped as u64;
            tracing::warn!(
                skipped,
                total = self.skipped,
                "hackrf sweep transfer carried blocks that were not sweep frames"
            );
        }
        delivered
    }

    const fn skipped_total(&self) -> u64 {
        self.skipped
    }
}

pub struct HackRfSweep {
    radio: Arc<HackRfRadio>,
    duplex: Arc<Mutex<DuplexState>>,
    stream: Option<RxStream>,
    decoder: SweepDecoder,
    restore_hz: Option<u32>,
}

impl HackRfSweep {
    /// Blocks this sweep has seen that were not sweep frames. Non-zero means the firmware or the
    /// transfer framing lost data, which a caller has to surface rather than read as a gap.
    #[must_use]
    pub const fn skipped(&self) -> u64 {
        self.decoder.skipped_total()
    }

    /// Blocks lost since the last call, whether the USB stream dropped them or they were not
    /// sweep frames. In an interleaved sweep one block is one dwell.
    pub const fn take_missed(&mut self) -> u64 {
        self.decoder.take_missed()
    }

    pub fn read(
        &mut self,
        timeout: Duration,
        visit: impl FnMut(SweepCapture<'_>),
    ) -> Result<usize, DeviceError> {
        let Some(stream) = self.stream.as_ref() else {
            return Err(DeviceError::Io("sweep is stopped".to_string()));
        };
        let transfer = match stream.recv_timeout(timeout) {
            Ok(transfer) => transfer,
            Err(RecvTimeoutError::Timeout) => return Ok(0),
            Err(RecvTimeoutError::Disconnected) => return Err(sweep_ended(stream.error())),
        };
        self.decoder
            .lost_bytes(transfer.missing_exact_bytes() + transfer.missing_estimated_bytes());
        Ok(self.decoder.decode(&transfer, visit))
    }

    pub fn stop(&mut self) -> Result<(), DeviceError> {
        let Some(mut stream) = self.stream.take() else {
            return Ok(());
        };
        let stopped = {
            let mut device = self.radio.lock();
            let off = device.set_mode_off();
            let restored = self
                .restore_hz
                .take()
                .map_or(Ok(()), |hz| device.set_sample_rate_hz(hz));
            off.and(restored)
        };
        tracing::info!(stats = ?stream.stop(), "hackrf sweep finished");
        lock(&self.duplex).release(Direction::Rx);
        stopped.map_err(map_err)
    }
}

impl Drop for HackRfSweep {
    fn drop(&mut self) {
        if let Err(e) = self.stop() {
            tracing::debug!("hackrf sweep stop failed: {e}");
        }
    }
}

/// A transmit stream. Beside a running receiver it takes turns: the first write of a burst holds
/// the receiver off the front end and the end of the burst hands it back.
struct HackRfTx {
    radio: Arc<HackRfRadio>,
    duplex: Arc<Mutex<DuplexState>>,
    queue: Option<BurstQueue<NusbBulkOut>>,
    hold: Option<RxHold>,
    stopped: bool,
    bytes: Vec<u8>,
}

impl HackRfTx {
    fn key(&mut self) -> Result<(), DeviceError> {
        if let Some(hold) = &self.hold {
            hold.hold(RX_YIELD_TIMEOUT)?;
        }
        let started = self.radio.lock().start_tx();
        match started {
            Ok(queue) => {
                self.queue = Some(queue);
                Ok(())
            }
            Err(error) => {
                self.yield_to_receiver();
                Err(map_err(error))
            }
        }
    }

    fn yield_to_receiver(&self) {
        if let Some(hold) = &self.hold {
            hold.release();
        }
    }

    fn unkey(&mut self, drain: bool) -> Result<(), DeviceError> {
        let Some(mut queue) = self.queue.take() else {
            return Ok(());
        };
        let drained = if drain {
            queue.flush_and_drain()
        } else {
            Ok(())
        };
        if !drain || drained.is_err() {
            queue.abort();
        }
        tracing::info!(stats = ?queue.stats(), "hackrf transmit finished");
        drop(queue);
        let off = self.radio.lock().set_mode_off();
        self.yield_to_receiver();
        drained.map_err(map_err)?;
        off.map_err(map_err)
    }

    fn close(&mut self, drain: bool) -> Result<(), DeviceError> {
        if self.stopped {
            return Ok(());
        }
        self.stopped = true;
        let unkeyed = self.unkey(drain);
        lock(&self.duplex).release(Direction::Tx);
        unkeyed
    }
}

impl TxStream for HackRfTx {
    fn write_channels(
        &mut self,
        channels: &[&[Sample]],
        timeout: Duration,
        end_burst: bool,
    ) -> Result<usize, DeviceError> {
        let [samples] = channels else {
            return Err(DeviceError::Unsupported(format!(
                "this device has 1 tx stream, got {} channels",
                channels.len()
            )));
        };
        if self.stopped {
            return Err(DeviceError::Io("transmit stream is stopped".to_string()));
        }
        if self.queue.is_none() {
            if samples.is_empty() {
                return Ok(0);
            }
            self.key()?;
        }
        let Some(queue) = self.queue.as_mut() else {
            return Err(DeviceError::Io("transmit stream is stopped".to_string()));
        };
        samples_to_cs8(samples, &mut self.bytes);
        let bytes = std::mem::take(&mut self.bytes);
        let accepted = queue.write(&bytes, timeout, end_burst);
        self.bytes = bytes;
        let accepted = accepted.map(|bytes| bytes / 2).map_err(map_err)?;
        if end_burst && accepted == samples.len() && self.hold.is_some() {
            self.unkey(true)?;
        }
        Ok(accepted)
    }

    fn stop(&mut self) -> Result<(), DeviceError> {
        self.close(true)
    }
}

impl Drop for HackRfTx {
    fn drop(&mut self) {
        if let Err(e) = self.close(false) {
            tracing::debug!("hackrf tx stop failed: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use sdrmm_wire::Duplex;

    use super::*;

    const SERIAL: u128 = 0x0000_0000_0000_0000_675c_62dc_3b2d_4b8b;

    fn sweep_block(stamp_hz: u64, code: u8) -> Vec<u8> {
        let mut bytes = vec![0x7f, 0x7f];
        bytes.extend_from_slice(&stamp_hz.to_le_bytes());
        bytes.resize(16_384, code);
        bytes
    }

    fn descriptor(serial: Option<u128>, product_string: Option<&str>) -> DeviceDescriptor {
        DeviceDescriptor {
            vid: 0x1d50,
            pid: 0x6089,
            description: "HackRF One / HackRF Pro",
            serial,
            product_string: product_string.map(str::to_string),
            usb_api_version: 0x0107,
            bus: "20".to_string(),
            address: 7,
        }
    }

    #[test]
    fn key_is_the_full_usb_serial_so_the_registry_can_merge() {
        let info = device_info(&descriptor(Some(SERIAL), None));
        assert_eq!(info.driver, DeviceBackend::HACKRF);
        assert_eq!(info.key, "0000000000000000675c62dc3b2d4b8b");
        assert_eq!(
            info.serial.as_deref(),
            Some("0000000000000000675c62dc3b2d4b8b")
        );
        assert_eq!(info.id(), "hackrf:0000000000000000675c62dc3b2d4b8b");
        assert_eq!(info.key.len(), 32);
    }

    #[test]
    fn label_shows_the_short_serial_users_recognise() {
        assert_eq!(
            device_label(&descriptor(Some(SERIAL), None)),
            "HackRF One / HackRF Pro 675c62dc3b2d4b8b"
        );
        assert_eq!(
            device_label(&descriptor(Some(SERIAL), Some("HackRF One"))),
            "HackRF One 675c62dc3b2d4b8b"
        );
    }

    #[test]
    fn short_serial_keeps_the_low_64_bits() {
        assert_eq!(short_serial(SERIAL), "675c62dc3b2d4b8b");
        assert_eq!(short_serial(u128::MAX), "ffffffffffffffff");
        assert_eq!(short_serial(0), "0000000000000000");
    }

    #[test]
    fn a_serialless_device_is_keyed_by_where_it_is_plugged_in() {
        let info = device_info(&descriptor(None, Some("rad1o")));
        assert_eq!(info.key, "noserial-20/7");
        assert_eq!(info.serial, None);
        assert_eq!(info.label, "rad1o");
        assert_eq!(key_serial(&info.key), None);
    }

    #[test]
    fn a_serialless_key_round_trips_to_the_bus_location_open_needs() {
        let info = device_info(&descriptor(None, None));
        assert_eq!(key_serial(&info.key), None);
        assert_eq!(key_location(&info.key), Some(("20".to_string(), 7)));
    }

    #[test]
    fn a_key_naming_neither_a_serial_nor_a_location_is_refused() {
        assert_eq!(key_location("noserial-nonsense"), None);
        assert_eq!(key_location("noserial-20/notanumber"), None);
        assert_eq!(key_location("20/7"), None);
    }

    #[test]
    fn keys_round_trip_back_to_the_serial_open_needs() {
        let info = device_info(&descriptor(Some(SERIAL), None));
        assert_eq!(key_serial(&info.key), Some(SERIAL));
        assert_eq!(key_serial("675c62dc3b2d4b8b"), Some(0x675c_62dc_3b2d_4b8b));
        assert_eq!(key_serial("not-a-serial"), None);
    }

    #[test]
    fn error_kinds_map_onto_the_right_device_errors() {
        assert!(matches!(
            map_err(driver::Error::DeviceNotFound),
            DeviceError::NotFound(_)
        ));
        assert!(matches!(
            map_err(driver::Error::InvalidConfig {
                field: "lna_gain_db",
                reason: "must be 0 through 40 dB in 8 dB steps",
            }),
            DeviceError::Unsupported(_)
        ));
        assert!(matches!(
            map_err(driver::Error::ControlTransfer(
                nusb::transfer::TransferError::Disconnected
            )),
            DeviceError::Disconnected(_),
        ));
        assert!(matches!(
            map_err(driver::Error::ControlTransfer(
                nusb::transfer::TransferError::Stall
            )),
            DeviceError::Io(_)
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_radio_that_stopped_answering_the_bus_reads_as_gone() {
        assert!(matches!(
            map_err(driver::Error::ControlTransfer(
                nusb::transfer::TransferError::Unknown(0xe000_02ed)
            )),
            DeviceError::Disconnected(_)
        ));
    }

    #[test]
    fn the_radio_declares_itself_half_duplex() {
        let declared = caps::capabilities().duplex;
        let mut state = DuplexState::new(declared);
        assert_eq!(declared, Duplex::Half);
        assert!(declared.supports(Direction::Rx));
        assert!(declared.supports(Direction::Tx));
        assert!(!declared.simultaneous());
        state.claim(Direction::Rx).expect("receive");
        assert!(matches!(
            state.claim(Direction::Tx),
            Err(DeviceError::DuplexConflict { .. })
        ));
        state.release(Direction::Rx);
        state.claim(Direction::Tx).expect("transmit");
    }

    #[test]
    fn a_band_widens_to_the_whole_megahertz_the_firmware_steps_in() {
        let plan = sdrmm_device::SweepPlan::new(
            vec![sdrmm_device::SweepBand {
                start_hz: 88_500_000.0,
                stop_hz: 107_900_000.0,
            }],
            20_000_000.0,
        );
        assert_eq!(
            firmware_ranges(&plan).expect("a coverable band"),
            vec![SweepRange {
                start_hz: 88_000_000,
                stop_hz: 108_000_000,
            }],
            "narrowing a band would leave the edges unswept"
        );
    }

    #[test]
    fn a_band_thinner_than_a_step_still_gets_a_megahertz_to_sweep() {
        let plan = sdrmm_device::SweepPlan::new(
            vec![sdrmm_device::SweepBand {
                start_hz: 433_050_000.0,
                stop_hz: 433_100_000.0,
            }],
            20_000_000.0,
        );
        let ranges = firmware_ranges(&plan).expect("a narrow band");
        assert_eq!(ranges[0].start_hz, 433_000_000);
        assert!(
            ranges[0].stop_hz > ranges[0].start_hz,
            "an empty range stalls the firmware"
        );
    }

    #[test]
    fn more_bands_than_the_firmware_holds_are_merged_at_the_narrowest_gaps() {
        let bands = (0..14)
            .map(|i| sdrmm_device::SweepBand {
                start_hz: 100e6 + f64::from(i) * 10e6,
                stop_hz: 101e6 + f64::from(i) * 10e6,
            })
            .chain(std::iter::once(sdrmm_device::SweepBand {
                start_hz: 2_400e6,
                stop_hz: 2_401e6,
            }))
            .collect();
        let ranges =
            firmware_ranges(&sdrmm_device::SweepPlan::new(bands, 20_000_000.0)).expect("merged");
        assert_eq!(ranges.len(), SWEEP_MAX_RANGES, "the firmware holds ten");
        assert_eq!(
            ranges[0].start_hz, 100_000_000,
            "the bottom of the plan must still be swept"
        );
        assert_eq!(
            ranges[SWEEP_MAX_RANGES - 1].stop_hz,
            2_401_000_000,
            "the far band must not be the one dropped"
        );
        assert!(
            ranges.windows(2).all(|w| w[0].stop_hz <= w[1].start_hz),
            "merging must not leave overlapping ranges: {ranges:?}"
        );
    }

    #[test]
    fn a_plan_the_generic_check_refuses_never_reaches_the_firmware() {
        let plan = sdrmm_device::SweepPlan::new(Vec::new(), 20_000_000.0);
        assert!(firmware_ranges(&plan).is_err());
    }

    #[test]
    fn a_sweep_transfer_decodes_into_one_capture_per_block() {
        let mut transfer = sweep_block(88_000_000, 0x7f);
        transfer.extend(sweep_block(93_000_000, 0x80));
        let mut decoder = SweepDecoder::new(7_500_000);
        let mut seen = Vec::new();
        let delivered = decoder.decode(&transfer, |capture| {
            seen.push((
                capture.stamp_hz,
                capture.tuned_hz,
                capture.samples.len(),
                capture.samples[0],
            ));
        });
        assert_eq!(delivered, 2);
        assert_eq!(
            seen,
            vec![
                (
                    88_000_000,
                    95_500_000,
                    8_187,
                    Sample::new(127.0 / 128.0, 127.0 / 128.0)
                ),
                (93_000_000, 100_500_000, 8_187, Sample::new(-1.0, -1.0)),
            ]
        );
    }

    #[test]
    fn a_running_sweep_does_not_allocate_per_block() {
        let transfer = sweep_block(88_000_000, 0x00);
        let mut decoder = SweepDecoder::new(0);
        let mut first = None;
        decoder.decode(&transfer, |capture| first = Some(capture.samples.as_ptr()));
        let mut second = None;
        decoder.decode(&transfer, |capture| second = Some(capture.samples.as_ptr()));
        assert_eq!(first, second);
    }

    #[test]
    fn an_unframed_transfer_decodes_to_nothing() {
        let mut decoder = SweepDecoder::new(0);
        let delivered = decoder.decode(&vec![0u8; 16_384], |_| panic!("nothing to decode"));
        assert_eq!(delivered, 0);
    }

    #[test]
    fn a_block_that_is_not_a_sweep_frame_is_reported_missed_once() {
        let mut transfer = sweep_block(88_000_000, 0x7f);
        transfer.extend(vec![0u8; 16_384]);
        transfer.extend(sweep_block(93_000_000, 0x7f));
        let mut decoder = SweepDecoder::new(0);
        assert_eq!(decoder.decode(&transfer, |_| {}), 2);
        assert_eq!(decoder.take_missed(), 1);
        assert_eq!(decoder.take_missed(), 0, "a loss is reported once");
    }

    #[test]
    fn transfers_the_usb_stream_dropped_are_reported_as_their_blocks() {
        let mut decoder = SweepDecoder::new(0);
        decoder.lost_bytes(2 * 16 * 16_384);
        decoder.lost_bytes(0);
        assert_eq!(decoder.take_missed(), 32);
    }

    #[test]
    fn a_sweep_that_lost_its_radio_reads_as_gone() {
        let unplugged = StreamError::Transfers {
            attempts: 3,
            source: nusb::transfer::TransferError::Disconnected,
        };
        let stalled = StreamError::Transfers {
            attempts: 3,
            source: nusb::transfer::TransferError::Stall,
        };
        assert!(matches!(
            sweep_ended(Some(&unplugged)),
            DeviceError::Disconnected(_)
        ));
        assert!(matches!(sweep_ended(Some(&stalled)), DeviceError::Io(_)));
        assert!(matches!(sweep_ended(None), DeviceError::Io(_)));
    }

    #[test]
    fn a_transmit_burst_is_a_boxed_tx_stream() {
        const fn assert_tx_stream<T: TxStream + 'static>() {}
        assert_tx_stream::<HackRfTx>();
    }

    #[test]
    fn device_and_stream_cross_thread_boundaries() {
        const fn assert_send<T: Send>() {}
        assert_send::<HackRf>();
        assert_send::<RxStream>();
        assert_send::<HackRfDevice>();
    }
}
