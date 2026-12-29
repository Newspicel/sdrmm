use serde::Serialize;
use utoipa::ToSchema;

use crate::{
    array::{
        DEFAULT_CAL_BANDWIDTH_HZ, LIGHT_SPEED_M_S, MAX_ARRAY_EXTENT_M, MAX_ARRAY_GAIN_DB,
        MAX_ARRAY_LANES, MAX_ARRAY_TRIM_DB, MAX_CAL_BANDWIDTH_HZ, MAX_CAL_OFFSET_HZ,
        MIN_ARRAY_GAIN_DB, MIN_ARRAY_LANES, MIN_CAL_BANDWIDTH_HZ,
    },
    fusion::{
        DEFAULT_FUSION_HALF_LIFE_S, FUSION_FIXED_HALF_LIFE_S, FUSION_MOVING_HALF_LIFE_S,
        MAX_FUSION_EMITTERS, MAX_FUSION_HALF_LIFE_S, MIN_FUSION_HALF_LIFE_S,
    },
    processor::DEFAULT_BAND_HZ,
    radar::{SURFACE_DB_MAX, SURFACE_DB_MIN},
};

/// A numeric range a setting must hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct Bounds<T> {
    pub min: T,
    pub max: T,
    /// The range excludes `min`.
    #[serde(skip_serializing_if = "includes_min")]
    pub above: bool,
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if takes a reference"
)]
const fn includes_min(above: &bool) -> bool {
    !*above
}

impl<T: Copy + PartialOrd> Bounds<T> {
    #[must_use]
    pub const fn new(min: T, max: T) -> Self {
        Self {
            min,
            max,
            above: false,
        }
    }

    #[must_use]
    pub const fn above(min: T, max: T) -> Self {
        Self {
            min,
            max,
            above: true,
        }
    }

    #[must_use]
    pub fn contains(&self, value: T) -> bool {
        let low = if self.above {
            self.min < value
        } else {
            self.min <= value
        };
        low && value <= self.max
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Limits {
    pub light_speed_m_s: f64,
    pub band_seed_hz: f64,
    pub spectrum_signal_margin_db: f32,
    pub array: ArrayLimits,
    pub fusion: FusionLimits,
    /// Levels a range-Doppler surface spans.
    pub range_doppler_db: Bounds<f32>,
    pub hunt: HuntLimits,
    pub presence: PresenceLimits,
    pub rotator: RotatorLimits,
    pub schedule: ScheduleLimits,
    pub patch: PatchLimits,
    pub scan: ScanLimits,
    pub name_len: usize,
    pub note_len: usize,
    pub filter: FilterLimits,
    pub message: MessageLimits,
    pub channel_frequency_seed_hz: f64,
    pub audio: AudioLimits,
    pub if_filter: IfFilterLimits,
    pub survey: SurveyLimits,
    pub decoder_log_rows: u32,
    pub workspace_state_version: u32,
    pub workspace_snapshot_version: u32,
    pub voice_chat: VoiceChatLimits,
    pub account: AccountLimits,
    pub trunk: TrunkLimits,
    pub pre_roll: PreRollLimits,
    pub transmit: TransmitLimits,
    pub recording: RecordingLimits,
    pub position: PositionLimits,
    pub event_output: EventOutputLimits,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct PatchLimits {
    pub nodes: usize,
    pub coord: f32,
    pub wires: usize,
    pub streams: u32,
    pub channels_per_radio: usize,
    pub monitors_per_radio: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct ScanLimits {
    pub targets: usize,
    /// How long a Spectrum monitor holds a window that shows a signal.
    pub sweep_dwell_ms: Bounds<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct FilterLimits {
    pub kinds: usize,
    pub ids: usize,
    pub duration_ms: u32,
    pub text_len: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct MessageLimits {
    pub len: usize,
    pub placeholders: &'static [&'static str],
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct AudioLimits {
    pub rate_hz: u32,
    pub notches: usize,
    pub blanker_threshold: Bounds<f32>,
    pub blanker_threshold_seed: f32,
    pub click_threshold: Bounds<f32>,
    pub click_threshold_seed: f32,
    pub squelch_auto_margin_db: Bounds<f32>,
    pub squelch_auto_margin_seed_db: f32,
    pub tone_hz: Bounds<f64>,
    pub notch_width_hz: Bounds<f64>,
    pub notch_freq_seed_hz: f64,
    pub notch_width_seed_hz: f64,
    pub denoise_strength_seed: f32,
    pub compressor_threshold_db: Bounds<f32>,
    pub compressor_threshold_seed_db: f32,
    pub compressor_ratio: Bounds<f32>,
    pub compressor_ratio_seed: f32,
    pub filter_low_seed_hz: f64,
    pub filter_high_seed_hz: f64,
    pub peak_gain_db: Bounds<f64>,
    pub peak_freq_seed_hz: f64,
    pub peak_width_seed_hz: f64,
    pub peak_gain_seed_db: f64,
}

pub const AUDIO_LIMITS: AudioLimits = AudioLimits {
    rate_hz: crate::audio::AUDIO_RATE_HZ,
    notches: crate::audio::MAX_AUDIO_NOTCHES,
    blanker_threshold: Bounds::new(
        crate::audio::MIN_BLANKER_THRESHOLD,
        crate::audio::MAX_BLANKER_THRESHOLD,
    ),
    blanker_threshold_seed: crate::audio::DEFAULT_BLANKER_THRESHOLD,
    click_threshold: Bounds::new(
        crate::audio::MIN_CLICK_THRESHOLD,
        crate::audio::MAX_CLICK_THRESHOLD,
    ),
    click_threshold_seed: crate::audio::DEFAULT_CLICK_THRESHOLD,
    squelch_auto_margin_db: Bounds::new(
        crate::channel::MIN_SQUELCH_AUTO_MARGIN_DB,
        crate::channel::MAX_SQUELCH_AUTO_MARGIN_DB,
    ),
    squelch_auto_margin_seed_db: crate::channel::DEFAULT_SQUELCH_AUTO_MARGIN_DB,
    tone_hz: Bounds::new(
        crate::audio::MIN_AUDIO_TONE_HZ,
        crate::audio::MAX_AUDIO_TONE_HZ,
    ),
    notch_width_hz: Bounds::new(
        crate::audio::MIN_NOTCH_WIDTH_HZ,
        crate::audio::MAX_NOTCH_WIDTH_HZ,
    ),
    notch_freq_seed_hz: crate::audio::DEFAULT_NOTCH_FREQ_HZ,
    notch_width_seed_hz: crate::audio::DEFAULT_NOTCH_WIDTH_HZ,
    denoise_strength_seed: crate::audio::DEFAULT_DENOISE_STRENGTH,
    compressor_threshold_db: Bounds::new(
        crate::audio::MIN_COMPRESSOR_THRESHOLD_DB,
        crate::audio::MAX_COMPRESSOR_THRESHOLD_DB,
    ),
    compressor_threshold_seed_db: crate::audio::DEFAULT_COMPRESSOR_THRESHOLD_DB,
    compressor_ratio: Bounds::new(
        crate::audio::MIN_COMPRESSOR_RATIO,
        crate::audio::MAX_COMPRESSOR_RATIO,
    ),
    compressor_ratio_seed: crate::audio::DEFAULT_COMPRESSOR_RATIO,
    filter_low_seed_hz: crate::audio::DEFAULT_FILTER_LOW_HZ,
    filter_high_seed_hz: crate::audio::DEFAULT_FILTER_HIGH_HZ,
    peak_gain_db: Bounds::new(
        crate::audio::MIN_PEAK_GAIN_DB,
        crate::audio::MAX_PEAK_GAIN_DB,
    ),
    peak_freq_seed_hz: crate::audio::DEFAULT_PEAK_FREQ_HZ,
    peak_width_seed_hz: crate::audio::DEFAULT_PEAK_WIDTH_HZ,
    peak_gain_seed_db: crate::audio::DEFAULT_PEAK_GAIN_DB,
};

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct IfFilterLimits {
    pub notches: usize,
    pub edge_hz: Bounds<f64>,
    pub passband_hz: f64,
    pub notch_width_hz: Bounds<f64>,
    pub notch_width_seed_hz: f64,
}

pub const IF_FILTER_LIMITS: IfFilterLimits = IfFilterLimits {
    notches: crate::channel::MAX_IF_NOTCHES,
    edge_hz: Bounds::new(
        -crate::channel::MAX_IF_EDGE_HZ,
        crate::channel::MAX_IF_EDGE_HZ,
    ),
    passband_hz: crate::channel::MIN_IF_PASSBAND_HZ,
    notch_width_hz: Bounds::new(
        crate::channel::MIN_IF_NOTCH_WIDTH_HZ,
        crate::channel::MAX_IF_NOTCH_WIDTH_HZ,
    ),
    notch_width_seed_hz: crate::channel::DEFAULT_IF_NOTCH_WIDTH_HZ,
};

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct SurveyLimits {
    pub cells: usize,
    pub cell_m: f64,
    pub metres_per_degree_lon: f64,
    pub metres_per_degree_lat: f64,
    pub min_cos_lat: f64,
}

pub const SURVEY_LIMITS: SurveyLimits = SurveyLimits {
    cells: crate::survey::MAX_SURVEY_CELLS,
    cell_m: crate::survey::SURVEY_CELL_M,
    metres_per_degree_lon: crate::survey::METRES_PER_DEGREE_LON,
    metres_per_degree_lat: crate::survey::METRES_PER_DEGREE_LAT,
    min_cos_lat: crate::survey::MIN_COS_LAT,
};

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct ScheduleLimits {
    pub windows: usize,
    pub minutes_per_day: u16,
    pub zone_len: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct RotatorLimits {
    pub tolerance_deg: Bounds<f64>,
    pub tolerance_seed_deg: f64,
    pub azimuth_deg: Bounds<f64>,
    pub heading_deg: Bounds<f64>,
    pub level_elevation_deg: f64,
    pub flip_elevation_deg: f64,
    pub gs232_baud: u32,
    pub winegard_baud: u32,
    pub rotctld_address: &'static str,
}

pub const ROTATOR_LIMITS: RotatorLimits = RotatorLimits {
    tolerance_deg: Bounds::new(
        crate::rotator::MIN_ROTATOR_TOLERANCE_DEG,
        crate::rotator::MAX_ROTATOR_TOLERANCE_DEG,
    ),
    tolerance_seed_deg: crate::rotator::DEFAULT_ROTATOR_TOLERANCE_DEG,
    azimuth_deg: Bounds::new(
        crate::rotator::MIN_ROTATOR_AZIMUTH_DEG,
        crate::rotator::MAX_ROTATOR_AZIMUTH_DEG,
    ),
    heading_deg: Bounds::new(0.0, crate::rotator::MAX_ROTATOR_HEADING_DEG),
    level_elevation_deg: crate::rotator::LEVEL_ELEVATION_DEG,
    flip_elevation_deg: crate::rotator::FLIP_ELEVATION_DEG,
    gs232_baud: crate::rotator::DEFAULT_GS232_BAUD,
    winegard_baud: crate::rotator::DEFAULT_WINEGARD_BAUD,
    rotctld_address: crate::rotator::DEFAULT_ROTCTLD_ADDRESS,
};

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct VoiceChatLimits {
    pub threshold_db: Bounds<f64>,
    pub threshold_seed_db: f64,
    pub hang_ms: Bounds<u32>,
    pub hang_seed_ms: u32,
    pub volume: Bounds<f64>,
    pub volume_seed: f64,
    pub channel_len: usize,
    pub allowed: usize,
    pub allowed_len: usize,
}

pub const VOICE_CHAT_LIMITS: VoiceChatLimits = VoiceChatLimits {
    threshold_db: Bounds::new(
        crate::voice_chat::MIN_VOX_THRESHOLD_DB,
        crate::voice_chat::MAX_VOX_THRESHOLD_DB,
    ),
    threshold_seed_db: crate::voice_chat::DEFAULT_VOX_THRESHOLD_DB,
    hang_ms: Bounds::new(0, crate::voice_chat::MAX_VOX_HANG_MS),
    hang_seed_ms: crate::voice_chat::DEFAULT_VOX_HANG_MS,
    volume: Bounds::new(
        crate::voice_chat::MIN_VOICE_VOLUME,
        crate::voice_chat::MAX_VOICE_VOLUME,
    ),
    volume_seed: crate::voice_chat::DEFAULT_VOICE_VOLUME,
    channel_len: crate::voice_chat::MAX_CHAT_CHANNEL_LEN,
    allowed: crate::voice_chat::MAX_CHAT_ALLOWED,
    allowed_len: crate::voice_chat::MAX_CHAT_ALLOWED_LEN,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct AccountLimits {
    pub name_len: usize,
    pub discord_nickname_len: usize,
    pub url_len: usize,
    pub secret_len: usize,
}

pub const ACCOUNT_LIMITS: AccountLimits = AccountLimits {
    name_len: crate::account::MAX_ACCOUNT_LEN,
    discord_nickname_len: crate::account::MAX_DISCORD_NICKNAME_LEN,
    url_len: crate::account::MAX_URL_LEN,
    secret_len: crate::account::MAX_SECRET_LEN,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct TrunkLimits {
    pub search_ranges: usize,
    pub search_candidates: usize,
    pub min_search_step_hz: u64,
    pub channel_map: usize,
    pub band_spacing_hz: Bounds<u64>,
    pub band_spacing_seed_hz: u64,
    pub talkgroups: usize,
    pub talkgroup_name_len: usize,
    pub radios: usize,
    pub radio_name_len: usize,
    pub auto_protocol: &'static str,
    pub hang_s: Bounds<u32>,
    pub hang_seed_s: u32,
}

pub const TRUNK_LIMITS: TrunkLimits = TrunkLimits {
    search_ranges: crate::patch::MAX_TRUNK_SEARCH_RANGES,
    search_candidates: crate::patch::MAX_TRUNK_SEARCH_CANDIDATES,
    min_search_step_hz: crate::patch::MIN_TRUNK_SEARCH_STEP_HZ,
    channel_map: crate::patch::MAX_TRUNK_CHANNEL_MAP,
    band_spacing_hz: Bounds::new(
        crate::patch::MIN_TRUNK_BAND_SPACING_HZ,
        crate::patch::MAX_TRUNK_BAND_SPACING_HZ,
    ),
    band_spacing_seed_hz: 12_500,
    talkgroups: crate::trunk::MAX_TRUNK_TALKGROUPS,
    talkgroup_name_len: crate::trunk::MAX_TALKGROUP_NAME_LEN,
    radios: crate::trunk::MAX_TRUNK_RADIOS,
    radio_name_len: crate::trunk::MAX_RADIO_NAME_LEN,
    auto_protocol: crate::trunk::AUTO_TRUNK_PROTOCOL,
    hang_s: Bounds::new(0, crate::trunk::MAX_TRUNK_HANG_S),
    hang_seed_s: crate::trunk::DEFAULT_TRUNK_HANG_S,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct PreRollLimits {
    pub seconds: Bounds<u32>,
    pub seed_s: u32,
    pub sample_bytes: u64,
}

pub const PRE_ROLL_LIMITS: PreRollLimits = PreRollLimits {
    seconds: Bounds::new(
        crate::preroll::MIN_PRE_ROLL_S,
        crate::preroll::MAX_PRE_ROLL_S,
    ),
    seed_s: crate::preroll::DEFAULT_PRE_ROLL_S,
    sample_bytes: crate::preroll::IQ_SAMPLE_BYTES,
};

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct TransmitLimits {
    pub level_db: Bounds<f64>,
    pub timeout_s: Bounds<u32>,
    pub microphone_rate_hz: u32,
    pub microphone_frame: usize,
}

pub const TRANSMIT_LIMITS: TransmitLimits = TransmitLimits {
    level_db: Bounds::new(crate::transmit::MIN_TRANSMIT_LEVEL_DB, 0.0),
    timeout_s: Bounds::new(1, crate::transmit::MAX_TRANSMIT_TIMEOUT_S),
    microphone_rate_hz: crate::transmit::MICROPHONE_RATE_HZ,
    microphone_frame: crate::transmit::MAX_MICROPHONE_FRAME,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct RecordingLimits {
    pub tags: usize,
    pub tag_len: usize,
    pub name_len: usize,
    pub note_len: usize,
}

pub const RECORDING_LIMITS: RecordingLimits = RecordingLimits {
    tags: crate::rest::MAX_RECORDING_TAGS,
    tag_len: crate::rest::MAX_RECORDING_TAG_LEN,
    name_len: crate::rest::MAX_RECORDING_NAME_LEN,
    note_len: crate::rest::MAX_RECORDING_NOTE_LEN,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct PositionLimits {
    pub nmea_baud: u32,
    pub nmea_interval_ms: u32,
    pub gpsd_address: &'static str,
}

pub const POSITION_LIMITS: PositionLimits = PositionLimits {
    nmea_baud: crate::position::DEFAULT_NMEA_BAUD,
    nmea_interval_ms: crate::position::DEFAULT_NMEA_UPDATE_INTERVAL_MS,
    gpsd_address: crate::position::DEFAULT_GPSD_ADDRESS,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct EventOutputLimits {
    pub postgres_table: &'static str,
}

pub const EVENT_OUTPUT_LIMITS: EventOutputLimits = EventOutputLimits {
    postgres_table: crate::event_output::DEFAULT_POSTGRES_TABLE,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct PresenceLimits {
    pub name_len: usize,
    pub pointer_rate_hz: u32,
}

pub const PRESENCE_LIMITS: PresenceLimits = PresenceLimits {
    name_len: crate::presence::MAX_PEER_NAME_LEN,
    pointer_rate_hz: crate::presence::POINTER_RATE_HZ,
};

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct ArrayLimits {
    pub lanes: Bounds<u32>,
    pub extent_m: f64,
    pub gain_db: Bounds<f64>,
    pub trim_db: Bounds<f64>,
    pub cal_offset_hz: Bounds<f64>,
    pub cal_bandwidth_hz: Bounds<f64>,
    pub cal_bandwidth_seed_hz: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct FusionLimits {
    pub fixed_half_life_s: u32,
    pub moving_half_life_s: u32,
    pub half_life_s: Bounds<u32>,
    pub half_life_seed_s: u32,
    pub extent_km: Bounds<f64>,
    pub probe_km: Bounds<f64>,
    pub min_confidence: Bounds<f32>,
    pub emitters: Bounds<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct BandLimits {
    pub offset_hz: Bounds<f64>,
    pub bandwidth_hz: Bounds<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct HuntLimits {
    pub beamwidth_deg: Bounds<f64>,
    pub front_back_db: Bounds<f64>,
    pub min_span_deg: Bounds<f64>,
    pub min_contrast_db: Bounds<f32>,
    pub mount_offset_deg: Bounds<f64>,
}

pub const ARRAY_LIMITS: ArrayLimits = ArrayLimits {
    lanes: Bounds::new(MIN_ARRAY_LANES, MAX_ARRAY_LANES),
    extent_m: MAX_ARRAY_EXTENT_M,
    gain_db: Bounds::new(MIN_ARRAY_GAIN_DB, MAX_ARRAY_GAIN_DB),
    trim_db: Bounds::new(-MAX_ARRAY_TRIM_DB, MAX_ARRAY_TRIM_DB),
    cal_offset_hz: Bounds::new(-MAX_CAL_OFFSET_HZ, MAX_CAL_OFFSET_HZ),
    cal_bandwidth_hz: Bounds::new(MIN_CAL_BANDWIDTH_HZ, MAX_CAL_BANDWIDTH_HZ),
    cal_bandwidth_seed_hz: DEFAULT_CAL_BANDWIDTH_HZ,
};

pub const FUSION_LIMITS: FusionLimits = FusionLimits {
    fixed_half_life_s: FUSION_FIXED_HALF_LIFE_S,
    moving_half_life_s: FUSION_MOVING_HALF_LIFE_S,
    half_life_s: Bounds::new(MIN_FUSION_HALF_LIFE_S, MAX_FUSION_HALF_LIFE_S),
    half_life_seed_s: DEFAULT_FUSION_HALF_LIFE_S,
    extent_km: Bounds::new(1.0, 100.0),
    probe_km: Bounds::new(0.5, 50.0),
    min_confidence: Bounds::new(0.0, 1.0),
    emitters: Bounds::new(1, MAX_FUSION_EMITTERS),
};

pub const HUNT_LIMITS: HuntLimits = HuntLimits {
    beamwidth_deg: Bounds::new(10.0, 180.0),
    front_back_db: Bounds::new(0.0, 40.0),
    min_span_deg: Bounds::new(60.0, 720.0),
    min_contrast_db: Bounds::new(1.0, 40.0),
    mount_offset_deg: Bounds::new(-180.0, 180.0),
};

pub const LIMITS: Limits = Limits {
    light_speed_m_s: LIGHT_SPEED_M_S,
    band_seed_hz: DEFAULT_BAND_HZ,
    spectrum_signal_margin_db: crate::frame::SPECTRUM_SIGNAL_MARGIN_DB,
    array: ARRAY_LIMITS,
    fusion: FUSION_LIMITS,
    range_doppler_db: Bounds::new(SURFACE_DB_MIN, SURFACE_DB_MAX),
    hunt: HUNT_LIMITS,
    presence: PRESENCE_LIMITS,
    rotator: ROTATOR_LIMITS,
    schedule: ScheduleLimits {
        windows: crate::schedule::MAX_SCHEDULE_WINDOWS,
        minutes_per_day: crate::schedule::MINUTES_PER_DAY,
        zone_len: crate::schedule::MAX_TIME_ZONE_LEN,
    },
    patch: PatchLimits {
        nodes: crate::patch::MAX_NODES,
        coord: crate::patch::MAX_COORD,
        wires: crate::patch::MAX_EDGES,
        streams: crate::patch::MAX_STREAMS,
        channels_per_radio: crate::patch::MAX_CHANNELS_PER_RADIO,
        monitors_per_radio: crate::patch::MAX_MONITORS_PER_RADIO,
    },
    scan: ScanLimits {
        targets: crate::scan::MAX_SCAN_TARGETS,
        sweep_dwell_ms: crate::monitor::SWEEP_DWELL_MS,
    },
    name_len: crate::workspace::MAX_NAME_LEN,
    note_len: crate::note::MAX_NOTE_LEN,
    filter: FilterLimits {
        kinds: crate::filter::MAX_FILTER_KINDS,
        ids: crate::filter::MAX_FILTER_IDS,
        duration_ms: crate::filter::MAX_FILTER_DURATION_MS,
        text_len: crate::filter::MAX_FILTER_TEXT_LEN,
    },
    message: MessageLimits {
        len: crate::message::MAX_MESSAGE_LEN,
        placeholders: crate::message::MESSAGE_PLACEHOLDERS,
    },
    channel_frequency_seed_hz: crate::channel::DEFAULT_FREQUENCY_HZ,
    audio: AUDIO_LIMITS,
    if_filter: IF_FILTER_LIMITS,
    survey: SURVEY_LIMITS,
    decoder_log_rows: crate::rest::MAX_DECODER_LOG_ROWS,
    workspace_state_version: crate::workspace_state::WORKSPACE_STATE_VERSION,
    workspace_snapshot_version: crate::workspace::WORKSPACE_SNAPSHOT_VERSION,
    voice_chat: VOICE_CHAT_LIMITS,
    account: ACCOUNT_LIMITS,
    trunk: TRUNK_LIMITS,
    pre_roll: PRE_ROLL_LIMITS,
    transmit: TRANSMIT_LIMITS,
    recording: RECORDING_LIMITS,
    position: POSITION_LIMITS,
    event_output: EVENT_OUTPUT_LIMITS,
};

pub fn generated() -> Result<String, serde_json::Error> {
    serde_json::to_string_pretty(&LIMITS)
}

#[cfg(test)]
mod tests;
