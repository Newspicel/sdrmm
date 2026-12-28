use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct QueueHealth {
    pub queued: u64,
    pub capacity: u64,
    pub oldest_ms: f64,
    pub dropped: u64,
}

/// How the network path to one client fares, where the transport can tell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct LinkHealth {
    pub rtt_ms: f32,
    /// Share of the packets sent since the last report that were lost, from 0 to 1.
    pub loss: f32,
}

/// An engine thread that panicked: which, the node it ran for, how often, and what it said last.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ThreadFault {
    pub thread: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    pub panics: u64,
    pub error: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct PipelineQueue {
    pub device_set: u32,
    pub stream: u32,
    pub channel: Option<u32>,
    pub stage: PipelineStage,
    pub health: QueueHealth,
    /// The stage averages less than its viewers ask, so the decoders on its thread keep up.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub eased: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PipelineStage {
    Capture,
    Spectrum,
    Channel,
}
