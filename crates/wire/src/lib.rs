pub mod monitor;
pub use atlas::{
    AtlasAction, AtlasEmitters, AtlasMode, AtlasNode, AtlasPanorama, AtlasParams, AtlasPhase,
    AtlasStatus, Change, Emitter, EmitterChange, EmitterState, MAX_EMITTERS, MAX_PANORAMA_POINTS,
    PanoramaQuery,
};
pub use monitor::{
    BandSweep, EventOrigin, MAX_BAND_BINS, MAX_SWEEP_POINTS, SWEEP_DWELL_MS,
    SWEEP_SIGNAL_MARGIN_DB, SpectrumMonitorNode, SpectrumMonitorStatus, SweepHow, Transmission,
    TransmissionState, sweep_step_hz,
};
pub mod about;
pub mod account;
pub mod aim;
pub mod array;
pub mod atlas;
pub mod audio;
pub mod audio_file;
pub mod bandplan;
mod base64;
pub mod callsign;
pub use callsign::Callsign;
pub mod channel;
pub mod clock;
pub mod control;
pub mod cps;
pub mod decode;
pub mod device;
pub mod diagnostics;
pub mod doctor;
pub mod encoder;
pub mod event_output;
pub mod filter;
pub mod form;
pub mod frame;
pub mod fusion;
pub mod geo;
mod pipeline;
pub use pipeline::{LinkHealth, PipelineQueue, PipelineStage, QueueHealth, ThreadFault};
pub mod hunt;
pub mod labels;
pub mod lessons;
pub mod limits;
pub mod message;
pub mod mission;
pub mod network;
pub mod node_action;
pub mod note;
mod open_name;
pub mod patch;
pub mod phone;
pub mod plugin;
pub mod position;
pub mod preroll;
pub mod presence;
pub mod present;
pub mod processor;
pub mod propagation;
pub mod radar;
pub mod rest;
pub mod rotator;
pub mod satellite;
pub mod scan;
pub mod schedule;
pub mod sink;
pub mod sky;
pub mod sky_map;
pub mod sky_scan;
pub mod spectrometer;
pub mod speech;
pub mod star_tracker;
pub mod state;
pub mod stream_out;
pub mod survey;
pub mod tools;
pub mod transmit;
pub mod transmit_array;
pub mod trunk;
pub use trunk::{
    AUTO_TRUNK_PROTOCOL, DEFAULT_TRUNK_HANG_S, MAX_TRUNK_HANG_S, MAX_TRUNK_RADIOS,
    MAX_TRUNK_TALKGROUPS, RadioName, TalkgroupName, TrunkCallSettings, TrunkKind, TrunkScheme,
    TrunkSite, TrunkSpec, TrunkTalkgroups,
};
pub mod units;
pub mod voice_chat;
pub mod workspace;
pub mod workspace_state;
pub mod ws;

pub use about::{API_PROTOCOL, AboutResponse, Attribution, ComponentSource, LicenseTextResponse};
pub use account::{
    Account, AccountKind, AccountService, AccountsResponse, MAX_ACCOUNT_LEN,
    MAX_DISCORD_NICKNAME_LEN, MAX_MATRIX_USER_LEN, MAX_MQTT_USERNAME_LEN, MAX_SECRET_LEN,
    MAX_URL_LEN, MatrixLogin, MatrixSignInPrompt, MatrixSignInState, Secret,
};
pub use aim::{AimNode, AimParams, AimStatus, MAX_AIM_ENTITY_LEN};
pub use array::{
    ArrayCal, ArrayCalRecord, ArrayCalSource, ArrayElement, ArrayFailure, ArrayGain, ArrayGeometry,
    ArrayLaneStatus, ArrayNode, ArrayOrientation, ArrayRecordingRequest, ArrayRecordingStarted,
    ArrayRecordingStatus, ArrayStatus, ArrayTune, ArrayTuneRequest, ArrayTuningMode, CalPhase,
    CalSourceKind, GeometryError, HeldLane, LaneKey, LaneSolution, ProcessorGate, ProcessorStatus,
    SyncState, VirtualLane, Winding, WorkspaceArray,
};
pub use audio::{
    AudioAgcMode, AudioFilterSettings, AudioFrom, AudioProcessing, AudioRoute,
    ClickRemovalSettings, CompressorSettings, DENOISE_MODELS_PREFIX, DENOISE_MODELS_URL,
    DenoiseMode, DenoiseModel, DenoiseModelStatus, DenoiseModelsResponse, DenoiseSettings,
    MAX_AUDIO_NOTCHES, MAX_AUDIO_TONE_HZ, MAX_BLANKER_THRESHOLD, MAX_CLICK_THRESHOLD,
    MAX_NOTCH_WIDTH_HZ, MAX_PEAK_GAIN_DB, MIN_AUDIO_TONE_HZ, MIN_BLANKER_THRESHOLD,
    MIN_CLICK_THRESHOLD, MIN_NOTCH_WIDTH_HZ, MIN_PEAK_GAIN_DB, ModelArtifact, ModelState,
    NoiseBlankerSettings, NotchSettings, PeakSettings, ServerOutputsResponse,
};
pub use audio_file::{AUDIO_FILE_SUFFIX, AudioFileNode, AudioFileStatus, audio_file_valid};
pub use bandplan::{
    BandAllocation, BandBlock, BandChannel, BandLane, BandLayerInfo, BandLayerKind, BandPlan,
    BandProvision, BandRegion, BandRegionMatch, BandRegionsResponse, BandService, ItuRegion,
    LocateQuery,
};
pub use channel::{
    BandMiss, CallGate, ChannelBand, ChannelDescriptor, ChannelHealth, ChannelInfo, ChannelParams,
    ChannelSettings, ChannelStatus, ClickProfile, Condition, Control, DEFAULT_FREQUENCY_HZ,
    DEFAULT_IF_NOTCH_WIDTH_HZ, DecoderFamily, DecoderSettings, FilterSpec, IfFilter, IfNotch,
    LanePick, MAX_IF_EDGE_HZ, MAX_IF_NOTCH_WIDTH_HZ, MAX_IF_NOTCHES, MAX_SQUELCH_AUTO_MARGIN_DB,
    MIN_IF_NOTCH_WIDTH_HZ, MIN_IF_PASSBAND_HZ, MIN_SQUELCH_AUTO_MARGIN_DB, NumberSpec, ParamChoice,
    ParamOption, PresetOption, RETIRED_CHANNEL_TYPES, SettingChoice, SettingField, Squelch,
    Verification, check_form, retired_channel_type,
};
pub use control::{
    ControlAck, ControlCommand, ControlVerb, DopplerSteer, SkyTrack, SweepJob, SweepStatus,
    UplinkSteer,
};
pub use cps::{
    ALL_CALL_NUMBER, Admit, Bandwidth, CODEPLUG_VERSION, ChannelKind, ChannelMode, Codeplug,
    CodeplugCounts, CodeplugMeta, Contact, ContactKind, ConversionIssue, ConversionReport,
    CpsCodeplugDetail, CpsCodeplugInfo, CpsCodeplugRequest, CpsConvertRequest, CpsConvertResponse,
    CpsDevice, CpsDeviceRequest, CpsGroup, CpsGroupRadio, CpsGroupRadioRequest, CpsGroupRequest,
    CpsGroupWriteRequest, CpsIdentifyRequest, CpsJob, CpsJobKind, CpsJobState, CpsJobsResponse,
    CpsLibraryResponse, CpsMergeRequest, CpsPort, CpsPortsResponse, CpsReadRequest, CpsUser,
    CpsUserRequest, CpsWriteRequest, DmrChannel, EncryptionKey, FmChannel, FrequencyRange,
    GeneralSettings, GroupList, GroupRadioState, IssueScope, IssueSeverity, KeyKind,
    MAX_CPS_NAME_LEN, MAX_CPS_NOTE_LEN, MAX_DMR_ID, MergeMode, MergePart, PortMatch, Power,
    RadioFeatures, RadioId, RadioIdent, RadioLimits, RadioModelDescriptor, RadioModelsResponse,
    ScanList, ScanRevert, ScanTarget, TimeSlot, Tone, UsbMatch,
};
pub use decode::{
    AIRTIME_REPORT_MS, AMATEUR_VU, ANY_MODULATION, AirtimeSpan, BroadcastData, Capability,
    ChirpSweep, CodeStyle, DecodedRecord, DecoderEvent, DvChannelDefinition, DvFrame, DvFrameKind,
    DvSlotActivity, EventCatalog, EventContract, EventKind, EventKindEntry, FeedEncoder, FeedEntry,
    FeedSpec, FrameSync, HzRange, IdentFeatures, IdentReport, IdentSignal, KindCodec, KindSet,
    KindSpec, KindView, LAND_MOBILE, Lifetime, MAX_AIRTIME_MARGIN_DB, MAX_NAVAID_REPORT_MS,
    MAX_VOICE_KEY_DIGITS, MAX_VOICE_KEYS, MIN_AIRTIME_MARGIN_DB, MIN_NAVAID_REPORT_MS, Modulation,
    NO_CHANNEL, PagerPayload, ProtocolMatch, RadioContact, Sideband, SignalMeasure,
    SignalSignature, SignalTrial, SiteNaming, SortKey, Symbol, SyncPulse, ToneSquelchStatus,
    Vendor, VoiceKey, airtime_form, catalog, check_airtime_margin, default_navaid_report_ms,
    default_pager_bandwidth_hz, install_catalog, modulation_label, platform_kinds,
};
pub use device::{
    Agc, AgcGain, AgcReach, AgcSetting, ArgumentInfo, ArgumentOption, ArgumentType, BackendReach,
    BackendSpec, BandwidthSetting, Capabilities, ChannelCapabilities, ClockBank, Coherence,
    DcArtifact, DeviceBackend, DeviceInfo, DeviceProfile, DeviceSettings, Direction,
    DirectionalCapabilities, Duplex, ExtraSetting, ExtraValue, GENERATOR_PREFIX, GainKind,
    GainStage, GainUnit, GainValue, MAX_RECORDING_STEM_LEN, NoiseSource, RadioActivity, RadioUse,
    Range, Readout, ReadoutValue, StreamScope, StreamSettings, Tuning, UsbIdentity,
    any_range_holds, recording_stem_valid,
};
pub use diagnostics::{
    DiagnosticsReport, LogLevel, LogLine, MAX_LOG_LINES, MAX_LOG_MESSAGE_LEN, PartFault,
};
pub use doctor::{CheckStatus, DoctorCheck, DoctorReport};
pub use encoder::{EmissionMask, EncoderDescriptor, EncoderInput, EncoderTypesResponse, MaskPoint};
pub use event_output::{
    DEFAULT_POSTGRES_TABLE, EventOutputNode, EventOutputTarget, MAX_EVENT_FILE_LEN,
    MAX_INFLUX_NAME_LEN, MAX_MATRIX_ROOM_ID_LEN, MAX_MQTT_TOPIC_LEN, MAX_SQL_IDENTIFIER_LEN,
    WebhookFormat, event_file_name, valid_event_file, valid_sql_identifier,
};
pub use filter::{
    EventFilterNode, FilterMode, MAX_FILTER_DURATION_MS, MAX_FILTER_IDS, MAX_FILTER_KINDS,
    MAX_FILTER_TEXT_LEN,
};
pub use frame::{
    AudioFrame, FrameError, FrameHeader, FrameKind, FusionGridFrame, FusionGridOwned, HEADER_LEN,
    IQ_FULL_SCALE, IqFrame, PROTOCOL_VERSION, RangeDopplerFrame, RangeDopplerOwned,
    SPECTRUM_SIGNAL_MARGIN_DB, SpatialSpectrumFrame, SpatialSpectrumOwned, SpectrumFrame,
    SurfaceFrame, SymbolFrame, SymbolPlane, VIDEO_GRAY, VIDEO_RGB, VideoFrame, VisibilityFrame,
    VisibilityOwned, peek_header, typescript_frames,
};
pub use fusion::{
    BearingFix, BearingSource, DfBearing, DfEstimate, DfFusionState, DfFusionView, DfOtherPeak,
    DfStation, FixMethod, FusionDecay, NavGuide, NavMode, NavTarget, NavTargetKind,
    TriangulationParams,
};
pub use geo::LatLon;
pub use hunt::{HuntAction, HuntSettings, HuntStatus, HuntSweep, HuntSweepParams, SweepState};
pub use lessons::{LessonCheck, LessonInfo, LessonStep, LessonView, LessonsResponse};
pub use mission::{
    ChannelTarget, DfMission, HuntMission, Mission, MissionAction, MissionActionResponse,
    MissionBody, MissionControl, MissionProblem, MissionWorkspace, MissionsResponse, PositionLink,
    RadarMission, SurveyMission, SwitchWorkspaceRequest, TriangulationMission,
};
pub use network::{
    MAX_NETWORK_ADDRESS_LEN, NetworkExportAction, NetworkExportNode, NetworkExportSettings,
    NetworkExportStatus, NetworkSampleFormat, NetworkTransport,
};
pub use node_action::{NetworkRadioRequest, NodeActed, NodeAction};
pub use note::{MAX_NOTE_LEN, NoteNode};
pub use patch::PROBE_PORT;
pub use patch::{
    ARRAY_LANE_PORT, ARRAY_PORT, AUDIO_PORT, Accept, ArrayOffer, AudioOrigin, AudioRecorderNode,
    BASEBAND_PORT, BEARING_PORT, BasebandOrigin, CONTROL_PORT, ChannelAddr, ChannelNode,
    DEFAULT_SIGNAL_MAP_BANDWIDTH_HZ, DEFAULT_SIGNAL_MAP_OFFSET_HZ, DEFAULT_TRUNK_PROBES,
    DecoderLogNode, DeviceNode, DeviceRef, EVENTS_PORT, Face, FaceSize, FamilyEntry, Feed, Held,
    Hue, HuntNode, IQ_PORT, IqOrigin, Keeps, LaneWire, MAX_AUDIO_DEVICE_LEN,
    MAX_CHANNELS_PER_RADIO, MAX_EDGES, MAX_MONITORS_PER_RADIO, MAX_NODES,
    MAX_SIGNAL_MAP_BANDWIDTH_HZ, MAX_SIGNAL_MAP_OFFSET_HZ, MAX_STREAMS, MAX_TRUNK_BAND_SPACING_HZ,
    MAX_TRUNK_CHANNEL_MAP, MAX_TRUNK_PROBES, MAX_TRUNK_SEARCH_CANDIDATES, MAX_TRUNK_SEARCH_RANGES,
    MIN_TRUNK_BAND_SPACING_HZ, MIN_TRUNK_SEARCH_STEP_HZ, Multi, NodeBody, NodeCategory, NodeKind,
    NodeProblem, NodeTypeInfo, POINTING_PORT, POSITION_PORT, PatchCatalog, PatchEdge, PatchError,
    PatchGraph, PatchNode, Payload, Picks, PortDirection, PortRef, PortRepeat, PortSpec, PortType,
    PortTypeInfo, Position, ProblemSource, RACK_COLS, RACK_ROWS, REFUSALS, RackCell, RackLayout,
    RackSlot, Reach, RecorderNode, Refusal, RefusedEdge, ResolveCtx, ResolvedEdge, ResolvedNode,
    ResolvedPatch, ResolvedPort, ResolvedState, Role, Runs, STEER_PORT, ScannerNode, SignalMapNode,
    Size, SpeakerNode, SpeakerOutput, TRANSMIT_PORT, Tap, TriangulationNode, TrunkBand,
    TrunkChannelEntry, TrunkDiscovery, TrunkNode, TrunkSearchRange, UnboundReason, VIDEO_PORT,
    channel_ports, generator_key, port_index, port_lane, port_stream, stream_port,
};
#[cfg(feature = "pin")]
pub use phone::PinError;
pub use phone::{
    CreateOfferRequest, MdnsState, OfferState, PairRequest, PairResponse, PairUri, PairUriError,
    PairingOffer, PairingOfferStatus, Phone, PhoneAccess, PhoneAccessStatus, PhoneEndpoint,
    PhoneListenerState, PhonePlatform, PhoneSelf, PhoneToken, PhonesResponse, RenamePhoneRequest,
};
pub use position::{
    Attitude, DEFAULT_GPSD_ADDRESS, DEFAULT_NMEA_BAUD, DEFAULT_NMEA_UPDATE_INTERVAL_MS, GpsNode,
    HeadingSource, MAX_HEADING_ACCURACY_DEG, MAX_NMEA_BAUD, MAX_NMEA_UPDATE_INTERVAL_MS,
    MAX_POSITION_ENDPOINT_LEN, MAX_YAW_RATE_DPS, MIN_NMEA_BAUD, MIN_NMEA_UPDATE_INTERVAL_MS,
    PositionFix, PositionSource, SerialDeviceInfo, SerialDevicesResponse, normalize_heading,
};
pub use preroll::{
    DEFAULT_PRE_ROLL_S, IQ_SAMPLE_BYTES, MAX_PRE_ROLL_BYTES, MAX_PRE_ROLL_S, MIN_PRE_ROLL_S,
    PreRollStatus, pre_roll_capacity_samples, pre_roll_valid,
};
pub use presence::{
    AUTHOR_HEADER, DraggedNode, MAX_AUTHOR_LEN, MAX_PEER_NAME_LEN, MAX_POINTER_NODES,
    POINTER_BURST, POINTER_RATE_HZ, Peer, Pointer, author_hue, peer_name, valid_author,
};
pub use processor::{
    ArrayNeeds, ProcessorNode, ProcessorParams, ProcessorPort, ProcessorReading, ProcessorType,
    ReadoutSpec,
    df::{DfAlgorithm, DfPeak, DfReading},
    install_processor_types, processor_type, processor_types,
    view::{
        ActionSpec, BearingView, Cell, EllipseView, Flag, Headline, LaneWeight, Layer, Mark,
        MarkShape, Needle, NeedleWeight, PatternView, ProcessorAction, ProcessorFacets,
        ProcessorView, SurfaceView, TableRow, TableView, ViewSpec,
    },
};
pub use propagation::{
    DEFAULT_PROPAGATION_HALF_LIFE_MIN, DEFAULT_REFLECTION_HEIGHT_KM, IONOSONDE_MAX_STATIONS,
    IONOSONDE_SOURCE, IONOSONDE_URL, IonosondeReport, IonosondeStation,
    MAX_PROPAGATION_HALF_LIFE_MIN, MAX_REFLECTION_HEIGHT_KM, MIN_PROPAGATION_HALF_LIFE_MIN,
    MIN_REFLECTION_HEIGHT_KM, PropagationNode,
};
pub use radar::{
    AoaState, RadarAoa, RadarAxes, RadarDetection, RadarFix, RadarGeometry, RadarHealth,
    RadarProblem, RadarSite, RadarSites, RadarTrack, RadarTrackEvent, RadarTrailPoint, RadarUpdate,
    ReferenceHealth, ReferenceMode, TrackChange, TrackMatch, TrackState, TrackTruth,
};
pub use rest::{
    AnnotationError, ApiError, ApplyTemplateRequest, AudioRecordingInfo, AudioRecordingUpload,
    AudioRecordingsResponse, AuthInfo, Bookmark, CapturedImage, CapturedImagesQuery,
    CapturedImagesResponse, ChannelTypesResponse, ClientsResponse, CreateBookmarkRequest,
    CreatePresetRequest, CreatedRowId, DecoderLogEntry, DecoderLogGroup, DecoderLogGroupsResponse,
    DecoderLogQuery, DecoderLogResponse, DeletedCount, DeviceClaim, DevicesResponse, ErrorCode,
    EventAudio, EventImage, ExampleInfo, ExampleNeeds, ExamplesResponse, ExportFormat, LogGroupKey,
    LogScope, MAX_DECODER_LOG_ROWS, MAX_LOG_SOURCES, MAX_RECORDING_NAME_LEN,
    MAX_RECORDING_NOTE_LEN, MAX_RECORDING_TAG_LEN, MAX_RECORDING_TAGS, MAX_RECORDING_UPLOAD_BYTES,
    Me, PRESET_SNAPSHOT_VERSION, PatchChannelRequest, PlaybackAction, PlaybackRequest,
    PresetDevice, PresetInfo, PresetSnapshot, RecordingAnnotation, RecordingDownloadQuery,
    RecordingFormat, RecordingInfo, RecordingUpload, RecordingsResponse, SaveRadioRequest,
    SavedRadio, ServerStatus, SignedOut, TemplateInfo, TemplatesResponse, TransportInfo,
    UnreachedRadio, UserRole, VoiceCall, WebTransportInfo, WriteSerialRequest, WrittenSerial,
    device_claims, kinds_in,
};
pub use rotator::{
    DEFAULT_GS232_BAUD, DEFAULT_ROTATOR_TOLERANCE_DEG, DEFAULT_ROTCTLD_ADDRESS,
    DEFAULT_WINEGARD_BAUD, FLIP_ELEVATION_DEG, LEVEL_ELEVATION_DEG, MAX_ROTATOR_AZIMUTH_DEG,
    MAX_ROTATOR_TOLERANCE_DEG, MAX_WINEGARD_AZIMUTH_DEG, MAX_WINEGARD_ELEVATION_DEG,
    MIN_ROTATOR_AZIMUTH_DEG, MIN_ROTATOR_TOLERANCE_DEG, RotatorAxes, RotatorLead, RotatorLink,
    RotatorMode, RotatorNode, RotatorStatus,
};
pub use satellite::{
    CatalogSatellite, MAX_CATALOG_RESULTS, MAX_SATELLITE_HZ, MAX_SATELLITE_QUERY_LEN, MAX_TLE_LEN,
    MAX_TRANSMITTER_ID_LEN, PassPoint, SATELLITE_CATALOG_SOURCE, SATELLITE_CATALOG_URL,
    SatelliteCatalogQuery, SatelliteCatalogResponse, SatelliteFix, SatelliteGround, SatelliteLook,
    SatelliteNode, SatellitePass, SatelliteStatus, SkyPoint, TRANSMITTER_SOURCE, TRANSMITTER_URL,
    Transmitter, TransmittersResponse,
};
pub use scan::{
    HeardSignal, MAX_HEARD, MAX_SCAN_TARGETS, PRIORITY_INTERVAL_MS, ScanAction, ScanMode,
    ScanRange, ScanSettings, ScanState, ScannerStatus, WatchedLane,
};
pub use schedule::{
    MAX_SCHEDULE_WINDOWS, MAX_TIME_ZONE_LEN, MINUTES_PER_DAY, ScheduleNode, ScheduleStatus,
    ScheduleWindow, Weekday,
};
pub use sink::{
    Entity, EntityKey, PositionTrack, PropagationCell, PropagationPath, PropagationSummary,
    PropagationView, SinkFeed, SinkUpdate, SurfaceRef,
};
pub use sky::{HYDROGEN_LINE_HZ, SkyPointing, SkyUnit};
pub use sky_map::{
    MAX_SKY_MAP_READINGS, SkyFrame, SkyMapAction, SkyMapCell, SkyMapNode, SkyMapParams,
    SkyMapStatus, SkyQuantity,
};
pub use sky_scan::{MAX_SKY_CELLS, SkyCell, SkyScanNode, SkyScanParams, SkyScanStatus};
pub use spectrometer::{
    MAX_SPECTRUM_POINTS, SkyReading, SkySpectrum, SpectrometerAction, SpectrometerNode,
    SpectrometerParams, SpectrometerStatus, SpectrumQuery, SpectrumTake,
};
pub use speech::{
    SPEECH_MODELS_PREFIX, SPEECH_MODELS_URL, SpeechLanguage, SpeechModel, SpeechModelStatus,
    SpeechModelsResponse, TranscriberNode, TranscriberParams, TranscriberStatus,
};
pub use star_tracker::{SkyTarget, StarTrackerNode, StarTrackerParams, StarTrackerStatus};
pub use state::{
    AudioRecordingStatus, ChannelLevel, DeviceFault, DeviceSet, DeviceSetStatus, HeardTalkgroup,
    LaneCenter, LaneLevel, NodeStream, PlaybackStatus, RecordingStatus, SettingsRefused,
    StateSnapshot, TrunkChannel, TrunkChannelSource, TrunkControl, TrunkFollower, TrunkProbe,
    TrunkProblem, TrunkSystemStatus,
};
pub use stream_out::{
    MAX_STREAM_ADDRESS_LEN, StreamOutNode, StreamOutStatus, StreamTransport, stream_out_path,
};
pub use survey::{SurveyAction, SurveyCell, SurveyGrid, SurveyRequest, SurveyStop, SurveyUpdate};
pub use tools::{
    ANTENNA_TOOL_ID, AntennaDesign, AntennaGeometry, AntennaGround, AntennaMaterial, AntennaModel,
    AntennaPart, AntennaPatternCut, AntennaPoint, AntennaPolarization, AntennaReport,
    AntennaRequest, AntennaSegment, AntennaSegmentRole, AntennaSimulation,
    AntennaSimulationOutcome, AntennaSweepPoint, AntennaSweepRequest, AntennaWire,
    GroundPlaneParams, InvertedVParams, MAX_ANTENNA_FREQ_HZ, MAX_ANTENNA_HEIGHT_M,
    MAX_ANTENNA_SWEEP_POINTS, MAX_ANTENNA_SWEEP_RATIO, MAX_APEX_ANGLE_DEG,
    MAX_FEEDLINE_VELOCITY_FACTOR, MAX_NANOVNA_AVERAGES, MAX_NANOVNA_BANDWIDTH_HZ,
    MAX_NANOVNA_CAL_SLOT, MAX_NANOVNA_FREQ_HZ, MAX_NANOVNA_NAME_LEN, MAX_NANOVNA_NOTE_LEN,
    MAX_NANOVNA_POINTS, MAX_NANOVNA_PORT_LEN, MAX_NANOVNA_POWER, MAX_RADIAL_SLOPE_DEG, MAX_RADIALS,
    MAX_VELOCITY_FACTOR, MAX_WIRE_DIAMETER_MM, MAX_YAGI_DIRECTORS, MAX_YAGI_SPACING_WL,
    MIN_ANTENNA_FREQ_HZ, MIN_ANTENNA_SWEEP_POINTS, MIN_APEX_ANGLE_DEG,
    MIN_FEEDLINE_VELOCITY_FACTOR, MIN_NANOVNA_BANDWIDTH_HZ, MIN_NANOVNA_FREQ_HZ,
    MIN_NANOVNA_POINTS, MIN_VELOCITY_FACTOR, MIN_WIRE_DIAMETER_MM, MIN_YAGI_SPACING_WL,
    NANOVNA_AUTO_POWER, NANOVNA_TOOL_ID, NanoVnaAntenna, NanoVnaAntennaRequest, NanoVnaCalStep,
    NanoVnaCalibrateRequest, NanoVnaCalibration, NanoVnaComplex, NanoVnaConfigureRequest,
    NanoVnaDevice, NanoVnaDeviceReport, NanoVnaLibraryResponse, NanoVnaMatch, NanoVnaMeasurement,
    NanoVnaMeasurementInfo, NanoVnaPoint, NanoVnaPortRequest, NanoVnaPower, NanoVnaRequest,
    NanoVnaResult, NanoVnaStandard, NanoVnaSweep, NanoVnaSweepRequest, NanoVnaSweepState,
    SaveNanoVnaMeasurementRequest, ToolCategory, ToolDescriptor, ToolRequest, ToolResponse,
    ToolsResponse, UpdateNanoVnaMeasurementRequest, YagiParams,
};
pub use transmit::{
    DEFAULT_TRANSMIT_LEVEL_DB, DEFAULT_TRANSMIT_TIMEOUT_S, EncoderMessage, EncoderNode,
    MAX_MICROPHONE_FRAME, MAX_TRANSMIT_TIMEOUT_S, MICROPHONE_RATE_HZ, MIN_TRANSMIT_LEVEL_DB,
    MaskReport, MicrophoneNode, TransmitAction, TransmitNode, TransmitPhase, TransmitSettings,
    TransmitStatus, encode_microphone_pcm, microphone_pcm,
};
pub use transmit_array::{
    CalProgress, MAX_TRANSMIT_NULLS, MAX_TRANSMIT_TRIM_DB, TRANSMIT_PATTERN_POINTS,
    TransmitArrayAction, TransmitArrayNode, TransmitArrayParams, TransmitArrayStatus,
};
pub use voice_chat::{
    ChatTalker, DEFAULT_VOX_HANG_MS, DEFAULT_VOX_THRESHOLD_DB, MAX_CHAT_ALLOWED,
    MAX_CHAT_ALLOWED_LEN, MAX_CHAT_CHANNEL_LEN, MAX_VOX_HANG_MS, SendMode, VoiceChatNode,
    VoiceChatState, VoiceChatStatus, VoiceGateSettings,
};
pub use workspace::{
    CreateTestWorkspacesRequest, CreateWorkspaceRequest, DroppedNode, MAX_NAME_LEN,
    MAX_REGION_ID_LEN, NoticeWire, PatchApplyReport, PatchBinding, PatchRefusal, PlacementCoverage,
    UpdateWorkspaceRequest, WORKSPACE_EXPORT_VERSION, WORKSPACE_SNAPSHOT_VERSION, WorkspaceDetail,
    WorkspaceError, WorkspaceExport, WorkspaceHistory, WorkspaceInfo, WorkspaceNotice,
    WorkspaceNoticeKind, WorkspaceSettings, WorkspaceSnapshot, WorkspacesResponse,
};
pub use workspace_state::{
    WORKSPACE_STATE_VERSION, WorkspaceChannel, WorkspaceDevice, WorkspaceState, WorkspaceTrunk,
};
pub use ws::{
    ClientCommand, DrawnFace, PortActivity, ServerEvent, SpectrumOverlap, StateScope, StreamKind,
    StreamParams, SurfaceFit, SurfaceRefusal, WEBTRANSPORT_LENGTH_BYTES, WEBTRANSPORT_PATH,
    WS_BEARER_PROTOCOL_PREFIX, WS_CLOSE_REVOKED, WS_SUBPROTOCOL,
};

#[cfg(test)]
mod contract_tests {
    use super::*;

    #[test]
    fn server_event_is_adjacently_tagged() {
        let ev = ServerEvent::StateChanged {
            scope: StateScope::DeviceSet(3),
        };
        let json = serde_json::to_value(&ev).unwrap();
        assert_eq!(json["type"], "StateChanged");
        assert_eq!(json["data"]["scope"]["scope"], "device_set");
        assert_eq!(json["data"]["scope"]["id"], 3);

        let hello = ServerEvent::Hello {
            revision: 9,
            protocol: API_PROTOCOL,
            phone: None,
        };
        let json = serde_json::to_value(&hello).unwrap();
        assert_eq!(json["type"], "Hello");
        assert_eq!(json["data"]["revision"], 9);
    }

    #[test]
    fn client_command_roundtrips() {
        let cmd = ClientCommand::SubscribePort {
            node: "scope".to_owned(),
            port: "iq".to_owned(),
            params: ws::StreamParams {
                fps: 20,
                bins: 512,
                spectrum: false,
                ..Default::default()
            },
        };
        let json = serde_json::to_string(&cmd).unwrap();
        let back: ClientCommand = serde_json::from_str(&json).unwrap();
        assert_eq!(cmd, back);
    }

    #[test]
    fn stream_fields_default_to_zero_for_older_peers() {
        let cmd: ClientCommand = serde_json::from_str(
            r#"{"type":"SubscribePort","data":{"node":"spk","port":"audio"}}"#,
        )
        .unwrap();
        assert_eq!(
            cmd,
            ClientCommand::SubscribePort {
                node: "spk".to_owned(),
                port: "audio".to_owned(),
                params: ws::StreamParams::default(),
            }
        );

        let info: ChannelInfo =
            serde_json::from_str(r#"{"id":3,"settings":{"params":{"type":"nfm","settings":{}}}}"#)
                .unwrap();
        assert_eq!(info.stream, 0);

        let recording: RecordingStatus = serde_json::from_str(
            r#"{"file":"rec","started_at":"2026-08-09T12:00:00Z","samples":1,"bytes":8,"overruns":0}"#,
        )
        .unwrap();
        assert_eq!(recording.stream, 0);

        let json = serde_json::to_value(&info).unwrap();
        assert_eq!(json["stream"], 0);
        let json = serde_json::to_value(&recording).unwrap();
        assert_eq!(json["stream"], 0);
    }

    #[test]
    fn an_annotation_normalizes_to_trimmed_unique_tags_and_a_note_or_nothing() {
        let annotation = RecordingAnnotation {
            name: Some("  Tower watch  ".to_owned()),
            tags: vec![
                "  airband ".to_owned(),
                "AIRBAND".to_owned(),
                String::new(),
                "tower".to_owned(),
            ],
            note: Some("  EDDF ground  ".to_owned()),
        };
        let normalized = annotation.normalized().unwrap();
        assert_eq!(normalized.tags, ["airband", "tower"]);
        assert_eq!(normalized.note.as_deref(), Some("EDDF ground"));
        assert_eq!(normalized.name.as_deref(), Some("Tower watch"));

        let blank = RecordingAnnotation {
            name: Some(" ".to_owned()),
            tags: vec!["   ".to_owned()],
            note: Some("  ".to_owned()),
        };
        assert_eq!(blank.normalized().unwrap(), RecordingAnnotation::default());
    }

    #[test]
    fn an_oversized_annotation_is_refused_rather_than_truncated() {
        let long_tag = RecordingAnnotation {
            name: None,
            tags: vec!["t".repeat(MAX_RECORDING_TAG_LEN + 1)],
            note: None,
        };
        assert_eq!(
            long_tag.normalized(),
            Err(AnnotationError::TagLen(MAX_RECORDING_TAG_LEN + 1))
        );

        let many = RecordingAnnotation {
            name: None,
            tags: (0..=MAX_RECORDING_TAGS).map(|i| format!("t{i}")).collect(),
            note: None,
        };
        assert_eq!(
            many.normalized(),
            Err(AnnotationError::TagCount(MAX_RECORDING_TAGS + 1))
        );

        let long_note = RecordingAnnotation {
            name: None,
            tags: Vec::new(),
            note: Some("n".repeat(MAX_RECORDING_NOTE_LEN + 1)),
        };
        assert_eq!(
            long_note.normalized(),
            Err(AnnotationError::NoteLen(MAX_RECORDING_NOTE_LEN + 1))
        );

        let long_name = RecordingAnnotation {
            name: Some("n".repeat(MAX_RECORDING_NAME_LEN + 1)),
            tags: Vec::new(),
            note: None,
        };
        assert_eq!(
            long_name.normalized(),
            Err(AnnotationError::NameLen(MAX_RECORDING_NAME_LEN + 1))
        );
    }

    #[test]
    fn a_recording_without_an_annotation_deserializes() {
        let info: RecordingInfo = serde_json::from_str(
            r#"{"id":1,"file":"rec","device_id":"virtual:file:/rec","device_label":"hw",
                "center_hz":1.0,"sample_rate":2.0,"samples":3,"bytes":24,"duration_s":1.5,
                "created_at":"2026-08-09T12:00:00Z"}"#,
        )
        .unwrap();
        assert!(info.tags.is_empty());
        assert_eq!(info.note, None);
        assert_eq!(info.name, None);
        assert_eq!(info.lanes, 1);
    }

    #[test]
    fn unit_scopes_serialize_without_id() {
        for (scope, tag) in [
            (StateScope::All, "all"),
            (StateScope::Presets, "presets"),
            (StateScope::Bookmarks, "bookmarks"),
            (StateScope::SavedRadios, "saved_radios"),
            (StateScope::Recordings, "recordings"),
            (StateScope::DecoderLog, "decoder_log"),
            (StateScope::Workspaces, "workspaces"),
        ] {
            let json = serde_json::to_value(&scope).unwrap();
            assert_eq!(json["scope"], tag);
            assert!(json.get("id").is_none());
        }
    }

    #[test]
    fn a_legacy_audio_chain_keeps_its_blanker_and_drops_the_rest() {
        let json = r#"{"params":{"type":"am","settings":{}},"audio":{"blanker":{"enabled":true,"threshold":7.0},"agc":"fast"}}"#;
        let settings: ChannelSettings = serde_json::from_str(json).unwrap();
        assert_eq!(
            settings.blanker,
            NoiseBlankerSettings {
                enabled: true,
                threshold: 7.0,
            }
        );
        let round_tripped: ChannelSettings =
            serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
        assert_eq!(round_tripped, settings);
    }

    #[test]
    fn a_payload_that_names_no_blanker_has_it_off() {
        let json = r#"{"params":{"type":"ssb","settings":{}}}"#;
        let settings: ChannelSettings = serde_json::from_str(json).unwrap();
        assert_eq!(settings.blanker, NoiseBlankerSettings::default());
    }

    #[test]
    fn a_squelch_roundtrips_as_one_tagged_value() {
        let plain: ChannelSettings =
            serde_json::from_str(r#"{"params":{"type":"nfm","settings":{}}}"#).unwrap();
        let json = serde_json::to_value(&plain).unwrap();
        assert_eq!(json["squelch"], serde_json::json!({"mode": "off"}));

        let auto: ChannelSettings = serde_json::from_str(
            r#"{"squelch":{"mode":"auto","margin_db":8.0},"params":{"type":"nfm","settings":{}}}"#,
        )
        .unwrap();
        assert_eq!(auto.squelch, Squelch::Auto { margin_db: 8.0 });
        let back: ChannelSettings =
            serde_json::from_str(&serde_json::to_string(&auto).unwrap()).unwrap();
        assert_eq!(back, auto);
    }

    #[test]
    fn a_squelch_stated_the_old_way_still_reads() {
        for (json, wanted) in [
            (
                r#"{"squelch_db":-70.0}"#,
                Squelch::Manual { level_db: -70.0 },
            ),
            (r#"{"squelch_db":null}"#, Squelch::Off),
            (
                r#"{"squelch_db":-70.0,"squelch_auto_db":8.0}"#,
                Squelch::Auto { margin_db: 8.0 },
            ),
            (
                r#"{"squelch_auto_db":8.0}"#,
                Squelch::Auto { margin_db: 8.0 },
            ),
        ] {
            let body = format!(
                r#"{{"params":{{"type":"nfm","settings":{{}}}},{}"#,
                &json[1..]
            );
            let settings: ChannelSettings = serde_json::from_str(&body).unwrap();
            assert_eq!(settings.squelch, wanted, "{json}");
        }
    }

    #[test]
    fn a_squelch_is_checked_before_it_reaches_a_gate() {
        assert!(Squelch::Off.validate().is_ok());
        assert!(Squelch::Manual { level_db: -60.0 }.validate().is_ok());
        assert!(Squelch::Manual { level_db: f32::NAN }.validate().is_err());
        assert!(Squelch::Auto { margin_db: 8.0 }.validate().is_ok());
        assert!(Squelch::Auto { margin_db: 1.0 }.validate().is_err());
        assert!(Squelch::Auto { margin_db: 41.0 }.validate().is_err());
    }

    #[test]
    fn a_channel_level_carries_the_gate_it_is_measured_against() {
        let plain = ChannelLevel {
            channel: 1,
            level_db: -42.0,
            peak_db: -30.0,
            squelch_db: None,
            shift_hz: None,
            open: false,
        };
        let json = serde_json::to_value(plain).unwrap();
        assert!(json.get("squelch_db").is_none());
        let gated = ChannelLevel {
            squelch_db: Some(-61.5),
            ..plain
        };
        assert_eq!(
            serde_json::to_value(gated).unwrap()["squelch_db"],
            serde_json::json!(-61.5)
        );
        let back: ChannelLevel =
            serde_json::from_str(r#"{"channel":1,"level_db":-42.0,"peak_db":-30.0}"#).unwrap();
        assert_eq!(back, plain);
    }

    #[test]
    fn a_channel_level_says_open_only_while_audio_passed() {
        let closed = ChannelLevel {
            channel: 1,
            level_db: -42.0,
            peak_db: -30.0,
            squelch_db: Some(-30.5),
            shift_hz: None,
            open: false,
        };
        assert!(serde_json::to_value(closed).unwrap().get("open").is_none());
        let passed = ChannelLevel {
            open: true,
            ..closed
        };
        assert_eq!(
            serde_json::to_value(passed).unwrap()["open"],
            serde_json::json!(true)
        );
    }

    #[test]
    fn a_channel_level_carries_a_shift_only_while_steered() {
        let steered = ChannelLevel {
            channel: 1,
            level_db: -42.0,
            peak_db: -30.0,
            squelch_db: None,
            shift_hz: Some(8_200.5),
            open: false,
        };
        assert_eq!(
            serde_json::to_value(steered).unwrap()["shift_hz"],
            serde_json::json!(8_200.5)
        );
        let still = ChannelLevel {
            shift_hz: None,
            ..steered
        };
        assert!(
            serde_json::to_value(still)
                .unwrap()
                .get("shift_hz")
                .is_none()
        );
    }

    #[test]
    fn a_channel_states_its_audio_recordings_only_while_they_run() {
        let mut info: ChannelInfo =
            serde_json::from_str(r#"{"id":3,"settings":{"params":{"type":"nfm","settings":{}}}}"#)
                .unwrap();
        assert!(info.audio_recordings.is_empty());
        assert!(
            serde_json::to_value(&info)
                .unwrap()
                .get("audio_recordings")
                .is_none()
        );

        info.audio_recordings = vec![AudioRecordingStatus {
            node: "rec".to_owned(),
            fx: Some("fx".to_owned()),
            file: "ch_1_3_20260815T120000Z.wav".to_owned(),
            started_at: "2026-08-15T12:00:00Z".to_owned(),
            channels: 1,
            frames: 48_000,
            bytes: 96_000,
            error: None,
        }];
        let json = serde_json::to_value(&info).unwrap();
        assert_eq!(json["audio_recordings"][0]["frames"], 48_000);
        assert_eq!(json["audio_recordings"][0]["fx"], "fx");
        assert_eq!(json["audio_recordings"][0]["node"], "rec");
        assert!(json["audio_recordings"][0].get("error").is_none());
        let back: ChannelInfo = serde_json::from_value(json).unwrap();
        assert_eq!(back, info);
    }

    #[test]
    fn records_reach_clients_only_through_sink_feeds() {
        let record = decode::DecodedRecord {
            origin: None,
            sinks: Vec::new(),
            callsign: None,
            device_set: 1,
            channel: 4,
            at: "2026-08-09T12:00:00Z".to_owned(),
            freq_hz: 162_025_000.0,
            event: DecoderEvent::tagged(
                EventKind::named("probe"),
                &serde_json::json!({ "id": 211_234_560 }),
            ),
            view: None,
        };
        let global = serde_json::json!({ "type": "Decoded", "data": record });
        assert!(serde_json::from_value::<ServerEvent>(global).is_err());
        let backlog = serde_json::json!({ "type": "DecodedBacklog", "data": { "records": [] } });
        assert!(serde_json::from_value::<ServerEvent>(backlog).is_err());
        let fed = ServerEvent::SinkUpdate {
            node: "log".to_owned(),
            update: Box::new(sink::SinkUpdate {
                records: vec![record],
                ..sink::SinkUpdate::default()
            }),
        };
        let json = serde_json::to_value(&fed).unwrap();
        assert_eq!(json["type"], "SinkUpdate");
        assert_eq!(
            json["data"]["update"]["records"][0]["event"]["kind"],
            "probe"
        );
        let back: ServerEvent = serde_json::from_value(json).unwrap();
        assert_eq!(back, fed);

        let lost = serde_json::to_value(ServerEvent::DecodedLost { count: 7 }).unwrap();
        assert_eq!(lost["type"], "DecodedLost");
        assert_eq!(lost["data"]["count"], 7);
    }

    #[test]
    fn channel_descriptor_flags_default_for_older_peers() {
        let mut json = serde_json::json!({
            "type_id": "nfm",
            "name": "NFM",
            "bandwidth_hz": 12_500.0,
            "input_rate_hz": 48_000.0,
        });
        let back: ChannelDescriptor = serde_json::from_value(json.clone()).unwrap();
        assert!(back.has_audio);
        assert!(back.emits.is_empty());
        assert_eq!(back.calls, None);
        assert!(!back.has_events());

        json["has_audio"] = serde_json::json!(false);
        json["emits"] = serde_json::json!(["probe", "beacon"]);
        json["calls"] = serde_json::json!("squelch");
        let back: ChannelDescriptor = serde_json::from_value(json).unwrap();
        assert!(!back.has_audio);
        assert_eq!(
            back.emits,
            vec![EventKind::named("probe"), EventKind::named("beacon")]
        );
        assert_eq!(back.calls, Some(CallGate::Squelch));
        assert!(back.has_events());
    }

    #[test]
    fn channel_descriptor_emits_and_calls_round_trip() {
        let descriptor = ChannelDescriptor {
            type_id: "probe".to_owned(),
            emits: vec![EventKind::DV],
            calls: Some(CallGate::Frames),
            ..ChannelDescriptor::default()
        };
        let json = serde_json::to_value(&descriptor).unwrap();
        assert_eq!(json["emits"], serde_json::json!(["dv"]));
        assert_eq!(json["calls"], "frames");
        assert!(json.get("decoder_kind").is_none());
        let back: ChannelDescriptor = serde_json::from_value(json).unwrap();
        assert_eq!(back, descriptor);

        let silent = serde_json::to_value(ChannelDescriptor::default()).unwrap();
        assert_eq!(silent["emits"], serde_json::json!([]));
        assert!(silent.get("calls").is_none());
    }

    pub(crate) fn sample_device_set() -> DeviceSet {
        DeviceSet {
            id: 1,
            device: DeviceInfo {
                driver: DeviceBackend::VIRTUAL,
                key: "band".to_owned(),
                label: "Test band".to_owned(),
                serial: None,
                profile: None,
            },
            capabilities: Capabilities {
                freq_ranges: Vec::new(),
                sample_rates: Vec::new(),
                sample_rate_ranges: Vec::new(),
                gains: Vec::new(),
                antennas: Vec::new(),
                bandwidths: Vec::new(),
                bandwidth_ranges: Vec::new(),
                bandwidth_auto: false,
                bias_tee: false,
                agc: crate::device::Agc::None,
                extra: Vec::new(),
                ppm: false,
                duplex: Duplex::RxOnly,
                rx_streams: 1,
                tx_streams: 0,
                per_stream: StreamScope::default(),
                directional: None,
                dc_artifact: DcArtifact::Operator,
                hardware_sweep: false,
                coherence: Coherence::None,
                noise_source: crate::device::NoiseSource::None,
                retune_keeps_phase: false,
                rx_inputs: Vec::new(),
                clean_fraction: None,
                bank: None,
            },
            settings: DeviceSettings::default(),
            status: DeviceSetStatus::Running,
            channels: Vec::new(),
            overruns: 0,
            clipping: Vec::new(),
            error: None,
            fault: None,
            refused: None,
            recording: None,
            network_export: None,
            transmit: None,
            pre_roll: None,
            scanners: Vec::new(),
            hunts: Vec::new(),
            playback: None,
            agc_gains: Vec::new(),
            virtual_lanes: Vec::new(),
            heard: Vec::new(),
            held: Vec::new(),
            loss: None,
            radio_use: crate::RadioUse::Receive,
            uses: vec![crate::RadioUse::Receive],
            activity: crate::RadioActivity::Receiving,
        }
    }

    #[test]
    fn an_undeclared_ppm_capability_reads_as_unsupported() {
        let json = serde_json::to_value(sample_device_set()).unwrap();
        let mut caps = json["capabilities"].clone();
        caps.as_object_mut().unwrap().remove("ppm");
        assert!(
            !serde_json::from_value::<Capabilities>(caps).unwrap().ppm,
            "an absent capability is not a supported one"
        );

        for supported in [true, false] {
            let mut set = sample_device_set();
            set.capabilities.ppm = supported;
            let json = serde_json::to_value(&set).unwrap();
            assert_eq!(json["capabilities"]["ppm"], supported);
            assert_eq!(
                serde_json::from_value::<DeviceSet>(json)
                    .unwrap()
                    .capabilities
                    .ppm,
                supported
            );
        }
    }

    #[test]
    fn a_set_without_a_transport_omits_the_playback_field() {
        let json = serde_json::to_value(sample_device_set()).unwrap();
        assert!(json.get("playback").is_none());

        let mut set = sample_device_set();
        set.playback = Some(PlaybackStatus {
            position_samples: 4_096,
            total_samples: 48_000,
            paused: true,
        });
        let json = serde_json::to_value(&set).unwrap();
        assert_eq!(json["playback"]["position_samples"], 4_096);
        assert_eq!(json["playback"]["paused"], true);
        assert_eq!(
            serde_json::from_value::<DeviceSet>(json).unwrap().playback,
            set.playback
        );
    }

    #[test]
    fn device_set_overruns_default_and_roundtrip() {
        let mut set = sample_device_set();
        set.overruns = 42;
        let mut json = serde_json::to_value(&set).unwrap();
        assert_eq!(json["overruns"], 42);

        json.as_object_mut().unwrap().remove("overruns");
        let back: DeviceSet = serde_json::from_value(json).unwrap();
        assert_eq!(back.overruns, 0);
    }

    #[test]
    fn a_device_set_names_its_clipping_lanes_only_when_there_are_any() {
        let mut set = sample_device_set();
        let json = serde_json::to_value(&set).unwrap();
        assert!(json.get("clipping").is_none());

        set.clipping = vec![0, 3];
        let json = serde_json::to_value(&set).unwrap();
        assert_eq!(json["clipping"], serde_json::json!([0, 3]));
        let back: DeviceSet = serde_json::from_value(json).unwrap();
        assert_eq!(back.clipping, [0, 3]);
    }

    #[test]
    fn device_set_recording_default_and_roundtrip() {
        let mut set = sample_device_set();
        let json = serde_json::to_value(&set).unwrap();
        assert!(json.get("recording").is_none());

        set.recording = Some(RecordingStatus {
            file: "rec-20260809-120000".to_owned(),
            stream: 0,
            node: Some("recorder".to_owned()),
            started_at: "2026-08-09T12:00:00Z".to_owned(),
            samples: 2_400_000,
            bytes: 19_200_000,
            overruns: 0,
            error: None,
        });
        let mut json = serde_json::to_value(&set).unwrap();
        assert_eq!(json["recording"]["file"], "rec-20260809-120000");
        assert_eq!(json["recording"]["samples"], 2_400_000);
        assert!(json["recording"].get("error").is_none());
        let back: DeviceSet = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(back, set);

        json.as_object_mut().unwrap().remove("recording");
        let back: DeviceSet = serde_json::from_value(json).unwrap();
        assert_eq!(back.recording, None);
    }

    #[test]
    fn device_set_network_export_default_and_roundtrip() {
        let mut set = sample_device_set();
        assert!(
            serde_json::to_value(&set)
                .unwrap()
                .get("network_export")
                .is_none()
        );

        set.network_export = Some(NetworkExportStatus {
            node: "net".to_owned(),
            stream: 0,
            settings: NetworkExportSettings::default(),
            sample_rate: 2_048_000,
            center_hz: 100_000_000,
            samples: 4_096,
            bytes: 32_768,
            packets: 24,
            clients: 0,
            overruns: 0,
            error: None,
        });
        let mut json = serde_json::to_value(&set).unwrap();
        assert_eq!(json["network_export"]["settings"]["format"], "cf32_le");
        assert!(json["network_export"].get("error").is_none());
        assert_eq!(
            serde_json::from_value::<DeviceSet>(json.clone()).unwrap(),
            set
        );

        json.as_object_mut().unwrap().remove("network_export");
        assert_eq!(
            serde_json::from_value::<DeviceSet>(json)
                .unwrap()
                .network_export,
            None
        );
    }

    #[test]
    fn a_channel_states_its_baseband_sinks_only_while_they_run() {
        let mut info: ChannelInfo =
            serde_json::from_str(r#"{"id":3,"settings":{"params":{"type":"nfm","settings":{}}}}"#)
                .unwrap();
        assert_eq!(info.baseband_recording, None);
        assert_eq!(info.network_export, None);
        let json = serde_json::to_value(&info).unwrap();
        assert!(json.get("baseband_recording").is_none());
        assert!(json.get("network_export").is_none());

        info.baseband_recording = Some(RecordingStatus {
            file: "bb_1_3_20260815T120000Z".to_owned(),
            node: None,
            stream: 0,
            started_at: "2026-08-15T12:00:00Z".to_owned(),
            samples: 48_000,
            bytes: 384_000,
            overruns: 0,
            error: None,
        });
        info.network_export = Some(NetworkExportStatus {
            node: "net".to_owned(),
            stream: 0,
            settings: NetworkExportSettings::default(),
            sample_rate: 48_000,
            center_hz: 100_012_500,
            samples: 4_096,
            bytes: 32_768,
            packets: 24,
            clients: 0,
            overruns: 0,
            error: None,
        });
        let json = serde_json::to_value(&info).unwrap();
        assert_eq!(json["baseband_recording"]["samples"], 48_000);
        assert_eq!(json["network_export"]["sample_rate"], 48_000);
        assert_eq!(serde_json::from_value::<ChannelInfo>(json).unwrap(), info);
    }

    #[test]
    fn a_pre_roll_reports_its_window_and_only_names_a_capture_while_one_runs() {
        let mut set = sample_device_set();
        assert!(
            serde_json::to_value(&set)
                .unwrap()
                .get("pre_roll")
                .is_none()
        );

        set.pre_roll = Some(PreRollStatus {
            node: "rec".to_owned(),
            stream: 0,
            pre_roll_s: 10,
            sample_rate: 2_048_000,
            center_hz: 100_000_000,
            held_samples: 10_240_000,
            capacity_samples: 20_480_000,
            overruns: 0,
            capture: None,
            error: None,
        });
        let mut json = serde_json::to_value(&set).unwrap();
        assert_eq!(json["pre_roll"]["held_samples"], 10_240_000);
        assert!(json["pre_roll"].get("capture").is_none());
        assert_eq!(
            serde_json::from_value::<DeviceSet>(json.clone()).unwrap(),
            set
        );
        assert_eq!(
            set.pre_roll.as_ref().unwrap().held_seconds(),
            5.0,
            "the window reads in seconds, not samples"
        );

        json.as_object_mut().unwrap().remove("pre_roll");
        assert_eq!(
            serde_json::from_value::<DeviceSet>(json).unwrap().pre_roll,
            None
        );
    }

    #[test]
    fn a_recorder_records_from_the_press_until_it_is_given_a_pre_roll() {
        let plain: RecorderNode = serde_json::from_str("{}").unwrap();
        assert_eq!(plain.pre_roll_s, 0);
        assert!(plain.valid());
        let held = RecorderNode {
            recording: false,
            pre_roll_s: DEFAULT_PRE_ROLL_S,
        };
        assert!(held.valid());
        assert!(
            !RecorderNode {
                recording: false,
                pre_roll_s: MAX_PRE_ROLL_S + 1,
            }
            .valid()
        );
    }

    #[test]
    fn device_set_scanners_default_and_roundtrip() {
        let mut set = sample_device_set();
        let json = serde_json::to_value(&set).unwrap();
        assert!(json.get("scanners").is_none());

        set.scanners = vec![scan::ScannerStatus {
            state: scan::ScanState::Holding,
            settings: scan::ScanSettings {
                ranges: vec![scan::ScanRange {
                    start_hz: 144_000_000.0,
                    stop_hz: 146_000_000.0,
                    step_hz: 12_500.0,
                }],
                node: Some("scan".to_owned()),
                ..scan::ScanSettings::for_channel(0)
            },
            targets: 161,
            first_hz: 144_000_000.0,
            last_hz: 146_000_000.0,
            current_hz: 145_500_000.0,
            current_snr_db: Some(21.5),
            sweeps: 4,
            hits: 9,
            round_ms: Some(420),
            hardware_sweep: false,
            live: false,
            heard: Vec::new(),
            error: None,
        }];
        let mut json = serde_json::to_value(&set).unwrap();
        assert_eq!(json["scanners"][0]["state"], "holding");
        assert_eq!(json["scanners"][0]["current_hz"], 145_500_000.0);
        assert_eq!(json["scanners"][0]["settings"]["node"], "scan");
        assert!(json["scanners"][0]["settings"].get("channel").is_none());
        assert!(json["scanners"][0].get("error").is_none());
        let back: DeviceSet = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(back, set);

        json.as_object_mut().unwrap().remove("scanners");
        let back: DeviceSet = serde_json::from_value(json).unwrap();
        assert!(back.scanners.is_empty());
    }

    #[test]
    fn scan_settings_default_from_minimal_body() {
        let settings: scan::ScanSettings =
            serde_json::from_str(r#"{"channel":3,"frequencies":[162550000.0]}"#).unwrap();
        assert_eq!(
            settings,
            scan::ScanSettings {
                frequencies: vec![162_550_000.0],
                ..scan::ScanSettings::for_channel(0)
            },
            "the decoder comes from the control wire, never from the settings"
        );
        assert_eq!(settings.resume_ms, 1_500);
        assert_eq!(settings.hold_ms, 5_000);
        assert_eq!(settings.measure_bw_hz, None);
        assert!(settings.lockouts.is_empty());
        assert!(settings.priority.is_empty());

        assert_eq!(
            serde_json::to_value(scan::ScanAction::Start).unwrap(),
            "start"
        );
        assert_eq!(
            serde_json::to_value(scan::ScanAction::Stop).unwrap(),
            "stop"
        );
        assert_eq!(
            serde_json::to_value(scan::ScanAction::Skip).unwrap(),
            "skip"
        );
        assert_eq!(
            serde_json::to_value(scan::ScanAction::Jump { hz: 118.1e6 }).unwrap(),
            serde_json::json!({"jump": {"hz": 118.1e6}})
        );
    }

    #[test]
    fn an_older_skip_list_still_locks_frequencies_out() {
        let settings: scan::ScanSettings =
            serde_json::from_str(r#"{"channel":1,"skip":[145500000.0],"threshold_db":-55}"#)
                .unwrap();
        assert_eq!(settings.lockouts, vec![145_500_000.0]);
        assert_eq!(serde_json::to_value(scan::ScanMode::All).unwrap(), "all");
    }

    #[test]
    fn hunt_update_event_shape() {
        let ev = ServerEvent::HuntUpdate {
            device_set: 2,
            status: Box::new(hunt::HuntStatus {
                settings: hunt::HuntSettings::for_channel(7),
                freq_hz: 433_920_000.0,
                bw_hz: 12_500.0,
                level_db: Some(-58.5),
                smooth_db: Some(-59.0),
                floor_db: Some(-92.0),
                best_db: Some(-40.0),
                strength: 0.63,
                closing: true,
                readings: 17,
                at_ms: 0,
                pose_drops: 0,
                sweep: None,
                error: None,
            }),
        };
        let json = serde_json::to_value(&ev).unwrap();
        assert_eq!(json["type"], "HuntUpdate");
        assert_eq!(json["data"]["device_set"], 2);
        assert_eq!(json["data"]["status"]["closing"], true);
        assert_eq!(json["data"]["status"]["settings"]["channel"], 7);
        assert_eq!(json["data"]["status"]["freq_hz"], 433_920_000.0);
        assert!(
            json["data"]["status"].get("error").is_none(),
            "a hunt with nothing wrong must not carry a null fault"
        );
        let back: ServerEvent = serde_json::from_value(json).unwrap();
        assert_eq!(back, ev);
    }

    #[test]
    fn a_hunt_status_fills_in_what_an_older_client_leaves_out() {
        let status: hunt::HuntStatus =
            serde_json::from_str(r#"{"settings":{"channel":4},"readings":0}"#).unwrap();
        assert_eq!(status.settings.interval_ms, 50);
        assert_eq!(status.freq_hz, 0.0);
        assert_eq!(status.strength, 0.0);
        assert!(!status.closing);
        assert_eq!(status.level_db, None);
    }

    #[test]
    fn a_scan_request_that_names_no_mode_still_scans_the_listed_frequencies() {
        let settings: scan::ScanSettings =
            serde_json::from_str(r#"{"channel":1,"frequencies":[145500000.0]}"#).unwrap();
        assert_eq!(settings.mode, scan::ScanMode::Targets);
        assert_eq!(settings.margin_db, 12.0);
        assert!(
            settings.hardware_sweep,
            "a client that says nothing must still get the radio's own sweep"
        );
    }

    #[test]
    fn scanner_update_event_shape() {
        let ev = ServerEvent::ScannerUpdate {
            device_set: 3,
            status: Box::new(scan::ScannerStatus {
                state: scan::ScanState::Scanning,
                settings: scan::ScanSettings {
                    node: Some("scan".to_owned()),
                    ..scan::ScanSettings::for_channel(0)
                },
                targets: 0,
                first_hz: 446_000_000.0,
                last_hz: 446_000_000.0,
                current_hz: 446_000_000.0,
                current_snr_db: None,
                sweeps: 0,
                hits: 0,
                round_ms: None,
                hardware_sweep: false,
                live: false,
                heard: Vec::new(),
                error: None,
            }),
        };
        let json = serde_json::to_value(&ev).unwrap();
        assert_eq!(json["type"], "ScannerUpdate");
        assert_eq!(json["data"]["device_set"], 3);
        assert_eq!(json["data"]["status"]["state"], "scanning");
        let back: ServerEvent = serde_json::from_value(json).unwrap();
        assert_eq!(back, ev);
    }

    #[test]
    fn doctor_report_worst_status_wins() {
        let check = |status| DoctorCheck {
            id: "x".to_owned(),
            name: "X".to_owned(),
            status,
            detail: String::new(),
            hint: None,
        };
        let report = |checks: Vec<DoctorCheck>| DoctorReport {
            version: "0".to_owned(),
            platform: "test".to_owned(),
            checks,
        };
        assert_eq!(report(Vec::new()).worst(), CheckStatus::Ok);
        assert_eq!(
            report(vec![check(CheckStatus::Ok)]).worst(),
            CheckStatus::Ok
        );
        assert_eq!(
            report(vec![check(CheckStatus::Ok), check(CheckStatus::Warn)]).worst(),
            CheckStatus::Warn
        );
        assert_eq!(
            report(vec![
                check(CheckStatus::Warn),
                check(CheckStatus::Fail),
                check(CheckStatus::Ok)
            ])
            .worst(),
            CheckStatus::Fail
        );

        let json = serde_json::to_value(check(CheckStatus::Warn)).unwrap();
        assert_eq!(json["status"], "warn");
        assert!(json.get("hint").is_none());
    }

    #[test]
    fn a_port_stream_names_its_node_port_and_source() {
        let ev = ServerEvent::PortStream {
            stream_id: 4,
            node: "spk".to_owned(),
            port: "audio".to_owned(),
            source: "voice".to_owned(),
            via: vec!["fx".to_owned()],
            index: 0,
            kind: StreamKind::Audio,
        };
        let json = serde_json::to_value(&ev).unwrap();
        assert_eq!(json["type"], "PortStream");
        assert_eq!(json["data"]["source"], "voice");
        assert_eq!(json["data"]["via"], serde_json::json!(["fx"]));
        assert!(json["data"].get("index").is_none());
        assert_eq!(json["data"]["kind"], "audio");
        let refused = ServerEvent::PortRefused {
            node: "spk".to_owned(),
            port: "audio".to_owned(),
            reason: "Not wired".to_owned(),
        };
        let back: ServerEvent =
            serde_json::from_value(serde_json::to_value(&refused).unwrap()).unwrap();
        assert_eq!(back, refused);
    }

    #[test]
    fn tool_envelopes_are_adjacently_tagged() {
        let request = ToolRequest::Antenna(AntennaRequest {
            frequency_hz: 145_500_000.0,
            design: AntennaDesign::Yagi(YagiParams {
                directors: 3,
                spacing_wavelengths: 0.2,
            }),
            ..AntennaRequest::default()
        });
        let json = serde_json::to_value(&request).unwrap();
        assert_eq!(json["tool"], "antenna");
        assert_eq!(json["request"]["design"]["type"], "yagi");
        assert_eq!(json["request"]["design"]["settings"]["directors"], 3);
        assert_eq!(request.tool_id(), "antenna");
        assert_eq!(
            serde_json::from_value::<ToolRequest>(json).unwrap(),
            request
        );

        let response = ToolResponse::Antenna(AntennaReport {
            design: AntennaDesign::Dipole,
            frequency_hz: 145_500_000.0,
            wavelength_m: 2.06,
            velocity_factor: 0.95,
            parts: Vec::new(),
            geometry: AntennaGeometry {
                segments: vec![AntennaSegment {
                    label: "Leg".to_owned(),
                    role: AntennaSegmentRole::Driven,
                    from: AntennaPoint::ORIGIN,
                    to: AntennaPoint::new(0.49, 0.0, 0.0),
                }],
                feed: AntennaPoint::ORIGIN,
            },
            feedpoint_ohms: Some(73.0),
            balanced: true,
            notes: Vec::new(),
            simulation: AntennaSimulationOutcome::Unavailable {
                reason: "not solved".to_owned(),
            },
        });
        let json = serde_json::to_value(&response).unwrap();
        assert_eq!(json["tool"], "antenna");
        assert_eq!(json["result"]["design"]["type"], "dipole");
        assert_eq!(json["result"]["geometry"]["segments"][0]["role"], "driven");
        assert_eq!(json["result"]["geometry"]["feed"]["x_m"], 0.0);
        assert_eq!(json["result"]["simulation"]["status"], "unavailable");
        assert_eq!(response.tool_id(), "antenna");
        assert_eq!(
            serde_json::from_value::<ToolResponse>(json).unwrap(),
            response
        );
    }

    #[test]
    fn antenna_request_defaults_from_a_minimal_body() {
        let request: AntennaRequest = serde_json::from_str(
            r#"{"frequency_hz":14200000.0,"design":{"type":"yagi","settings":{}}}"#,
        )
        .unwrap();
        assert_eq!(request.velocity_factor, 0.95);
        assert_eq!(request.feedline_velocity_factor, 0.66);
        assert_eq!(request.design, AntennaDesign::Yagi(YagiParams::default()));
        assert_eq!(request.design.type_id(), "yagi");

        let bare: AntennaRequest =
            serde_json::from_str(r#"{"frequency_hz":14200000.0,"design":{"type":"dipole"}}"#)
                .unwrap();
        assert_eq!(bare.design, AntennaDesign::Dipole);
        assert_eq!(bare.model, AntennaModel::default());
        assert_eq!(bare.sweep, None);
        assert!(!bare.trim);
    }

    #[test]
    fn stream_stopped_carries_kind() {
        for (kind, tag) in [
            (StreamKind::Spectrum, "spectrum"),
            (StreamKind::Audio, "audio"),
        ] {
            let ev = ServerEvent::StreamStopped { stream_id: 7, kind };
            let json = serde_json::to_value(&ev).unwrap();
            assert_eq!(json["type"], "StreamStopped");
            assert_eq!(json["data"]["stream_id"], 7);
            assert_eq!(json["data"]["kind"], tag);
            let back: ServerEvent = serde_json::from_value(json).unwrap();
            assert_eq!(back, ev);
        }
    }
}
