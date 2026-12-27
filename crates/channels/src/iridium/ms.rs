use sdrmm_decoder::Tally;
use sdrmm_dsp::{Parts, PartsId, Pending};
use serde::{Deserialize, Serialize};

use super::frame::bits_to_u32;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MsFrame {
    pub block: u8,
    pub frame: u8,
    pub group: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub acq: Option<MsAcq>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<MsBody>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MsAcq {
    pub unknown1: u8,
    pub secondary: u8,
    pub ctr1: u16,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MsBody {
    pub ric: u32,
    pub format: u8,
    pub seq: u8,
    #[serde(flatten)]
    pub content: MsContent,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "content", rename_all = "snake_case")]
pub enum MsContent {
    Ascii {
        text: String,
        ctr: u8,
        ctr_max: u8,
        csum_ok: bool,
    },
    Bcd {
        digits: String,
    },
    Raw {
        hex: String,
    },
}

/// A messaging frame's header, read and checked, and the blocks of its body.
struct Header<'a> {
    block: u8,
    frame: u8,
    /// The group number, None for the acquisition group.
    group: Option<u32>,
    acq: Option<MsAcq>,
    body: &'a [[u8; 21]],
}

fn header(blocks: &[[u8; 21]]) -> Option<Header<'_>> {
    let (h, _) = blocks.split_first()?;
    if bits_to_u32(&h[1..5]) != 0 {
        return None;
    }
    let bch_blocks = bits_to_u32(&h[15..19]) as usize;
    if bch_blocks < 2 {
        return None;
    }
    let acquisition = h[0] == 1;
    let mut body = &blocks[1..blocks.len().min(2 * bch_blocks)];
    let mut acq = None;
    if acquisition {
        if body.len() < 2 {
            return None;
        }
        acq = Some(MsAcq {
            unknown1: h[19],
            secondary: h[20],
            ctr1: bits_to_u32(&body[0][..12]) as u16,
        });
        body = &body[if body.len() >= 4 { 4 } else { 2 }..];
    }
    for _ in 0..2 {
        if let Some((last, rest)) = body.split_last()
            && last.iter().all(|&x| x == 1)
        {
            body = rest;
        }
    }
    Some(Header {
        block: bits_to_u32(&h[5..9]) as u8,
        frame: bits_to_u32(&h[9..15]) as u8,
        group: (!acquisition).then(|| bits_to_u32(&h[19..21])),
        acq,
        body,
    })
}

/// Whether [`parse`] reads a frame out of `blocks`, told without the heap.
pub fn is_frame(blocks: &[[u8; 21]]) -> bool {
    header(blocks).is_some()
}

pub fn parse(blocks: &[[u8; 21]]) -> Option<MsFrame> {
    let header = header(blocks)?;
    let blocks = header.body;
    let mut out = MsFrame {
        block: header.block,
        frame: header.frame,
        group: header
            .group
            .map_or_else(|| "A".to_owned(), |group| group.to_string()),
        acq: header.acq,
        body: None,
    };
    if blocks.is_empty() {
        return Some(out);
    }

    let rest: Vec<u8> = blocks.iter().flat_map(|b| b[1..].iter().copied()).collect();
    if rest.len() <= 27 + 16 {
        return Some(out);
    }
    let ric = rest[..22]
        .iter()
        .rev()
        .fold(0u32, |v, &b| (v << 1) | u32::from(b));
    let format = bits_to_u32(&rest[22..27]) as u8;
    let seq = bits_to_u32(&rest[27..33]) as u8;
    if bits_to_u32(&rest[33..37]) != 0 {
        return Some(out);
    }
    let data = &rest[43..];

    let content = match format {
        5 => ascii_content(data, blocks),
        3 => bcd_content(data),
        _ => None,
    }
    .unwrap_or_else(|| MsContent::Raw {
        hex: data
            .chunks(8)
            .map(|c| format!("{:02x}", bits_to_u32(c)))
            .collect(),
    });
    out.body = Some(MsBody {
        ric,
        format,
        seq,
        content,
    });
    Some(out)
}

fn msg_checksum(blocks: &[[u8; 21]]) -> bool {
    if blocks.len() < 2 {
        return false;
    }
    let csum_val = blocks[0][21 - 3..]
        .iter()
        .chain(&blocks[1][1..8])
        .rev()
        .fold(0u32, |v, &b| (v << 1) | u32::from(b));
    let mut csum = 0u32;
    for (idx, b) in blocks.iter().enumerate() {
        if idx != 1 {
            csum += bits_to_u32(&b[..8]);
        }
        csum += bits_to_u32(&b[8..16]);
        if idx != 0 {
            csum += bits_to_u32(&b[16..]);
        }
    }
    (csum_val + csum) % 1024 == 1023
}

fn ascii_content(data: &[u8], body_blocks: &[[u8; 21]]) -> Option<MsContent> {
    if data.len() < 5 {
        return None;
    }
    let csum_ok = msg_checksum(&body_blocks[1..]);
    let len_bit = data[4];
    let mut rest = &data[5..];
    let (mut ctr, mut ctr_max) = (0u8, 0u8);
    if len_bit == 1 {
        if rest.len() < 4 {
            return None;
        }
        let lfl = bits_to_u32(&rest[..4]) as usize;
        if lfl == 0 || rest.len() < 4 + 2 * lfl {
            return None;
        }
        ctr = bits_to_u32(&rest[4..4 + lfl]) as u8;
        ctr_max = bits_to_u32(&rest[4 + lfl..4 + 2 * lfl]) as u8;
        rest = &rest[4 + 2 * lfl..];
    }
    if rest.len() < 8 || rest[0] != 0 {
        return None;
    }
    let chars = &rest[8..];
    let mut text = String::new();
    for ch in chars.as_chunks::<7>().0 {
        let c = bits_to_u32(ch);
        if c == 3 {
            break;
        }
        if c < 32 || c == 127 {
            text.push_str(&format!("[{c}]"));
        } else {
            text.push(c as u8 as char);
        }
    }
    Some(MsContent::Ascii {
        text,
        ctr,
        ctr_max,
        csum_ok,
    })
}

fn bcd_content(data: &[u8]) -> Option<MsContent> {
    if data.len() < 5 {
        return None;
    }
    let digits: String = data[1..]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| format!("{:x}", bits_to_u32(c)))
        .collect();
    Some(MsContent::Bcd { digits })
}

/// The pager a multi-part message is sent to and the message's number, the same in every part.
#[derive(Clone, Copy, PartialEq, Eq)]
struct PageKey {
    ric: u32,
    seq: u8,
}

/// A page that waits for the rest of its parts.
struct Page {
    count: usize,
    parts: PartsId,
}

/// Joins the parts of a page. A full table pushes out its oldest page. A store with no room
/// refuses the new part and gives its page up: the pages that wait keep what they have. Each
/// loss is counted.
pub struct PagerReassembler {
    pending: Pending<PageKey, Page, f64>,
    texts: Parts,
    /// Messages whose later parts never came, since the decoder last booked them.
    pub(super) lost: Tally,
}

const PAGE_TIMEOUT_SECS: f64 = 60.0;
const MAX_PAGES: usize = 32;
/// Bytes held for the parts of every waiting page together.
const TEXTS_ROOM: usize = 512 * MAX_PAGES;
const TEXTS_HELD: usize = 8 * MAX_PAGES;

impl PagerReassembler {
    pub fn new() -> Self {
        Self {
            pending: Pending::idle(MAX_PAGES, PAGE_TIMEOUT_SECS),
            texts: Parts::holding(TEXTS_ROOM, TEXTS_HELD),
            lost: Tally::default(),
        }
    }

    pub fn push(&mut self, body: &MsBody, time: f64) -> Option<String> {
        let MsContent::Ascii {
            text, ctr, ctr_max, ..
        } = &body.content
        else {
            return None;
        };
        if *ctr_max == 0 {
            return Some(text.clone());
        }
        let count = usize::from(*ctr_max) + 1;
        let (lost, texts) = (&mut self.lost, &mut self.texts);
        let opened = Page {
            count,
            parts: texts.open(),
        };
        let mut page = self.pending.entry(
            PageKey {
                ric: body.ric,
                seq: body.seq,
            },
            time,
            || opened,
            |_, gone, _| {
                texts.release(gone.parts);
                lost.reject(1);
            },
        );
        if page.count != count {
            lost.reject(1);
            texts.release(page.parts);
            page.count = count;
        }
        let place = usize::from(*ctr).min(count - 1) as u32;
        let filed = texts.file(page.parts, place, text.as_bytes());
        if filed && texts.count(page.parts) < count {
            return None;
        }
        let (_, page) = page.take();
        let whole = filed.then(|| texts.text(page.parts));
        texts.release(page.parts);
        if !filed {
            lost.reject(1);
        }
        whole
    }
}

impl Default for PagerReassembler {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(blocks: &[Vec<u8>]) -> Vec<[u8; 21]> {
        blocks
            .iter()
            .map(|block| std::array::from_fn(|bit| block[bit]))
            .collect()
    }

    fn build_ascii_frame(ric: u32, text: &str) -> Vec<[u8; 21]> {
        let mut rest: Vec<u8> = Vec::new();
        for k in 0..22 {
            rest.push(((ric >> k) & 1) as u8);
        }
        push_int(&mut rest, 5, 5);
        push_int(&mut rest, 7, 6);
        push_int(&mut rest, 0, 4);
        push_int(&mut rest, 0, 6);
        push_int(&mut rest, 0, 4);
        rest.push(0);
        rest.push(0);
        push_int(&mut rest, 0, 7);
        for c in text.bytes() {
            push_int(&mut rest, u32::from(c), 7);
        }
        push_int(&mut rest, 3, 7);

        let mut blocks: Vec<Vec<u8>> = Vec::new();
        for chunk in rest.chunks(20) {
            let mut b = vec![0u8];
            b.extend_from_slice(chunk);
            b.resize(21, 0);
            blocks.push(b);
        }
        let total_halves = 1 + blocks.len();
        let bch_blocks = total_halves.div_ceil(2);
        let mut h = Vec::new();
        h.push(0);
        push_int(&mut h, 0, 4);
        push_int(&mut h, 3, 4);
        push_int(&mut h, 9, 6);
        push_int(&mut h, bch_blocks as u32, 4);
        push_int(&mut h, 1, 2);
        let mut out = vec![h];
        out.extend(blocks);
        if out.len() % 2 == 1 {
            out.push(vec![1u8; 21]);
        }
        held(&out)
    }

    fn push_int(v: &mut Vec<u8>, val: u32, n: usize) {
        for k in (0..n).rev() {
            v.push(((val >> k) & 1) as u8);
        }
    }

    #[test]
    fn ascii_page_roundtrips() {
        let blocks = build_ascii_frame(1234567, "CALL OPS +14155550100");
        let f = parse(&blocks).expect("frame");
        assert_eq!(f.block, 3);
        assert_eq!(f.frame, 9);
        assert_eq!(f.group, "1");
        let body = f.body.expect("body");
        assert_eq!(body.ric, 1234567);
        assert_eq!(body.format, 5);
        let MsContent::Ascii { text, ctr_max, .. } = body.content else {
            panic!("expected ascii");
        };
        assert_eq!(text, "CALL OPS +14155550100");
        assert_eq!(ctr_max, 0);
    }

    #[test]
    fn acquisition_group_header_decodes() {
        let mut h = Vec::new();
        h.push(1);
        push_int(&mut h, 0, 4);
        push_int(&mut h, 2, 4);
        push_int(&mut h, 7, 6);
        push_int(&mut h, 3, 4);
        h.push(1);
        h.push(1);
        assert_eq!(h.len(), 21);

        let mut pre0 = Vec::new();
        push_int(&mut pre0, 0xABC, 12);
        pre0.resize(21, 0);

        let blocks: Vec<Vec<u8>> = vec![
            h,
            pre0,
            vec![0u8; 21],
            vec![1u8; 21],
            vec![1u8; 21],
            vec![1u8; 21],
        ];
        assert!(is_frame(&held(&blocks)));
        assert!(!is_frame(&held(&blocks[..2])), "no room for its counter");
        let f = parse(&held(&blocks)).expect("acquisition frame parses");
        assert_eq!(f.group, "A");
        let acq = f.acq.expect("acq header present for group A");
        assert_eq!(acq.unknown1, 1);
        assert_eq!(acq.secondary, 1);
        assert_eq!(acq.ctr1, 0xABC);
        assert_eq!(f.block, 2);
        assert_eq!(f.frame, 7);
    }

    #[test]
    fn non_acquisition_frame_has_no_acq() {
        let blocks = build_ascii_frame(1234567, "HELLO");
        let f = parse(&blocks).expect("frame");
        assert_eq!(f.group, "1");
        assert!(f.acq.is_none());
    }

    #[test]
    fn pager_reassembles_multipart() {
        let mut r = PagerReassembler::new();
        let part = |ctr: u8, text: &str| MsBody {
            ric: 99,
            format: 5,
            seq: 1,
            content: MsContent::Ascii {
                text: text.into(),
                ctr,
                ctr_max: 1,
                csum_ok: true,
            },
        };
        assert_eq!(r.push(&part(0, "HELLO "), 0.0), None);
        assert_eq!(r.push(&part(1, "WORLD"), 1.0), Some("HELLO WORLD".into()));
    }

    #[test]
    fn two_pages_to_one_pager_do_not_mix() {
        let mut r = PagerReassembler::new();
        let part = |seq: u8, ctr: u8, text: &str| MsBody {
            ric: 99,
            format: 5,
            seq,
            content: MsContent::Ascii {
                text: text.into(),
                ctr,
                ctr_max: 1,
                csum_ok: true,
            },
        };
        assert_eq!(r.push(&part(1, 0, "FIRST "), 0.0), None);
        assert_eq!(r.push(&part(2, 1, "PAGE"), 1.0), None);
        assert_eq!(
            r.push(&part(2, 0, "SECOND "), 2.0),
            Some("SECOND PAGE".into())
        );
        assert_eq!(r.push(&part(3, 0, "THIRD "), 70.0), None);
        assert_eq!(r.lost.rejected(), 1, "the first page never came whole");
    }

    #[test]
    fn a_page_whose_last_part_never_came_is_booked_lost() {
        let mut r = PagerReassembler::new();
        let part = |ric: u32, ctr: u8| MsBody {
            ric,
            format: 5,
            seq: 1,
            content: MsContent::Ascii {
                text: "PART".into(),
                ctr,
                ctr_max: 1,
                csum_ok: true,
            },
        };
        assert_eq!(r.push(&part(7, 0), 0.0), None);
        assert_eq!(r.push(&part(8, 0), 61.0), None);
        assert_eq!(r.lost.rejected(), 1);
        for ric in 100..100 + MAX_PAGES as u32 {
            r.push(&part(ric, 0), 62.0);
        }
        assert_eq!(
            r.lost.rejected(),
            2,
            "the oldest page is pushed out and booked"
        );
    }
    #[test]
    fn pages_wait_in_the_room_held_and_a_part_with_no_room_is_counted_lost() {
        let mut r = PagerReassembler::new();
        let part = |ric: u32, ctr: u8, len: usize| MsBody {
            ric,
            format: 5,
            seq: 1,
            content: MsContent::Ascii {
                text: "P".repeat(len),
                ctr,
                ctr_max: 200,
                csum_ok: true,
            },
        };
        let waiting: Vec<MsBody> = (1..MAX_PAGES as u32).map(|ric| part(ric, 0, 16)).collect();
        let fits = (TEXTS_ROOM - 16 * waiting.len()) / 400;
        let long: Vec<MsBody> = (0..=fits).map(|ctr| part(0, ctr as u8, 400)).collect();
        let grown = sdrmm_test_support::measure_growth(|| {
            for body in waiting.iter().chain(&long) {
                assert_eq!(r.push(body, 0.0), None);
                assert!(r.texts.used() <= TEXTS_ROOM);
            }
        });
        assert_eq!(grown, 0);
        assert_eq!(r.lost.rejected(), 1, "the page that outgrew the room");
        assert_eq!(r.pending.len(), MAX_PAGES - 1);
        assert_eq!(r.texts.used(), 16 * (MAX_PAGES - 1));
        let grown = sdrmm_test_support::measure_growth(|| {
            assert_eq!(r.push(&part(900, 0, 16), 61.0), None);
        });
        assert_eq!(grown, 0);
        assert_eq!(r.texts.used(), 16, "what aged gave its room back");
        assert_eq!(r.lost.rejected() as usize, MAX_PAGES);
    }
}
