use super::{EventPayload, Field, FieldValue, Presentation, fields, joined, text, trimmed};
use crate::{RadioContact, decode::EventKind};

impl EventPayload for RadioContact {
    fn present(&self, _kind: &EventKind) -> Presentation {
        let callsign = trimmed(Some(&self.callsign));
        Presentation {
            entity: callsign.clone(),
            callsign,
            fields: contact_fields(self),
            ..Presentation::of(contact_summary(self))
        }
    }
}

fn contact_mode(contact: &RadioContact) -> &str {
    contact.submode.as_deref().unwrap_or(&contact.mode)
}

fn contact_summary(contact: &RadioContact) -> String {
    let station = [Some(contact.callsign.as_str()), contact.grid.as_deref()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    let reports = match (&contact.report_sent, &contact.report_received) {
        (Some(sent), Some(received)) => Some(format!("{sent} / {received}")),
        (Some(one), None) | (None, Some(one)) => Some(one.clone()),
        (None, None) => None,
    };
    joined(
        [station, contact_mode(contact).to_owned()]
            .into_iter()
            .chain(reports),
    )
}

fn contact_fields(contact: &RadioContact) -> Vec<Field> {
    let time = |at: &str| trimmed(Some(at)).map(FieldValue::Time);
    fields(&[
        ("callsign", "Callsign", text(Some(&contact.callsign))),
        ("grid", "Grid", text(contact.grid.as_deref())),
        ("mode", "Mode", text(Some(contact_mode(contact)))),
        ("sent", "Sent", text(contact.report_sent.as_deref())),
        (
            "received",
            "Received",
            text(contact.report_received.as_deref()),
        ),
        ("started", "Started", time(&contact.started_at)),
        ("ended", "Ended", time(&contact.ended_at)),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DecoderEvent;

    fn contact() -> RadioContact {
        RadioContact {
            callsign: "W9XYZ".to_owned(),
            grid: Some("EN37".to_owned()),
            mode: "MFSK".to_owned(),
            submode: Some("FT4".to_owned()),
            freq_hz: 14_080_000.0,
            started_at: "2026-11-07T14:59:45Z".to_owned(),
            ended_at: "2026-11-07T15:00:30Z".to_owned(),
            report_sent: Some("-12".to_owned()),
            report_received: Some("-09".to_owned()),
            my_callsign: "K1ABC".to_owned(),
            my_grid: Some("FN42".to_owned()),
        }
    }

    #[test]
    fn a_contact_travels_as_its_kind_and_comes_back_whole() {
        let event = DecoderEvent::of(&contact());
        assert_eq!(event.kind, EventKind::CONTACT);
        let json = serde_json::to_string(&event).expect("json");
        let back: DecoderEvent = serde_json::from_str(&json).expect("event");
        assert_eq!(back.read::<RadioContact>(), Some(contact()));

        let bare = RadioContact {
            grid: None,
            report_sent: None,
            ..contact()
        };
        let json = serde_json::to_value(&bare).expect("json");
        assert!(json.get("grid").is_none() && json.get("report_sent").is_none());
        assert_eq!(
            serde_json::from_value::<RadioContact>(json).expect("contact"),
            bare
        );
    }

    #[test]
    fn a_contact_shows_who_where_how_and_when() {
        let view = DecoderEvent::of(&contact()).present();
        assert_eq!(view.summary, "W9XYZ EN37 · FT4 · -12 / -09");
        assert_eq!(view.entity.as_deref(), Some("W9XYZ"));
        assert_eq!(view.callsign.as_deref(), Some("W9XYZ"));
        assert_eq!(
            view.keys(),
            [
                "callsign", "grid", "mode", "sent", "received", "started", "ended"
            ]
        );
        assert_eq!(
            view.field("ended"),
            Some(&FieldValue::Time("2026-11-07T15:00:30Z".to_owned()))
        );
        let ft8 = RadioContact {
            grid: None,
            mode: "FT8".to_owned(),
            submode: None,
            ..contact()
        };
        assert_eq!(
            DecoderEvent::of(&ft8).present().summary,
            "W9XYZ · FT8 · -12 / -09"
        );
    }
}
