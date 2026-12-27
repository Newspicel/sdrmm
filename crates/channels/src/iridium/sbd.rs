use super::lcw::DaFrame;
use sdrmm_aviation::acars::assembler::Assembler;
use sdrmm_decoder::Tally;
use sdrmm_dsp::{Parts, PartsId, Pending};
use serde_json::json;

const FREQ_TOL_HZ: f64 = 2000.0;
const FRAG_GAP_S: f64 = 0.28;
const SBD_MULTI_EXPIRE_S: f64 = 5.0;
const ACARS_TIMEOUT_S: f64 = 120.0;
const MAX_PENDING: usize = 32;
/// The bytes one fragment carries at most.
const FRAGMENT: usize = 20;
/// Fragments held for every waiting packet together: a full count of eight on each carrier.
const FRAGMENTS_HELD: usize = 8 * MAX_PENDING;
/// Bytes held for the packets of every waiting message together: eight messages of the longest
/// an SBD modem sends, 1960 bytes.
const BODIES_ROOM: usize = 16 << 10;
const BODIES_HELD: usize = 8 * MAX_PENDING;

/// A burst's carrier and direction, matched by tolerance since the carrier drifts with Doppler.
#[derive(Clone, Copy, PartialEq)]
struct Carrier {
    freq: f64,
    uplink: bool,
}

impl Carrier {
    fn near(self, other: Self) -> bool {
        self.uplink == other.uplink && (self.freq - other.freq).abs() < FREQ_TOL_HZ
    }
}

struct Fragments {
    next_ctr: u8,
    parts: PartsId,
    count: u32,
}

struct MultiSbd {
    msgno: u8,
    msgcnt: u8,
    typ: u16,
    hdr: Header,
    parts: PartsId,
}

/// What a 7608 transfer header says of the queue it empties.
#[derive(Clone, Copy)]
struct Transfer {
    mtmsn: u16,
    packets: u8,
    backlog: u8,
}

/// What an SBD packet's header says of its message, kept as read until it is written out.
#[derive(Clone, Copy, Default)]
struct Header {
    /// The modem's IMEI in BCD and its message number, of a 0600 registration.
    modem: Option<([u8; 8], u16)>,
    msg_count: Option<u8>,
    iridium_time: u32,
    transfer: Option<Transfer>,
}

impl Header {
    fn details(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut hdr = serde_json::Map::new();
        if let Some((imei, momsn)) = self.modem {
            if let Some(imei) = imei_bcd(&imei) {
                hdr.insert("imei".into(), json!(imei));
            }
            hdr.insert("momsn".into(), json!(momsn));
        }
        if let Some(count) = self.msg_count {
            hdr.insert("msg_count".into(), json!(count));
        }
        if self.iridium_time != 0 {
            let time = super::ira::iri_time_unix(self.iridium_time);
            hdr.insert("time_unix".into(), json!(time));
        }
        if let Some(transfer) = self.transfer {
            hdr.insert("mtmsn".into(), json!(transfer.mtmsn));
            hdr.insert("packets".into(), json!(transfer.packets));
            hdr.insert("backlog".into(), json!(transfer.backlog));
        }
        hdr
    }
}

/// One SBD packet taken apart: its type, header, place in its message and body.
struct SbdParts<'a> {
    typ: u16,
    hdr: Header,
    msgno: u8,
    msgcnt: i16,
    body: &'a [u8],
}

/// Joins the fragments of an SBD packet and the packets of an SBD message. A full table pushes
/// out its oldest entry. A store with no room refuses the new part and gives its message up:
/// the messages that wait keep what they have. Each loss is counted.
pub struct SbdReassembler {
    fragments: Pending<Carrier, Fragments, f64>,
    multi: Pending<Carrier, MultiSbd, f64>,
    pieces: Parts,
    bodies: Parts,
    /// The packet a train of fragments joins into.
    packet: Vec<u8>,
    /// The message a run of packets joins into.
    whole: Vec<u8>,
    acars: Assembler,
    /// Messages whose later parts never came, since the decoder last booked them.
    pub(super) lost: Tally,
}

#[derive(Debug, Clone)]
pub struct SbdMessage {
    pub kind: &'static str,
    pub details: serde_json::Value,
    pub acars: Option<super::acars::AcarsBlock>,
}

impl SbdReassembler {
    pub fn new() -> Self {
        Self {
            fragments: Pending::idle(MAX_PENDING, FRAG_GAP_S),
            multi: Pending::idle(MAX_PENDING, SBD_MULTI_EXPIRE_S),
            pieces: Parts::holding(FRAGMENTS_HELD * FRAGMENT, FRAGMENTS_HELD),
            bodies: Parts::holding(BODIES_ROOM, BODIES_HELD),
            packet: Vec::with_capacity(FRAGMENTS_HELD * FRAGMENT),
            whole: Vec::with_capacity(BODIES_ROOM),
            acars: Assembler::new(ACARS_TIMEOUT_S),
            lost: Tally::default(),
        }
    }

    pub fn push(&mut self, f: &DaFrame, time: f64, freq: f64, ul: bool) -> Option<SbdMessage> {
        if !f.crc_ok {
            return None;
        }
        let (lost, pieces) = (&mut self.lost, &mut self.pieces);
        self.fragments.expire(time, |_, gone, _| {
            pieces.release(gone.parts);
            lost.reject(1);
        });
        let bytes = &f.data[..(f.len as usize).min(FRAGMENT)];
        let carrier = Carrier { freq, uplink: ul };
        if let Some(mut held) = self.fragments.find(time, |near, waiting| {
            near.near(carrier) && waiting.next_ctr == f.ctr
        }) {
            let filed = pieces.file(held.parts, held.count, bytes);
            held.count += 1;
            if filed && f.continuation {
                held.next_ctr = (f.ctr + 1) % 8;
                return None;
            }
            let (carrier, fragments) = held.take();
            if !filed {
                pieces.release(fragments.parts);
                lost.reject(1);
                return None;
            }
            let mut packet = std::mem::take(&mut self.packet);
            packet.clear();
            pieces.join_into(fragments.parts, &mut packet);
            pieces.release(fragments.parts);
            let message = self.parse_l2(&packet, carrier.uplink, time, carrier.freq);
            self.packet = packet;
            return message;
        }
        match (f.ctr, f.continuation) {
            (0, false) => self.parse_l2(bytes, ul, time, freq),
            (0, true) => {
                let first = Fragments {
                    next_ctr: 1,
                    parts: pieces.open(),
                    count: 1,
                };
                if pieces.file(first.parts, 0, bytes) {
                    self.fragments.insert(carrier, first, time, |_, gone, _| {
                        pieces.release(gone.parts);
                        lost.reject(1);
                    });
                } else {
                    lost.reject(1);
                }
                None
            }
            _ => None,
        }
    }

    fn parse_l2(&mut self, data: &[u8], ul: bool, time: f64, freq: f64) -> Option<SbdMessage> {
        let mut message = self.read_l2(data, ul, time, freq)?;
        if let Some(block) = &mut message.acars {
            self.acars.join(block, time);
            self.lost.reject(self.acars.take_dropped());
        }
        Some(message)
    }

    fn read_l2(&mut self, data: &[u8], ul: bool, time: f64, freq: f64) -> Option<SbdMessage> {
        if data.len() < 5 {
            return None;
        }
        if let Some(pos) = super::mtpos::extract(data, ul) {
            return Some(SbdMessage {
                kind: "mt-position",
                details: pos,
                acars: None,
            });
        }
        if let Some(mut g) = super::gsm::decode(data) {
            g["raw_l2_hex"] = json!(data.iter().map(|b| format!("{b:02x}")).collect::<String>());
            g["ul"] = json!(ul);
            return Some(SbdMessage {
                kind: "gsm",
                details: g,
                acars: None,
            });
        }
        let SbdParts {
            typ,
            hdr,
            msgno,
            msgcnt,
            body,
        } = Self::sbd_parts(data, ul)?;
        let (lost, bodies) = (&mut self.lost, &mut self.bodies);
        self.multi.expire(time, |_, gone, _| {
            bodies.release(gone.parts);
            lost.reject(1);
        });
        if msgno == 0 || (msgcnt <= 1 && msgno == 1) {
            return Some(Self::parse_acars(typ, body, hdr.details()));
        }
        let carrier = Carrier { freq, uplink: ul };
        if msgcnt > 1 && msgno == 1 {
            let first = MultiSbd {
                msgno,
                msgcnt: msgcnt as u8,
                typ,
                hdr,
                parts: bodies.open(),
            };
            if bodies.file(first.parts, u32::from(msgno), body) {
                self.multi.insert(carrier, first, time, |_, gone, _| {
                    bodies.release(gone.parts);
                    lost.reject(1);
                });
            } else {
                lost.reject(1);
            }
            return None;
        }
        if msgno > 1 {
            let mut held = self.multi.find(time, |near, multi| {
                near.near(carrier)
                    && multi.msgno.checked_add(1) == Some(msgno)
                    && msgno <= multi.msgcnt
            })?;
            let filed = bodies.file(held.parts, u32::from(msgno), body);
            held.msgno = msgno;
            held.key_mut().freq = freq;
            if filed && msgno < held.msgcnt {
                return None;
            }
            let (_, done) = held.take();
            if !filed {
                bodies.release(done.parts);
                lost.reject(1);
                return None;
            }
            let mut whole = std::mem::take(&mut self.whole);
            whole.clear();
            bodies.join_into(done.parts, &mut whole);
            bodies.release(done.parts);
            let mut hdr = done.hdr.details();
            hdr.insert("multi_packets".into(), json!(done.msgcnt));
            let message = Self::parse_acars(done.typ, &whole, hdr);
            self.whole = whole;
            return Some(message);
        }
        Some(Self::parse_acars(typ, body, hdr.details()))
    }

    fn sbd_parts(data: &[u8], ul: bool) -> Option<SbdParts<'_>> {
        let (typ, mut rest): (u16, &[u8]) = match (data[0], data[1]) {
            (0x76, t) if t != 5 => (u16::from_be_bytes([data[0], data[1]]), &data[2..]),
            (0x06, 0x00) => (0x0600, &data[2..]),
            _ => return None,
        };
        let mut hdr = Header::default();
        let mut msgno: u8 = 0;
        let mut msgcnt: i16 = -1;
        match typ {
            0x0600 => {
                if rest.len() < 29 {
                    return None;
                }
                let h = &rest[..29];
                if h[0] == 0x20 {
                    let imei = [h[5], h[6], h[7], h[8], h[9], h[10], h[11], h[12]];
                    hdr.modem = Some((imei, u16::from_be_bytes([h[13], h[14]])));
                }
                hdr.msg_count = Some(h[15]);
                hdr.iridium_time = u32::from_be_bytes([h[25], h[26], h[27], h[28]]);
                return Some(SbdParts {
                    typ,
                    hdr,
                    msgno: u8::from(h[15] != 0),
                    msgcnt: i16::from(h[15]),
                    body: &rest[29..],
                });
            }
            t if t >> 8 == 0x76 && (t & 0xff) == 0x08 => match rest.first() {
                Some(0x26) if rest.len() >= 7 => {
                    hdr.transfer = Some(Transfer {
                        mtmsn: u16::from_be_bytes([rest[1], rest[2]]),
                        packets: rest[3],
                        backlog: rest[4],
                    });
                    msgcnt = i16::from(rest[3]);
                    rest = &rest[7..];
                }
                Some(0x20) if rest.len() >= 5 => {
                    msgcnt = i16::from(rest[3]);
                    rest = &rest[5..];
                }
                _ => {}
            },
            _ => {}
        }
        if ul && rest.len() >= 3 && (rest[0] == 0x50 || rest[0] == 0x51) {
            rest = &rest[3..];
        }
        if rest.len() > 3 && rest[0] == 0x10 {
            let len = rest[1] as usize;
            msgno = rest[2];
            rest = &rest[3..];
            if rest.len() > len {
                rest = &rest[..len];
            }
        }
        Some(SbdParts {
            typ,
            hdr,
            msgno,
            msgcnt,
            body: rest,
        })
    }

    fn parse_acars(
        typ: u16,
        payload: &[u8],
        mut hdr: serde_json::Map<String, serde_json::Value>,
    ) -> SbdMessage {
        hdr.insert("type".into(), json!(format!("{typ:04x}")));
        if payload.first() != Some(&0x01) || payload.len() < 16 {
            hdr.insert(
                "payload_hex".into(),
                json!(
                    payload
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect::<String>()
                ),
            );
            let printable = payload
                .iter()
                .filter(|&&b| (0x20..0x7f).contains(&b))
                .count();
            if printable * 2 >= payload.len() {
                let text: String = payload
                    .iter()
                    .map(|&b| {
                        if (0x20..0x7f).contains(&b) {
                            b as char
                        } else {
                            '.'
                        }
                    })
                    .collect();
                hdr.insert("payload_text".into(), json!(text));
            }
            return SbdMessage {
                kind: "sbd",
                details: serde_json::Value::Object(hdr),
                acars: None,
            };
        }
        let body = if payload.get(1) == Some(&0x03) && payload.len() > 9 {
            let mut b = vec![0x01];
            b.extend_from_slice(&payload[9..]);
            b
        } else {
            payload.to_vec()
        };
        let acars = super::acars::parse(&body);
        hdr.insert("acars_ok".into(), json!(acars.as_ref().map(|a| a.crc_ok)));
        SbdMessage {
            kind: "sbd",
            details: serde_json::Value::Object(hdr),
            acars,
        }
    }
}

fn imei_bcd(b: &[u8]) -> Option<String> {
    if b.len() < 8 {
        return None;
    }
    let mut digits = Vec::with_capacity(16);
    for &x in &b[..8] {
        digits.push(x & 0xf);
        digits.push(x >> 4);
    }
    if digits.iter().any(|&d| d > 9) {
        return None;
    }
    Some(digits[1..16].iter().map(|d| char::from(b'0' + d)).collect())
}

impl Default for SbdReassembler {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn imei_bcd_decodes_15_digits() {
        let bytes = [0x33, 0x00, 0x32, 0x04, 0x23, 0x91, 0x27, 0x01];
        assert_eq!(imei_bcd(&bytes).as_deref(), Some("300234032197210"));
        let bad = [0xa3, 0x00, 0x32, 0x04, 0x23, 0x91, 0x27, 0x01];
        assert_eq!(imei_bcd(&bad), None);
        assert_eq!(imei_bcd(&[0u8; 4]), None);
    }

    #[test]
    fn sbd_0600_registration_exposes_imei_momsn_count() {
        let mut data = vec![0x06, 0x00];
        let mut h = vec![0u8; 29];
        h[0] = 0x20;
        h[5..13].copy_from_slice(&[0x33, 0x00, 0x32, 0x04, 0x23, 0x91, 0x27, 0x01]);
        h[13] = 0x01;
        h[14] = 0x2c;
        h[15] = 1;
        data.extend_from_slice(&h);
        data.extend_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
        let m = SbdReassembler::new()
            .parse_l2(&data, true, 0.0, 0.0)
            .expect("sbd message");
        assert_eq!(m.kind, "sbd");
        assert_eq!(m.details["type"], json!("0600"));
        assert_eq!(m.details["imei"], json!("300234032197210"));
        assert_eq!(m.details["momsn"], json!(300));
        assert_eq!(m.details["msg_count"], json!(1));
        assert_eq!(m.details["payload_hex"], json!("deadbeef"));
        assert!(m.details.get("time_unix").is_none());
    }

    #[test]
    fn sbd_0600_non_0x20_subtype_omits_imei() {
        let mut data = vec![0x06, 0x00];
        let mut h = vec![0u8; 29];
        h[0] = 0x10;
        h[5..13].copy_from_slice(&[0x33, 0x00, 0x32, 0x04, 0x23, 0x91, 0x27, 0x01]);
        h[13] = 0x01;
        h[14] = 0x2c;
        h[15] = 1;
        data.extend_from_slice(&h);
        data.extend_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
        let m = SbdReassembler::new()
            .parse_l2(&data, false, 0.0, 0.0)
            .expect("sbd message");
        assert_eq!(m.details["type"], json!("0600"));
        assert!(m.details.get("imei").is_none(), "imei must be 0x20-only");
        assert!(m.details.get("momsn").is_none(), "momsn must be 0x20-only");
        assert_eq!(m.details["msg_count"], json!(1));
    }

    #[test]
    fn sbd_text_payload_is_rendered() {
        let mut data = vec![0x76, 0x08, 0x26, 0, 0, 0, 0, 0, 0];
        data.extend_from_slice(b"ST_TXT:ID:01");
        let m = SbdReassembler::new()
            .parse_l2(&data, false, 0.0, 0.0)
            .expect("sbd message");
        assert_eq!(m.details["type"], json!("7608"));
        assert_eq!(m.details["payload_text"], json!("ST_TXT:ID:01"));
        assert!(m.acars.is_none(), "not ACARS (no 0x01 SOH)");
    }

    #[test]
    fn an_acars_message_over_two_sbd_messages_is_joined() {
        let sbd = |block_id, msg_num, text, more| {
            let mut data = vec![0x76, 0x08, 0x26, 0, 0, 0, 0, 0, 0];
            data.extend(sdrmm_aviation::acars::block::build(
                '2',
                "N321AB",
                None,
                "H1",
                block_id,
                Some(msg_num),
                Some("UA1234"),
                text,
                more,
            ));
            data
        };
        let mut r = SbdReassembler::new();
        let first = r
            .parse_l2(&sbd('4', "M11A", "FIRST-", true), true, 0.0, 0.0)
            .and_then(|m| m.acars)
            .expect("first block");
        assert_eq!(first.core.assstat.as_deref(), Some("in progress"));
        let last = r
            .parse_l2(&sbd('5', "M11B", "SECOND", false), true, 9.0, 40_000.0)
            .and_then(|m| m.acars)
            .expect("last block");
        assert_eq!(last.core.text, "FIRST-SECOND");
        assert!(last.core.reassembled);
        assert!(r.lost.is_empty());
    }

    #[test]
    fn sbd_7608_transfer_exposes_mtmsn_packets_backlog() {
        let data = [
            0x76, 0x08, 0x26, 0x00, 0x07, 0x01, 0x02, 0x00, 0x00, 0xca, 0xfe,
        ];
        let m = SbdReassembler::new()
            .parse_l2(&data, false, 0.0, 0.0)
            .expect("sbd message");
        assert_eq!(m.details["type"], json!("7608"));
        assert_eq!(m.details["mtmsn"], json!(7));
        assert_eq!(m.details["packets"], json!(1));
        assert_eq!(m.details["backlog"], json!(2));
        assert_eq!(m.details["payload_hex"], json!("cafe"));
    }

    #[test]
    fn sbd_multi_packet_reassembles() {
        let mut r = SbdReassembler::new();
        let p1 = [
            0x76, 0x08, 0x26, 0x00, 0x05, 0x02, 0x00, 0x00, 0x00, 0x10, 0x02, 0x01, 0xde, 0xad,
        ];
        assert!(
            r.parse_l2(&p1, false, 0.0, 0.0).is_none(),
            "first packet must buffer"
        );
        let p2 = [0x76, 0x0a, 0x10, 0x02, 0x02, 0xbe, 0xef];
        let m = r
            .parse_l2(&p2, false, 0.1, 0.0)
            .expect("multi-packet message completes");
        assert_eq!(
            m.details["type"],
            json!("7608"),
            "carries first packet's type"
        );
        assert_eq!(
            m.details["payload_hex"],
            json!("deadbeef"),
            "bodies concatenated"
        );
        assert_eq!(
            m.details["multi_packets"],
            json!(2),
            "marked as 2-packet reassembly"
        );
        assert!(
            r.parse_l2(&p2, false, 0.2, 0.0).is_none(),
            "orphan continuation dropped"
        );
    }

    #[test]
    fn sbd_continuations_stay_on_their_own_channel() {
        let mut r = SbdReassembler::new();
        let first = |tag: u8| {
            [
                0x76, 0x08, 0x26, 0x00, 0x05, 0x02, 0x00, 0x00, 0x00, 0x10, 0x02, 0x01, tag, tag,
            ]
        };
        let second = |tag: u8| [0x76, 0x0a, 0x10, 0x02, 0x02, tag, tag];
        assert!(r.parse_l2(&first(0xaa), false, 0.0, 0.0).is_none());
        assert!(r.parse_l2(&first(0xbb), false, 0.1, 40_000.0).is_none());
        let b = r
            .parse_l2(&second(0xbb), false, 0.2, 40_100.0)
            .expect("second channel completes");
        assert_eq!(b.details["payload_hex"], json!("bbbbbbbb"));
        let a = r
            .parse_l2(&second(0xaa), false, 0.3, 50.0)
            .expect("first channel completes");
        assert_eq!(a.details["payload_hex"], json!("aaaaaaaa"));
    }

    #[test]
    fn sbd_multi_packet_expires() {
        let mut r = SbdReassembler::new();
        let p1 = [
            0x76, 0x08, 0x26, 0x00, 0x05, 0x02, 0x00, 0x00, 0x00, 0x10, 0x02, 0x01, 0xde, 0xad,
        ];
        assert!(r.parse_l2(&p1, false, 0.0, 0.0).is_none());
        let p2 = [0x76, 0x0a, 0x10, 0x02, 0x02, 0xbe, 0xef];
        assert!(
            r.parse_l2(&p2, false, 6.0, 0.0).is_none(),
            "late continuation expired"
        );
        assert_eq!(r.lost.rejected(), 1, "the expired message is booked lost");
    }
    fn fragment(ctr: u8, continuation: bool) -> DaFrame {
        DaFrame {
            continuation,
            ctr,
            len: FRAGMENT as u8,
            data: [0x55; FRAGMENT],
            crc_ok: true,
            bch_corrected: 0,
        }
    }

    #[test]
    fn fragments_wait_in_the_room_held_and_a_train_too_long_is_counted_lost() {
        let mut r = SbdReassembler::new();
        let carriers = MAX_PENDING - 1;
        let grown = sdrmm_test_support::measure_growth(|| {
            for carrier in 0..carriers {
                let freq = carrier as f64 * 10_000.0;
                assert!(r.push(&fragment(0, true), 0.0, freq, false).is_none());
            }
            for ctr in 1..=FRAGMENTS_HELD - carriers + 1 {
                let next = fragment((ctr % 8) as u8, true);
                assert!(r.push(&next, 0.1, 0.0, false).is_none());
                assert!(r.pieces.used() <= FRAGMENTS_HELD * FRAGMENT);
            }
        });
        assert_eq!(grown, 0);
        assert_eq!(r.lost.rejected(), 1, "the train that outgrew the room");
        assert_eq!(r.fragments.len(), carriers - 1);
        assert_eq!(r.pieces.used(), (carriers - 1) * FRAGMENT);
        let grown = sdrmm_test_support::measure_growth(|| {
            assert!(r.push(&fragment(0, false), 9.0, 0.0, false).is_none());
        });
        assert_eq!(grown, 0);
        assert!(r.pieces.is_empty(), "what aged gave its room back");
        assert_eq!(r.lost.rejected() as usize, carriers);
    }

    #[test]
    fn packets_wait_in_the_room_held_and_a_message_too_long_is_counted_lost() {
        let mut r = SbdReassembler::new();
        let packet = |msgno: u8| {
            let mut data = vec![0x76, 0x0a, 0x10, 200, msgno];
            data.extend([msgno; 200]);
            data
        };
        let first = |tag: u8| {
            [
                0x76, 0x08, 0x26, 0x00, 0x05, 0xff, 0x00, 0x00, 0x00, 0x10, 0x02, 0x01, tag, tag,
            ]
        };
        let packets: Vec<Vec<u8>> = (2..=u8::MAX).map(packet).collect();
        let grown = sdrmm_test_support::measure_growth(|| {
            for carrier in 0..MAX_PENDING {
                let freq = carrier as f64 * 10_000.0;
                assert!(
                    r.parse_l2(&first(carrier as u8), false, 0.0, freq)
                        .is_none()
                );
            }
            for packet in &packets {
                assert!(r.parse_l2(packet, false, 0.1, 0.0).is_none());
                assert!(r.bodies.used() <= BODIES_ROOM);
            }
        });
        assert_eq!(grown, 0);
        assert_eq!(r.lost.rejected(), 1, "the message that outgrew the room");
        assert_eq!(r.multi.len(), MAX_PENDING - 1);
        assert_eq!(r.bodies.used(), 2 * (MAX_PENDING - 1));
        let second = [0x76, 0x0a, 0x10, 0x02, 0x02, 0xbe, 0xef];
        assert!(r.parse_l2(&second, false, 0.2, 0.0).is_none(), "it is gone");
    }
}
