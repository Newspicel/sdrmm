use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{EventContract, EventKind};
use crate::base64;

/// A file or packet a broadcast data service carried, as every broadcast decoder hands it on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct BroadcastData {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<u16>,
    #[serde(default, skip_serializing_if = "Vec::is_empty", with = "base64")]
    #[schema(value_type = String, format = Byte)]
    pub label: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_id: Option<u32>,
    pub name: String,
    pub media_type: String,
    #[serde(with = "base64")]
    #[schema(value_type = String, format = Byte)]
    pub bytes: Vec<u8>,
}

impl EventContract for BroadcastData {
    const KIND: EventKind = EventKind::BROADCAST_DATA;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slide() -> BroadcastData {
        BroadcastData {
            protocol: None,
            label: b"ab".to_vec(),
            service_id: Some(1),
            name: "slide.png".to_owned(),
            media_type: "image/png".to_owned(),
            bytes: vec![0xff, 0xd8, 0xff, 0xe0],
        }
    }

    #[test]
    fn payload_bytes_travel_as_base64_text() {
        let json = serde_json::to_value(slide()).expect("serializes");
        assert_eq!(json["bytes"], "/9j/4A==");
        assert_eq!(json["label"], "YWI=");
        let back: BroadcastData = serde_json::from_value(json).expect("parses");
        assert_eq!(back, slide());
    }

    #[test]
    fn a_stored_array_of_numbers_still_loads() {
        let back: BroadcastData = serde_json::from_value(serde_json::json!({
            "label": [97, 98],
            "service_id": 1,
            "name": "slide.png",
            "media_type": "image/png",
            "bytes": [255, 216, 255, 224]
        }))
        .expect("legacy parses");
        assert_eq!(back, slide());
    }

    #[test]
    fn an_empty_label_is_left_out() {
        let json = serde_json::to_value(BroadcastData {
            label: Vec::new(),
            ..slide()
        })
        .expect("serializes");
        assert!(json.get("label").is_none());
    }
}
