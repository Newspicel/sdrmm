use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{AudioProcessing, PlaybackStatus, device::MAX_RECORDING_STEM_LEN};

/// What every file of the audio library ends in.
pub const AUDIO_FILE_SUFFIX: &str = ".wav";

/// Whether `file` names a file of the audio library: a plain WAV name, never a path.
#[must_use]
pub fn audio_file_valid(file: &str) -> bool {
    file.strip_suffix(AUDIO_FILE_SUFFIX).is_some_and(|stem| {
        !stem.is_empty()
            && stem.len() <= MAX_RECORDING_STEM_LEN
            && !stem.contains(['/', '\\', '\0'])
    })
}

/// Plays a file of the audio library onto its wires.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default)]
pub struct AudioFileNode {
    /// The file by name, None until one is picked.
    pub file: Option<String>,
    /// Starts over at the end instead of stopping.
    pub looping: bool,
    #[serde(skip_serializing_if = "AudioProcessing::is_off")]
    pub audio: AudioProcessing,
}

impl AudioFileNode {
    #[must_use]
    pub fn valid(&self) -> bool {
        self.file.as_deref().is_none_or(audio_file_valid)
    }
}

/// What an Audio file node plays now.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct AudioFileStatus {
    pub node: String,
    /// Where the open file stands, in its own frames. None while no file is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playback: Option<PlaybackStatus>,
    /// Frames a second of the open file, 0 while none is open.
    pub sample_rate: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_a_plain_wav_name() {
        for good in ["jingle.wav", "20261001T223105Z_MIC.wav", "a..b.wav"] {
            assert!(audio_file_valid(good), "{good}");
        }
        let long = format!("{}.wav", "x".repeat(MAX_RECORDING_STEM_LEN + 1));
        for bad in [
            "", ".wav", "a.mp3", "../a.wav", "a\\b.wav", "a\0.wav", &long,
        ] {
            assert!(!audio_file_valid(bad), "{bad:?}");
        }
    }

    #[test]
    fn a_new_node_has_no_file_and_is_valid() {
        let node: AudioFileNode = serde_json::from_str("{}").expect("defaults");
        assert_eq!(node, AudioFileNode::default());
        assert!(node.valid());
        let outside = AudioFileNode {
            file: Some("../secret.wav".to_owned()),
            ..node
        };
        assert!(!outside.valid());
    }
}
