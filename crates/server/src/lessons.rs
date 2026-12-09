use sdrmm_wire::{LessonInfo, LessonStep};
use serde::Deserialize;

use crate::packed::{inflate, packed_data};

struct LessonPack {
    id: &'static str,
    body: &'static [u8],
}

/// The course, in the order it is taught. A new lesson is a JSON file under `data/lessons/` and
/// an entry here; the frontend renders and checks every lesson declaratively.
static LESSONS: &[LessonPack] = &[
    LessonPack {
        id: "first-signal",
        body: packed_data!("lessons/first-signal.json"),
    },
    LessonPack {
        id: "multi-channel",
        body: packed_data!("lessons/multi-channel.json"),
    },
    LessonPack {
        id: "rack-workflow",
        body: packed_data!("lessons/rack-workflow.json"),
    },
    LessonPack {
        id: "event-filter",
        body: packed_data!("lessons/event-filter.json"),
    },
];

#[derive(Deserialize)]
struct LessonDocument {
    id: String,
    version: u32,
    name: String,
    summary: String,
    minutes: u32,
    steps: Vec<LessonStep>,
    workspace: serde_json::Value,
}

impl LessonDocument {
    fn info(self) -> LessonInfo {
        LessonInfo {
            id: self.id,
            version: self.version,
            name: self.name,
            summary: self.summary,
            minutes: self.minutes,
            steps: self.steps,
        }
    }
}

#[derive(Debug)]
pub(crate) enum LessonError {
    Unknown(String),
    Malformed { id: String, detail: String },
}

impl std::fmt::Display for LessonError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unknown(id) => write!(f, "no such lesson: {id}"),
            Self::Malformed { id, detail } => write!(f, "the {id} lesson is malformed: {detail}"),
        }
    }
}

impl std::error::Error for LessonError {}

fn parse(id: &str, body: &[u8]) -> Result<LessonDocument, LessonError> {
    let malformed = |detail: String| LessonError::Malformed {
        id: id.to_owned(),
        detail,
    };
    let raw = inflate(body).map_err(|err| malformed(err.to_string()))?;
    let doc: LessonDocument =
        serde_json::from_slice(&raw).map_err(|err| malformed(err.to_string()))?;
    if doc.id != id {
        return Err(malformed(format!(
            "id mismatch: expected {id}, got {}",
            doc.id
        )));
    }
    Ok(doc)
}

pub(crate) fn all() -> Result<Vec<LessonInfo>, LessonError> {
    LESSONS
        .iter()
        .map(|pack| Ok(parse(pack.id, pack.body)?.info()))
        .collect()
}

pub(crate) fn workspace(id: &str) -> Result<serde_json::Value, LessonError> {
    let pack = LESSONS
        .iter()
        .find(|pack| pack.id == id)
        .ok_or_else(|| LessonError::Unknown(id.to_owned()))?;
    Ok(parse(pack.id, pack.body)?.workspace)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use sdrmm_wire::{ExampleNeeds, WorkspaceExport};

    use super::*;

    #[test]
    fn every_lesson_parses_and_lists() {
        let listed = all().expect("lessons list");
        assert_eq!(listed.len(), LESSONS.len());
    }

    #[test]
    fn ids_are_unique_and_match_filenames() {
        let mut seen = BTreeSet::new();
        for pack in LESSONS {
            assert!(seen.insert(pack.id), "duplicate lesson id {}", pack.id);
            let path = format!("data/lessons/{}.json", pack.id);
            assert!(std::path::Path::new(&path).exists(), "missing {path}");
        }
    }

    #[test]
    fn every_lesson_has_version_and_unique_steps() {
        for lesson in all().expect("lessons list") {
            assert!(lesson.version >= 1, "{} version must be >= 1", lesson.id);
            assert!(!lesson.steps.is_empty(), "{} has no steps", lesson.id);
            let mut step_ids = BTreeSet::new();
            for step in &lesson.steps {
                assert!(
                    step_ids.insert(step.id.as_str()),
                    "{} has duplicate step {}",
                    lesson.id,
                    step.id
                );
            }
        }
    }

    #[test]
    fn every_lesson_workspace_is_valid_compiles_and_needs_no_hardware() {
        for pack in LESSONS {
            let doc = workspace(pack.id).expect("lesson workspace");
            let parsed: WorkspaceExport = crate::json::from_value(&doc).expect("valid export");
            parsed.snapshot.validate().expect("valid snapshot");
            sdrmm_wire::patch::resolve::compile(&parsed.snapshot.graph, &Default::default())
                .expect("compiles cleanly");
            let needs = ExampleNeeds::of(&parsed.snapshot.graph, &parsed.state);
            assert_eq!(needs.radios, 0, "{} must need no radio", pack.id);
            assert_eq!(needs.recordings, 0, "{} must need no recording", pack.id);
        }
    }

    #[test]
    fn unknown_lesson_returns_unknown_error() {
        assert!(matches!(workspace("nope"), Err(LessonError::Unknown(_))));
    }
}
