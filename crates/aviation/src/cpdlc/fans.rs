//! FANS-1/A CPDLC: the `ATCUplinkMessage` or `ATCDownlinkMessage` in an ARINC 622 `AT1`, `CR1`,
//! `CC1` or `DR1` payload, unaligned PER of the ASN.1 module
//! `FANSACTwoWayDataLinkCommunications`.
//!
//! Every type and message text comes from `fans/schema.json`, generated from libacars (MIT,
//! Tomasz Lemiech) by acars-decoder-typescript, so every element and argument decodes. Ported
//! from xng (MIT OR Apache-2.0, Kevin Elliott and the xng contributors), whose shared CPDLC
//! shape this keeps: per element its id (`UM20`), ASN.1 tag, template, text and typed values.

use sdrmm_dsp::coding::bits::BitReader;
use serde::Serialize;
use serde_json::{Map, Value};

mod element;
mod schema;
mod text;
mod uper;
mod values;

use schema::{Ty, resolve};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CpdlcMessage {
    /// `uplink` or `downlink`.
    pub direction: &'static str,
    /// Message identification number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<u8>,
    /// Message reference number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mrn: Option<u8>,
    /// `hh:mm:ss` when the message carries a timestamp.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
    pub elements: Vec<CpdlcElement>,
    /// The elements' texts joined with `, `.
    pub text: String,
    /// False when the payload ran out or held an invalid value part way.
    pub complete: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CpdlcElement {
    /// `UM20`, `DM6`.
    pub id: String,
    /// libacars ASN.1 name, `uM20Altitude`.
    pub tag: String,
    /// Template, `CLIMB TO AND MAINTAIN [altitude]`.
    pub label: String,
    /// Rendered text, `CLIMB TO AND MAINTAIN FL350`.
    pub text: String,
    /// Arguments keyed by the template's bracket names in snake case.
    pub values: Map<String, Value>,
}

/// Decodes a FANS-1/A ATC message body: the octets after the ARINC 622 IMI and registration,
/// before the CRC. `None` when not even the header and first element decode.
pub fn decode(body: &[u8], downlink: bool) -> Option<CpdlcMessage> {
    let (msg_type, elem_type) = if downlink {
        ("FANSATCDownlinkMessage", "FANSATCDownlinkMsgElementId")
    } else {
        ("FANSATCUplinkMessage", "FANSATCUplinkMsgElementId")
    };
    let (_, Ty::Seq(members)) = resolve(msg_type)? else {
        return None;
    };
    let [header, _, more] = members else {
        return None;
    };
    if header.name != "aTCMessageheader" || !more.name.ends_with("seqOf") {
        return None;
    }
    let mut b = BitReader::new(body);
    let has_more = b.read(1)? == 1;
    let header = uper::decode_type(header.ty, &mut b)?;
    let first = element::element(elem_type, &uper::decode_type(elem_type, &mut b)?)?;
    let mut m = CpdlcMessage {
        direction: if downlink { "downlink" } else { "uplink" },
        min: header["msgIdentificationNumber"].as_u64().map(|v| v as u8),
        mrn: header
            .get("msgReferenceNumber")
            .and_then(Value::as_u64)
            .map(|v| v as u8),
        timestamp: header
            .get("timestamp")
            .and_then(|t| text::text_of("FANSTimestamp", t)),
        elements: vec![first],
        text: String::new(),
        complete: true,
    };
    if has_more {
        let rest = uper::decode_type(more.ty, &mut b).and_then(|v| further(elem_type, &v));
        match rest {
            Some(rest) => m.elements.extend(rest),
            None => m.complete = false,
        }
    }
    if b.remaining() >= 8 {
        m.complete = false;
    }
    m.text = m
        .elements
        .iter()
        .map(|e| e.text.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    Some(m)
}

/// The elements after the first, all or none.
fn further(elem_type: &str, v: &Value) -> Option<Vec<CpdlcElement>> {
    v.as_array()?
        .iter()
        .map(|e| element::element(elem_type, e))
        .collect()
}

#[cfg(test)]
mod tests;
