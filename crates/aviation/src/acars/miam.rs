use sdrmm_dsp::{Parts, PartsId, Pending};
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
        if i + 5 > b.len() {
            return None;
        }
        let mut v: u64 = 0;
        for k in 0..5 {
            let d = b[i + k];
            if !(0x21..0x21 + 85).contains(&d) {
                return None;
            }
            v = v * 85 + u64::from(d - 0x21);
        }
        out.extend_from_slice(&u32::try_from(v).ok()?.to_be_bytes());
        i += 5;
    }
    Some(out)
}

fn core_pdu(text: &str) -> Option<CorePdu> {
    let b = text.as_bytes();
    if b.len() < 3 {
        return None;
    }
    let bpad = b[0];
    let hpad = b[1];
    if !matches!(bpad, b'0'..=b'3' | b'-' | b'.') || !matches!(hpad, b'0'..=b'3') {
        return None;
    }
    let rest = &text[2..];
    let (hdr_txt, body_txt) = rest.split_once('|')?;
    if hdr_txt.is_empty() {
        return None;
    }
    let mut hdr = base85_decode(hdr_txt)?;
    let hpad = (hpad - b'0') as usize;
    if hdr.len() < hpad + 1 {
        return None;
    }
    hdr.truncate(hdr.len() - hpad);

    let body: Vec<u8> = match bpad {
        b'0'..=b'3' => {
            let mut v = base85_decode(body_txt)?;
            let p = (bpad - b'0') as usize;
            if v.len() >= p {
                v.truncate(v.len() - p);
            }
            v
        }
        b'-' => body_txt.as_bytes().to_vec(),
        _ => Vec::new(),
    };

    let version = hdr[0] & 0xF;
    let pdu_type_v = (hdr[0] >> 4) & 0xF;
    let pdu_type = match pdu_type_v {
        0 => "data",
        1 => "ack",
        2 => "aloha",
        3 => "aloha-reply",
        _ => "unknown",
    };
    let mut pdu = CorePdu {
        version,
        pdu_type,
        aircraft_id: None,
        app_id: None,
        msg_num: None,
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
        h = &h[3..];
        pdu.aircraft_id = Some(String::from_utf8_lossy(&h[..7]).trim().to_owned());
        h = &h[7..];
    } else {
        if h.len() < 6 {
            return Some(pdu);
        }
        h = &h[1..];
    }
    pdu.msg_num = Some((h[0] >> 1) & 0x7F);
    h = &h[1..];
    let compression = ((h[0] << 2) | ((h[1] >> 6) & 0x3)) & 0x7;
    let app_type = h[1] & 0xF;
    h = &h[2..];
    let app_id_len = match app_type {
        0 => 2,
        1 => 4,
        2 | 3 => 6,
        t if version == 2 && (t & 0x8) != 0 && t != 0xD => (t & 0x7) as usize + 1,
        _ => 0,
    };
    if app_id_len > 0 && h.len() >= app_id_len {
        pdu.app_id = Some(String::from_utf8_lossy(&h[..app_id_len]).trim().to_owned());
    }
    pdu.compressed = compression == 0x1;

    let data: Vec<u8> = if pdu.compressed && !body.is_empty() {
        codec::inflate_raw(&body)?
    } else {
        body
    };
    pdu.data_len = data.len();
    if !data.is_empty()
        && data
            .iter()
            .all(|&c| c == b'\r' || c == b'\n' || c == b'\t' || (0x20..0x7F).contains(&c))
    {
        pdu.text = Some(String::from_utf8_lossy(&data).into_owned());
    }
    Some(pdu)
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
