//! The AIS NMEA feed: AIVDM sentences as chart plotters read them.

use std::sync::Arc;

use sdrmm_wire::{DecoderEvent, EventContract, FeedEncoder, FeedSpec, KindSet};

use super::AisMessage;

/// 10110 is the port registered for NMEA 0183 over TCP.
const DEFAULT_ADDRESS: &str = "127.0.0.1:10110";

struct Aivdm;

impl FeedEncoder for Aivdm {
    fn encode(&self, event: &DecoderEvent) -> Result<Vec<u8>, String> {
        let message = event
            .read::<AisMessage>()
            .ok_or_else(|| format!("AIS NMEA carries AIS, not {}", event.kind))?;
        encode(&message).map_err(str::to_owned)
    }
}

pub(crate) fn feeds() -> Vec<FeedSpec> {
    vec![FeedSpec {
        format: "aivdm".to_owned(),
        name: "AIS NMEA".to_owned(),
        default_address: DEFAULT_ADDRESS.to_owned(),
        kinds: KindSet::EMPTY.with(AisMessage::KIND),
        heartbeat: Vec::new(),
        encoder: Arc::new(Aivdm),
    }]
}

/// Every part of a message in one frame, so parts from two channels never mix on the wire.
fn encode(message: &AisMessage) -> Result<Vec<u8>, &'static str> {
    if message.nmea.is_empty() {
        return Err("AIS message has no NMEA sentence");
    }
    Ok(message
        .nmea
        .lines()
        .flat_map(|line| [line, "\r\n"])
        .collect::<String>()
        .into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAX_SENTENCE_LEN: usize = 82;

    fn message(payload_chars: usize) -> AisMessage {
        AisMessage {
            nmea: super::super::sentences(&"1".repeat(payload_chars), 2, 'A', &mut 0),
            ..AisMessage::default()
        }
    }

    #[test]
    fn every_sentence_ends_in_crlf() {
        for (payload_chars, parts) in [(28, 1), (61, 2)] {
            let message = message(payload_chars);
            let lines: Vec<&str> = message.nmea.lines().collect();
            assert_eq!(lines.len(), parts);
            let expected: String = lines.iter().map(|line| format!("{line}\r\n")).collect();
            assert_eq!(encode(&message), Ok(expected.into_bytes()));
            for line in lines {
                assert!(line.starts_with("!AIVDM,"), "{line}");
                assert!(line.len() + 2 <= MAX_SENTENCE_LEN, "{line}");
            }
        }
    }

    #[test]
    fn a_message_without_sentences_is_refused() {
        assert!(encode(&AisMessage::default()).is_err());
    }

    #[test]
    fn the_catalog_feed_carries_ais_and_refuses_others() {
        let catalog = sdrmm_wire::catalog();
        let feed = catalog.feed("aivdm").expect("the AIS feed is registered");
        assert!(feed.kinds.contains(&AisMessage::KIND));
        let message = message(61);
        let frame = feed.encoder.encode(&DecoderEvent::of(&message));
        assert_eq!(frame, encode(&message).map_err(str::to_owned));
        let other = DecoderEvent::tagged(sdrmm_wire::EventKind::named("other"), &1);
        assert!(feed.encoder.encode(&other).is_err());
    }
}
