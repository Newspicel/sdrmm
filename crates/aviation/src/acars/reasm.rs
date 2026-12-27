use sdrmm_dsp::{Parts, PartsId, Pending};

use crate::acars::{AcarsCore, min};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reasm {
    Skipped,
    InProgress,
    Duplicate,
    Complete(String),
    Incomplete,
}

impl Reasm {
    pub fn assstat(&self) -> &'static str {
        match self {
            Self::Complete(_) => "complete",
            Self::InProgress => "in progress",
            Self::Skipped => "skipped",
            Self::Duplicate => "duplicate",
            Self::Incomplete => "out of sequence",
        }
    }
}

/// A short text kept in place, as the fields of a message's key are.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Inline<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> Inline<N> {
    /// `None` for a text longer than the field ever is.
    pub(crate) fn of(text: &str) -> Option<Self> {
        let mut bytes = [0; N];
        bytes
            .get_mut(..text.len())?
            .copy_from_slice(text.as_bytes());
        Some(Self {
            bytes,
            len: text.len(),
        })
    }
}

/// The characters of an aircraft address.
pub(crate) const TAIL: usize = 7;
const LABEL: usize = 2;
const MSG_NUM: usize = 4;

/// The aircraft, label and message number that tie the blocks of one message together.
#[derive(PartialEq, Eq)]
struct Key {
    tail: Inline<TAIL>,
    label: Inline<LABEL>,
    msg_num: Inline<MSG_NUM>,
}

impl Key {
    fn of(core: &AcarsCore, msg_num: &str) -> Option<Self> {
        Some(Self {
            tail: Inline::of(core.tail.as_deref().unwrap_or_default())?,
            label: Inline::of(&core.label)?,
            msg_num: Inline::of(msg_num)?,
        })
    }
}

/// A message that waits for the rest of its blocks.
struct Message {
    parts: PartsId,
    /// A block found no room, so the message ends out of sequence.
    short: bool,
}

struct Fragment {
    seq: i32,
    msg_num: String,
    downlink: bool,
}

const UPLINK_SEQ_WRAP: u32 = ('X' as u32) - ('A' as u32);
const MAX_MESSAGES: usize = 64;
/// Bytes held for the text of every waiting block together.
const TEXTS_ROOM: usize = 64 << 10;
const TEXTS_HELD: usize = 8 * MAX_MESSAGES;

/// Joins multi-block messages as libacars does: a message waits at most its timeout from its
/// first block, however many blocks follow. A full table pushes out its oldest message. A store
/// with no room refuses the new block, whose message then ends out of sequence: the messages
/// that wait keep what they have. Each loss is counted.
pub struct Reassembler {
    entries: Pending<Key, Message, f64>,
    texts: Parts,
    dropped: u32,
}

fn fragment(core: &AcarsCore) -> Option<Fragment> {
    let block_id = core.block_id?;
    let downlink = block_id.is_ascii_digit();
    let frag = if downlink {
        let split = min::split_downlink(core.msg_num.as_deref()?)?;
        Fragment {
            seq: i32::from(split.seq?),
            msg_num: split.msg_num,
            downlink,
        }
    } else {
        if core.text.is_empty() {
            return None;
        }
        Fragment {
            seq: block_id as i32 - 'A' as i32,
            msg_num: String::new(),
            downlink,
        }
    };
    (frag.seq >= 0).then_some(frag)
}

/// The blocks of a message whose final one is `last`, in the order they were sent. Uplink block
/// ids wrap, so those above `last` were sent before the wrap.
fn in_send_order(
    texts: &Parts,
    parts: PartsId,
    last: u32,
    downlink: bool,
) -> impl Iterator<Item = (u32, &[u8])> {
    let wrapped = move |seq: u32| !downlink && seq > last;
    texts
        .of(parts)
        .filter(move |(seq, _)| wrapped(*seq))
        .chain(texts.of(parts).filter(move |(seq, _)| !wrapped(*seq)))
}

/// Whether `seqs`, in the order sent, are every block of a message.
fn is_contiguous(mut seqs: impl Iterator<Item = u32>, downlink: bool) -> bool {
    let Some(mut last) = seqs.next() else {
        return !downlink;
    };
    if downlink && last != 0 {
        return false;
    }
    seqs.all(|seq| {
        let follows = seq == last + 1 || (!downlink && last == UPLINK_SEQ_WRAP - 1 && seq == 0);
        last = seq;
        follows
    })
}

impl Reassembler {
    pub fn new(timeout_secs: f64) -> Self {
        Self {
            entries: Pending::lifetime(MAX_MESSAGES, timeout_secs),
            texts: Parts::holding(TEXTS_ROOM, TEXTS_HELD),
            dropped: 0,
        }
    }

    pub fn push(&mut self, core: &AcarsCore, now_secs: f64) -> Reasm {
        let (dropped, texts) = (&mut self.dropped, &mut self.texts);
        self.entries.expire(now_secs, |_, gone, _| {
            texts.release(gone.parts);
            *dropped += 1;
        });

        let Some(frag) = fragment(core) else {
            return Reasm::Skipped;
        };
        let Some(key) = Key::of(core, &frag.msg_num) else {
            return Reasm::Skipped;
        };
        let final_block = !core.more_to_come;
        if final_block
            && self.entries.peek(&key, now_secs).is_none()
            && (frag.seq == 0 || !frag.downlink)
        {
            return Reasm::Skipped;
        }

        let opened = Message {
            parts: texts.open(),
            short: false,
        };
        let mut message = self.entries.entry(
            key,
            now_secs,
            || opened,
            |_, gone, _| {
                texts.release(gone.parts);
                *dropped += 1;
            },
        );
        let seq = frag.seq.unsigned_abs();
        if texts.has(message.parts, seq) {
            return Reasm::Duplicate;
        }
        if !texts.file(message.parts, seq, core.text.as_bytes()) {
            message.short = true;
            *dropped += 1;
        }

        if !final_block {
            return Reasm::InProgress;
        }
        let (_, message) = message.take();
        let filed: &Parts = texts;
        let blocks = || in_send_order(filed, message.parts, seq, frag.downlink);
        let contiguous = is_contiguous(blocks().map(|(seq, _)| seq), frag.downlink);
        let whole = (!message.short && contiguous).then(|| {
            blocks()
                .map(|(_, text)| String::from_utf8_lossy(text))
                .collect::<String>()
        });
        texts.release(message.parts);
        whole.map_or(Reasm::Incomplete, Reasm::Complete)
    }

    /// Messages that lost a block since the last call: the last one never came, the message
    /// was pushed out of a full table, or a block found no room.
    #[must_use]
    pub fn take_dropped(&mut self) -> u32 {
        std::mem::take(&mut self.dropped)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn core(
        tail: &str,
        label: &str,
        block_id: char,
        msg_num: Option<&str>,
        text: &str,
        more: bool,
    ) -> AcarsCore {
        AcarsCore {
            mode: '2',
            tail: Some(tail.into()),
            label: label.into(),
            sublabel: None,
            mfi: None,
            block_id: Some(block_id),
            ack: None,
            flight: Some("UA0001".into()),
            msg_num: msg_num.map(std::convert::Into::into),
            text: text.into(),
            more_to_come: more,
            reassembled: false,
            assstat: None,
            app: None,
            vdl2_link: None,
        }
    }

    #[test]
    fn single_block_is_skipped() {
        let mut r = Reassembler::new(120.0);
        let c = core("N12345", "H1", '2', Some("M01A"), "HELLO", false);
        assert_eq!(r.push(&c, 0.0), Reasm::Skipped);
    }

    #[test]
    fn downlink_two_blocks_reassemble() {
        let mut r = Reassembler::new(120.0);
        let a = core("N12345", "H1", '2', Some("M01A"), "FIRST-", true);
        let b = core("N12345", "H1", '3', Some("M01B"), "SECOND", false);
        assert_eq!(r.push(&a, 0.0), Reasm::InProgress);
        assert_eq!(r.push(&b, 5.0), Reasm::Complete("FIRST-SECOND".into()));
    }

    #[test]
    fn uplink_blocks_key_on_block_id() {
        let mut r = Reassembler::new(120.0);
        let a = core("N12345", "H1", 'A', None, "/O2.OHMAabcd", true);
        let b = core("N12345", "H1", 'B', None, "efgh", false);
        assert_eq!(r.push(&a, 0.0), Reasm::InProgress);
        assert_eq!(r.push(&b, 1.0), Reasm::Complete("/O2.OHMAabcdefgh".into()));
    }

    fn push_uplinks(ids: &str) -> Reasm {
        let mut r = Reassembler::new(120.0);
        let last = ids.len() - 1;
        let mut end = Reasm::Skipped;
        for (index, id) in ids.chars().enumerate() {
            let block = core("N12345", "H1", id, None, &id.to_string(), index < last);
            end = r.push(&block, index as f64);
        }
        end
    }

    #[test]
    fn uplink_block_ids_wrap_in_send_order() {
        for ids in ["WA", "VWAB", "UVWA", "XYZ"] {
            assert_eq!(push_uplinks(ids), Reasm::Complete(ids.into()), "{ids}");
        }
    }

    #[test]
    fn a_gap_across_the_wrap_is_out_of_sequence() {
        for ids in ["VA", "WB", "UWA", "VWB", "XA"] {
            assert_eq!(push_uplinks(ids), Reasm::Incomplete, "{ids}");
        }
    }

    #[test]
    fn duplicate_fragment_detected() {
        let mut r = Reassembler::new(120.0);
        let a = core("N12345", "H1", '2', Some("M01A"), "X", true);
        assert_eq!(r.push(&a, 0.0), Reasm::InProgress);
        assert_eq!(r.push(&a, 1.0), Reasm::Duplicate);
    }

    #[test]
    fn timeout_drops_stale_fragments() {
        let mut r = Reassembler::new(120.0);
        let a = core("N12345", "H1", '2', Some("M01A"), "FIRST-", true);
        let b = core("N12345", "H1", '3', Some("M01B"), "SECOND", false);
        assert_eq!(r.push(&a, 0.0), Reasm::InProgress);
        assert_eq!(r.push(&b, 200.0), Reasm::Incomplete);
        assert_eq!(r.take_dropped(), 1, "the timed out message is reported");
    }

    #[test]
    fn a_message_times_out_from_its_first_block() {
        let mut r = Reassembler::new(120.0);
        let block = |id: char, msg_num: &str, more: bool| {
            core("N12345", "H1", id, Some(msg_num), "PART", more)
        };
        assert_eq!(r.push(&block('2', "M01A", true), 0.0), Reasm::InProgress);
        assert_eq!(r.push(&block('3', "M01B", true), 100.0), Reasm::InProgress);
        assert_eq!(r.push(&block('4', "M01C", false), 121.0), Reasm::Incomplete);
        assert_eq!(r.take_dropped(), 1);
    }

    #[test]
    fn a_full_table_reports_the_message_it_pushes_out() {
        let mut r = Reassembler::new(120.0);
        for n in 0..=MAX_MESSAGES {
            let tail = format!("N{n:05}");
            let first = core(&tail, "H1", '2', Some("M01A"), "PART", true);
            assert_eq!(r.push(&first, 0.0), Reasm::InProgress);
        }
        assert_eq!(r.take_dropped(), 1);
        let last = core("N00064", "H1", '3', Some("M01B"), "END", false);
        assert_eq!(r.push(&last, 1.0), Reasm::Complete("PARTEND".into()));
    }

    #[test]
    fn assstat_names_match_libacars() {
        let mut r = Reassembler::new(120.0);

        let single = core("N12345", "H1", '2', Some("M01A"), "HELLO", false);
        assert_eq!(r.push(&single, 0.0).assstat(), "skipped");

        let a = core("N99999", "H1", '2', Some("M07A"), "FIRST-", true);
        assert_eq!(r.push(&a, 0.0).assstat(), "in progress");

        assert_eq!(r.push(&a, 1.0).assstat(), "duplicate");

        let b = core("N99999", "H1", '3', Some("M07B"), "SECOND", false);
        assert_eq!(r.push(&b, 2.0).assstat(), "complete");

        let mut r2 = Reassembler::new(120.0);
        let f0 = core("N55555", "H1", '2', Some("M09A"), "A", true);
        let f2 = core("N55555", "H1", '4', Some("M09C"), "C", false);
        assert_eq!(r2.push(&f0, 0.0).assstat(), "in progress");
        assert_eq!(r2.push(&f2, 1.0).assstat(), "out of sequence");
    }

    #[test]
    fn interleaved_aircraft_do_not_mix() {
        let mut r = Reassembler::new(120.0);
        let a1 = core("N11111", "H1", '2', Some("M01A"), "AAA", true);
        let b1 = core("N22222", "H1", '2', Some("M55A"), "BBB", true);
        let a2 = core("N11111", "H1", '3', Some("M01B"), "aaa", false);
        let b2 = core("N22222", "H1", '3', Some("M55B"), "bbb", false);
        r.push(&a1, 0.0);
        r.push(&b1, 0.0);
        assert_eq!(r.push(&a2, 1.0), Reasm::Complete("AAAaaa".into()));
        assert_eq!(r.push(&b2, 1.0), Reasm::Complete("BBBbbb".into()));
    }
    #[test]
    fn blocks_wait_in_the_room_held_and_one_with_no_room_is_counted() {
        let mut r = Reassembler::new(120.0);
        let text = "T".repeat(220);
        let blocks: Vec<AcarsCore> = (0..MAX_MESSAGES)
            .flat_map(|n| {
                let tail = format!("N{n:05}");
                ["M01A", "M01B", "M01C", "M01D", "M01E", "M01F"]
                    .map(|msg_num| core(&tail, "H1", '2', Some(msg_num), &text, true))
            })
            .collect();
        let grown = sdrmm_test_support::measure_growth(|| {
            for block in &blocks {
                assert_eq!(r.push(block, 0.0), Reasm::InProgress);
                assert!(r.texts.used() <= TEXTS_ROOM);
            }
        });
        assert_eq!(grown, 0);
        let held = TEXTS_ROOM / 220;
        assert_eq!(r.texts.used(), held * 220);
        assert_eq!(r.take_dropped() as usize, blocks.len() - held);
        let last = core("N00063", "H1", '3', Some("M01G"), "END", false);
        assert_eq!(r.push(&last, 1.0), Reasm::Incomplete, "it lost a block");
        let first = core("N00000", "H1", '3', Some("M01G"), "END", false);
        let whole = format!("{}END", text.repeat(6));
        assert_eq!(r.push(&first, 1.0), Reasm::Complete(whole));
        let grown = sdrmm_test_support::measure_growth(|| {
            let late = core("N99999", "H1", '2', Some("M01A"), "LATE", true);
            assert_eq!(r.push(&late, 500.0), Reasm::InProgress);
        });
        assert_eq!(grown, 0);
        assert_eq!(r.texts.used(), 4, "what timed out gave its room back");
        assert_eq!(r.take_dropped() as usize, MAX_MESSAGES - 2);
    }

    #[test]
    fn a_key_no_block_carries_is_not_joined() {
        let mut r = Reassembler::new(120.0);
        let long = core("N1234567", "H1", '2', Some("M01A"), "FIRST-", true);
        assert_eq!(r.push(&long, 0.0), Reasm::Skipped);
        assert!(r.texts.is_empty());
    }
}
