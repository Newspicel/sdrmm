use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

pub const AUDIO_RATE_HZ: u32 = 48_000;

pub const MAX_AUDIO_NOTCHES: usize = 4;

pub const MIN_BLANKER_THRESHOLD: f32 = 1.5;
pub const MAX_BLANKER_THRESHOLD: f32 = 20.0;
pub const MIN_CLICK_THRESHOLD: f32 = 2.0;
pub const MAX_CLICK_THRESHOLD: f32 = 20.0;
pub const MIN_AUDIO_TONE_HZ: f64 = 30.0;
pub const MAX_AUDIO_TONE_HZ: f64 = 20_000.0;
pub const MIN_NOTCH_WIDTH_HZ: f64 = 10.0;
pub const MAX_NOTCH_WIDTH_HZ: f64 = 2_000.0;
pub const DENOISE_MODELS_PREFIX: &str = "denoise/v1";
pub const DENOISE_MODELS_URL: &str = "https://downloads.sdrmm.com/denoise/v1";

pub const DEFAULT_BLANKER_THRESHOLD: f32 = 5.0;
pub const DEFAULT_DENOISE_STRENGTH: f32 = 0.5;
pub const DEFAULT_CLICK_THRESHOLD: f32 = 6.0;
pub const DEFAULT_FILTER_LOW_HZ: f64 = 300.0;
pub const DEFAULT_FILTER_HIGH_HZ: f64 = 3_000.0;
pub const DEFAULT_NOTCH_WIDTH_HZ: f64 = 100.0;
pub const DEFAULT_NOTCH_FREQ_HZ: f64 = 1_000.0;
pub const MIN_COMPRESSOR_THRESHOLD_DB: f32 = -60.0;
pub const MAX_COMPRESSOR_THRESHOLD_DB: f32 = 0.0;
pub const MIN_COMPRESSOR_RATIO: f32 = 1.0;
pub const MAX_COMPRESSOR_RATIO: f32 = 20.0;
pub const DEFAULT_COMPRESSOR_THRESHOLD_DB: f32 = -24.0;
pub const DEFAULT_COMPRESSOR_RATIO: f32 = 3.0;
pub const MIN_PEAK_GAIN_DB: f64 = 1.0;
pub const MAX_PEAK_GAIN_DB: f64 = 24.0;
pub const DEFAULT_PEAK_FREQ_HZ: f64 = 700.0;
pub const DEFAULT_PEAK_WIDTH_HZ: f64 = 100.0;
pub const DEFAULT_PEAK_GAIN_DB: f64 = 12.0;

const fn default_blanker_threshold() -> f32 {
    DEFAULT_BLANKER_THRESHOLD
}

const fn default_denoise_strength() -> f32 {
    DEFAULT_DENOISE_STRENGTH
}

const fn default_click_threshold() -> f32 {
    DEFAULT_CLICK_THRESHOLD
}

const fn default_filter_low_hz() -> f64 {
    DEFAULT_FILTER_LOW_HZ
}

const fn default_filter_high_hz() -> f64 {
    DEFAULT_FILTER_HIGH_HZ
}

const fn default_notch_width_hz() -> f64 {
    DEFAULT_NOTCH_WIDTH_HZ
}

const fn default_notch_freq_hz() -> f64 {
    DEFAULT_NOTCH_FREQ_HZ
}

const fn default_compressor_threshold_db() -> f32 {
    DEFAULT_COMPRESSOR_THRESHOLD_DB
}

const fn default_compressor_ratio() -> f32 {
    DEFAULT_COMPRESSOR_RATIO
}

const fn default_peak_freq_hz() -> f64 {
    DEFAULT_PEAK_FREQ_HZ
}

const fn default_peak_width_hz() -> f64 {
    DEFAULT_PEAK_WIDTH_HZ
}

const fn default_peak_gain_db() -> f64 {
    DEFAULT_PEAK_GAIN_DB
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct NoiseBlankerSettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_blanker_threshold")]
    pub threshold: f32,
}

impl Default for NoiseBlankerSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            threshold: default_blanker_threshold(),
        }
    }
}

impl NoiseBlankerSettings {
    pub fn validate(&self) -> Result<(), String> {
        if self.threshold.is_finite()
            && (MIN_BLANKER_THRESHOLD..=MAX_BLANKER_THRESHOLD).contains(&self.threshold)
        {
            Ok(())
        } else {
            Err(format!(
                "noise blanker threshold must be in {MIN_BLANKER_THRESHOLD}..={MAX_BLANKER_THRESHOLD}, got {}",
                self.threshold
            ))
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DenoiseMode {
    #[default]
    Spectral,
    Neural,
}

#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    ToSchema,
)]
pub enum DenoiseModel {
    #[default]
    #[serde(rename = "dpdfnet2_8khz")]
    Dpdfnet2,
    #[serde(rename = "dpdfnet8_8khz")]
    Dpdfnet8,
}

impl DenoiseModel {
    pub const ALL: [Self; 2] = [Self::Dpdfnet2, Self::Dpdfnet8];

    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Dpdfnet2 => "dpdfnet2_8khz",
            Self::Dpdfnet8 => "dpdfnet8_8khz",
        }
    }

    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|model| model.name() == name)
    }

    #[must_use]
    pub fn file_name(self) -> String {
        format!("{}.sdrmmnn", self.name())
    }

    #[must_use]
    pub fn url(self) -> String {
        format!("{DENOISE_MODELS_URL}/{}", self.file_name())
    }

    #[must_use]
    pub fn artifact(self) -> ModelArtifact {
        let (bytes, sha256) = match self {
            Self::Dpdfnet2 => (
                5_090_797,
                "a7863b2a439386e0aa888745b0da67c4571325346b810eb6251ae22d792b6e00",
            ),
            Self::Dpdfnet8 => (
                7_282_645,
                "9a9acae4e956ecf11e08b3aa961b1adede0ab7a3abe7c2343d27e024472d96f2",
            ),
        };
        ModelArtifact { bytes, sha256 }
    }
}

/// A downloadable model file's exact size and SHA-256, so a download is checked before use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelArtifact {
    pub bytes: u64,
    pub sha256: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ModelState {
    Missing,
    Downloading { received: u64 },
    Ready,
    Failed { error: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DenoiseModelStatus {
    pub model: DenoiseModel,
    pub bytes: u64,
    #[serde(flatten)]
    pub state: ModelState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DenoiseModelsResponse {
    pub models: Vec<DenoiseModelStatus>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DenoiseSettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub mode: DenoiseMode,
    #[serde(default)]
    pub model: DenoiseModel,
    #[serde(default = "default_denoise_strength")]
    pub strength: f32,
}

impl Default for DenoiseSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: DenoiseMode::default(),
            model: DenoiseModel::default(),
            strength: default_denoise_strength(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ClickRemovalSettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_click_threshold")]
    pub threshold: f32,
}

impl Default for ClickRemovalSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            threshold: default_click_threshold(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct NotchSettings {
    #[serde(default = "default_notch_freq_hz")]
    pub freq_hz: f64,
    #[serde(default = "default_notch_width_hz")]
    pub width_hz: f64,
}

impl Default for NotchSettings {
    fn default() -> Self {
        Self {
            freq_hz: default_notch_freq_hz(),
            width_hz: default_notch_width_hz(),
        }
    }
}

/// Brings the peaks of a talker down so the whole of what they say carries, instead of the
/// loudest word alone.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct CompressorSettings {
    #[serde(default)]
    pub enabled: bool,
    /// The level the ratio starts working above.
    #[serde(default = "default_compressor_threshold_db")]
    pub threshold_db: f32,
    /// How much of what rises over the threshold is kept: 4 lets a quarter of it through.
    #[serde(default = "default_compressor_ratio")]
    pub ratio: f32,
}

impl Default for CompressorSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            threshold_db: default_compressor_threshold_db(),
            ratio: default_compressor_ratio(),
        }
    }
}

impl CompressorSettings {
    fn validate(&self) -> Result<(), String> {
        if !self.threshold_db.is_finite()
            || !(MIN_COMPRESSOR_THRESHOLD_DB..=MAX_COMPRESSOR_THRESHOLD_DB)
                .contains(&self.threshold_db)
        {
            return Err(format!(
                "compressor threshold must be in {MIN_COMPRESSOR_THRESHOLD_DB}..={MAX_COMPRESSOR_THRESHOLD_DB} dB, got {}",
                self.threshold_db
            ));
        }
        if !self.ratio.is_finite()
            || !(MIN_COMPRESSOR_RATIO..=MAX_COMPRESSOR_RATIO).contains(&self.ratio)
        {
            return Err(format!(
                "compressor ratio must be in {MIN_COMPRESSOR_RATIO}..={MAX_COMPRESSOR_RATIO}, got {}",
                self.ratio
            ));
        }
        Ok(())
    }
}

/// A bell that lifts one tone, a CW note or a data carrier, out of the rest.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct PeakSettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_peak_freq_hz")]
    pub freq_hz: f64,
    #[serde(default = "default_peak_width_hz")]
    pub width_hz: f64,
    #[serde(default = "default_peak_gain_db")]
    pub gain_db: f64,
}

impl Default for PeakSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            freq_hz: default_peak_freq_hz(),
            width_hz: default_peak_width_hz(),
            gain_db: default_peak_gain_db(),
        }
    }
}

impl PeakSettings {
    fn validate(&self) -> Result<(), String> {
        check_tone_hz("peak frequency", self.freq_hz)?;
        check_width_hz("peak width", self.width_hz)?;
        if self.gain_db.is_finite() && (MIN_PEAK_GAIN_DB..=MAX_PEAK_GAIN_DB).contains(&self.gain_db)
        {
            Ok(())
        } else {
            Err(format!(
                "peak gain must be in {MIN_PEAK_GAIN_DB}..={MAX_PEAK_GAIN_DB} dB, got {}",
                self.gain_db
            ))
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct AudioFilterSettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_filter_low_hz")]
    pub low_hz: f64,
    #[serde(default = "default_filter_high_hz")]
    pub high_hz: f64,
}

impl Default for AudioFilterSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            low_hz: default_filter_low_hz(),
            high_hz: default_filter_high_hz(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AudioAgcMode {
    #[default]
    Off,
    Slow,
    Medium,
    Fast,
}

impl AudioAgcMode {
    #[must_use]
    pub fn time_constants_s(self) -> Option<(f32, f32)> {
        match self {
            Self::Off => None,
            Self::Slow => Some((0.01, 2.0)),
            Self::Medium => Some((0.005, 0.5)),
            Self::Fast => Some((0.002, 0.1)),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct AudioProcessing {
    #[serde(default)]
    pub click_removal: ClickRemovalSettings,
    #[serde(default)]
    pub filter: AudioFilterSettings,
    #[serde(default)]
    pub notches: Vec<NotchSettings>,
    #[serde(default)]
    pub peak: PeakSettings,
    #[serde(default)]
    pub auto_notch: bool,
    #[serde(default)]
    pub denoise: DenoiseSettings,
    #[serde(default)]
    pub compressor: CompressorSettings,
    #[serde(default)]
    pub agc: AudioAgcMode,
}

impl AudioProcessing {
    #[must_use]
    pub fn is_off(&self) -> bool {
        *self == Self::default()
    }

    #[must_use]
    pub fn is_active(&self) -> bool {
        self.click_removal.enabled
            || self.filter.enabled
            || !self.notches.is_empty()
            || self.peak.enabled
            || self.auto_notch
            || self.denoise.enabled
            || self.compressor.enabled
            || self.agc != AudioAgcMode::Off
    }

    pub fn validate(&self) -> Result<(), String> {
        if !self.click_removal.threshold.is_finite()
            || !(MIN_CLICK_THRESHOLD..=MAX_CLICK_THRESHOLD).contains(&self.click_removal.threshold)
        {
            return Err(format!(
                "click removal threshold must be in {MIN_CLICK_THRESHOLD}..={MAX_CLICK_THRESHOLD}, got {}",
                self.click_removal.threshold
            ));
        }
        if !self.denoise.strength.is_finite() || !(0.0..=1.0).contains(&self.denoise.strength) {
            return Err(format!(
                "noise reduction strength must be in 0.0..=1.0, got {}",
                self.denoise.strength
            ));
        }
        check_tone_hz("audio filter low cut", self.filter.low_hz)?;
        check_tone_hz("audio filter high cut", self.filter.high_hz)?;
        if self.filter.low_hz >= self.filter.high_hz {
            return Err(format!(
                "audio filter low cut {} Hz must sit below its high cut {} Hz",
                self.filter.low_hz, self.filter.high_hz
            ));
        }
        if self.notches.len() > MAX_AUDIO_NOTCHES {
            return Err(format!(
                "audio FX carries at most {MAX_AUDIO_NOTCHES} notches, got {}",
                self.notches.len()
            ));
        }
        for notch in &self.notches {
            check_tone_hz("notch frequency", notch.freq_hz)?;
            check_width_hz("notch width", notch.width_hz)?;
        }
        self.compressor.validate()?;
        self.peak.validate()
    }
}

/// Where a route's audio starts: a channel the engine runs, or a voice the server carries into
/// the patch (a microphone, a voice chat), named by its node.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(tag = "from", rename_all = "snake_case")]
pub enum AudioFrom {
    Channel {
        device_set: u32,
        channel: u32,
    },
    /// Only a wire makes one, through `Feed::audio_routes`.
    #[non_exhaustive]
    Voice {
        node: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
pub struct AudioRoute {
    pub from: AudioFrom,
    /// The node whose Audio FX chain the audio passes, while that chain is on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fx: Option<String>,
}

impl AudioRoute {
    #[must_use]
    pub const fn channel(device_set: u32, channel: u32) -> Self {
        Self {
            from: AudioFrom::Channel {
                device_set,
                channel,
            },
            fx: None,
        }
    }

    #[must_use]
    pub(crate) fn voice(node: &str) -> Self {
        Self {
            from: AudioFrom::Voice {
                node: node.to_owned(),
            },
            fx: None,
        }
    }

    #[must_use]
    pub fn through(self, fx: Option<String>) -> Self {
        Self { fx, ..self }
    }

    /// The channel this route taps, or None for a voice.
    #[must_use]
    pub const fn channel_addr(&self) -> Option<(u32, u32)> {
        match &self.from {
            AudioFrom::Channel {
                device_set,
                channel,
            } => Some((*device_set, *channel)),
            AudioFrom::Voice { .. } => None,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self
            .fx
            .as_ref()
            .is_some_and(|node| node.is_empty() || node.len() > crate::patch::MAX_NODE_ID_LEN)
        {
            return Err("an audio FX node id is empty or too long".to_owned());
        }
        if let AudioFrom::Voice { node } = &self.from
            && (node.is_empty() || node.len() > crate::patch::MAX_NODE_ID_LEN)
        {
            return Err("a voice node id is empty or too long".to_owned());
        }
        Ok(())
    }
}

fn check_width_hz(what: &str, hz: f64) -> Result<(), String> {
    if hz.is_finite() && (MIN_NOTCH_WIDTH_HZ..=MAX_NOTCH_WIDTH_HZ).contains(&hz) {
        Ok(())
    } else {
        Err(format!(
            "{what} must be in {MIN_NOTCH_WIDTH_HZ}..={MAX_NOTCH_WIDTH_HZ} Hz, got {hz}"
        ))
    }
}

fn check_tone_hz(what: &str, hz: f64) -> Result<(), String> {
    if hz.is_finite() && (MIN_AUDIO_TONE_HZ..=MAX_AUDIO_TONE_HZ).contains(&hz) {
        Ok(())
    } else {
        Err(format!(
            "{what} must be in {MIN_AUDIO_TONE_HZ}..={MAX_AUDIO_TONE_HZ} Hz, got {hz}"
        ))
    }
}

/// The sound cards a speaker can play on at the server, by the names their system gives them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ServerOutputsResponse {
    pub outputs: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_object_is_every_stage_off() {
        let parsed: AudioProcessing = serde_json::from_str("{}").expect("defaults parse");
        assert_eq!(parsed, AudioProcessing::default());
        assert!(!parsed.is_active());
        parsed.validate().expect("the default chain is valid");
    }

    #[test]
    fn a_route_that_names_no_fx_is_the_channel_itself() {
        let parsed: AudioRoute =
            serde_json::from_str(r#"{"from":{"from":"channel","device_set":1,"channel":2}}"#)
                .expect("parses");
        assert_eq!(parsed, AudioRoute::channel(1, 2));
        parsed.validate().expect("a bare channel route is valid");
    }

    #[test]
    fn a_route_through_a_blank_fx_node_is_refused() {
        let blank = AudioRoute {
            fx: Some(String::new()),
            ..AudioRoute::channel(0, 0)
        };
        assert!(blank.validate().is_err());
        assert!(AudioRoute::voice("").validate().is_err());
        AudioRoute::voice("mic")
            .validate()
            .expect("a named voice is valid");
    }

    #[test]
    fn a_denoiser_that_names_no_mode_is_spectral() {
        let parsed: DenoiseSettings =
            serde_json::from_str(r#"{"enabled":true,"strength":0.4}"#).expect("parses");
        assert_eq!(parsed.mode, DenoiseMode::Spectral);
        let neural: DenoiseSettings = serde_json::from_str(r#"{"mode":"neural"}"#).expect("parses");
        assert_eq!(neural.mode, DenoiseMode::Neural);
        assert_eq!(neural.model, DenoiseModel::Dpdfnet2);
        let best: DenoiseSettings =
            serde_json::from_str(r#"{"mode":"neural","model":"dpdfnet8_8khz"}"#).expect("parses");
        assert_eq!(best.model, DenoiseModel::Dpdfnet8);
    }

    #[test]
    fn every_model_url_names_the_upload_prefix() {
        for model in DenoiseModel::ALL {
            assert!(model.url().starts_with(&format!("{DENOISE_MODELS_URL}/")));
        }
        assert!(DENOISE_MODELS_URL.ends_with(DENOISE_MODELS_PREFIX));
    }

    #[test]
    fn every_model_name_parses_back() {
        for model in DenoiseModel::ALL {
            assert_eq!(DenoiseModel::from_name(model.name()), Some(model));
            let json = serde_json::to_string(&model).expect("serializes");
            assert_eq!(json, format!("\"{}\"", model.name()));
        }
    }

    #[test]
    fn a_model_status_names_its_state_flat() {
        let status = DenoiseModelStatus {
            model: DenoiseModel::Dpdfnet8,
            bytes: 10,
            state: ModelState::Downloading { received: 4 },
        };
        assert_eq!(
            serde_json::to_value(&status).expect("serializes"),
            serde_json::json!({"model": "dpdfnet8_8khz", "bytes": 10, "state": "downloading", "received": 4})
        );
    }

    #[test]
    fn a_blanker_threshold_outside_its_range_is_named() {
        NoiseBlankerSettings::default()
            .validate()
            .expect("the default blanker is valid");
        for threshold in [0.5, f32::NAN, 50.0] {
            let blanker = NoiseBlankerSettings {
                enabled: true,
                threshold,
            };
            assert!(blanker.validate().is_err(), "{threshold} was accepted");
        }
    }

    #[test]
    fn every_stage_counts_as_active_on_its_own() {
        let stages: [fn(&mut AudioProcessing); 7] = [
            |a| a.click_removal.enabled = true,
            |a| a.filter.enabled = true,
            |a| a.notches.push(NotchSettings::default()),
            |a| a.peak.enabled = true,
            |a| a.auto_notch = true,
            |a| a.denoise.enabled = true,
            |a| a.agc = AudioAgcMode::Slow,
        ];
        for stage in stages {
            let mut chain = AudioProcessing::default();
            stage(&mut chain);
            assert!(chain.is_active(), "{chain:?}");
            chain.validate().expect("a stage's own default is valid");
        }
    }

    type Break = (fn(&mut AudioProcessing), &'static str);

    #[test]
    fn out_of_range_settings_are_named_rather_than_clamped() {
        let bad: [Break; 11] = [
            (|a| a.click_removal.threshold = 1.0, "click threshold"),
            (|a| a.click_removal.threshold = f32::NAN, "click nan"),
            (|a| a.denoise.strength = 1.5, "strength"),
            (|a| a.filter.low_hz = 5.0, "low cut"),
            (|a| a.filter.high_hz = 200.0, "crossed cuts"),
            (
                |a| a.notches = vec![NotchSettings::default(); MAX_AUDIO_NOTCHES + 1],
                "too many notches",
            ),
            (
                |a| {
                    a.notches = vec![NotchSettings {
                        freq_hz: 1_000.0,
                        width_hz: 5_000.0,
                    }];
                },
                "notch width",
            ),
            (|a| a.peak.freq_hz = 5.0, "peak frequency"),
            (|a| a.peak.width_hz = 1.0, "peak width"),
            (|a| a.peak.gain_db = 30.0, "peak gain"),
            (|a| a.peak.gain_db = f64::NAN, "peak nan"),
        ];
        for (break_it, what) in bad {
            let mut chain = AudioProcessing::default();
            break_it(&mut chain);
            assert!(chain.validate().is_err(), "{what} was accepted");
        }
    }

    #[test]
    fn agc_speeds_are_ordered_and_off_has_none() {
        assert_eq!(AudioAgcMode::Off.time_constants_s(), None);
        let releases: Vec<f32> = [AudioAgcMode::Slow, AudioAgcMode::Medium, AudioAgcMode::Fast]
            .iter()
            .map(|m| m.time_constants_s().expect("a speed has constants").1)
            .collect();
        assert!(
            releases[0] > releases[1] && releases[1] > releases[2],
            "{releases:?}"
        );
    }
}
