//! The compressed CLNP data PDU of the ATN mobile SNDCF (ICAO Doc 9705 5.7.6.3), as dumpvdl2
//! reads it. Ported from xng (MIT, Kevin Elliott and the xng contributors).

use sdrmm_decoder::Tally;
use sdrmm_dsp::Pending;
use serde_json::{Value, json};

use super::{MAX_PENDING_ASSEMBLIES, MAX_REASSEMBLY_BYTES, clnp_payload};

const COMPRESSED_TIMEOUT_SECS: f64 = 60.0;

/// A compressed CLNP data PDU header: type and priority nibbles, lifetime in half seconds,
/// flags, then the local reference (7 bits, or 15 when the EXP bit is set). Types 1 and 3 and
/// the derived types 6, 7, 9 and 0xA carry a PDU id; derived PDUs (segments) add the offset
/// and total length, and 7 and 0xA have more segments to follow.
struct Header {
    kind: u8,
    priority: u8,
    lifetime: u8,
    flags: u8,
    lref: u16,
    pdu_id: Option<u16>,
    derived: bool,
    more: bool,
    offset: u16,
    total_len: u16,
    len: usize,
}

fn be16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*b.get(at)?, *b.get(at + 1)?]))
}

fn header(b: &[u8]) -> Option<Header> {
    if b.len() < 4 {
        return None;
    }
    let kind = b[0] >> 4;
    let derived = matches!(kind, 6 | 7 | 9 | 0xA);
    let mut pos = 4;
    let lref = if b[3] & 0x80 != 0 {
        pos += 1;
        (u16::from(b[3] & 0x7F) << 8) | u16::from(*b.get(4)?)
    } else {
        u16::from(b[3] & 0x7F)
    };
    let mut pdu_id = None;
    if matches!(kind, 1 | 3) || derived {
        pdu_id = Some(be16(b, pos)?);
        pos += 2;
    }
    let (mut offset, mut total_len) = (0, 0);
    if derived {
        offset = be16(b, pos)?;
        total_len = be16(b, pos + 2)?;
        pos += 4;
        let data = b.len().checked_sub(pos)?;
        if usize::from(offset) + data > usize::from(total_len) || data == 0 {
            return None;
        }
    }
    if pos > b.len() {
        return None;
    }
    Some(Header {
        kind,
        priority: b[0] & 0x0F,
        lifetime: b[1],
        flags: b[2],
        lref,
        pdu_id,
        derived,
        more: matches!(kind, 7 | 0xA),
        offset,
        total_len,
        len: pos,
    })
}

/// A segment of a larger compressed PDU: its PDU id, offset, whether more follow, and its
/// header length. `None` for a PDU that is whole.
pub fn segment(b: &[u8]) -> Option<(u16, u16, bool, usize)> {
    let h = header(b)?;
    h.derived.then_some((h.pdu_id?, h.offset, h.more, h.len))
}

/// A compressed CLNP data PDU and, unless it is a segment of a larger one, its payload.
pub fn parse(b: &[u8], air: Option<bool>) -> Option<Value> {
    let h = header(b)?;
    let mut out = json!({
        "protocol": "CLNP",
        "compressed": true,
        "type": h.kind,
        "local_ref_a": h.lref,
        "priority": h.priority,
        "lifetime": f64::from(h.lifetime) / 2.0,
        "flags": h.flags,
    });
    if let Some(id) = h.pdu_id {
        out["pdu_id"] = json!(id);
    }
    if h.derived {
        out["offset"] = json!(h.offset);
        out["pdu_total_len"] = json!(h.total_len);
        out["more"] = json!(h.more);
        out["segmented"] = json!(true);
    } else {
        clnp_payload(b.get(h.len..)?, air, &mut out);
    }
    Some(out)
}

/// The COTP TPDU of a whole compressed CLNP data PDU.
pub fn cotp_tpdu(b: &[u8]) -> Option<&[u8]> {
    if !matches!(*b.first()? >> 4, 0..=3) {
        return None;
    }
    let payload = b.get(header(b)?.len..)?;
    match payload.first() {
        Some(0x81 | 0x82 | 0x85) | None => None,
        Some(_) => Some(payload),
    }
}

/// A compressed PDU put back together from its segments: the first segment's header, then the
/// whole payload.
pub fn parse_reassembled(first_segment: &[u8], payload: &[u8], air: Option<bool>) -> Option<Value> {
    let mut out = parse(first_segment, air)?;
    out["reassembled"] = json!(true);
    out["pdu_total_len"] = json!(payload.len());
    if let Some(m) = out.as_object_mut() {
        m.remove("segmented");
        m.remove("offset");
        m.remove("more");
    }
    clnp_payload(payload, air, &mut out);
    Some(out)
}

/// The AVLC source and destination and the PDU id: a compressed header carries no NSAPs.
#[derive(PartialEq, Eq)]
struct Key {
    src: String,
    dst: String,
    pdu_id: u16,
}

/// The segments of one compressed PDU so far, by offset.
#[derive(Default)]
struct Parts {
    first: Option<Vec<u8>>,
    segments: Vec<(usize, Vec<u8>)>,
    end: Option<usize>,
}

impl Parts {
    /// The payload once every segment is in, the first and the last among them.
    fn payload(&mut self) -> Option<Vec<u8>> {
        let end = self.end?;
        self.first.as_ref()?;
        self.segments.sort_by_key(|(o, _)| *o);
        let mut payload = Vec::with_capacity(end);
        for (o, d) in &self.segments {
            if *o > payload.len() {
                return None;
            }
            let skip = payload.len() - o;
            if skip < d.len() {
                payload.extend_from_slice(&d[skip..]);
            }
        }
        if payload.len() < end {
            return None;
        }
        payload.truncate(end);
        Some(payload)
    }
}

/// Puts compressed CLNP data PDUs back together from their segments.
pub struct Reassembler {
    pending: Pending<Key, Parts, f64>,
    /// PDUs whose segments never all came, since the decoder last booked them.
    pub(in crate::vdl2) lost: Tally,
}

impl Reassembler {
    pub fn new() -> Self {
        Self {
            pending: Pending::idle(MAX_PENDING_ASSEMBLIES, COMPRESSED_TIMEOUT_SECS),
            lost: Tally::default(),
        }
    }

    /// Takes one segment sent from `link.0` to `link.1` (AVLC addresses). Gives the first
    /// segment, for its header, and the whole payload once every segment has come.
    pub fn push(&mut self, b: &[u8], link: (&str, &str), now: f64) -> Option<(Vec<u8>, Vec<u8>)> {
        let (pdu_id, offset, more, hdr_len) = segment(b)?;
        let lost = &mut self.lost;
        self.pending.expire(now, |_, _, _| lost.reject(1));
        let data = b.get(hdr_len..)?;
        let offset = usize::from(offset);
        if offset + data.len() > MAX_REASSEMBLY_BYTES {
            lost.reject(1);
            return None;
        }
        let key = Key {
            src: link.0.to_owned(),
            dst: link.1.to_owned(),
            pdu_id,
        };
        let mut entry = self
            .pending
            .entry(key, now, Parts::default, |_, _, _| lost.reject(1));
        if offset == 0 {
            entry.first = Some(b.to_vec());
        }
        if !more {
            entry.end = Some(offset + data.len());
        }
        if !entry.segments.iter().any(|(o, _)| *o == offset) {
            entry.segments.push((offset, data.to_vec()));
        }
        let payload = entry.payload()?;
        let (_, parts) = entry.take();
        Some((parts.first?, payload))
    }
}

impl Default for Reassembler {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdrmm_aviation::cpdlc::atn::{build_downlink_wilco_for_test, fully_encoded};

    fn wilco_user_data() -> Vec<u8> {
        fully_encoded(&build_downlink_wilco_for_test())
    }

    #[test]
    fn header_and_cotp_payload() {
        let mut b = vec![0x1B, 93, 0xC0, 65, 0x09, 0x14];
        b.extend([0x04, 0xF0, 0x00, 0x1B, 0x80]);
        b.extend(wilco_user_data());
        let v = parse(&b, Some(true)).expect("compressed CLNP");
        assert_eq!(v["compressed"], true);
        assert_eq!(v["local_ref_a"], 65);
        assert_eq!(v["priority"], 11);
        assert_eq!(v["lifetime"], 46.5);
        assert_eq!(v["flags"], 192);
        assert_eq!(v["pdu_id"], 2324);
        assert_eq!(v["cotp"]["tpdu"], "DT");
        assert_eq!(v["cotp"]["app"]["application"], "CPDLC");
        let v = parse(&[0x2B, 10, 0, 0x81, 0x02, 0x04, 0xF0, 0, 1, 0x80], None).expect("EXP");
        assert_eq!(v["local_ref_a"], 0x0102);
        assert!(v.get("pdu_id").is_none());
    }

    #[test]
    fn a_concatenated_ak_comes_before_the_dt() {
        let mut b = vec![0x2B, 10, 0, 1];
        b.extend([0x04, 0x61, 0x00, 0x07, 0x03]);
        b.extend([0x04, 0xF0, 0x00, 0x07, 0x80]);
        b.extend(wilco_user_data());
        let v = parse(&b, Some(true)).expect("compressed CLNP");
        assert_eq!(v["cotp"]["tpdu"], "DT");
        assert_eq!(v["cotp"]["concatenated"][0]["tpdu"], "AK");
        assert_eq!(v["cotp"]["app"]["pdu"], "send");
    }

    fn seg(kind: u8, offset: u16, total: u16, data: &[u8]) -> Vec<u8> {
        let mut b = vec![(kind << 4) | 0x0B, 100, 0xC0, 66, 0x12, 0x34];
        b.extend(offset.to_be_bytes());
        b.extend(total.to_be_bytes());
        b.extend(data);
        b
    }

    #[test]
    fn segments_reassemble_in_any_order() {
        let payload: Vec<u8> = (0..10).collect();
        let total = payload.len() as u16;
        let mut r = Reassembler::new();
        let last = seg(6, 4, total, &payload[4..]);
        assert_eq!(r.push(&last, ("A1B2C3", "10ABCD"), 0.0), None);
        let first = seg(7, 0, total, &payload[..4]);
        let (head, whole) = r.push(&first, ("A1B2C3", "10ABCD"), 1.0).expect("whole");
        assert_eq!(head, first);
        assert_eq!(whole, payload);
    }

    #[test]
    fn a_segment_whose_tail_never_came_is_booked_lost() {
        let mut r = Reassembler::new();
        assert_eq!(r.push(&seg(7, 0, 8, &[1, 2, 3, 4]), ("A", "B"), 0.0), None);
        assert_eq!(r.push(&seg(7, 0, 8, &[1, 2, 3, 4]), ("A", "C"), 61.0), None);
        assert_eq!(r.lost.rejected(), 1);
    }

    #[test]
    fn a_segment_past_its_total_is_no_segment() {
        assert!(segment(&seg(6, 6, 8, &[1, 2, 3])).is_none());
        assert!(segment(&seg(6, 0, 8, &[])).is_none());
    }
}
