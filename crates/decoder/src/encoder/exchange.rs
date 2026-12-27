use sdrmm_wire::{DecoderEvent, RadioContact};
use serde_json::Value;

use super::EncoderError;

/// A decode as it reached the encoder.
#[derive(Clone, Copy, Debug)]
pub struct Heard<'a> {
    pub event: &'a DecoderEvent,
    pub at: &'a str,
    pub freq_hz: f64,
}

/// The two-way contacts an encoder's operator is in. Control plane only: it never sends.
pub trait Exchange: Send {
    /// Takes the encoder's settings, keeping open contacts while the station stays the same.
    fn set(&mut self, settings: &Value) -> Result<(), EncoderError>;

    /// The filled message that answers `heard`, None once nothing is left to say.
    fn answer(&mut self, heard: &Heard<'_>) -> Result<Option<Value>, EncoderError>;

    /// Follows a decode and gives the contact it completed.
    fn heard(&mut self, heard: &Heard<'_>) -> Option<RadioContact>;

    /// Follows a message handed to an armed transmitter and gives the contact it completed.
    fn sent(&mut self, message: &Value, at: &str) -> Option<RadioContact>;
}
