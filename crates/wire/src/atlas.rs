use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    Modulation,
    channel::{Control, SettingField},
    decode::EventKind,
    labelled,
    present::{
        EventPayload, Field, FieldValue, Presentation, Unit, count, face_fields, fields, number,
        percent, text, text_of,
    },
};

pub const MAX_EMITTERS: usize = 5_000;
pub const MAX_PANORAMA_POINTS: u32 = 2_048;
/// Rounds an emitter is seen in before it counts, so a spike is not an emitter.
pub const CONFIRM_ROUNDS: u32 = 2;
/// The fewest rounds in a row a known emitter is missed before it is gone.
pub const MIN_GONE_ROUNDS: u32 = 3;
pub const MAX_GONE_ROUNDS: u32 = 1_000;
/// How unlikely a run of misses has to be, by an emitter's own record, to call it gone.
const GONE_CHANCE: f64 = 0.01;
/// How far the level moves from the known one before it is a change.
pub const LEVEL_CHANGE_DB: f32 = 10.0;
/// How many times wider or narrower than known is a change.
pub const WIDTH_CHANGE: f64 = 2.0;
/// Rounds in a row a level or width has to differ before it is a change.
pub const CHANGE_ROUNDS: u32 = 3;
const MHZ: f64 = 1e6;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AtlasMode {
    Once,
    #[default]
    Learn,
    Watch,
}

labelled! {
    AtlasMode {
        Once => "Once": "One round over the band, then hold the picture",
        Learn => "Learn": "Every signal found becomes known",
        Watch => "Watch": "Report new, gone and changed signals",
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(default)]
pub struct AtlasParams {
    pub mode: AtlasMode,
}

impl AtlasParams {
    #[must_use]
    pub fn form() -> Vec<SettingField> {
        vec![SettingField::new(
            "mode",
            "Mode",
            Control::choice::<AtlasMode>(),
        )]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct AtlasNode {
    #[serde(default)]
    pub settings: AtlasParams,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum EmitterState {
    /// Seen, in too few rounds to count yet.
    #[default]
    Seen,
    New,
    Known,
    /// Missed lately, not for long enough to be gone.
    Quiet,
    Gone,
}

impl EmitterState {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Seen => "seen",
            Self::New => "new",
            Self::Known => "known",
            Self::Quiet => "quiet",
            Self::Gone => "gone",
        }
    }
}

/// One signal the atlas keeps: where it sits, what it is and how often it is there.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Emitter {
    pub id: u64,
    pub frequency_hz: f64,
    pub bandwidth_hz: f64,
    pub modulation: Modulation,
    /// What it is called: its protocol, else its modulation.
    #[serde(default)]
    pub label: String,
    /// The decoder that read it, else the best protocol match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    /// A decoder or a frame sync confirmed the protocol.
    #[serde(default)]
    pub confirmed: bool,
    pub snr_db: f32,
    pub first_seen: String,
    pub last_seen: String,
    pub rounds_seen: u32,
    /// Rounds that swept its frequency since it was first seen.
    pub rounds_looked: u32,
    /// Rounds in a row that swept its frequency and did not find it.
    #[serde(default)]
    pub missed: u32,
    #[serde(default)]
    pub known: bool,
    pub state: EmitterState,
}

impl Emitter {
    /// Whether `hz` falls inside its band.
    #[must_use]
    pub fn holds(&self, hz: f64) -> bool {
        (hz - self.frequency_hz).abs() <= self.bandwidth_hz / 2.0
    }

    /// The share of rounds it was found in. One round is added to those looked, so a short
    /// record never reads as always there.
    #[must_use]
    pub fn presence(&self) -> f64 {
        f64::from(self.rounds_seen) / f64::from(self.rounds_looked.max(self.rounds_seen) + 1)
    }

    /// Rounds in a row it has to be missed before it is gone: the shortest run its own record
    /// makes less likely than [`GONE_CHANCE`].
    #[must_use]
    pub fn gone_after(&self) -> u32 {
        let absent = 1.0 - self.presence();
        if absent <= 0.0 {
            return MIN_GONE_ROUNDS;
        }
        let rounds = (GONE_CHANCE.ln() / absent.ln()).ceil();
        if rounds.is_finite() {
            (rounds as u32).clamp(MIN_GONE_ROUNDS, MAX_GONE_ROUNDS)
        } else {
            MAX_GONE_ROUNDS
        }
    }

    /// What it is called by what is known of it now: its protocol, else its modulation.
    #[must_use]
    pub fn name(&self) -> String {
        self.protocol
            .clone()
            .unwrap_or_else(|| self.modulation.label().to_owned())
    }

    fn rows(&self) -> [(&'static str, &'static str, Option<FieldValue>); 9] {
        [
            (
                "frequency",
                "Frequency",
                number(Some(self.frequency_hz), Unit::Hz, 0),
            ),
            (
                "bandwidth",
                "Bandwidth",
                number(Some(self.bandwidth_hz), Unit::Hz, 0),
            ),
            ("modulation", "Modulation", text_of(self.modulation.label())),
            ("protocol", "Protocol", text(self.protocol.as_deref())),
            ("snr", "SNR", number(Some(self.snr_db), Unit::Db, 1)),
            ("on", "On", percent(self.presence() as f32)),
            ("first_seen", "First seen", time(&self.first_seen)),
            ("last_seen", "Last seen", time(&self.last_seen)),
            ("state", "State", text_of(self.state.label())),
        ]
    }
}

fn time(at: &str) -> Option<FieldValue> {
    (!at.is_empty()).then(|| FieldValue::Time(at.to_owned()))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    #[default]
    New,
    Gone,
    Back,
    Changed,
}

impl Change {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Gone => "gone",
            Self::Back => "back",
            Self::Changed => "changed",
        }
    }
}

/// What an atlas tells about one emitter: that it is new, gone, back or not what it was.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct EmitterChange {
    pub change: Change,
    pub emitter: Emitter,
    /// What changed, from what to what.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl EmitterChange {
    #[must_use]
    pub fn summary(&self) -> String {
        let mut summary = format!(
            "{} · {:.4} MHz · {}",
            self.change.label(),
            self.emitter.frequency_hz / MHZ,
            self.emitter.name()
        );
        if let Some(detail) = &self.detail {
            summary.push_str(" · ");
            summary.push_str(detail);
        }
        summary
    }
}

impl EventPayload for EmitterChange {
    fn present(&self, _kind: &EventKind) -> Presentation {
        let mut rows = vec![("change", "Change", text_of(self.change.label()))];
        rows.extend(self.emitter.rows());
        rows.push(("detail", "Detail", text(self.detail.as_deref())));
        Presentation {
            fields: fields(&rows),
            ..Presentation::of(self.summary())
        }
    }

    fn merge(&mut self, newer: &Self) {
        self.clone_from(newer);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AtlasAction {
    /// Forgets every emitter and the panorama.
    Clear,
    /// Takes an emitter as known, so it is no longer new.
    Know { id: u64 },
    /// Drops an emitter. Seen again, it is new again.
    Forget { id: u64 },
}

/// What an atlas is doing with what reaches it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AtlasPhase {
    #[default]
    Waiting,
    /// Taking the one round of [`AtlasMode::Once`].
    Sweeping,
    Learning,
    Watching,
    /// The round of [`AtlasMode::Once`] is taken and the picture held.
    Held,
}

impl AtlasPhase {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Sweeping => "sweeping",
            Self::Learning => "learning",
            Self::Watching => "watching",
            Self::Held => "held",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct AtlasStatus {
    pub node: String,
    pub mode: AtlasMode,
    pub phase: AtlasPhase,
    /// Rounds taken in.
    pub round: u64,
    /// Moves whenever the emitters change.
    pub revision: u64,
    /// Moves whenever the panorama changes.
    #[serde(default)]
    pub sweeps: u64,
    pub emitters: u32,
    pub fresh: u32,
    pub gone: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_hz: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_hz: Option<f64>,
    /// Events lost on the way in.
    #[serde(default)]
    pub dropped: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// What the node waits for, never a fault: a wire, a setting or data still to come.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub readouts: Vec<Field>,
}

impl AtlasStatus {
    #[must_use]
    pub fn with_readouts(mut self) -> Self {
        self.readouts = face_fields(&[
            ("phase", "State", text_of(self.phase.label())),
            ("round", "Round", count(u32::try_from(self.round).ok())),
            ("emitters", "Signals", count(Some(self.emitters))),
            ("fresh", "New", count(Some(self.fresh))),
            ("gone", "Gone", count(Some(self.gone))),
        ]);
        self
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct AtlasEmitters {
    pub revision: u64,
    pub emitters: Vec<Emitter>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PanoramaQuery {
    pub start_hz: Option<f64>,
    pub stop_hz: Option<f64>,
    /// Bins wanted, at most [`MAX_PANORAMA_POINTS`].
    pub points: Option<u32>,
}

/// A stretch of the swept band, reduced to the bins asked for. A bin never swept is empty.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct AtlasPanorama {
    pub first_hz: f64,
    pub step_hz: f64,
    /// Peak of the newest round, in dBFS.
    pub latest: Vec<Option<f32>>,
    /// Peak of every round.
    pub hold: Vec<Option<f32>>,
    /// Share of rounds that found the bin over the noise.
    pub occupancy: Vec<Option<f32>>,
}

#[cfg(test)]
mod tests;
