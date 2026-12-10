use sdrmm_dsp::{Parts, PartsId, Pending, crc16_msb, crc32_mpeg};
use serde::Serialize;

use crate::acars::codec;
use crate::acars::reasm::{Inline, TAIL};

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "frame", rename_all = "snake_case")]
pub enum MiamFrame {
    SingleTransfer(CorePdu),
    FileTransferReq {
        file_id: u16,
        file_size: u32,
    },
    FileTransferAccept {
        file_id: u16,
        segment_size: u8,
    },
    FileSegment {
        file_id: u16,
        segment_id: u16,
        payload: String,
    },
    FileTransferAbort {
        file_id: u16,
        reason: u8,
    },
    XoffInd {
        file_id: Option<u16>,
    },
    XonInd {
        file_id: Option<u16>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CorePdu {
    pub version: u8,
    pub pdu_type: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aircraft_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_id: Option<String>,
    pub msg_num: Option<u8>,
    /// Registration without the dots it is padded with (`..B-LXM`), v1 only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tail: Option<String>,
    /// ACARS label and sublabel of the message inside (ACARS app types).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sublabel: Option<String>,
    /// CRC of the uncompressed body as sent (CRC-32 ARINC 665 in v1, CRC-16 in v2).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crc: Option<u32>,
    /// Whether the body matches `crc`; `None` when there is no body. A PDU received cut short
    /// never matches.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crc_ok: Option<bool>,
    /// False when the v1 header announces more bytes than arrived. What inflated is still what
    /// was sent, but the last field may be cut.
    pub complete: bool,
    pub compressed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub data_len: usize,
}

pub fn parse(text: &str) -> Option<MiamFrame> {
    let (first, rest) = {
        let mut ch = text.chars();
        (ch.next()?, ch.as_str())
    };
    let num = |s: &str, n: usize| -> Option<u32> { s.get(..n)?.parse().ok() };
    match first {
        'T' => core_pdu(rest).map(MiamFrame::SingleTransfer),
        'F' => Some(MiamFrame::FileTransferReq {
            file_id: num(rest, 3)? as u16,
            file_size: num(rest.get(3..)?, 6)?,
        }),
        'K' => Some(MiamFrame::FileTransferAccept {
            file_id: num(rest, 3)? as u16,
            segment_size: {
                let c = rest.as_bytes().get(3).copied()?;
                match c {
                    b'0'..=b'9' => c - b'0',
                    b'A'..=b'F' => c - b'A' + 10,
                    _ => return None,
                }
            },
        }),
        'S' => Some(MiamFrame::FileSegment {
            file_id: num(rest, 3)? as u16,
            segment_id: num(rest.get(3..)?, 3)? as u16,
            payload: rest.get(6..)?.to_string(),
        }),
        'A' => Some(MiamFrame::FileTransferAbort {
            file_id: num(rest, 3)? as u16,
            reason: num(rest.get(3..)?, 1)? as u8,
        }),
        'Y' => Some(MiamFrame::XoffInd {
            file_id: num(rest, 3).map(|v| v as u16),
        }),
        'X' => Some(MiamFrame::XonInd {
            file_id: num(rest, 3).map(|v| v as u16),
        }),
        _ => None,
    }
}

/// The aircraft and file number that tie the segments of one file transfer together.
#[derive(PartialEq, Eq)]
struct FileKey {
    tail: Inline<TAIL>,
    file_id: u16,
}

/// Joins the segments of a file transfer. A full table pushes out its oldest transfer. A file
/// longer than the room held is refused when it is announced, and a store with no room refuses
/// the new segment and gives its transfer up: the transfers that wait keep what they have. Each
/// loss is counted.
pub struct FileReassembler {
    pending: Pending<FileKey, FileEntry, f64>,
    segments: Parts,
    dropped: u32,
}

struct FileEntry {
    expected: usize,
    parts: PartsId,
}

const FILE_TIMEOUT_SECS: f64 = 600.0;
const MAX_FILES: usize = 16;
/// Bytes held for the segments of every waiting transfer together.
const SEGMENTS_ROOM: usize = 64 << 10;
const SEGMENTS_HELD: usize = 512;

impl FileReassembler {
    pub fn new() -> Self {
        Self {
            pending: Pending::idle(MAX_FILES, FILE_TIMEOUT_SECS),
            segments: Parts::holding(SEGMENTS_ROOM, SEGMENTS_HELD),
            dropped: 0,
        }
    }

    pub fn push(&mut self, tail: &str, text: &str, now: f64) -> Option<CorePdu> {
        let (dropped, segments) = (&mut self.dropped, &mut self.segments);
        self.pending.expire(now, |_, gone, _| {
            segments.release(gone.parts);
            *dropped += 1;
        });
        let key = |file_id| Inline::of(tail).map(|tail| FileKey { tail, file_id });
        match parse(text)? {
            MiamFrame::FileTransferReq { file_id, file_size } => {
                let expected = file_size as usize;
                let key = key(file_id).filter(|_| expected <= SEGMENTS_ROOM);
                let Some(key) = key else {
                    *dropped += 1;
                    return None;
                };
                if let Some(restarted) = self.pending.take(&key) {
                    *dropped += u32::from(segments.count(restarted.parts) > 0);
                    segments.release(restarted.parts);
                }
                let entry = FileEntry {
                    expected,
                    parts: segments.open(),
                };
                self.pending.insert(key, entry, now, |_, gone, _| {
                    segments.release(gone.parts);
                    *dropped += 1;
                });
                None
            }
            MiamFrame::FileTransferAbort { file_id, .. } => {
                if let Some(aborted) = self.pending.take(&key(file_id)?) {
                    segments.release(aborted.parts);
                }
                None
            }
            MiamFrame::FileSegment {
                file_id,
                segment_id,
                payload,
            } => {
                let entry = self.pending.get(&key(file_id)?, now)?;
                let filed = segments.file(entry.parts, u32::from(segment_id), payload.as_bytes());
                if filed && segments.len_of(entry.parts) < entry.expected {
                    return None;
                }
                let contiguous = segments
                    .of(entry.parts)
                    .map(|(segment, _)| segment)
                    .zip(1u32..)
                    .all(|(have, want)| have == want);
                if filed && !contiguous {
                    return None;
                }
                let (_, done) = entry.take();
                let combined = filed.then(|| segments.text(done.parts));
                segments.release(done.parts);
                *dropped += u32::from(!filed);
                core_pdu(&combined?)
            }
            _ => None,
        }
    }

    /// Transfers whose segments never all came since the last call: timed out, pushed out of a
    /// full table, restarted, or with no room for the file.
    #[must_use]
    pub fn take_dropped(&mut self) -> u32 {
        std::mem::take(&mut self.dropped)
    }
}

impl Default for FileReassembler {
    fn default() -> Self {
        Self::new()
    }
}

/// Base85 with `!` as the zero digit and `z` for an all-zero word, 5 characters to 4 bytes. A
/// short last group (a frame received cut short) is completed with `u` and gives one byte less
/// than its characters (the Adobe rule).
fn base85_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() / 5 * 4 + 8);
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'z' {
            out.extend_from_slice(&[0, 0, 0, 0]);
            i += 1;
            continue;
        }
        let n = (b.len() - i).min(5);
        if n < 2 {
            break;
        }
        let mut v: u64 = 0;
        for k in 0..5 {
            let d = if k < n { b[i + k] } else { b'u' };
            if !(0x21..0x21 + 85).contains(&d) {
                return None;
            }
            v = v * 85 + u64::from(d - 0x21);
        }
        if n == 5 && v > u64::from(u32::MAX) {
            return None;
        }
        let keep = if n == 5 { 4 } else { n - 1 };
        let word = u32::try_from(v).unwrap_or(u32::MAX).to_be_bytes();
        out.extend_from_slice(&word[..keep]);
        i += n;
    }
    Some(out)
}

/// CRC-32 of ARINC 665, as MIAM CORE v1 sends it.
fn crc32_arinc665(data: &[u8]) -> u32 {
    !crc32_mpeg(data)
}

/// CRC-16 with the CCITT polynomial from `0xFFFF`, as MIAM CORE v2 sends it.
fn crc16_arinc(data: &[u8]) -> u16 {
    crc16_msb(0x1021, 0xFFFF, data)
}

fn pdu_type_name(code: u8) -> &'static str {
    match code {
        0 => "data",
        1 => "ack",
        2 => "aloha",
        3 => "aloha-reply",
        _ => "unknown",
    }
}

/// The header and body bytes of a CORE PDU, and how many pad bytes end a whole body.
struct Frame {
    hdr: Vec<u8>,
    body: Vec<u8>,
    body_pad: usize,
}

fn frame(text: &str) -> Option<Frame> {
    let b = text.as_bytes();
    if b.len() < 3 {
        return None;
    }
    let (bpad, hpad) = (b[0], b[1]);
    if !matches!(bpad, b'0'..=b'3' | b'-' | b'.') || !matches!(hpad, b'0'..=b'3') {
        return None;
    }
    let (hdr_txt, body_txt) = text.get(2..)?.split_once('|')?;
    if hdr_txt.is_empty() {
        return None;
    }
    let mut hdr = base85_decode(hdr_txt)?;
    let hpad = usize::from(hpad - b'0');
    if hdr.len() < hpad + 1 {
        return None;
    }
    hdr.truncate(hdr.len() - hpad);
    let (body, body_pad) = match bpad {
        b'0'..=b'3' => {
            let v = base85_decode(body_txt)?;
            let pad = usize::from(bpad - b'0').min(v.len());
            (v, if whole_groups(body_txt) { pad } else { 0 })
        }
        b'-' => (body_txt.as_bytes().to_vec(), 0),
        _ => (Vec::new(), 0),
    };
    Some(Frame {
        hdr,
        body,
        body_pad,
    })
}

/// Padding sits at the end of a whole body: a frame cut inside its last base85 group never got
/// there, and one cut on a group boundary is told by the v1 PDU length.
fn whole_groups(body_txt: &str) -> bool {
    body_txt
        .bytes()
        .filter(|c| *c != b'z' && !c.is_ascii_whitespace())
        .count()
        .is_multiple_of(5)
}

fn core_pdu(text: &str) -> Option<CorePdu> {
    let Frame {
        hdr,
        mut body,
        body_pad,
    } = frame(text)?;
    let version = hdr[0] & 0xF;
    let pdu_type_v = (hdr[0] >> 4) & 0xF;
    let mut pdu = CorePdu {
        version,
        pdu_type: pdu_type_name(pdu_type_v),
        aircraft_id: None,
        app_id: None,
        msg_num: None,
        tail: None,
        label: None,
        sublabel: None,
        crc: None,
        crc_ok: None,
        complete: true,
        compressed: false,
        text: None,
        data_len: 0,
    };
    if pdu_type_v != 0 || !(version == 1 || version == 2) {
        return Some(pdu);
    }
    let mut h = &hdr[1..];
    if version == 1 {
        if h.len() < 19 {
            return Some(pdu);
        }
        let pdu_len = (usize::from(h[0]) << 16) | (usize::from(h[1]) << 8) | usize::from(h[2]);
        pdu.complete = pdu_len <= hdr.len() + body.len() - body_pad;
        let id = String::from_utf8_lossy(&h[3..10]).trim().to_owned();
        let tail = id.trim_start_matches('.').trim().to_owned();
        pdu.tail = (!tail.is_empty()).then_some(tail);
        pdu.aircraft_id = Some(id);
        h = &h[10..];
    } else if h.len() < 6 {
        return Some(pdu);
    }
    if pdu.complete {
        body.truncate(body.len() - body_pad);
    }
    let compression = read_message_fields(&mut pdu, h);
    pdu.compressed = compression == 0x1;
    let data = if pdu.compressed && !body.is_empty() {
        match codec::inflate_raw_partial(&body)? {
            (v, true) => v,
            (v, false) if !pdu.complete && !v.is_empty() => v,
            _ => return None,
        }
    } else {
        body
    };
    check_and_read(&mut pdu, &data);
    Some(pdu)
}

/// Reads the message number, the application id and the CRC that follow the v1 aircraft id
/// (or open a v2 header); gives the compression code.
fn read_message_fields(pdu: &mut CorePdu, h: &[u8]) -> u8 {
    pdu.msg_num = Some((h[0] >> 1) & 0x7F);
    let compression = ((h[1] << 2) | ((h[2] >> 6) & 0x3)) & 0x7;
    let app_type = h[2] & 0xF;
    let h = &h[3..];
    let app_id_len = match app_type {
        0 => 2,
        1 => 4,
        2 | 3 => 6,
        t if pdu.version == 2 && (t & 0x8) != 0 && t != 0xD => usize::from(t & 0x7) + 1,
        _ => 0,
    };
    let crc_len = if pdu.version == 1 { 4 } else { 2 };
    if app_id_len > 0 && h.len() >= app_id_len {
        let app_id = String::from_utf8_lossy(&h[..app_id_len]).trim().to_owned();
        if app_type <= 2 {
            pdu.label = app_id.get(..2).map(str::to_owned);
            pdu.sublabel = app_id
                .get(2..4)
                .map(str::to_owned)
                .filter(|v| !v.trim().is_empty());
        }
        pdu.app_id = Some(app_id);
        if let Some(c) = h.get(app_id_len..app_id_len + crc_len) {
            pdu.crc = Some(c.iter().fold(0u32, |a, &b| (a << 8) | u32::from(b)));
        }
    }
    compression
}

fn check_and_read(pdu: &mut CorePdu, data: &[u8]) {
    if !data.is_empty() {
        let check = if pdu.version == 1 {
            crc32_arinc665(data)
        } else {
            u32::from(crc16_arinc(data))
        };
        pdu.crc_ok = Some(pdu.complete && pdu.crc == Some(check));
    }
    pdu.data_len = data.len();
    if !data.is_empty()
        && data
            .iter()
            .all(|&c| c == b'\r' || c == b'\n' || c == b'\t' || (0x20..0x7F).contains(&c))
    {
        pdu.text = Some(String::from_utf8_lossy(data).into_owned());
    }
}

#[cfg(any(test, feature = "testing"))]
pub mod testing {
    #[cfg(test)]
    use crate::acars::codec;

    pub fn base85_encode(data: &[u8]) -> String {
        let mut s = String::new();
        for chunk in data.chunks(4) {
            let mut w = [0u8; 4];
            w[..chunk.len()].copy_from_slice(chunk);
            let mut v = u64::from(u32::from_be_bytes(w));
            let mut digits = [0u8; 5];
            for d in digits.iter_mut().rev() {
                *d = (v % 85) as u8 + 0x21;
                v /= 85;
            }
            s.extend(digits.iter().map(|&d| d as char));
        }
        s
    }

    fn padded(data: &[u8]) -> (usize, Vec<u8>) {
        let pad = (4 - data.len() % 4) % 4;
        let mut out = data.to_vec();
        out.extend(std::iter::repeat_n(0, pad));
        (pad, out)
    }

    #[cfg(test)]
    pub fn deflated_data_pdu(inner: &[u8]) -> String {
        let compressed = codec::testing::deflate_raw(inner);
        let mut hdr = vec![0x01u8];
        let total = 20 + compressed.len();
        hdr.extend_from_slice(&[(total >> 16) as u8, (total >> 8) as u8, total as u8]);
        hdr.extend_from_slice(b".N12345");
        hdr.push((42 << 1) | 1);
        hdr.push(0x00);
        hdr.push(0x40);
        hdr.extend_from_slice(b"T2");
        hdr.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
        let (hpad, hdr) = padded(&hdr);
        let (bpad, body) = padded(&compressed);
        format!(
            "T{bpad}{hpad}{}|{}",
            base85_encode(&hdr),
            base85_encode(&body)
        )
    }

    pub fn plain_data_pdu(text: &str) -> String {
        let mut hdr = vec![0x01u8];
        hdr.extend_from_slice(&[0, 0, 32]);
        hdr.extend_from_slice(b".N00001");
        hdr.push(2 << 1);
        hdr.push(0x00);
        hdr.push(0x00);
        hdr.extend_from_slice(b"T2");
        hdr.extend_from_slice(&[0, 0, 0, 0]);
        let (hpad, hdr) = padded(&hdr);
        format!("-{hpad}{}|{text}", base85_encode(&hdr))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        testing::{base85_encode, deflated_data_pdu, plain_data_pdu},
        *,
    };

    #[test]
    fn base85_roundtrip() {
        let data = b"MIAM-CORE-TEST!!";
        let enc = base85_encode(data);
        assert_eq!(base85_decode(&enc).unwrap(), data);
        assert_eq!(base85_decode("z").unwrap(), vec![0, 0, 0, 0]);
    }

    #[test]
    fn a_base85_group_above_the_u32_range_is_rejected() {
        assert_eq!(
            base85_decode("s8W-!"),
            Some(0xFFFF_FFFFu32.to_be_bytes().to_vec())
        );
        assert_eq!(base85_decode("s8W-\""), None, "85^5-1 wraps past u32");
        assert_eq!(base85_decode("uuuuu"), None);
    }

    #[test]
    fn file_transfer_frames_parse() {
        assert_eq!(
            parse("F012000345"),
            Some(MiamFrame::FileTransferReq {
                file_id: 12,
                file_size: 345
            })
        );
        assert_eq!(
            parse("S012003abc"),
            Some(MiamFrame::FileSegment {
                file_id: 12,
                segment_id: 3,
                payload: "abc".into()
            })
        );
        assert_eq!(parse("not miam"), None);
    }

    #[test]
    fn short_file_frames_are_rejected() {
        assert_eq!(parse("F01"), None);
        assert_eq!(parse("S012"), None);
        assert_eq!(parse("A01"), None);
    }

    #[test]
    fn v1_data_pdu_with_deflate_body_roundtrips() {
        let inner = "#T2BThis is the embedded MIAM payload";
        let frame = parse(&deflated_data_pdu(inner.as_bytes())).expect("miam");
        let MiamFrame::SingleTransfer(pdu) = frame else {
            panic!("expected single transfer");
        };
        assert_eq!(pdu.version, 1);
        assert_eq!(pdu.pdu_type, "data");
        assert_eq!(pdu.aircraft_id.as_deref(), Some(".N12345"));
        assert_eq!(pdu.msg_num, Some(42));
        assert!(pdu.compressed);
        assert_eq!(pdu.text.as_deref(), Some(inner));
    }

    #[test]
    fn file_transfer_reassembles_to_core_pdu() {
        let core = plain_data_pdu("HELLO FILE WORLD");
        let (a, b) = core.split_at(core.len() / 2);
        let mut fr = FileReassembler::new();
        let req = format!("F007{:06}", core.len());
        assert!(fr.push("N12345", &req, 0.0).is_none());
        assert!(fr.push("N12345", &format!("S007001{a}"), 1.0).is_none());
        let pdu = fr
            .push("N12345", &format!("S007002{b}"), 2.0)
            .expect("complete");
        assert_eq!(pdu.version, 1);
        assert_eq!(pdu.text.as_deref(), Some("HELLO FILE WORLD"));
        assert_eq!(fr.take_dropped(), 0);
    }

    #[test]
    fn a_file_whose_segments_stop_is_reported_once_it_times_out() {
        let mut fr = FileReassembler::new();
        assert!(fr.push("N12345", "F007000020", 0.0).is_none());
        assert!(fr.push("N12345", "S007001abc", 1.0).is_none());
        assert!(fr.push("N12345", "S007002def", 601.5).is_none());
        assert_eq!(fr.take_dropped(), 1);
        for file_id in 0..=MAX_FILES {
            assert!(
                fr.push("N1", &format!("F{file_id:03}000010"), 700.0)
                    .is_none()
            );
        }
        assert_eq!(fr.take_dropped(), 1, "the oldest transfer is pushed out");
    }
    #[test]
    fn segments_wait_in_the_room_held_and_a_transfer_with_no_room_is_counted() {
        let mut fr = FileReassembler::new();
        let requests: Vec<String> = (0..MAX_FILES)
            .map(|file_id| format!("F{file_id:03}{SEGMENTS_ROOM:06}"))
            .collect();
        let segments: Vec<String> = (0..MAX_FILES)
            .flat_map(|file_id| {
                (1..=24).map(move |segment| format!("S{file_id:03}{segment:03}{}", "s".repeat(200)))
            })
            .collect();
        let grown = sdrmm_test_support::measure_growth(|| {
            for frame in requests.iter().chain(&segments) {
                assert!(fr.push("N12345", frame, 0.0).is_none());
                assert!(fr.segments.used() <= SEGMENTS_ROOM);
            }
        });
        assert_eq!(grown, 0);
        assert!(fr.segments.used() > SEGMENTS_ROOM - 24 * 200);
        let given_up = fr.take_dropped();
        assert!(given_up > 0, "the store never filled");
        assert_eq!(fr.pending.len(), MAX_FILES - given_up as usize);
        let too_long = format!("F900{:06}", SEGMENTS_ROOM + 1);
        assert!(fr.push("N12345", &too_long, 1.0).is_none());
        assert_eq!(fr.take_dropped(), 1, "a file no room holds is refused");
        let grown = sdrmm_test_support::measure_growth(|| {
            assert!(fr.push("N12345", "S000001late", 700.0).is_none());
        });
        assert_eq!(grown, 0);
        assert!(fr.segments.is_empty(), "what timed out gave its room back");
    }
}
