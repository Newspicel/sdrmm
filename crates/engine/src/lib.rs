pub mod monitor;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use sdrmm_decoder::ChannelError;
use sdrmm_device::{DeviceError, DeviceRegistry, Latency, PlaybackShared, Stop, Supervised};
use sdrmm_device_recording::RecordingDriver;
use sdrmm_device_virtual::VirtualDriver;
pub use sdrmm_device_virtual::synthetic_devices_offered;
use sdrmm_wire::{
    AudioRecordingStatus, AudioRoute, BandMiss, Capabilities, ChannelInfo, ChannelSettings,
    ChannelStatus, DecodedRecord, DeviceBackend, DeviceFault, DeviceInfo, DeviceSet,
    DeviceSetStatus, DeviceSettings, EventOrigin, HeldLane, LaneCenter, NetworkExportSettings,
    NetworkExportStatus, PositionFix, RadioActivity, RadioUse, RecordingStatus, ServerEvent,
    SettingsRefused, StateScope, StateSnapshot, StreamScope, TrunkSystemStatus, VirtualLane,
};
use tokio::sync::broadcast;

mod armed;
pub mod array;
mod array_ops;
pub mod audio;
mod audio_fx;
pub mod audio_recording;
pub mod bench;
mod capture_ops;
mod capture_ring;
mod channel_ops;
mod denoise_models;
mod device_ops;
mod device_plugins;
mod discovery;
mod doppler;
pub mod encoders;
mod ended;
#[cfg(feature = "gpu-fft")]
mod gpu;
mod history;
mod hotplug;
mod hunt;
pub mod image;
pub mod iq;
mod lanes;
mod metrics;
mod network_export;
mod placement;
mod planning;
mod position;
mod publishing;
mod radio_use;
mod reattach;
pub mod recording;
mod refusal;
mod relay;
mod reopen;
pub mod runtime;
pub mod scanner;
mod sinks;
mod spectrum;
mod stereo;
mod streams;
mod supervise;
pub mod symbols;
mod time_machine;
mod transmit;
pub mod trunking;
pub mod video;
mod voices;
pub use array::{ArrayEvent, ArraySpec, LaneRef, ProcessorAction, ProcessorSpec};
pub use audio::{AudioPacket, PcmBlock, PcmPayload};
pub use denoise_models::DenoiseModels;
pub use device_plugins::DevicePlugins;
pub use doppler::Doppler;
pub use ended::{EndedTake, Taken};
pub use image::ImageCapture;
pub use iq::{IQ_BLOCK_SAMPLES, IQ_BLOCKS_PER_SEC, IqBlock};
pub use placement::{Allocation, Lane, Placeable, Placement};
pub(crate) use planning::{dc_block, descriptor_for};
pub use radio_use::SET_TO_RECEIVE;
pub use recording::FinalizedRecording;
pub use runtime::{BackgroundSpectrum, OverlapClaim, SpectrumSnapshot};
pub use stereo::{STEREO, Stereo};
pub use symbols::{SYMBOL_BLOCKS_PER_SEC, SymbolBlock};
pub use transmit::{TransmitBeam, TransmitRequest, TransmitSource};
pub use trunking::TrunkSystem;
pub use video::{VideoPacket, VideoPicture};

use crate::{
    audio_recording::AudioRecordingShared,
    history::TimeMachineState,
    hunt::HuntState,
    network_export::NetworkExportShared,
    recording::RecordingShared,
    runtime::{
        CaptureRuntime, ChannelSinks, Decoded, DecodedSink, DeviceRuntime, DspCommand, LaneShift,
        RawDecoded, RawImage,
    },
    scanner::ScannerState,
    sinks::ChannelBasebandRecording,
    supervise::{Every, Inbox, Received, Service},
};

const VIRTUAL_PRIORITY: u8 = 10;
#[cfg(feature = "soapy")]
const SOAPY_PRIORITY: u8 = 20;
#[cfg(feature = "sdrplay")]
const SDRPLAY_PRIORITY: u8 = 25;
#[cfg(any(
    feature = "cr8",
    feature = "aaronia",
    feature = "tektronix",
    feature = "signalhound",
    feature = "rtlsdr",
    feature = "hackrf",
    feature = "airspy",
    feature = "airspyhf",
    all(
        feature = "funcube",
        any(target_os = "macos", target_os = "linux", target_os = "windows")
    ),
    feature = "espsdr",
    feature = "ad936x"
))]
const NATIVE_PRIORITY: u8 = 25;
#[cfg(feature = "net-client")]
const NET_PRIORITY: u8 = 30;

const EVENT_CHANNEL_CAP: usize = 256;
const ARRAY_EVENT_CAP: usize = 256;
const DECODED_QUEUE_CAP: usize = 4096;
const DECODED_CHANNEL_CAP: usize = 1024;
/// The longest the decoded pump goes without reporting events the queue dropped.
const DECODED_IDLE: Duration = Duration::from_millis(100);
const DISCOVERY: &str = "sdrmm-discovery";
const DEFAULT_CENTER_HZ: f64 = 100_000_000.0;
const DEFAULT_SAMPLE_RATE: f64 = 2_048_000.0;
const TIME_MACHINE_STOP_POLL: Duration = Duration::from_millis(10);
const FX_RECORDING_DRAIN: Duration = Duration::from_secs(2);
const TIME_MACHINE_STOP_POLLS: u32 = 200;

#[must_use]
pub fn channel_types() -> Vec<sdrmm_wire::ChannelDescriptor> {
    sdrmm_decoder::descriptors()
}

/// The priority a device plugin registers at: above every built-in, so a driver the operator
/// installed wins a radio a built-in also sees.
pub const PLUGIN_PRIORITY: u8 = 27;

#[cfg(feature = "net-client")]
const SERVER_PINS: &str = "server-pins";

#[must_use]
pub fn builtin_registry(recordings_dir: Option<PathBuf>) -> DeviceRegistry {
    registry(recordings_dir, 1.0, DevicePlugins::default(), None)
}

#[must_use]
pub fn builtin_registry_accelerated(
    recordings_dir: Option<PathBuf>,
    playback_speed: f64,
) -> DeviceRegistry {
    registry(
        recordings_dir,
        playback_speed,
        DevicePlugins::default(),
        None,
    )
}

/// The built-in drivers plus the device `plugins`. Soapy comes last and hides every module
/// another driver already drives. What they must remember between runs goes in `data_dir`.
#[must_use]
pub fn registry(
    recordings_dir: Option<PathBuf>,
    playback_speed: f64,
    plugins: DevicePlugins,
    data_dir: Option<&Path>,
) -> DeviceRegistry {
    let mut registry = DeviceRegistry::new();
    registry.register(
        VIRTUAL_PRIORITY,
        Box::new(VirtualDriver::for_build().with_signals(sdrmm_decoder::signal_catalog())),
    );
    registry.register(
        VIRTUAL_PRIORITY,
        Box::new(RecordingDriver::accelerated(recordings_dir, playback_speed)),
    );
    #[cfg(feature = "sdrplay")]
    registry.register(
        SDRPLAY_PRIORITY,
        Box::new(sdrmm_device_sdrplay::SdrplayDriver::new()),
    );
    #[cfg(feature = "cr8")]
    registry.register(
        NATIVE_PRIORITY,
        Box::new(sdrmm_device_cr8::Cr8Driver::new()),
    );
    #[cfg(feature = "aaronia")]
    registry.register(
        NATIVE_PRIORITY,
        Box::new(sdrmm_device_aaronia::AaroniaDriver::new()),
    );
    #[cfg(feature = "tektronix")]
    registry.register(
        NATIVE_PRIORITY,
        Box::new(sdrmm_device_tektronix::TektronixDriver::new()),
    );
    #[cfg(feature = "signalhound")]
    registry.register(
        NATIVE_PRIORITY,
        Box::new(sdrmm_device_signalhound::SignalHoundDriver::new()),
    );
    #[cfg(feature = "rtlsdr")]
    registry.register(
        NATIVE_PRIORITY,
        Box::new(sdrmm_device_rtlsdr::RtlSdrDriver::new()),
    );
    #[cfg(feature = "hackrf")]
    registry.register(
        NATIVE_PRIORITY,
        Box::new(sdrmm_device_hackrf::HackRfDriver::new()),
    );
    #[cfg(feature = "airspy")]
    registry.register(
        NATIVE_PRIORITY,
        Box::new(sdrmm_device_airspy::AirspyDriver::new()),
    );
    #[cfg(feature = "airspyhf")]
    registry.register(
        NATIVE_PRIORITY,
        Box::new(sdrmm_device_airspyhf::AirspyHfDriver::new()),
    );
    #[cfg(all(
        feature = "funcube",
        any(target_os = "macos", target_os = "linux", target_os = "windows")
    ))]
    registry.register(
        NATIVE_PRIORITY,
        Box::new(sdrmm_device_funcube::FunCubeDriver::new()),
    );
    #[cfg(feature = "espsdr")]
    registry.register(
        NATIVE_PRIORITY,
        Box::new(sdrmm_device_espsdr::EspSdrDriver::new()),
    );
    #[cfg(feature = "ad936x")]
    registry.register(
        NATIVE_PRIORITY,
        Box::new(sdrmm_device_ad936x::Ad936xDriver::new()),
    );
    #[cfg(not(feature = "net-client"))]
    let _ = data_dir;
    #[cfg(feature = "net-client")]
    {
        let pins = data_dir.map_or_else(sdrmm_device::net::Pins::default, |dir| {
            sdrmm_device::net::Pins::kept_in(dir.join(SERVER_PINS))
        });
        registry.register(
            NET_PRIORITY,
            Box::new(sdrmm_device_rtltcp::RtlTcpDriver::new()),
        );
        registry.register(
            NET_PRIORITY,
            Box::new(sdrmm_device_spyserver::SpyServerDriver::new()),
        );
        registry.register(
            NET_PRIORITY,
            Box::new(sdrmm_device_sdrconnect::SdrConnectDriver::new().with_pins(pins)),
        );
        registry.register(
            NET_PRIORITY,
            Box::new(sdrmm_device_kiwisdr::KiwiSdrDriver::new()),
        );
        registry.register(
            NET_PRIORITY,
            Box::new(sdrmm_device_iqstream::IqStreamDriver::new()),
        );
    }
    let reserved: &[DeviceBackend] = if cfg!(feature = "soapy") {
        &[DeviceBackend::SOAPY]
    } else {
        &[]
    };
    plugins.register(&mut registry, reserved);
    #[cfg(feature = "soapy")]
    {
        let hidden = soapy_handled_natively(&registry);
        registry.register(
            SOAPY_PRIORITY,
            Box::new(sdrmm_device_soapy::SoapyDriver::excluding(hidden)),
        );
    }
    registry
}

/// The `SoapySDR` modules the registered drivers speak to themselves, so Soapy hides the radios
/// they already list.
#[must_use]
pub fn soapy_handled_natively(registry: &DeviceRegistry) -> Vec<String> {
    registry
        .specs()
        .into_iter()
        .filter_map(|spec| spec.soapy_module)
        .collect()
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("monitor: {0}")]
    Monitor(String),
    #[error("device set {0} not found")]
    DeviceSetNotFound(u32),
    #[error("channel {0} not found in device set {1}")]
    ChannelNotFound(u32, u32),
    #[error("stream {stream} is out of range: this device has {streams} rx streams")]
    StreamOutOfRange { stream: u32, streams: u32 },
    #[error("device {0} is already open in device set {1}")]
    DeviceAlreadyOpen(String, u32),
    #[error("device {0} is already being opened")]
    DeviceOpening(String),
    #[error(transparent)]
    Device(#[from] DeviceError),
    #[error(transparent)]
    Channel(#[from] ChannelError),
    #[error(transparent)]
    Encoder(#[from] sdrmm_decoder::encoder::EncoderError),
    #[error("audio pipeline: {0}")]
    Audio(String),
    #[error("recording: {0}")]
    Recording(String),
    #[error("recording: {0}")]
    RecordingIo(String),
    #[error("network export: {0}")]
    NetworkExport(String),
    #[error("transmit: {0}")]
    Transmit(String),
    #[error("the transmitter stayed off the air: {0}")]
    NotRearmed(String),
    #[error("encoder {0} is not running")]
    EncoderNotRunning(String),
    #[error("scan: {0}")]
    Scan(String),
    #[error("{0}")]
    Processor(String),
    #[error("{0}")]
    Array(sdrmm_wire::ArrayFailure),
    #[error("array {0} not found")]
    ArrayNotFound(String),
    #[error("processor {0} not found")]
    ProcessorNotFound(String),
    #[error("Tuned by {array}")]
    Held { array: String },
    #[error("Tuning locked")]
    Locked,
    #[error("Watches another lane")]
    OtherLane,
}

impl From<sdrmm_wire::ArrayFailure> for EngineError {
    fn from(failure: sdrmm_wire::ArrayFailure) -> Self {
        Self::Array(failure)
    }
}

impl EngineError {
    #[must_use]
    pub fn is_not_found(&self) -> bool {
        matches!(
            self,
            Self::DeviceSetNotFound(_)
                | Self::ChannelNotFound(..)
                | Self::ArrayNotFound(_)
                | Self::ProcessorNotFound(_)
                | Self::EncoderNotRunning(_)
        ) || matches!(self, Self::Device(DeviceError::NotFound(_)))
    }

    #[must_use]
    pub fn is_bad_request(&self) -> bool {
        matches!(
            self,
            Self::Device(
                DeviceError::Unsupported(_)
                    | DeviceError::AlreadyStreaming
                    | DeviceError::DuplexConflict { .. },
            ) | Self::Channel(_)
                | Self::Encoder(_)
                | Self::Recording(_)
                | Self::NetworkExport(_)
                | Self::Transmit(_)
                | Self::NotRearmed(_)
                | Self::Scan(_)
                | Self::OtherLane
                | Self::Locked
                | Self::StreamOutOfRange { .. }
        )
    }

    #[must_use]
    pub fn is_conflict(&self) -> bool {
        matches!(
            self,
            Self::DeviceAlreadyOpen(..)
                | Self::DeviceOpening(_)
                | Self::Device(DeviceError::InUse(_))
                | Self::Processor(_)
                | Self::Array(_)
                | Self::Held { .. }
        )
    }
}

struct RebuildEntry {
    id: u32,
    stream: u32,
    settings: ChannelSettings,
    sinks: ChannelSinks,
}

fn sample_rate_of(settings: &DeviceSettings) -> f64 {
    settings.sample_rate.unwrap_or(DEFAULT_SAMPLE_RATE)
}

fn center_of(settings: &DeviceSettings, stream: u32, scope: StreamScope) -> f64 {
    settings
        .for_stream(stream, &scope)
        .center_hz
        .unwrap_or(DEFAULT_CENTER_HZ)
}

fn ids_of(devices: &[DeviceInfo]) -> Vec<String> {
    devices.iter().map(DeviceInfo::id).collect()
}

fn sorted_ids(devices: &[DeviceInfo]) -> Vec<String> {
    let mut ids = ids_of(devices);
    ids.sort();
    ids
}

fn fault_kind(error: &DeviceError) -> DeviceFault {
    match error {
        DeviceError::Disconnected(_) => DeviceFault::Unplugged,
        DeviceError::InUse(_) => DeviceFault::InUse,
        DeviceError::PermissionDenied(_) => DeviceFault::Permissions,
        _ => DeviceFault::Other,
    }
}

fn check_export_request(node: &str, settings: &NetworkExportSettings) -> Result<(), EngineError> {
    if !settings.valid_format() {
        return Err(EngineError::NetworkExport(
            "rtl_tcp requires CU8 samples".to_owned(),
        ));
    }
    if node.is_empty() || node.len() > sdrmm_wire::patch::MAX_NODE_ID_LEN {
        return Err(EngineError::NetworkExport(
            "node id is empty or too long".to_owned(),
        ));
    }
    if settings.address.is_empty() || settings.address.len() > sdrmm_wire::MAX_NETWORK_ADDRESS_LEN {
        return Err(EngineError::NetworkExport(
            "destination address is empty or too long".to_owned(),
        ));
    }
    Ok(())
}

struct ChannelMedia {
    sinks: ChannelSinks,
    audio_tx: broadcast::Sender<AudioPacket>,
    encoder: Option<armed::Writer>,
    position: Option<PositionFix>,
    rejected_seen: u32,
    skipped_seen: u32,
}

impl ChannelMedia {
    fn new(channels: u8, device_rate: f64) -> Result<Self, EngineError> {
        let (pcm_tx, pcm_rx) = broadcast::channel(audio::pcm_channel_cap(device_rate));
        let (audio_tx, _) = broadcast::channel(audio::AUDIO_CHANNEL_CAP);
        let (video_tx, _) = broadcast::channel(video::VIDEO_CHANNEL_CAP);
        let (iq_tx, _) = broadcast::channel(iq::IQ_CHANNEL_CAP);
        let (symbol_tx, _) = broadcast::channel(symbols::SYMBOL_CHANNEL_CAP);
        let encoder = audio::spawn_encoder(channels, pcm_rx, audio_tx.clone())?;
        Ok(Self {
            sinks: ChannelSinks {
                publication: Arc::new(crate::metrics::QueueMetrics::default()),
                pcm_tx,
                pcm_pos: Arc::new(AtomicU64::new(0)),
                video_tx,
                video_pos: Arc::new(AtomicU64::new(0)),
                iq_tx,
                symbol_tx,
                level_db: Arc::new(AtomicU32::new(sdrmm_dsp::LEVEL_FLOOR_DB.to_bits())),
                peak_db: Arc::new(AtomicU32::new(sdrmm_dsp::LEVEL_FLOOR_DB.to_bits())),
                squelch_db: Arc::new(AtomicU32::new(f32::NAN.to_bits())),
                audio_open: Arc::new(AtomicBool::new(false)),
                hushed: Arc::new(AtomicBool::new(false)),
                shift_hz: Arc::new(AtomicU64::new(0.0_f64.to_bits())),
                rejected: Arc::new(AtomicU32::new(0)),
                skipped: Arc::new(AtomicU32::new(0)),
            },
            audio_tx,
            encoder: Some(encoder),
            position: None,
            rejected_seen: 0,
            skipped_seen: 0,
        })
    }

    fn shutdown(mut self) {
        let encoder = self.encoder.take();
        drop(self);
        if let Some(mut encoder) = encoder {
            encoder.finish();
        }
    }
}

struct RecordingState {
    take: recording::Take<RecordingShared>,
    stream: u32,
    node: Option<String>,
    position: Option<recording::RecordingPosition>,
    overruns_at_start: u64,
    samples_seen: u64,
    error_seen: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct AudioTake {
    node: String,
    channel: u32,
}

struct ChannelAudioRecording {
    node: String,
    route: AudioRoute,
    stream: u32,
    channels: u8,
    tap: audio_recording::AudioRecorderTap,
    take: recording::Take<AudioRecordingShared>,
    fx_control: Option<audio_fx::FxController>,
    frames_seen: u64,
    error_seen: bool,
}

impl ChannelAudioRecording {
    fn status(&self) -> AudioRecordingStatus {
        self.take
            .status(self.node.clone(), self.route.fx.clone(), self.channels)
    }

    fn join(self) -> AudioRecordingStatus {
        if let Some(control) = &self.fx_control {
            let _ = control.send(audio_fx::FxControl::Record(None));
        }
        self.finish()
    }

    fn finish(self) -> AudioRecordingStatus {
        let Self {
            node,
            route,
            channels,
            tap,
            mut take,
            fx_control,
            ..
        } = self;
        drop(tap);
        close_audio_writer(&mut take, fx_control.is_some());
        take.status(node, route.fx, channels)
    }
}

fn close_audio_writer(take: &mut recording::Take<AudioRecordingShared>, draining: bool) {
    if draining {
        let deadline = Instant::now() + FX_RECORDING_DRAIN;
        while !take.is_finished() {
            if Instant::now() >= deadline {
                tracing::warn!(
                    "audio FX recording is still draining; its file closes once the FX stream next runs"
                );
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    take.finish();
}

struct NetworkExportState {
    clients_seen: u32,
    node: String,
    stream: u32,
    settings: NetworkExportSettings,
    sample_rate: u64,
    center_hz: i64,
    shared: Arc<NetworkExportShared>,
    refeed: Option<network_export::NetworkRefeed>,
    writer: armed::Writer,
    overruns_at_start: u64,
    samples_seen: u64,
    error_seen: bool,
}

impl NetworkExportState {
    fn status(&self, overruns_now: u64) -> NetworkExportStatus {
        NetworkExportStatus {
            node: self.node.clone(),
            stream: self.stream,
            settings: self.settings.clone(),
            sample_rate: self.sample_rate,
            center_hz: self.center_hz,
            samples: self.shared.samples(),
            bytes: self.shared.bytes(),
            packets: self.shared.packets(),
            clients: self.shared.clients(),
            overruns: overruns_now.saturating_sub(self.overruns_at_start),
            error: self.shared.error(),
        }
    }

    fn join(&mut self) {
        self.refeed = None;
        self.writer.finish();
    }
}

impl RecordingState {
    fn status(&self, overruns_now: u64) -> RecordingStatus {
        self.take.status(
            self.stream,
            self.node.clone(),
            overruns_now.saturating_sub(self.overruns_at_start),
        )
    }

    /// Closes the file and gives the fault it ended in.
    fn join(mut self) -> Option<String> {
        drop(self.position.take());
        self.take.finish();
        self.take.shared.error()
    }
}

struct DeviceSetState {
    info: DeviceInfo,
    capabilities: Capabilities,
    settings: DeviceSettings,
    status: DeviceSetStatus,
    channels: Vec<ChannelInfo>,
    media: HashMap<u32, ChannelMedia>,
    next_channel_id: u32,
    error: Option<String>,
    fault: Option<DeviceFault>,
    refused: Option<SettingsRefused>,
    recording: Option<RecordingState>,
    audio_recordings: HashMap<AudioTake, ChannelAudioRecording>,
    baseband_recordings: HashMap<u32, ChannelBasebandRecording>,
    channel_exports: HashMap<u32, NetworkExportState>,
    network_export: Option<NetworkExportState>,
    transmit: Option<transmit::TransmitState>,
    /// The beam of the transmit array last disarmed here, for what it measured of its chains.
    beam_left: Option<transmit::BeamView>,
    /// Held while a transmitter opens the radio, and while the lanes of one that receives and
    /// sends by turns restart. Never take it under the engine lock.
    front_end: Arc<Mutex<()>>,
    /// What the arrays on this radio have yet to hear of a move by another client.
    arrays_owed: device_ops::Patched,
    pre_roll: Option<TimeMachineState>,
    scanners: HashMap<u32, ScannerState>,
    hunts: HashMap<u32, HuntState>,
    /// The window each sweeping monitor asks its lane to stand on, by monitor.
    sweeps: HashMap<u64, monitor::SweepClaim>,
    rate_patches: u32,
    cmd_txs: Vec<mpsc::Sender<DspCommand>>,
    overruns: Vec<Arc<AtomicU64>>,
    /// How far above its settings each lane hears now, and what clients were last told.
    shifts: Vec<Arc<LaneShift>>,
    heard: Vec<LaneCenter>,
    overruns_retired: u64,
    overruns_seen: u64,
    overruns_polled: Option<Instant>,
    loss: Option<f32>,
    /// When the radio faulted, until it is back.
    down_since: Option<Instant>,
    reopen: hotplug::Reopen,
    stalls: Vec<Arc<AtomicU64>>,
    clip_meters: Vec<Arc<runtime::clip::ClipMeter>>,
    clipping: Vec<u32>,
    agc_gains: Vec<sdrmm_wire::AgcGain>,
    playback: Option<Arc<PlaybackShared>>,
    runtime: Arc<DeviceRuntime>,
    held: BTreeMap<u32, String>,
    locked: BTreeSet<u32>,
    virtual_lanes: BTreeMap<u32, VirtualLaneState>,
    radio_use: RadioUse,
}

struct OverrunMeter {
    retired: u64,
    counters: Vec<Arc<AtomicU64>>,
}

impl OverrunMeter {
    fn total(&self) -> u64 {
        self.retired
            + self
                .counters
                .iter()
                .map(|counter| counter.load(Ordering::Relaxed))
                .sum::<u64>()
    }
}

struct VirtualLaneState {
    node: String,
    port: String,
    center_hz: f64,
    sample_rate: f64,
    cmd_tx: mpsc::Sender<DspCommand>,
    shift: Arc<LaneShift>,
}

/// Where a lane sits while its host is built. The host follows the shift by itself, so only a
/// new rate or dial makes the build stale.
#[derive(Clone, Copy)]
struct LanePlace {
    rate: f64,
    dial_hz: f64,
    center_hz: f64,
}

impl LanePlace {
    fn stands(&self, now: &Self) -> bool {
        self.rate == now.rate && self.dial_hz == now.dial_hz
    }
}

impl VirtualLaneState {
    fn project(&self, stream: u32) -> VirtualLane {
        VirtualLane {
            stream,
            node: self.node.clone(),
            port: self.port.clone(),
            center_hz: self.center_hz,
            sample_rate: self.sample_rate,
        }
    }
}

fn loss_share(lost: u64, span_secs: f64, samples_per_sec: f64) -> Option<f32> {
    let carried = span_secs * samples_per_sec;
    if lost == 0 || carried <= 0.0 {
        return None;
    }
    let share = (lost as f64 / carried).clamp(0.01, 1.0);
    Some(((share * 100.0).round() / 100.0) as f32)
}

impl DeviceSetState {
    fn hardware_capabilities(&self) -> Capabilities {
        self.capabilities.shifted_by(-self.settings.offset())
    }

    fn reaches_channel(&self, channel: &ChannelInfo) -> bool {
        self.hears(channel.stream, &channel.settings)
    }

    pub(crate) fn band_miss(&self, channel: &ChannelInfo) -> Option<BandMiss> {
        (!self.reaches_channel(channel)).then(|| {
            planning::band_miss(
                &self.capabilities,
                self.lane_rate(channel.stream),
                self.follows_decoders(channel.stream),
                &channel.settings,
            )
        })
    }

    fn follows_decoders(&self, stream: u32) -> bool {
        !self.virtual_lanes.contains_key(&stream)
            && !self.held.contains_key(&stream)
            && self
                .settings
                .for_stream(stream, &self.capabilities.per_stream)
                .tunes_itself()
    }

    fn hears(&self, stream: u32, settings: &ChannelSettings) -> bool {
        self.hears_with(&self.settings, stream, settings)
    }

    fn hears_with(&self, tuning: &DeviceSettings, stream: u32, settings: &ChannelSettings) -> bool {
        let (dial_hz, rate) = self.virtual_lanes.get(&stream).map_or_else(
            || {
                (
                    center_of(tuning, stream, self.capabilities.per_stream),
                    sample_rate_of(tuning),
                )
            },
            |lane| (lane.center_hz, lane.sample_rate),
        );
        planning::hears_at(dial_hz + self.lane_shift(stream), rate, settings)
    }

    /// The centre a lane is set to, which a recording that retuned plays away from.
    fn lane_dial(&self, stream: u32) -> f64 {
        self.virtual_lanes.get(&stream).map_or_else(
            || center_of(&self.settings, stream, self.capabilities.per_stream),
            |lane| lane.center_hz,
        )
    }

    fn lane_shift(&self, stream: u32) -> f64 {
        self.shifts
            .get(stream as usize)
            .or_else(|| self.virtual_lanes.get(&stream).map(|lane| &lane.shift))
            .map_or(0.0, |shift| shift.hz())
    }

    fn lane_center(&self, stream: u32) -> f64 {
        self.lane_dial(stream) + self.lane_shift(stream)
    }

    fn lane_place(&self, stream: u32) -> LanePlace {
        LanePlace {
            rate: self.lane_rate(stream),
            dial_hz: self.lane_dial(stream),
            center_hz: self.lane_center(stream),
        }
    }

    fn heard_off_dial(&self) -> Vec<LaneCenter> {
        (0..self.physical_streams())
            .chain(self.virtual_lanes.keys().copied())
            .filter(|stream| self.lane_shift(*stream) != 0.0)
            .map(|stream| LaneCenter {
                stream,
                center_hz: self.lane_center(stream),
            })
            .collect()
    }

    /// Takes in where the lanes hear now. True when that moved since the last call.
    fn follow_shifts(&mut self) -> bool {
        let heard = self.heard_off_dial();
        if heard == self.heard {
            return false;
        }
        self.heard = heard;
        self.recentre_outputs();
        true
    }

    fn recentre_outputs(&mut self) {
        if let Some(stream) = self.network_export.as_ref().map(|export| export.stream) {
            let center_hz = self.lane_center(stream).round() as i64;
            if let Some(export) = &mut self.network_export {
                export.center_hz = center_hz;
            }
        }
        if let Some(stream) = self.pre_roll.as_ref().map(|history| history.stream) {
            let center_hz = self.lane_center(stream).round() as i64;
            if let Some(history) = &mut self.pre_roll {
                history.center_hz = center_hz;
            }
        }
    }

    fn lane_rate(&self, stream: u32) -> f64 {
        self.virtual_lanes
            .get(&stream)
            .map_or_else(|| sample_rate_of(&self.settings), |lane| lane.sample_rate)
    }

    fn holder(&self) -> Option<&str> {
        self.held.values().next().map(String::as_str)
    }

    fn project(&self, id: u32) -> DeviceSet {
        let overruns = self.overruns_total();
        DeviceSet {
            id,
            device: self.info.identity(),
            capabilities: self.capabilities.clone(),
            settings: self.settings.clone(),
            status: self.status,
            channels: self
                .channels
                .iter()
                .map(|channel| ChannelInfo {
                    band: sdrmm_decoder::channel_band(&channel.settings.params).ok(),
                    out_of_band: self.band_miss(channel),
                    rejected: self.rejected(channel.id),
                    skipped: self.skipped(channel.id),
                    audio_recordings: self.audio_recording_statuses(channel.id),
                    baseband_recording: self
                        .baseband_recordings
                        .get(&channel.id)
                        .map(|recording| recording.status(overruns)),
                    network_export: self
                        .channel_exports
                        .get(&channel.id)
                        .map(|export| export.status(overruns)),
                    ..channel.clone()
                })
                .collect(),
            overruns: self.overruns_live(),
            loss: self.loss,
            clipping: self.clipping.clone(),
            error: self.error.clone(),
            fault: self.fault,
            refused: self.refused.clone(),
            recording: self.recording.as_ref().map(|r| r.status(overruns)),
            network_export: self
                .network_export
                .as_ref()
                .map(|export| export.status(overruns)),
            transmit: self.transmit.as_ref().map(transmit::TransmitState::status),
            pre_roll: self
                .pre_roll
                .as_ref()
                .map(|history| history.status(overruns)),
            scanners: self.scanner_statuses(),
            hunts: self.hunt_statuses(),
            playback: self.playback.as_deref().map(PlaybackShared::status),
            agc_gains: self.agc_gains.clone(),
            virtual_lanes: self
                .virtual_lanes
                .iter()
                .map(|(stream, lane)| lane.project(*stream))
                .collect(),
            heard: self.heard_off_dial(),
            held: self
                .held
                .iter()
                .map(|(stream, array)| HeldLane {
                    stream: *stream,
                    array: array.clone(),
                })
                .collect(),
            radio_use: self.radio_use,
            uses: RadioUse::offered(self.capabilities.duplex),
            activity: self.activity(),
        }
    }

    fn activity(&self) -> RadioActivity {
        let on_air = self
            .transmit
            .as_ref()
            .is_some_and(|transmit| transmit.status().phase == sdrmm_wire::TransmitPhase::OnAir);
        RadioActivity::of(
            self.radio_use,
            self.capabilities.duplex,
            self.status == DeviceSetStatus::Running,
            on_air,
        )
    }

    fn scanner_statuses(&self) -> Vec<sdrmm_wire::ScannerStatus> {
        let mut statuses: Vec<sdrmm_wire::ScannerStatus> =
            self.scanners.values().map(ScannerState::status).collect();
        statuses.sort_by_key(|status| status.settings.channel);
        statuses
    }

    fn hunt_statuses(&self) -> Vec<sdrmm_wire::HuntStatus> {
        let mut statuses: Vec<sdrmm_wire::HuntStatus> =
            self.hunts.values().map(HuntState::status).collect();
        statuses.sort_by_key(|status| status.settings.channel);
        statuses
    }

    fn physical_streams(&self) -> u32 {
        self.cmd_txs.len() as u32
    }

    fn has_stream(&self, stream: u32) -> bool {
        stream < self.physical_streams() || self.virtual_lanes.contains_key(&stream)
    }

    fn out_of_range(&self, stream: u32) -> EngineError {
        EngineError::StreamOutOfRange {
            stream,
            streams: self.physical_streams(),
        }
    }

    fn check_stream(&self, stream: u32) -> Result<(), EngineError> {
        if self.has_stream(stream) {
            Ok(())
        } else {
            Err(self.out_of_range(stream))
        }
    }

    fn check_room(&self, stream: u32) -> Result<(), EngineError> {
        let hosted = self
            .channels
            .iter()
            .filter(|channel| channel.stream == stream)
            .count();
        if hosted < crate::runtime::MAX_LANE_CHANNELS {
            Ok(())
        } else {
            Err(ChannelError::Refused("Radio is full of channels").into())
        }
    }

    fn check_physical(&self, stream: u32) -> Result<(), EngineError> {
        if stream < self.physical_streams() {
            Ok(())
        } else {
            Err(self.out_of_range(stream))
        }
    }

    fn dsp_sender(&self, stream: u32) -> Result<&mpsc::Sender<DspCommand>, EngineError> {
        self.cmd_txs
            .get(stream as usize)
            .or_else(|| self.virtual_lanes.get(&stream).map(|lane| &lane.cmd_tx))
            .ok_or_else(|| self.out_of_range(stream))
    }

    fn loss_since_poll(&mut self, lost: u64, now: Instant) -> Option<f32> {
        let polled = self.overruns_polled.replace(now)?;
        loss_share(
            lost,
            now.duration_since(polled).as_secs_f64(),
            sample_rate_of(&self.settings) * f64::from(self.capabilities.rx_streams.max(1)),
        )
    }

    fn rejected(&self, channel: u32) -> u32 {
        self.media
            .get(&channel)
            .map_or(0, |media| media.sinks.rejected.load(Ordering::Relaxed))
    }

    fn skipped(&self, channel: u32) -> u32 {
        self.media
            .get(&channel)
            .map_or(0, |media| media.sinks.skipped.load(Ordering::Relaxed))
    }

    fn counters_moved(&mut self) -> bool {
        self.media.values_mut().fold(false, |moved, media| {
            let rejected = media.sinks.rejected.load(Ordering::Relaxed);
            let skipped = media.sinks.skipped.load(Ordering::Relaxed);
            let changed = rejected != media.rejected_seen || skipped != media.skipped_seen;
            media.rejected_seen = rejected;
            media.skipped_seen = skipped;
            moved || changed
        })
    }

    /// Overruns of the running capture. A restarted runtime counts from zero again.
    fn overruns_live(&self) -> u64 {
        self.overruns
            .iter()
            .map(|counter| counter.load(Ordering::Relaxed))
            .sum()
    }

    /// Every overrun since the set opened, the baseline of sinks that outlive a runtime restart.
    /// What replaced runtimes counted is carried in `overruns_retired`, so it never steps back.
    fn overruns_total(&self) -> u64 {
        self.overruns_retired + self.overruns_live()
    }

    /// Reads `overruns_total` later, outside the engine lock.
    fn overrun_meter(&self) -> OverrunMeter {
        OverrunMeter {
            retired: self.overruns_retired,
            counters: self.overruns.clone(),
        }
    }

    fn adopt_overruns(&mut self, counters: Vec<Arc<AtomicU64>>) {
        self.overruns_retired = self.overruns_total();
        self.overruns = counters;
        self.overruns_seen = 0;
    }

    fn runs_agc(&self) -> bool {
        let on = |settings: &DeviceSettings| settings.agc.as_ref().is_some_and(|agc| agc.on);
        on(&self.settings)
            || (0..self.capabilities.rx_streams).any(|stream| {
                on(&self
                    .settings
                    .for_stream(stream, &self.capabilities.per_stream))
            })
    }

    fn take_clipping(&self) -> Vec<u32> {
        self.clip_meters
            .iter()
            .enumerate()
            .filter(|(_, meter)| meter.take_clipping())
            .map(|(lane, _)| lane as u32)
            .collect()
    }

    fn take_worst_stall_ms(&self) -> u64 {
        self.stalls
            .iter()
            .map(|counter| counter.swap(0, Ordering::Relaxed))
            .max()
            .unwrap_or(0)
            / 1_000
    }

    fn send_dsp(&self, stream: u32, cmd: DspCommand) {
        match self.dsp_sender(stream) {
            Ok(cmd_tx) => {
                if cmd_tx.send(cmd).is_err() && self.status != DeviceSetStatus::Error {
                    tracing::error!(
                        stream,
                        "dsp command queue closed while its device set is still listed"
                    );
                }
            }
            Err(error) => tracing::error!(stream, %error, "dsp command for a missing stream"),
        }
    }

    fn audio_recording_statuses(&self, ch: u32) -> Vec<AudioRecordingStatus> {
        let mut statuses: Vec<AudioRecordingStatus> = self
            .audio_recordings
            .iter()
            .filter(|(take, _)| take.channel == ch)
            .map(|(_, recording)| recording.status())
            .collect();
        statuses.sort_by(|a, b| a.node.cmp(&b.node));
        statuses
    }

    fn take_audio_recordings(&mut self, ch: u32) -> Vec<ChannelAudioRecording> {
        let takes: Vec<AudioTake> = self
            .audio_recordings
            .keys()
            .filter(|take| take.channel == ch)
            .cloned()
            .collect();
        takes
            .iter()
            .filter_map(|take| self.audio_recordings.remove(take))
            .collect()
    }

    fn route_taps(&self, channel: u32, fx: Option<&str>) -> Vec<audio_recording::AudioRecorderTap> {
        self.audio_recordings
            .values()
            .filter(|recording| {
                recording.route.channel_addr().map(|(_, ch)| ch) == Some(channel)
                    && recording.route.fx.as_deref() == fx
            })
            .map(|recording| recording.tap.clone())
            .collect()
    }

    fn send_taps(
        &self,
        route: &AudioRoute,
        stream: u32,
        fx_control: Option<&audio_fx::FxController>,
        taps: Option<audio_recording::AudioTaps>,
    ) -> bool {
        if let Some(control) = fx_control {
            return control.send(audio_fx::FxControl::Record(taps)).is_ok();
        }
        let Some((_, id)) = route.channel_addr() else {
            return false;
        };
        self.send_dsp(stream, DspCommand::SetChannelRecordings { id, taps });
        true
    }

    fn rearm_audio_recording(&self, ch: u32, stream: u32) {
        let taps = audio_recording::AudioTaps::of(self.route_taps(ch, None));
        if taps.is_some() {
            self.send_dsp(stream, DspCommand::SetChannelRecordings { id: ch, taps });
        }
    }
}

enum FaultGate {
    Pending(Option<DeviceError>),
    Armed,
}

struct RatePatchGuard<'a> {
    engine: &'a Engine,
    ds: u32,
}

impl Drop for RatePatchGuard<'_> {
    fn drop(&mut self) {
        let mut inner = self.engine.lock();
        if let Some(state) = inner.device_sets.get_mut(&self.ds) {
            state.rate_patches = state.rate_patches.saturating_sub(1);
        }
    }
}

#[derive(Default)]
struct Inner {
    device_sets: BTreeMap<u32, DeviceSetState>,
    opening: HashSet<String>,
    creating: HashSet<u32>,
    pending_faults: HashMap<u32, DeviceError>,
    next_ds_id: u32,
    revision: u64,
    arrays: BTreeMap<String, array_ops::ArrayState>,
    processor_index: BTreeMap<String, String>,
    steer_boxes: BTreeMap<String, Arc<array::SteerMailbox>>,
    /// The satellite uplink each transmitter node follows, kept for one armed later.
    uplinks: HashMap<String, sdrmm_wire::UplinkSteer>,
    armings: transmit::Armings,
}

pub struct Engine {
    registry: DeviceRegistry,
    inner: Mutex<Inner>,
    audio_fx: Mutex<audio_fx::AudioFxHub>,
    voices: Mutex<voices::VoiceHub>,
    encoders: Mutex<encoders::EncoderHub>,
    ended: ended::EndedTakes,
    denoise_models: Arc<DenoiseModels>,
    event_tx: broadcast::Sender<ServerEvent>,
    fault_tx: mpsc::Sender<(u32, DeviceError)>,
    decoded_tx: mpsc::SyncSender<RawDecoded>,
    image_queue_tx: mpsc::SyncSender<RawImage>,
    decoded_dropped: Arc<AtomicU64>,
    decoded_tx_out: broadcast::Sender<DecodedRecord>,
    image_tx: broadcast::Sender<ImageCapture>,
    trunk_tx: mpsc::SyncSender<trunking::TrunkInput>,
    trunk_dropped: Arc<AtomicU64>,
    trunk_nodes: Mutex<HashSet<String>>,
    trunk_status: Arc<Mutex<Vec<TrunkSystemStatus>>>,
    /// The channels whose audio a trunk hushed, because another of its channels carries the same
    /// call. Read on the path of every decoded record, so it is swapped rather than locked.
    trunk_repeating: Arc<arc_swap::ArcSwap<HashSet<(u32, u32)>>>,
    /// The newest status each decoder showed on its face, for a client that greets late.
    face_statuses: Mutex<HashMap<String, ChannelStatus>>,
    discovery: Mutex<discovery::Discovery>,
    recordings_dir: Option<PathBuf>,
    array_edits: Mutex<()>,
    array_tx: broadcast::Sender<ArrayEvent>,
    /// Last, so the channels the services drain are gone before they are joined.
    services: supervise::Services,
}

impl Engine {
    #[must_use]
    pub fn new(recordings_dir: Option<PathBuf>) -> Arc<Self> {
        let registry = builtin_registry(recordings_dir.clone());
        Self::with_registry(registry, recordings_dir)
    }

    #[must_use]
    pub fn with_registry(registry: DeviceRegistry, recordings_dir: Option<PathBuf>) -> Arc<Self> {
        let (event_tx, _) = broadcast::channel(EVENT_CHANNEL_CAP);
        let (fault_tx, fault_rx) = mpsc::channel();
        let (decoded_tx, decoded_rx) = mpsc::sync_channel(DECODED_QUEUE_CAP);
        let (image_queue_tx, image_queue_rx) = mpsc::sync_channel(image::IMAGE_QUEUE_CAP);
        let (decoded_tx_out, _) = broadcast::channel(DECODED_CHANNEL_CAP);
        let (image_tx, _) = broadcast::channel(image::IMAGE_CHANNEL_CAP);
        let (trunk_tx, trunk_rx) = mpsc::sync_channel(trunking::INPUT_DEPTH);
        let trunk_dropped = Arc::new(AtomicU64::new(0));
        let trunk_status = Arc::new(Mutex::new(Vec::new()));
        let trunk_repeating = Arc::new(arc_swap::ArcSwap::default());
        let denoise_models = Arc::new(DenoiseModels::default());
        let engine = Arc::new(Self {
            registry,
            inner: Mutex::new(Inner::default()),
            audio_fx: Mutex::new(audio_fx::AudioFxHub::new(Arc::clone(&denoise_models))),
            voices: Mutex::new(voices::VoiceHub::default()),
            encoders: Mutex::new(encoders::EncoderHub::default()),
            ended: ended::EndedTakes::default(),
            denoise_models,
            event_tx,
            fault_tx,
            decoded_tx,
            image_queue_tx,
            decoded_dropped: Arc::new(AtomicU64::new(0)),
            decoded_tx_out,
            image_tx,
            trunk_tx,
            trunk_dropped: trunk_dropped.clone(),
            trunk_nodes: Mutex::new(HashSet::new()),
            trunk_status: trunk_status.clone(),
            trunk_repeating,
            face_statuses: Mutex::new(HashMap::new()),
            discovery: Mutex::new(discovery::Discovery::default()),
            recordings_dir,
            array_edits: Mutex::new(()),
            array_tx: broadcast::channel(ARRAY_EVENT_CAP).0,
            services: supervise::Services::default(),
        });
        let started = [
            engine.spawn_service(
                "sdrmm-fault",
                Inbox(fault_rx, |engine: &Arc<Self>, (ds, err)| {
                    engine.mark_device_fault(ds, err);
                }),
            ),
            engine.spawn_service("sdrmm-decoded", DecodedPump::new(decoded_rx)),
            engine.spawn_service(
                "sdrmm-images",
                Inbox(image_queue_rx, |engine: &Arc<Self>, raw| {
                    engine.publish_image(raw);
                }),
            ),
            engine.spawn_service(
                "sdrmm-trunk",
                trunking::follower(&engine, trunk_rx, trunk_status, trunk_dropped),
            ),
        ];
        for error in started.into_iter().filter_map(Result::err) {
            tracing::error!(%error, "an engine service did not start");
        }
        engine
    }

    pub fn configure_trunking(&self, systems: Vec<trunking::TrunkSystem>) {
        *self.trunk_nodes() = systems.iter().map(|system| system.node.clone()).collect();
        if self
            .trunk_tx
            .send(trunking::TrunkInput::Configure(systems))
            .is_err()
        {
            tracing::error!("the trunk follower is gone: trunked systems will not be followed");
        }
    }

    fn route_raw(&self, raw: RawDecoded) {
        let event = match raw.out {
            Decoded::Event(event) => event,
            Decoded::Status(status) => {
                if let Some(node) = raw.node.as_deref() {
                    self.tell_face((raw.device_set, raw.channel), node, status);
                }
                return;
            }
        };
        let trunked = self.trunked(raw.node.as_deref());
        let record = DecodedRecord {
            origin: raw.node.map(|node| EventOrigin {
                node: node.to_string(),
                transmission: 0,
            }),
            sinks: Vec::new(),
            view: None,
            callsign: None,
            device_set: raw.device_set,
            channel: raw.channel,
            at: format!("{:.9}", jiff::Timestamp::now()),
            freq_hz: raw.freq_hz,
            event,
        };
        if trunked
            && let Err(mpsc::TrySendError::Full(_)) = self
                .trunk_tx
                .try_send(trunking::TrunkInput::Record(Box::new(record.clone())))
        {
            self.trunk_dropped.fetch_add(1, Ordering::Relaxed);
        }
        let _ = self.decoded_tx_out.send(record);
    }

    /// Shows `status` on the face of `node` while the channel that sent it is still open for
    /// that node. A status still queued when its channel went would bring its face back.
    fn tell_face(&self, (ds, ch): (u32, u32), node: &str, status: ChannelStatus) {
        {
            let inner = self.lock();
            let open = inner.device_sets.get(&ds).is_some_and(|set| {
                set.channels
                    .iter()
                    .any(|channel| channel.id == ch && channel.node.as_deref() == Some(node))
            });
            if !open {
                return;
            }
            self.face_statuses().insert(node.to_owned(), status.clone());
        }
        self.emit(ServerEvent::ChannelStatus {
            node: node.to_owned(),
            status: Box::new(status),
        });
    }

    /// Drops the faces of decoders that went, so a client that greets late never sees them.
    fn forget_faces<'a>(&self, nodes: impl IntoIterator<Item = &'a str>) {
        let mut faces = self.face_statuses();
        for node in nodes {
            faces.remove(node);
        }
    }

    /// The newest face status of each decoder, as the events that carried them.
    #[must_use]
    pub fn channel_statuses(&self) -> Vec<ServerEvent> {
        self.face_statuses()
            .iter()
            .map(|(node, status)| ServerEvent::ChannelStatus {
                node: node.clone(),
                status: Box::new(status.clone()),
            })
            .collect()
    }

    fn face_statuses(&self) -> MutexGuard<'_, HashMap<String, ChannelStatus>> {
        self.face_statuses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn trunked(&self, node: Option<&str>) -> bool {
        node.is_some_and(|node| self.trunk_nodes().contains(node))
    }

    fn trunk_nodes(&self) -> MutexGuard<'_, HashSet<String>> {
        self.trunk_nodes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn publish_image(&self, raw: RawImage) {
        let _ = self.image_tx.send(ImageCapture {
            device_set: raw.device_set,
            channel: raw.channel,
            at: format!("{:.9}", jiff::Timestamp::now()),
            freq_hz: raw.freq_hz,
            source: raw.image.source,
            mode: raw.image.mode,
            complete: raw.image.complete,
            lines: raw.image.lines,
            picture: Arc::new(raw.image.picture),
        });
    }

    /// Tells clients how many decoded events were dropped since `seen` and returns the new count.
    fn report_decoded_lost(&self, seen: u64) -> u64 {
        let lost = self.decoded_dropped.load(Ordering::Relaxed);
        if lost > seen {
            let count = lost - seen;
            tracing::warn!(count, "decoded events dropped: the decoder log is behind");
            self.emit(ServerEvent::DecodedLost { count });
        }
        lost.max(seen)
    }

    #[must_use]
    pub fn subscribe_decoded(&self) -> broadcast::Receiver<DecodedRecord> {
        self.decoded_tx_out.subscribe()
    }

    pub fn publish_decoded(&self, record: DecodedRecord) {
        let _ = self.decoded_tx_out.send(record);
    }

    #[must_use]
    pub fn subscribe_images(&self) -> broadcast::Receiver<ImageCapture> {
        self.image_tx.subscribe()
    }

    #[must_use]
    pub fn decoded_dropped(&self) -> u64 {
        self.decoded_dropped.load(Ordering::Relaxed)
    }

    fn decoded_sink(&self, ds: u32, channel: u32, node: Option<&str>) -> DecodedSink {
        DecodedSink::new(
            self.decoded_tx.clone(),
            self.image_queue_tx.clone(),
            self.decoded_dropped.clone(),
            node.map(Arc::from),
            (ds, channel),
        )
    }

    #[must_use]
    pub fn recordings_dir(&self) -> Option<&Path> {
        self.recordings_dir.as_deref()
    }

    #[must_use]
    pub fn denoise_models(&self) -> &Arc<DenoiseModels> {
        &self.denoise_models
    }

    /// Stands a radio down without a fault, so `reconnect` opens it where its sender moved it.
    pub(crate) fn stand_down_moved(&self, ds: u32) {
        self.stand_down(ds, None, reattach::Handover::default());
    }

    fn mark_device_fault(&self, ds: u32, err: DeviceError) {
        self.fault_holding(ds, err, reattach::Handover::default());
    }

    /// Faults the set and stops its runtime and its own transmitter. Its sinks, scans and hunts
    /// and the transmitters it feeds stay and wait for the radio: the IQ sinks and feeds on the
    /// ones of `handover` or ones queued here, the channel sinks for their channel's next host.
    pub(crate) fn fault_holding(&self, ds: u32, err: DeviceError, handover: reattach::Handover) {
        self.stand_down(ds, Some(err), handover);
    }

    /// Stops a set's runtime the way a fault does, so it can be opened again. Without `fault`,
    /// as when a sender moved its stream, the set reports no error while it is down.
    fn stand_down(&self, ds: u32, fault: Option<DeviceError>, handover: reattach::Handover) {
        let mut inner = self.lock();
        if let Some(state) = inner.device_sets.get_mut(&ds) {
            state.status = DeviceSetStatus::Error;
            state.error = fault.as_ref().map(ToString::to_string);
            state.fault = fault.as_ref().map(fault_kind);
            state.down_since.get_or_insert_with(Instant::now);
            let refused = matches!(fault, Some(DeviceError::Refused(_)));
            state.reopen.faulted(refused, Instant::now());
            state.watchers_wait();
            let transmit = state.transmit.take();
            let runtime = state.runtime.clone();
            inner.park(ds, handover);
            inner.revision += 1;
            drop(inner);
            self.arrays_lanes_lost(ds);
            if let Some(transmit) = transmit {
                transmit.halt();
            }
            lock_runtime(&runtime).stop();
            self.emit(ServerEvent::StateChanged {
                scope: StateScope::DeviceSet(ds),
            });
        } else if let Some(err) = fault {
            if inner.creating.contains(&ds) {
                inner.pending_faults.insert(ds, err);
            } else {
                drop(inner);
                tracing::warn!(ds, error = %err, "fault for removed device set");
            }
        }
    }

    pub fn start_hotplug_prober(self: &Arc<Self>, interval: Duration) -> std::io::Result<()> {
        self.spawn_service("sdrmm-hotplug", hotplug::Prober::new(interval))
            .and_then(|()| self.start_reopener())
            .map_err(std::io::Error::other)
    }

    /// Runs apart from the prober, so a network radio that is slow to answer holds up nothing.
    fn start_reopener(self: &Arc<Self>) -> Result<(), EngineError> {
        self.spawn_service(
            "sdrmm-reopen",
            Every(hotplug::REOPEN_POLL, |engine: &Arc<Self>| {
                engine.reopen_tick(Instant::now());
            }),
        )
    }

    pub fn start_level_meter(self: &Arc<Self>, interval: Duration) -> std::io::Result<()> {
        self.spawn_service(
            "sdrmm-levels",
            Every(interval, |engine: &Arc<Self>| engine.level_tick()),
        )
        .map_err(std::io::Error::other)
    }

    pub fn level_tick(&self) {
        for ds in self.device_sets_running() {
            let levels = self.channel_levels(ds);
            let lanes = self.lane_levels(ds);
            if !levels.is_empty() || !lanes.is_empty() {
                self.emit(ServerEvent::ChannelLevels {
                    device_set: ds,
                    levels,
                    lanes,
                });
            }
        }
    }

    pub fn hotplug_tick_for_test(
        &self,
        known: &mut Option<Vec<String>>,
        missing_once: &mut HashSet<u32>,
    ) -> bool {
        self.hotplug_tick(
            known,
            missing_once,
            &mut hotplug::ProbeGate::default(),
            false,
        )
    }

    #[must_use]
    pub fn subscribe_events(&self) -> broadcast::Receiver<ServerEvent> {
        self.event_tx.subscribe()
    }

    pub fn emit_scope(&self, scope: StateScope) {
        self.emit(ServerEvent::StateChanged { scope });
    }

    #[must_use]
    pub fn adopt_device(&self, device_id: &str) -> Option<DeviceInfo> {
        self.registry.resolve(device_id)
    }

    /// Every radio adopted by address, by device id: the ones [`Self::forget_device`] drops.
    #[must_use]
    pub fn adopted_devices(&self) -> Vec<String> {
        self.registry.adopted()
    }

    /// Drops a radio adopted by address from the device list. An open radio stays.
    pub fn forget_device(&self, device_id: &str) -> Result<(), EngineError> {
        if let Some(set) = self
            .snapshot()
            .device_sets
            .iter()
            .find(|set| set.device.id() == device_id)
        {
            return Err(EngineError::DeviceAlreadyOpen(device_id.to_owned(), set.id));
        }
        if !self.registry.forget(device_id) {
            return Err(DeviceError::NotFound(device_id.to_owned()).into());
        }
        self.lock_discovery().expire();
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::Devices,
        });
        Ok(())
    }

    #[must_use]
    pub fn probe_devices(self: &Arc<Self>) -> Vec<DeviceInfo> {
        let attached = self.registry.probe_all();
        self.search_the_network();
        let mut discovery = self.lock_discovery();
        discovery.note(attached.clone());
        discovery.merge(attached)
    }

    #[must_use]
    pub fn attached_devices(&self) -> Vec<DeviceInfo> {
        self.lock_discovery().seen()
    }

    fn lock_discovery(&self) -> std::sync::MutexGuard<'_, discovery::Discovery> {
        self.discovery
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn search_the_network(self: &Arc<Self>) {
        if !self.lock_discovery().claim(Instant::now()) {
            return;
        }
        let (searching, failed) = (Arc::downgrade(self), Arc::downgrade(self));
        let spawned = Supervised::spawn(
            DISCOVERY,
            Latency::Ordinary,
            move |fault| {
                if let Some(engine) = failed.upgrade() {
                    engine.lock_discovery().searched(Vec::new(), Instant::now());
                }
                supervise::report(DISCOVERY, None, fault);
            },
            move |_| {
                if let Some(engine) = searching.upgrade() {
                    engine.search_once();
                }
            },
        );
        match spawned {
            Ok(search) => search.detach(),
            Err(error) => {
                tracing::warn!("cannot search for network radios: {error}");
                self.lock_discovery().searched(Vec::new(), Instant::now());
            }
        }
    }

    fn search_once(&self) {
        let attached_before = sorted_ids(&self.registry.probe_all());
        let found = self.registry.probe_all_deep();
        let attached = sorted_ids(&self.registry.probe_all());
        let extras = discovery::extras_beyond(found, &attached_before, &attached);
        let extras_changed = self.lock_discovery().searched(extras, Instant::now());
        if extras_changed || attached != attached_before {
            self.emit(ServerEvent::StateChanged {
                scope: StateScope::Devices,
            });
        }
    }

    #[must_use]
    pub fn registry(&self) -> &DeviceRegistry {
        &self.registry
    }

    #[must_use]
    pub fn snapshot(&self) -> StateSnapshot {
        let trunk_systems = self.trunk_systems();
        let arrays = self.array_statuses();
        let inner = self.lock();
        StateSnapshot {
            device_sets: inner
                .device_sets
                .iter()
                .map(|(id, s)| s.project(*id))
                .collect(),
            trunk_systems,
            arrays,
            node_streams: self
                .voices()
                .node_streams()
                .into_iter()
                .chain(self.encoders().node_streams())
                .collect(),
            revision: inner.revision,
        }
    }

    #[must_use]
    pub fn playback(&self, ds: u32) -> Option<sdrmm_wire::PlaybackStatus> {
        self.lock()
            .device_sets
            .get(&ds)?
            .playback
            .as_deref()
            .map(PlaybackShared::status)
    }

    #[must_use]
    pub fn hears(&self, ds: u32, stream: u32, settings: &ChannelSettings) -> bool {
        self.lock()
            .device_sets
            .get(&ds)
            .is_some_and(|state| state.hears(stream, settings))
    }

    #[must_use]
    pub fn trunk_systems(&self) -> Vec<TrunkSystemStatus> {
        self.trunk_status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The channels a trunk is hearing a call on that another of its channels already carries.
    /// Their audio is silent and their call belongs to the channel that opened it.
    #[must_use]
    pub fn repeating_channels(&self) -> Arc<HashSet<(u32, u32)>> {
        self.trunk_repeating.load_full()
    }

    fn note_repeating(&self, device_set: u32, channel: u32, repeating: bool) {
        self.trunk_repeating.rcu(|held| {
            let mut next = HashSet::clone(held);
            if repeating {
                next.insert((device_set, channel));
            } else {
                next.remove(&(device_set, channel));
            }
            next
        });
    }

    pub fn emit_event(&self, event: ServerEvent) {
        self.emit(event);
    }

    fn emit(&self, event: ServerEvent) {
        let _ = self.event_tx.send(event);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// The patch nodes `channels` were opened for.
fn nodes_of<'a>(
    channels: impl IntoIterator<Item = &'a ChannelInfo>,
) -> impl Iterator<Item = &'a str> {
    channels
        .into_iter()
        .filter_map(|channel| channel.node.as_deref())
}

fn lock_runtime(runtime: &DeviceRuntime) -> std::sync::MutexGuard<'_, CaptureRuntime> {
    runtime.lock()
}

impl Engine {
    /// Stops all the removed set `ds` ran and keeps how each of its takes and exports ended.
    /// True if it closed a recording.
    fn teardown_set(&self, ds: u32, mut removed: DeviceSetState) -> bool {
        for (_, scanner) in removed.scanners.drain() {
            scanner.stop_and_join();
        }
        for (_, hunt) in removed.hunts.drain() {
            hunt.stop_and_join();
        }
        if let Some(transmit) = removed.transmit.take() {
            transmit.halt();
        }
        let overruns = removed.overruns_total();
        lock_runtime(&removed.runtime).stop();
        let mut finalized = false;
        if let Some(recording) = removed.recording.take() {
            let recorder = recording.node.clone();
            self.ended(Taken::Iq { recorder }, recording.join());
            finalized = true;
        }
        for (_, recording) in removed.audio_recordings.drain() {
            self.end_audio(recording);
        }
        for (channel, recording) in removed.baseband_recordings.drain() {
            let taken = Taken::ChannelBaseband {
                device_set: ds,
                channel,
            };
            self.ended(taken, recording.finish(overruns).error);
            finalized = true;
        }
        for (_, export) in removed.channel_exports.drain() {
            self.end_export(export);
        }
        if let Some(export) = removed.network_export.take() {
            self.end_export(export);
        }
        if let Some(mut history) = removed.pre_roll.take() {
            let captured = history.capture.is_some();
            history.finish();
            if captured {
                let recorder = Some(history.node.clone());
                self.ended(Taken::Iq { recorder }, history.handle.shared().error());
                finalized = true;
            }
        }
        for (_, handle) in removed.media.drain() {
            handle.shutdown();
        }
        finalized
    }
}

/// Routes every decoded event to its listeners, and reports the ones the queue dropped.
struct DecodedPump {
    rx: mpsc::Receiver<RawDecoded>,
    lost_seen: u64,
}

impl DecodedPump {
    const fn new(rx: mpsc::Receiver<RawDecoded>) -> Self {
        Self { rx, lost_seen: 0 }
    }
}

impl Service for DecodedPump {
    type Wake = Option<RawDecoded>;

    fn wait(&mut self, stop: &Stop) -> Option<Option<RawDecoded>> {
        match supervise::receive(stop, &self.rx, Some(Instant::now() + DECODED_IDLE)) {
            Received::Item(raw) => Some(Some(raw)),
            Received::Idle => Some(None),
            Received::Closed => None,
        }
    }

    fn tick(&mut self, engine: &Arc<Engine>, raw: Option<RawDecoded>) {
        self.lost_seen = engine.report_decoded_lost(self.lost_seen);
        if let Some(raw) = raw {
            engine.route_raw(raw);
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
/// Every test in this binary runs against the built-in decoders and processors, installed once
/// before main.
#[ctor::ctor(unsafe)]
fn install_for_tests() {
    sdrmm_channels::builtin::install();
    sdrmm_array::builtin::install();
}
