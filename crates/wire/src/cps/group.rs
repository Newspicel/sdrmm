use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Radios that share one codeplug, each under the DMR ID of the person who carries it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CpsGroup {
    pub id: i64,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codeplug_id: Option<i64>,
    pub radios: Vec<CpsGroupRadio>,
    pub created_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CpsGroupRadio {
    pub device_id: i64,
    pub state: GroupRadioState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum GroupRadioState {
    /// The group has no codeplug to share yet.
    NoCodeplug,
    /// Nobody with a DMR ID carries it.
    NoDmrId,
    /// Two people in the group have the same DMR ID.
    SameDmrId,
    /// Never written.
    New,
    /// Holds something else than the group shares now.
    Behind,
    Current,
}

impl GroupRadioState {
    #[must_use]
    pub fn is_writable(self) -> bool {
        matches!(self, Self::New | Self::Behind | Self::Current)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CpsGroupRequest {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codeplug_id: Option<i64>,
    #[serde(default)]
    pub device_ids: Vec<i64>,
}

/// Adds a person and their radio. A person or radio already in the library is used again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CpsGroupRadioRequest {
    pub name: String,
    pub dmr_id: u32,
    pub model_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CpsGroupWriteRequest {
    pub device_id: i64,
    pub port: String,
    pub confirm: bool,
}
