use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::{
    ControlAck, DecodedRecord, HuntAction, NetworkExportAction, NetworkExportStatus, NoticeWire,
    PlaybackRequest, PlaybackStatus, ScanAction,
    transmit::{EncoderMessage, TransmitAction, TransmitStatus},
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "action", content = "with", rename_all = "snake_case")]
pub enum NodeAction {
    Tune {
        freq_hz: f64,
    },
    Retype {
        channel_type: String,
    },
    Scan(ScanAction),
    Hunt(HuntAction),
    Playback(PlaybackRequest),
    NetworkExport(NetworkExportAction),
    Transmit(TransmitAction),
    TransmitArray(crate::transmit_array::TransmitArrayAction),
    Send(EncoderMessage),
    /// Fills an encoder's message with the reply to a decode on its events wire. Sends nothing.
    Answer(Box<DecodedRecord>),
    /// One of the actions a processor declares.
    Processor(crate::processor::view::ProcessorAction),
    Spectrometer(crate::spectrometer::SpectrometerAction),
    SkyMap(crate::sky_map::SkyMapAction),
    Atlas(crate::atlas::AtlasAction),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "result", content = "with", rename_all = "snake_case")]
pub enum NodeActed {
    Controlled(Vec<ControlAck>),
    Tuned,
    Retyped {
        dropped: Vec<NoticeWire>,
    },
    Playback(PlaybackStatus),
    NetworkExport(NetworkExportStatus),
    Armed(Box<TransmitStatus>),
    Disarmed,
    Calibrating,
    Sent,
    /// The filled message, None once nothing is left to send.
    Answered {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schema(value_type = Option<std::collections::BTreeMap<String, Value>>)]
        message: Option<Value>,
    },
    Processed,
    /// The node did it and tells the rest in its status.
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct NetworkRadioRequest {
    pub address: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_name_their_verb_and_carry_its_body() {
        let tune = serde_json::to_value(NodeAction::Tune { freq_hz: 145.5e6 }).expect("json");
        assert_eq!(
            tune,
            serde_json::json!({"action": "tune", "with": {"freq_hz": 145.5e6}})
        );
        let retype: NodeAction = serde_json::from_value(serde_json::json!({
            "action": "retype", "with": {"channel_type": "am"}
        }))
        .expect("parsed");
        assert_eq!(
            retype,
            NodeAction::Retype {
                channel_type: "am".to_owned()
            }
        );
        let tuned = serde_json::to_value(NodeActed::Tuned).expect("json");
        assert_eq!(tuned, serde_json::json!({"result": "tuned"}));
    }

    #[test]
    fn an_answer_carries_the_decode_out_and_the_filled_message_back() {
        let record = serde_json::json!({
            "device_set": 1, "channel": 2, "at": "2026-11-07T15:00:00Z", "freq_hz": 14_074_000.0,
            "event": {"kind": "probe", "data": {"text": "CQ K1ABC FN42"}},
        });
        let action: NodeAction =
            serde_json::from_value(serde_json::json!({"action": "answer", "with": record}))
                .expect("parsed");
        let NodeAction::Answer(heard) = &action else {
            panic!("an answer, got {action:?}");
        };
        assert_eq!(heard.event.kind.as_str(), "probe");
        assert_eq!(
            serde_json::to_value(&action).expect("json"),
            serde_json::json!({"action": "answer", "with": record})
        );
        for (message, with) in [
            (
                Some(serde_json::json!({"text": "K1ABC W9XYZ EN37"})),
                serde_json::json!({"message": {"text": "K1ABC W9XYZ EN37"}}),
            ),
            (None, serde_json::json!({})),
        ] {
            let acted = NodeActed::Answered { message };
            let json = serde_json::to_value(&acted).expect("json");
            assert_eq!(
                json,
                serde_json::json!({"result": "answered", "with": with})
            );
            assert_eq!(
                serde_json::from_value::<NodeActed>(json).expect("acted"),
                acted
            );
        }
    }
}
