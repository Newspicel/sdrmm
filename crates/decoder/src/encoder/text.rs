use sdrmm_wire::{Control, SettingField};
use serde::Deserialize;
use serde_json::Value;

use super::{EncoderError, TxPayload};

/// Finds the first character a text mode has no sign for.
pub type Unsendable = fn(&str) -> Option<char>;

/// The one field of a text mode's message form.
#[must_use]
pub fn text_field(placeholder: &str) -> SettingField {
    SettingField::new("text", "Text", Control::text(placeholder)).title("Text to send")
}

#[derive(Deserialize)]
struct TextMessage {
    text: String,
}

/// `text` when it holds something to send and every character has a sign in the mode.
pub fn sendable_text(
    type_id: &str,
    text: &str,
    unsendable: Unsendable,
) -> Result<(), EncoderError> {
    if text.trim().is_empty() {
        return Err(EncoderError::message(type_id, "the text is empty"));
    }
    match unsendable(text) {
        Some(ch) => Err(EncoderError::message(
            type_id,
            format!("no sign for {ch:?}"),
        )),
        None => Ok(()),
    }
}

/// A filled text form as the frame a text modulator takes.
pub fn compose_text(
    type_id: &str,
    message: &Value,
    unsendable: Unsendable,
) -> Result<TxPayload, EncoderError> {
    let TextMessage { text } = TextMessage::deserialize(message)
        .map_err(|error| EncoderError::message(type_id, error.to_string()))?;
    sendable_text(type_id, &text, unsendable)?;
    Ok(TxPayload::Frame(text.into_bytes()))
}

impl TxPayload {
    /// The text a frame carries, checked as `encoder` checks what it is handed.
    pub fn text(self, encoder: &str, unsendable: Unsendable) -> Result<String, EncoderError> {
        let text = String::from_utf8(self.frame(encoder)?)
            .map_err(|error| EncoderError::message(encoder, error.to_string()))?;
        sendable_text(encoder, &text, unsendable)?;
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn no_hash(text: &str) -> Option<char> {
        text.chars().find(|&ch| ch == '#')
    }

    #[test]
    fn a_text_message_becomes_its_bytes_and_back() {
        let payload = compose_text("cw", &json!({"text": "CQ"}), no_hash).unwrap();
        assert_eq!(payload, TxPayload::Frame(b"CQ".to_vec()));
        assert_eq!(payload.text("cw", no_hash).unwrap(), "CQ");
    }

    #[test]
    fn blank_unsendable_and_shapeless_messages_are_refused() {
        for message in [json!({"text": "  "}), json!({"text": "a#b"}), json!({})] {
            assert!(
                matches!(
                    compose_text("cw", &message, no_hash),
                    Err(EncoderError::Message { .. })
                ),
                "{message}"
            );
        }
        let refused = TxPayload::Frame(vec![0xFF]).text("cw", no_hash);
        assert!(matches!(refused, Err(EncoderError::Message { .. })));
        let refused = TxPayload::Audio(vec![0.0]).text("cw", no_hash);
        assert!(matches!(refused, Err(EncoderError::WrongPayload { .. })));
    }
}
