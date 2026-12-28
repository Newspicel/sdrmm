use super::{
    ClipName, EventPayload, Field, FieldValue, Place, Presentation, Unit, VoiceFacts, count,
    fields, flag, joined, lat_lon, number, only_if, percent, position, text, text_of, trimmed,
};
use crate::{
    decode::{CodeStyle, DvFrame, DvFrameKind, EventKind, SiteNaming, modulation_label},
    monitor::{Transmission, TransmissionState},
    rest::VoiceCall,
    units::hertz,
};

impl EventPayload for DvFrame {
    fn present(&self, _kind: &EventKind) -> Presentation {
        Presentation {
            entity: trimmed(self.source_call.as_deref())
                .or_else(|| self.source.map(|id| id.to_string())),
            place: lat_lon(self.lat, self.lon).map(Place::at),
            voice: Some(VoiceFacts {
                source: self.source,
                destination: self.destination,
                encrypted: self.encrypted,
                emergency: self.emergency,
            }),
            callsign: trimmed(self.source_call.as_deref()),
            fields: dv_fields(self),
            verified: Some(dv_verified(self)),
            ..Presentation::of(dv_summary(self))
        }
    }
}

/// A frame whose check passed, or voice whose frame carries no check.
fn dv_verified(f: &DvFrame) -> bool {
    f.crc_verified == Some(true)
        || matches!(f.kind, DvFrameKind::Voice) && f.crc_verified != Some(false)
}

fn dv_fields(f: &DvFrame) -> Vec<Field> {
    let mut shown = fields(&[
        ("mode", "Mode", text(Some(&f.mode))),
        ("frame", "Frame", text_of(dv_frame_kind(f.kind))),
        ("network", "Network", text(Some(&dv_network(f)))),
        ("vendor", "Vendor", dv_vendor(f)),
        ("trunking", "Trunking", text(Some(&dv_trunking(f)))),
        ("parties", "Parties", text(f.parties().as_deref())),
        (
            "talker_alias",
            "Talker alias",
            text(f.talker_alias.as_deref()),
        ),
        (
            "call",
            "Call",
            f.group_call.and_then(|group| text_of(call_type(group))),
        ),
        ("via", "Via", text(f.via.as_deref())),
        ("signalling", "Signalling", text(f.opcode.as_deref())),
        ("position", "Position", position(f.lat, f.lon)),
        (
            "position_error",
            "Position error",
            number(f.position_error_m, Unit::Metres, 0),
        ),
        ("channel", "Channel", count(f.channel)),
        (
            "channel_frequency",
            "Channel frequency",
            dv_channel_definition(f),
        ),
        ("rest_channel", "Rest channel", count(f.rest_channel)),
    ]);
    shown.extend(dv_site_fields(f));
    shown.extend(fields(&[
        ("emergency", "Emergency", flag(f.emergency)),
        ("late_entry", "Late entry", flag(f.late_entry)),
        (
            "slot_activity",
            "Slot activity",
            text(Some(&slot_activity(f))),
        ),
        ("encrypted", "Encrypted", flag(f.encrypted)),
        (
            "algorithm",
            "Algorithm",
            f.algorithm_id.and_then(|id| text_of(hex(id, 2))),
        ),
        (
            "key_id",
            "Key ID",
            f.key_id.and_then(|id| text_of(hex(id, 4))),
        ),
        (
            "message_indicator",
            "Message indicator",
            text(f.message_indicator.as_deref()),
        ),
        ("cipher", "Deciphered", text(f.cipher.as_deref())),
        (
            "repaired",
            "Repaired",
            count(Some(f.errors_corrected).filter(|bits| *bits > 0)),
        ),
        (
            "checksum",
            "Checksum",
            f.crc_verified.and_then(|ok| text_of(checksum(ok))),
        ),
        ("text", "Text", text(f.text.as_deref())),
        ("data", "Data", text(f.data.as_deref())),
    ]));
    shown
}

fn dv_site_fields(f: &DvFrame) -> Vec<Field> {
    let (network, system, site) = if f.site_naming == SiteNaming::Cellular {
        ("MNC", "MCC", "Location area")
    } else {
        ("Network ID", "System ID", "Site ID")
    };
    fields(&[
        ("network", network, f.network_id.and_then(text_of)),
        ("system", system, f.system_id.and_then(text_of)),
        ("site", site, f.site_id.and_then(text_of)),
    ])
}

fn dv_frame_kind(kind: DvFrameKind) -> &'static str {
    match kind {
        DvFrameKind::Header => "call",
        DvFrameKind::Voice => "in progress",
        DvFrameKind::Terminator => "end",
        DvFrameKind::Control => "signalling",
        DvFrameKind::Data => "data",
    }
}

fn call_type(group: bool) -> &'static str {
    if group { "talkgroup" } else { "private" }
}

fn checksum(verified: bool) -> &'static str {
    if verified {
        "verified"
    } else {
        "not verified: read on error correction alone"
    }
}

fn hex(value: impl Into<u32>, width: usize) -> String {
    format!("0x{:0width$X}", value.into())
}

fn dv_network(f: &DvFrame) -> String {
    let mut parts = Vec::new();
    parts.extend(f.slot.map(|slot| format!("TS{slot}")));
    parts.extend(color_code(f));
    parts.join(" ")
}

fn color_code(f: &DvFrame) -> Option<String> {
    f.color_code.map(|cc| match f.code_style {
        CodeStyle::Nac => format!("NAC {cc:03X}"),
        CodeStyle::Ran => format!("RAN {cc}"),
        CodeStyle::ColorCode => format!("CC {cc}"),
    })
}

fn dv_vendor(f: &DvFrame) -> Option<FieldValue> {
    let vendor = f.vendor?.label();
    match f.manufacturer_id {
        Some(id) => text_of(format!("{vendor} ({})", hex(id, 2))),
        None => text_of(vendor),
    }
}

fn dv_trunking(f: &DvFrame) -> String {
    let system = f.trunk_label.as_deref().or(f.trunk_protocol.as_deref());
    let role = f.control_channel.map(|control| {
        if control {
            "control channel"
        } else {
            "traffic channel"
        }
    });
    joined(system.into_iter().chain(role).map(str::to_owned))
}

fn dv_channel_definition(f: &DvFrame) -> Option<FieldValue> {
    let definition = f.channel_definition.as_ref()?;
    text_of(format!(
        "LCN {} · TX {} · RX {}",
        definition.channel,
        hertz(definition.tx_hz as f64),
        hertz(definition.rx_hz as f64)
    ))
}

fn slot_activity(f: &DvFrame) -> String {
    f.slot_activity
        .iter()
        .map(|item| {
            let hash = item
                .destination_hash
                .map_or_default(|hash| format!(" (hash {})", hex(hash, 2)));
            format!("TS{} {}{hash}", item.slot, item.activity)
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn dv_summary(f: &DvFrame) -> String {
    let mut parts = vec![f.mode.clone()];
    if let Some(slot) = f.slot {
        parts.push(format!("TS{slot}"));
    }
    parts.extend(color_code(f));
    parts.extend(f.parties());
    parts.extend(f.talker_alias.clone());
    parts.extend(f.vendor.map(|vendor| vendor.label().to_owned()));
    parts.extend(f.via.as_ref().map(|via| format!("via {via}")));
    parts.extend(f.opcode.clone());
    if f.encrypted == Some(true) {
        parts.push(match (f.algorithm_id, f.key_id) {
            (Some(algorithm), Some(key)) => {
                format!("encrypted ALG {algorithm:02X} KID {key:04X}")
            }
            _ => "encrypted".to_owned(),
        });
    }
    parts.extend(f.text.clone());
    joined(parts)
}

impl EventPayload for VoiceCall {
    fn present(&self, _kind: &EventKind) -> Presentation {
        Presentation {
            entity: self.source.map(|id| id.to_string()),
            voice: Some(VoiceFacts {
                source: self.source,
                destination: self.destination,
                encrypted: Some(self.encrypted),
                emergency: Some(self.emergency),
            }),
            duration_ms: Some(self.duration_ms),
            voice_ms: self.voice_ms,
            headline: Some(format!("{} call", self.mode_label())),
            clip: self.audio.clone(),
            clip_name: Some(ClipName {
                mode: self.mode_label(),
                started_at: Some(self.started_at.clone()),
                freq_hz: Some(self.freq_hz),
                tag: self.destination.map(|id| match self.group_call {
                    Some(true) => format!("TG{id}"),
                    _ => format!("ID{id}"),
                }),
            }),
            audio_error: self.audio_error.clone(),
            text: self.transcript.clone(),
            fields: call_fields(self),
            ..Presentation::of(call_summary(self))
        }
    }

    fn strip_clip(&mut self) {
        self.audio = None;
    }
}

fn call_fields(c: &VoiceCall) -> Vec<Field> {
    let destination =
        c.destination.map(
            |id| match (c.group_call, &c.talkgroup_name, &c.destination_name) {
                (Some(false), _, Some(name)) => format!("{name} (radio {id})"),
                (Some(false), _, None) => format!("radio {id}"),
                (_, Some(name), _) => format!("{name} (talkgroup {id})"),
                (_, None, _) => format!("talkgroup {id}"),
            },
        );
    let source = c.source.map(|id| match &c.source_name {
        Some(name) => format!("{name} ({id})"),
        None => id.to_string(),
    });
    fields(&[
        ("mode", "Mode", text_of(c.mode_label())),
        ("destination", "Destination", text(destination.as_deref())),
        ("source", "Source", text(source.as_deref())),
        ("talker_alias", "Alias", text(c.talker_alias.as_deref())),
        ("timeslot", "Timeslot", count(c.slot)),
        ("colour_code", "Colour code", count(c.color_code)),
        ("duration", "Duration", seconds(c.duration_ms, 1)),
        ("voice", "Voice", c.voice_ms.and_then(|ms| seconds(ms, 1))),
        (
            "started",
            "Started",
            Some(FieldValue::Time(c.started_at.clone())),
        ),
        ("emergency", "Emergency", only_if(c.emergency)),
        ("encrypted", "Encrypted", only_if(c.encrypted)),
        (
            "key",
            "Key ID",
            c.key_id.and_then(|id| text_of(format!("{id:X}"))),
        ),
        ("audio", "Audio", text(c.audio_error.as_deref())),
        ("transcript", "Transcript", text(c.transcript.as_deref())),
    ])
}

fn seconds(ms: u64, digits: u8) -> Option<FieldValue> {
    number(Some(ms as f64 / 1_000.0), Unit::Seconds, digits)
}

fn call_summary(c: &VoiceCall) -> String {
    let mut parts = vec![c.mode_label()];
    if let Some(id) = c.destination {
        parts.push(
            match (c.group_call, &c.talkgroup_name, &c.destination_name) {
                (Some(false), _, Some(name)) => format!("radio {name} ({id})"),
                (Some(false), _, None) => format!("radio {id}"),
                (_, Some(name), _) => name.clone(),
                (Some(true), None, _) => format!("talkgroup {id}"),
                (None, None, _) => format!("to {id}"),
            },
        );
    }
    parts.extend(c.source.map(|id| match &c.source_name {
        Some(name) => format!("from {name} ({id})"),
        None => format!("from {id}"),
    }));
    parts.extend(c.slot.map(|slot| format!("TS{slot}")));
    parts.extend(c.color_code.map(|cc| format!("CC {cc}")));
    parts.push(format!("{:.1} s", c.duration_ms as f64 / 1_000.0));
    if c.emergency {
        parts.push("emergency".to_owned());
    }
    if c.encrypted {
        parts.push("encrypted".to_owned());
    }
    parts.extend(trimmed(c.transcript.as_deref()));
    joined(parts)
}

impl EventPayload for Transmission {
    fn present(&self, _kind: &EventKind) -> Presentation {
        Presentation {
            duration_ms: Some(self.duration_ms),
            clip: self.audio.clone(),
            clip_name: Some(ClipName {
                mode: self
                    .decoder
                    .clone()
                    .unwrap_or_else(|| self.signal.modulation.label().to_owned()),
                started_at: self.started_at.clone(),
                freq_hz: None,
                tag: None,
            }),
            text: self.transcript.clone(),
            fields: transmission_fields(self),
            ..Presentation::of(self.summary())
        }
    }

    fn strip_clip(&mut self) {
        self.audio = None;
    }
}

fn transmission_fields(t: &Transmission) -> Vec<Field> {
    if t.state == TransmissionState::Problem {
        return fields(&[("error", "Error", text(t.error.as_deref()))]);
    }
    let decoder = t.decoder.as_deref().map(|decoder| {
        let how = if t.decoder_confirmed {
            "confirmed"
        } else {
            "estimated"
        };
        format!("{} ({how})", decoder.to_uppercase())
    });
    fields(&[
        ("transmission", "Transmission", text_of(t.id)),
        ("state", "State", text_of(t.state.label())),
        (
            "frequency",
            "Frequency",
            number(Some(t.signal.frequency_hz), Unit::Hz, 0),
        ),
        (
            "bandwidth",
            "Bandwidth",
            number(Some(t.signal.bandwidth_hz), Unit::Hz, 0),
        ),
        (
            "modulation",
            "Modulation",
            text_of(modulation_label(&t.signal)),
        ),
        ("decoder", "Decoder", text(decoder.as_deref())),
        ("confidence", "Confidence", percent(t.signal.confidence)),
        ("snr", "SNR", number(Some(t.signal.snr_db), Unit::Db, 1)),
        ("duration", "Duration", seconds(t.duration_ms, 2)),
        ("error", "Error", text(t.error.as_deref())),
        ("transcript", "Transcript", text(t.transcript.as_deref())),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dv(json: serde_json::Value) -> Presentation {
        serde_json::from_value::<DvFrame>(json)
            .unwrap()
            .present(&EventKind::DV)
    }

    #[test]
    fn dv_tells_a_said_no_from_silence() {
        let said = dv(serde_json::json!({
            "mode": "dmr", "kind": "header", "errors_corrected": 0, "encrypted": false,
        }));
        assert_eq!(said.field("Encrypted"), flag(Some(false)).as_ref());
        let silent =
            dv(serde_json::json!({ "mode": "dmr", "kind": "header", "errors_corrected": 0 }));
        assert_eq!(silent.field("Encrypted"), None);
        assert_eq!(silent.labels(), ["Mode", "Frame"]);
    }

    #[test]
    fn dv_exposes_dmr_metadata_and_keeps_packet_data() {
        let view = dv(serde_json::json!({
            "mode": "dmr", "kind": "control", "errors_corrected": 2, "vendor": "hytera",
            "manufacturer_id": 8, "talker_alias": "Dispatcher", "lat": 52.52, "lon": 13.405,
            "position_error_m": 20, "channel": 407, "emergency": true, "algorithm_id": 5,
            "key_id": 42, "message_indicator": "001122334455667788",
            "slot_activity": [{ "slot": 2, "activity": "group voice", "destination_hash": 171 }],
            "data": "A1B2C3",
        }));
        assert_eq!(view.field("Vendor"), text_of("Hytera (0x08)").as_ref());
        assert_eq!(view.field("Talker alias"), text_of("Dispatcher").as_ref());
        assert_eq!(
            view.field("Position error"),
            number(Some(20), Unit::Metres, 0).as_ref()
        );
        assert_eq!(view.field("Channel"), count(Some(407)).as_ref());
        assert_eq!(view.field("Emergency"), flag(Some(true)).as_ref());
        assert_eq!(
            view.field("Slot activity"),
            text_of("TS2 group voice (hash 0xAB)").as_ref()
        );
        assert_eq!(view.field("Algorithm"), text_of("0x05").as_ref());
        assert_eq!(view.field("Key ID"), text_of("0x002A").as_ref());
        assert_eq!(view.field("Repaired"), count(Some(2)).as_ref());
        assert_eq!(view.field("Data"), text_of("A1B2C3").as_ref());
    }

    #[test]
    fn a_tetra_cell_is_named_by_country_network_and_area() {
        let view = dv(serde_json::json!({
            "mode": "TETRA", "site_naming": "cellular", "kind": "control", "errors_corrected": 0, "system_id": 250,
            "network_id": 13, "site_id": 1052, "color_code": 44,
        }));
        assert_eq!(view.field("MCC"), text_of(250).as_ref());
        assert_eq!(view.field("MNC"), text_of(13).as_ref());
        assert_eq!(view.field("Location area"), text_of(1052).as_ref());
        assert_eq!(view.field("System ID"), None);
    }

    #[test]
    fn trunking_names_the_side_and_the_checksum() {
        let control = dv(serde_json::json!({
            "mode": "dmr", "kind": "control", "errors_corrected": 0,
            "trunk_protocol": "tier_three", "trunk_label": "Tier III", "control_channel": true, "crc_verified": true,
        }));
        assert_eq!(
            control.field("Trunking"),
            text_of("Tier III · control channel").as_ref()
        );
        assert_eq!(control.field("Checksum"), text_of("verified").as_ref());
        let traffic = dv(serde_json::json!({
            "mode": "dmr", "kind": "control", "errors_corrected": 0,
            "trunk_protocol": "tier_three", "trunk_label": "Tier III", "control_channel": false, "crc_verified": false,
        }));
        assert_eq!(
            traffic.field("Trunking"),
            text_of("Tier III · traffic channel").as_ref()
        );
        assert_eq!(
            traffic.field("Checksum"),
            text_of("not verified: read on error correction alone").as_ref()
        );
        let plain =
            dv(serde_json::json!({ "mode": "dmr", "kind": "voice", "errors_corrected": 0 }));
        assert_eq!(plain.field("Trunking"), None);
        assert_eq!(plain.field("Checksum"), None);
    }

    #[test]
    fn a_call_lists_its_parties_and_timing() {
        let view = serde_json::from_value::<VoiceCall>(serde_json::json!({
            "id": 1, "node": "n", "started_at": "2026-01-01T00:00:00Z",
            "ended_at": "2026-01-01T00:00:04Z", "duration_ms": 4200, "device_set": 0,
            "channel": 0, "freq_hz": 438e6, "mode": "DMR", "slot": 1, "destination": 9,
            "group_call": false, "source": 2621, "encrypted": false, "emergency": true,
        }))
        .unwrap()
        .present(&EventKind::CALL);
        assert_eq!(view.field("Mode"), text_of("DMR").as_ref());
        assert_eq!(view.field("Destination"), text_of("radio 9").as_ref());
        assert_eq!(
            view.field("Duration"),
            number(Some(4.2), Unit::Seconds, 1).as_ref()
        );
        assert_eq!(
            view.field("Started"),
            Some(&FieldValue::Time("2026-01-01T00:00:00Z".to_owned()))
        );
        assert_eq!(view.field("Emergency"), only_if(true).as_ref());
        assert_eq!(view.field("Encrypted"), None);
    }

    #[test]
    fn a_transcribed_call_says_what_was_heard_in_its_summary() {
        let call = |transcript: &str| {
            serde_json::from_value::<VoiceCall>(serde_json::json!({
                "id": 1, "node": "n", "started_at": "2026-01-01T00:00:00Z",
                "ended_at": "2026-01-01T00:00:04Z", "duration_ms": 4200, "device_set": 0,
                "channel": 0, "freq_hz": 119.9e6, "mode": "am", "encrypted": false,
                "emergency": false, "transcript": transcript,
            }))
            .unwrap()
            .present(&EventKind::CALL)
        };
        assert!(
            call(" cleared for takeoff ")
                .summary
                .ends_with(" · cleared for takeoff")
        );
        assert!(call("  ").summary.ends_with("4.2 s"));
    }

    #[test]
    fn a_transcribed_transmission_says_what_was_heard_in_its_summary() {
        let mut heard = crate::decode::test_kinds::transmission();
        heard.transcript = Some("contact radar".to_owned());
        assert!(
            heard
                .present(&EventKind::TRANSMISSION)
                .summary
                .ends_with(" · contact radar")
        );
    }

    #[test]
    fn a_named_talkgroup_leads_with_its_name() {
        let view = serde_json::from_value::<VoiceCall>(serde_json::json!({
            "id": 1, "node": "n", "started_at": "2026-01-01T00:00:00Z",
            "ended_at": "2026-01-01T00:00:04Z", "duration_ms": 4200, "device_set": 0,
            "channel": 0, "freq_hz": 851e6, "mode": "P25", "destination": 9,
            "group_call": true, "talkgroup_name": "Fire", "encrypted": false, "emergency": false,
        }))
        .unwrap()
        .present(&EventKind::CALL);
        assert_eq!(
            view.field("Destination"),
            text_of("Fire (talkgroup 9)").as_ref()
        );
        assert!(view.summary.contains("Fire"));
        assert!(!view.summary.contains("talkgroup 9"));
    }

    #[test]
    fn a_named_radio_is_shown_by_its_name() {
        let view = serde_json::from_value::<VoiceCall>(serde_json::json!({
            "id": 1, "node": "n", "started_at": "2026-01-01T00:00:00Z",
            "ended_at": "2026-01-01T00:00:04Z", "duration_ms": 4200, "device_set": 0,
            "channel": 0, "freq_hz": 851e6, "mode": "P25", "source": 1001,
            "destination": 2002, "group_call": false, "source_name": "Truck 7",
            "destination_name": "Base", "encrypted": false, "emergency": false,
        }))
        .unwrap()
        .present(&EventKind::CALL);
        assert_eq!(view.field("Source"), text_of("Truck 7 (1001)").as_ref());
        assert_eq!(
            view.field("Destination"),
            text_of("Base (radio 2002)").as_ref()
        );
        assert!(
            view.summary
                .contains("radio Base (2002) · from Truck 7 (1001)"),
            "{}",
            view.summary
        );
    }

    #[test]
    fn a_transmission_lists_its_signal_and_decoder() {
        let mut heard = crate::decode::test_kinds::transmission();
        let mut view = heard.present(&EventKind::TRANSMISSION);
        assert_eq!(view.field("State"), text_of("completed").as_ref());
        assert_eq!(
            view.field("Frequency"),
            number(Some(145_500_000.0), Unit::Hz, 0).as_ref()
        );
        assert_eq!(view.field("Confidence"), percent(0.9).as_ref());
        assert_eq!(
            view.field("Duration"),
            number(Some(1.0), Unit::Seconds, 2).as_ref()
        );
        assert_eq!(view.field("Decoder"), None);
        heard.decoder = Some("probe".to_owned());
        heard.decoder_confirmed = true;
        view = heard.present(&EventKind::TRANSMISSION);
        assert_eq!(view.field("Decoder"), text_of("PROBE (confirmed)").as_ref());
    }
}
