//! Messages split over several ACARS blocks, whichever link carried them.

use crate::acars::{
    AcarsApp, AcarsCore, AppDecode,
    block::AcarsBlock,
    decode,
    miam::{CorePdu, FileReassembler, MiamFrame},
    reasm::{Reasm, Reassembler},
};

const MIAM_LABEL: &str = "MA";

/// Joins the blocks of a message and the segments of a MIAM file, and decodes what they
/// carry together.
pub struct Assembler {
    blocks: Reassembler,
    files: FileReassembler,
}

/// What a block says once the ones before it are joined to it.
pub struct Assembled {
    pub status: Reasm,
    /// The whole message when this block completes one, else the block's own text.
    pub text: String,
    pub decoded: AppDecode,
}

impl Assembler {
    /// A message waits at most `timeout_secs` for its last block.
    pub fn new(timeout_secs: f64) -> Self {
        Self {
            blocks: Reassembler::new(timeout_secs),
            files: FileReassembler::new(),
        }
    }

    pub fn push(&mut self, block: &AcarsBlock, now_secs: f64) -> Assembled {
        let (status, file) = self.track(&block.core, now_secs);
        read(block, status, file)
    }

    /// Gives `block` the text and decode of the message it completes. A block that stands
    /// alone stays as it was read, and a damaged one is never joined.
    pub fn join(&mut self, block: &mut AcarsBlock, now_secs: f64) {
        if !block.crc_ok || block.core.block_id.is_none() {
            return;
        }
        let (status, file) = self.track(&block.core, now_secs);
        if status == Reasm::Skipped && file.is_none() {
            return;
        }
        let Assembled {
            status,
            text,
            decoded,
        } = read(block, status, file);
        let core = &mut block.core;
        core.app = decoded.app_value(block.downlink);
        core.text = text;
        core.reassembled = matches!(status, Reasm::Complete(_));
        core.assstat = (status != Reasm::Skipped).then(|| status.assstat().to_owned());
        core.sublabel = decoded.sublabel;
        core.mfi = decoded.mfi;
        block.oooi = decoded.oooi;
        block.position = decoded.position;
        block.met = decoded.met;
    }

    /// Messages and files that lost a part since the last call.
    #[must_use]
    pub fn take_dropped(&mut self) -> u32 {
        self.blocks.take_dropped() + self.files.take_dropped()
    }

    fn track(&mut self, core: &AcarsCore, now_secs: f64) -> (Reasm, Option<CorePdu>) {
        let status = self.blocks.push(core, now_secs);
        let text = match &status {
            Reasm::Complete(joined) => joined,
            _ => &core.text,
        };
        let tail = core.tail.as_deref().unwrap_or_default();
        let file = (core.label == MIAM_LABEL)
            .then(|| self.files.push(tail, text, now_secs))
            .flatten();
        (status, file)
    }
}

fn read(block: &AcarsBlock, status: Reasm, file: Option<CorePdu>) -> Assembled {
    let text = match &status {
        Reasm::Complete(joined) => joined.clone(),
        _ => block.core.text.clone(),
    };
    let mut decoded = decode(&block.core.label, &text, block.downlink);
    if let Some(pdu) = file {
        decoded.app = Some(AcarsApp::miam(
            MiamFrame::SingleTransfer(pdu),
            block.downlink,
        ));
    }
    Assembled {
        status,
        text,
        decoded,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acars::block;

    const ADSC: &str =
        "/BOMASAI.ADS.VT-ANB072501A070A988CA73248F0E5DC10200000F5EE1ABC000102B885E0A19F5";

    fn part(label: &str, block_id: char, msg_num: &str, text: &str, more: bool) -> AcarsBlock {
        let octets = block::build(
            '2',
            "VT-ANB",
            None,
            label,
            block_id,
            Some(msg_num),
            Some("AI0142"),
            text,
            more,
        );
        block::parse(&octets).expect("block parses")
    }

    fn halves() -> [AcarsBlock; 2] {
        let (head, tail) = ADSC.split_at(40);
        [
            part("B6", '4', "M11A", head, true),
            part("B6", '5', "M11B", tail, false),
        ]
    }

    #[test]
    fn an_adsc_report_over_two_blocks_decodes() {
        let mut assembler = Assembler::new(120.0);
        let [mut first, mut last] = halves();
        assembler.join(&mut first, 0.0);
        assert_eq!(first.core.assstat.as_deref(), Some("in progress"));
        assert!(!first.core.reassembled);
        assembler.join(&mut last, 5.0);
        assert_eq!(last.core.text, ADSC);
        assert!(last.core.reassembled);
        assert_eq!(last.core.assstat.as_deref(), Some("complete"));
        assert_eq!(last.core.app, part("B6", '4', "M11A", ADSC, false).core.app);
        assert_eq!(last.core.app.expect("decoded")["app"], "adsc");
        assert_eq!(assembler.take_dropped(), 0);
    }

    #[test]
    fn a_block_that_stands_alone_stays_as_it_was_read() {
        let whole = part("B6", '4', "M11A", ADSC, false);
        let mut joined = whole.clone();
        Assembler::new(120.0).join(&mut joined, 0.0);
        assert_eq!(joined, whole);
    }

    #[test]
    fn a_damaged_block_is_not_joined() {
        let mut assembler = Assembler::new(120.0);
        let [mut first, last] = halves();
        assembler.join(&mut first, 0.0);
        let mut damaged = last.clone();
        damaged.crc_ok = false;
        let read = damaged.clone();
        assembler.join(&mut damaged, 1.0);
        assert_eq!(damaged, read);
        let mut resent = last;
        assembler.join(&mut resent, 2.0);
        assert_eq!(resent.core.text, ADSC);
    }

    #[test]
    fn a_message_whose_last_block_never_came_is_counted() {
        let mut assembler = Assembler::new(120.0);
        let [mut first, mut late] = halves();
        assembler.join(&mut first, 0.0);
        assembler.join(&mut late, 200.0);
        assert_eq!(late.core.assstat.as_deref(), Some("out of sequence"));
        assert_eq!(assembler.take_dropped(), 1);
    }
}
