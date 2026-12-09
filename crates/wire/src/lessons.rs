use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{EventKind, FilterMode, NodeKind, Tuning};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LessonView {
    Patch,
    Rack,
}

const fn one() -> u32 {
    1
}

/// Declarative predicate evaluated against live workspace state so new interactive lessons need
/// no custom frontend code.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LessonCheck {
    HasNode {
        node_kind: NodeKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        channel_type: Option<String>,
        #[serde(default = "one")]
        min_count: u32,
    },
    HasEdge {
        from_kind: NodeKind,
        from_port: String,
        to_kind: NodeKind,
        to_port: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_channel_type: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to_channel_type: Option<String>,
        #[serde(default = "one")]
        min_count: u32,
    },
    EventFilterRule {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<FilterMode>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_rules: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        has_kind: Option<EventKind>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        has_position: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        has_contains: Option<bool>,
    },
    PinnedInRack {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        node_kind: Option<NodeKind>,
        #[serde(default = "one")]
        min_count: u32,
    },
    ViewIs {
        view: LessonView,
    },
    Inspecting {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        node_kind: Option<NodeKind>,
    },
    DeviceTuning {
        tuning: Tuning,
    },
    SpeakerListening,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LessonStep {
    pub id: String,
    pub title: String,
    pub instruction: String,
    pub hint: String,
    pub check: LessonCheck,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LessonInfo {
    pub id: String,
    pub version: u32,
    pub name: String,
    pub summary: String,
    pub minutes: u32,
    pub steps: Vec<LessonStep>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LessonsResponse {
    pub lessons: Vec<LessonInfo>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_round_trip_through_json() {
        let checks = vec![
            LessonCheck::HasNode {
                node_kind: NodeKind::Channel,
                channel_type: Some("wfm".to_owned()),
                min_count: 1,
            },
            LessonCheck::HasEdge {
                from_kind: NodeKind::EventFilter,
                from_port: "events".to_owned(),
                to_kind: NodeKind::DecoderLog,
                to_port: "events".to_owned(),
                from_channel_type: None,
                to_channel_type: None,
                min_count: 1,
            },
            LessonCheck::EventFilterRule {
                mode: Some(FilterMode::Drop),
                min_rules: Some(1),
                has_kind: Some(EventKind::named("aprs")),
                has_position: Some(true),
                has_contains: None,
            },
            LessonCheck::PinnedInRack {
                node_kind: None,
                min_count: 2,
            },
            LessonCheck::ViewIs {
                view: LessonView::Rack,
            },
            LessonCheck::Inspecting {
                node_kind: Some(NodeKind::EventFilter),
            },
            LessonCheck::DeviceTuning {
                tuning: Tuning::Auto,
            },
            LessonCheck::SpeakerListening,
        ];
        let encoded = serde_json::to_string(&checks).expect("encode checks");
        let decoded: Vec<LessonCheck> = serde_json::from_str(&encoded).expect("decode checks");
        assert_eq!(decoded, checks);
    }
}
