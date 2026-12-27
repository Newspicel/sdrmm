use serde::{Deserialize, Serialize};

/// A completed two-way contact, as a logbook keeps it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RadioContact {
    pub callsign: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid: Option<String>,
    /// ADIF mode, and submode where the mode has one.
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submode: Option<String>,
    pub freq_hz: f64,
    pub started_at: String,
    pub ended_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_sent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_received: Option<String>,
    pub my_callsign: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub my_grid: Option<String>,
}
