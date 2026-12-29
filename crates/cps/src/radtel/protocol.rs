use std::time::Duration;

use sdrmm_wire::cps::RadioIdent;

use super::{
    frame::{ACK, Command, PAGE_BYTES, PAGE_REPLY_BYTES, page_payload},
    layout::{CONTACTS, ERASED, SETTINGS},
    records::ALL_CALL_RAW,
    rt4d::MODEL_ID,
    segments::{Placement, place, segment_at},
};
use crate::{
    CpsError, RadioSession, Region, SerialLink,
    bits::{get_u16_le, get_u32_le},
};

const REPLY_TIMEOUT: Duration = Duration::from_secs(5);
/// The first page of a segment answers only once all of it is erased.
const ERASE_TIMEOUT: Duration = Duration::from_secs(30);
/// A radio that was written restarts when it leaves programming and stays silent for 12 seconds.
const ENTER_TIMEOUT: Duration = Duration::from_millis(1500);
const ENTER_ATTEMPTS: usize = 12;
/// The second is what a radio switched on with # held talks at.
pub const BAUDS: [u32; 2] = [115_200, 256_000];
/// A busy computer can lose serial bytes, and asking for a page again does no harm.
const READ_ATTEMPTS: u32 = 3;
const REFW_MARKERS: [u32; 2] = [0x2ffc, 0x3ffc];
const REFW_MARKER: &[u8] = b"DTCN";
const SIGNATURE_AT: usize = 12;
const SIGNATURE: u16 = 0xabcd;
const REPORTED_MODEL: &str = "RT4D";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    Programming,
    Closed,
}

pub struct Rt4DSession {
    link: Box<dyn SerialLink>,
    phase: Phase,
}

impl Rt4DSession {
    pub fn open(mut link: Box<dyn SerialLink>) -> Result<Self, CpsError> {
        link.set_control_lines(true)?;
        link.discard_input()?;
        Ok(Self {
            link,
            phase: Phase::Idle,
        })
    }

    fn ensure_programming(&mut self) -> Result<(), CpsError> {
        match self.phase {
            Phase::Programming => Ok(()),
            Phase::Closed => Err(CpsError::Protocol {
                step: "enter",
                reason: "the session is already closed".to_owned(),
            }),
            Phase::Idle => {
                self.enter()?;
                self.phase = Phase::Programming;
                Ok(())
            }
        }
    }

    fn enter(&mut self) -> Result<(), CpsError> {
        let mut refusal = None;
        for attempt in 0..ENTER_ATTEMPTS {
            if attempt > 0
                && let Err(error) = self.link.set_baud(BAUDS[attempt % BAUDS.len()])
            {
                refusal.get_or_insert(error);
                continue;
            }
            match self.send_acknowledged("enter", Command::Enter, ENTER_TIMEOUT) {
                Err(CpsError::Timeout { .. }) => {}
                Err(error @ CpsError::Protocol { .. }) => {
                    refusal = Some(error);
                    self.wait_out_noise()?;
                }
                settled => return settled,
            }
        }
        Err(refusal.unwrap_or(CpsError::Timeout { wanted: 1, got: 0 }))
    }

    fn wait_out_noise(&mut self) -> Result<(), CpsError> {
        match self.link.receive(&mut [0u8; PAGE_BYTES], ENTER_TIMEOUT) {
            Ok(()) | Err(CpsError::Timeout { .. }) => Ok(()),
            Err(error) => Err(error),
        }
    }

    fn send_acknowledged(
        &mut self,
        step: &'static str,
        command: Command,
        timeout: Duration,
    ) -> Result<(), CpsError> {
        self.link.discard_input()?;
        self.link.send(&command.to_bytes())?;
        let mut reply = [0u8; 1];
        self.link.receive(&mut reply, timeout)?;
        if reply[0] == ACK {
            return Ok(());
        }
        Err(CpsError::Protocol {
            step,
            reason: format!("answered {:#04x} instead of ACK", reply[0]),
        })
    }

    fn read_page(&mut self, page: u16) -> Result<[u8; PAGE_BYTES], CpsError> {
        let mut garbled = None;
        for _ in 0..READ_ATTEMPTS {
            match self.request_page(page) {
                Err(error @ (CpsError::Timeout { .. } | CpsError::Protocol { .. })) => {
                    garbled.get_or_insert(error);
                }
                settled => return settled,
            }
        }
        Err(garbled.unwrap_or(CpsError::Timeout {
            wanted: PAGE_REPLY_BYTES,
            got: 0,
        }))
    }

    fn request_page(&mut self, page: u16) -> Result<[u8; PAGE_BYTES], CpsError> {
        self.link.discard_input()?;
        self.link.send(&Command::ReadPage { page }.to_bytes())?;
        let mut reply = [0u8; PAGE_REPLY_BYTES];
        self.link.receive(&mut reply, REPLY_TIMEOUT)?;
        let mut data = [0u8; PAGE_BYTES];
        data.copy_from_slice(page_payload(&reply)?);
        Ok(data)
    }

    fn write_page(
        &mut self,
        addr: u32,
        at: Placement,
        data: &[u8; PAGE_BYTES],
    ) -> Result<(), CpsError> {
        let timeout = if at.page == 0 {
            ERASE_TIMEOUT
        } else {
            REPLY_TIMEOUT
        };
        let command = Command::WritePage {
            code: at.code,
            page: at.page,
            data,
        };
        self.send_acknowledged("write", command, timeout)?;
        if self.read_page(page_of(addr)?)? != *data {
            return Err(CpsError::Protocol {
                step: "verify",
                reason: format!("{addr:#x} reads back differently"),
            });
        }
        Ok(())
    }

    fn check_firmware(&mut self) -> Result<(), CpsError> {
        for marker in REFW_MARKERS {
            let mut held = [0u8; REFW_MARKER.len()];
            self.read(marker, &mut held)?;
            if held == REFW_MARKER {
                return Err(unsupported_firmware("REFW"));
            }
        }
        let mut first = [0u8; 5];
        self.read(CONTACTS.base, &mut first)?;
        let all_call = first[0] == 2 && get_u32_le(&first, 1) == ALL_CALL_RAW;
        if all_call || first == [ERASED; 5] {
            Ok(())
        } else {
            Err(unsupported_firmware("firmware older than 3.18"))
        }
    }

    fn leave(&mut self) -> Result<(), CpsError> {
        if std::mem::replace(&mut self.phase, Phase::Closed) != Phase::Programming {
            return Ok(());
        }
        self.link.send(&Command::Leave.to_bytes())
    }
}

fn unsupported_firmware(found: &str) -> CpsError {
    CpsError::Protocol {
        step: "identify",
        reason: format!("{found} keeps its codeplug elsewhere"),
    }
}

fn page_of(addr: u32) -> Result<u16, CpsError> {
    u16::try_from(addr / PAGE_BYTES as u32).map_err(|_| CpsError::Protocol {
        step: "read",
        reason: format!("{addr:#x} is beyond the addressable memory"),
    })
}

type Page<'a> = (u32, Placement, &'a [u8; PAGE_BYTES]);

fn whole_pages(addr: u32, data: &[u8]) -> Result<Vec<Page<'_>>, CpsError> {
    let outside = || CpsError::Protocol {
        step: "write",
        reason: format!("{addr:#x} (+{:#x}) is no run of writable pages", data.len()),
    };
    let (pages, rest) = data.as_chunks::<PAGE_BYTES>();
    if !rest.is_empty() {
        return Err(outside());
    }
    (addr..)
        .step_by(PAGE_BYTES)
        .zip(pages)
        .map(|(at, page)| Some((at, place(at)?, page)))
        .collect::<Option<_>>()
        .ok_or_else(outside)
}

impl RadioSession for Rt4DSession {
    fn identify(&mut self) -> Result<RadioIdent, CpsError> {
        self.ensure_programming()?;
        let page = self.read_page(page_of(SETTINGS.base)?)?;
        let signature = get_u16_le(&page, SIGNATURE_AT);
        if signature != SIGNATURE {
            return Err(CpsError::Protocol {
                step: "identify",
                reason: format!("signature {signature:#06x} is not an RT-4D"),
            });
        }
        self.check_firmware()?;
        Ok(RadioIdent {
            reported_model: REPORTED_MODEL.to_owned(),
            firmware: None,
            bands: None,
            model_id: Some(MODEL_ID.to_owned()),
        })
    }

    fn block_size(&self) -> u32 {
        PAGE_BYTES as u32
    }

    fn erase_unit(&self, addr: u32) -> Option<Region> {
        segment_at(addr)
    }

    fn read(&mut self, addr: u32, buffer: &mut [u8]) -> Result<(), CpsError> {
        self.ensure_programming()?;
        let mut filled = 0usize;
        while filled < buffer.len() {
            let cursor = addr.saturating_add(u32::try_from(filled).unwrap_or(u32::MAX));
            let within = cursor as usize % PAGE_BYTES;
            let take = (PAGE_BYTES - within).min(buffer.len() - filled);
            let page = self.read_page(page_of(cursor)?)?;
            buffer[filled..filled + take].copy_from_slice(&page[within..within + take]);
            filled += take;
        }
        Ok(())
    }

    fn write(&mut self, addr: u32, data: &[u8]) -> Result<(), CpsError> {
        let pages = whole_pages(addr, data)?;
        self.ensure_programming()?;
        for (at, placement, page) in pages {
            self.write_page(at, placement, page)?;
        }
        Ok(())
    }

    fn finish(&mut self) -> Result<(), CpsError> {
        if self.phase == Phase::Closed {
            return Ok(());
        }
        self.leave()?;
        self.link.set_control_lines(false)
    }
}

impl Drop for Rt4DSession {
    fn drop(&mut self) {
        if self.phase != Phase::Closed {
            let _ = self.leave();
            let _ = self.link.set_control_lines(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::{
        bits::set_u16_le,
        radtel::frame::{PAGE_BYTES, sum8},
        serial::fixture::ScriptedLink,
    };

    const ENTER: [u8; 5] = [0x34, 0x52, 0x05, 0x10, 0x9b];
    const LEAVE: [u8; 5] = [0x34, 0x52, 0x05, 0xee, 0x79];

    struct Tap {
        inner: ScriptedLink,
        sent: Arc<Mutex<Vec<u8>>>,
        bauds: Arc<Mutex<Vec<u32>>>,
    }

    impl SerialLink for Tap {
        fn send(&mut self, data: &[u8]) -> Result<(), CpsError> {
            if let Ok(mut sent) = self.sent.lock() {
                sent.extend_from_slice(data);
            }
            self.inner.send(data)
        }

        fn receive(&mut self, buffer: &mut [u8], timeout: Duration) -> Result<(), CpsError> {
            self.inner.receive(buffer, timeout)
        }

        fn discard_input(&mut self) -> Result<(), CpsError> {
            self.inner.discard_input()
        }

        fn set_control_lines(&mut self, asserted: bool) -> Result<(), CpsError> {
            self.inner.set_control_lines(asserted)
        }

        fn set_baud(&mut self, baud: u32) -> Result<(), CpsError> {
            if let Ok(mut bauds) = self.bauds.lock() {
                bauds.push(baud);
            }
            self.inner.set_baud(baud)
        }
    }

    fn session(responses: Vec<Vec<u8>>) -> (Rt4DSession, Arc<Mutex<Vec<u8>>>) {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let tap = Tap {
            inner: ScriptedLink::new(responses),
            sent: Arc::clone(&sent),
            bauds: Arc::default(),
        };
        let session = Rt4DSession::open(Box::new(tap)).expect("open");
        (session, sent)
    }

    fn sent_bytes(sent: &Arc<Mutex<Vec<u8>>>) -> Vec<u8> {
        sent.lock().expect("lock").clone()
    }

    fn page_reply(page: u16, data: &[u8; PAGE_BYTES]) -> Vec<u8> {
        let [hi, lo] = page.to_be_bytes();
        let mut reply = vec![0x52, hi, lo];
        reply.extend_from_slice(data);
        reply.push(sum8(&reply));
        reply
    }

    fn signed_page() -> [u8; PAGE_BYTES] {
        let mut data = [0xffu8; PAGE_BYTES];
        set_u16_le(&mut data, SIGNATURE_AT, SIGNATURE);
        data
    }

    fn contacts_page() -> [u8; PAGE_BYTES] {
        let mut data = [0xffu8; PAGE_BYTES];
        data[..5].copy_from_slice(&[0x02, 0xaa, 0xaa, 0xaa, 0xaa]);
        data
    }

    fn identity(refw: &[u8; PAGE_BYTES], contacts: &[u8; PAGE_BYTES]) -> Vec<Vec<u8>> {
        vec![
            vec![ACK],
            page_reply(8, &signed_page()),
            page_reply(11, &[0xff; PAGE_BYTES]),
            page_reply(15, refw),
            page_reply(0x178, contacts),
        ]
    }

    #[test]
    fn identify_enters_programming_once_and_checks_the_signature() {
        let (mut radio, sent) = session(identity(&[0xff; PAGE_BYTES], &contacts_page()));
        let ident = radio.identify().expect("identify");
        assert_eq!(ident.reported_model, "RT4D");
        assert_eq!(ident.model_id.as_deref(), Some(MODEL_ID));
        let bytes = sent_bytes(&sent);
        assert!(bytes.starts_with(&[0x34, 0x52, 0x05, 0x10, 0x9b, 0x52, 0x00, 0x08, 0x5a]));
        assert_eq!(bytes.len(), ENTER.len() + 4 * 4);
    }

    #[test]
    fn a_firmware_with_another_layout_is_refused() {
        let mut refw = [0xffu8; PAGE_BYTES];
        refw[0x3fc..].copy_from_slice(REFW_MARKER);
        for replies in [
            identity(&refw, &contacts_page()),
            identity(&[0xff; PAGE_BYTES], &[0x11; PAGE_BYTES]),
        ] {
            let (mut radio, _) = session(replies);
            let error = radio.identify().expect_err("another layout");
            assert!(error.to_string().contains("elsewhere"), "{error}");
        }
    }

    #[test]
    fn a_foreign_signature_is_refused() {
        let (mut radio, _) = session(vec![vec![ACK], page_reply(8, &[0u8; PAGE_BYTES])]);
        assert!(matches!(
            radio.identify(),
            Err(CpsError::Protocol {
                step: "identify",
                ..
            })
        ));
    }

    #[test]
    fn a_refused_enter_surfaces_as_an_error() {
        let (mut radio, _) = session(vec![vec![0x15]]);
        assert!(matches!(
            radio.identify(),
            Err(CpsError::Protocol { step: "enter", .. })
        ));
    }

    #[test]
    fn a_radio_that_is_still_restarting_is_asked_again() {
        let mut replies = identity(&[0xff; PAGE_BYTES], &contacts_page());
        replies.splice(0..0, [Vec::new(), vec![0xfc; 3], Vec::new()]);
        let (mut radio, sent) = session(replies);
        radio.identify().expect("identify");
        assert!(sent_bytes(&sent).starts_with(&ENTER.repeat(4)));
    }

    #[test]
    fn a_silent_radio_is_asked_at_the_other_baud_rate_in_turn() {
        let mut replies = identity(&[0xff; PAGE_BYTES], &contacts_page());
        replies.splice(0..0, [Vec::new(), Vec::new(), Vec::new()]);
        let bauds = Arc::new(Mutex::new(Vec::new()));
        let tap = Tap {
            inner: ScriptedLink::new(replies),
            sent: Arc::default(),
            bauds: Arc::clone(&bauds),
        };
        let mut radio = Rt4DSession::open(Box::new(tap)).expect("open");
        radio.identify().expect("identify");
        assert_eq!(*bauds.lock().expect("lock"), [256_000, 115_200, 256_000]);
    }

    #[test]
    fn a_page_read_is_checked_and_sliced() {
        let mut data = [0u8; PAGE_BYTES];
        data[0x10..0x14].copy_from_slice(&[1, 2, 3, 4]);
        let mut corrupt = page_reply(0x10, &data);
        if let Some(last) = corrupt.last_mut() {
            *last = last.wrapping_add(1);
        }
        let (mut radio, _) = session(vec![vec![ACK], page_reply(0x10, &data), corrupt]);
        let mut buffer = [0u8; 4];
        radio.read(0x4010, &mut buffer).expect("read");
        assert_eq!(buffer, [1, 2, 3, 4]);
        assert!(matches!(
            radio.read(0x4010, &mut buffer),
            Err(CpsError::Protocol { step: "read", .. })
        ));
    }

    #[test]
    fn a_page_that_arrives_short_or_garbled_is_asked_for_again() {
        let good = page_reply(0, &signed_page());
        let mut garbled = good.clone();
        garbled[100] ^= 1;
        let short = good[..936].to_vec();

        let (mut radio, sent) = session(vec![vec![ACK], short.clone(), garbled, good]);
        let mut held = [0u8; 2];
        radio.read(SIGNATURE_AT as u32, &mut held).expect("read");
        assert_eq!(held, SIGNATURE.to_le_bytes());
        assert_eq!(sent_bytes(&sent).len(), ENTER.len() + 3 * 4);

        let (mut radio, _) = session(vec![vec![ACK], short.clone(), short.clone(), short]);
        assert!(matches!(
            radio.read(0, &mut held),
            Err(CpsError::Timeout { got: 936, .. })
        ));
    }

    #[test]
    fn a_write_that_is_no_run_of_pages_sends_nothing() {
        let (mut radio, sent) = session(Vec::new());
        for (addr, len) in [
            (0x1000, PAGE_BYTES),
            (0x1_c000, 2 * PAGE_BYTES),
            (0x4000, 16),
            (0x4010, PAGE_BYTES),
        ] {
            assert!(matches!(
                radio.write(addr, &vec![0u8; len]),
                Err(CpsError::Protocol { step: "write", .. })
            ));
        }
        assert!(sent_bytes(&sent).is_empty());
    }

    #[test]
    fn a_written_page_names_its_segment_and_is_read_back() {
        let mut page = [0x33u8; PAGE_BYTES];
        page[..2].copy_from_slice(&[0x44, 0x55]);
        let (mut radio, sent) = session(vec![vec![ACK], vec![ACK], page_reply(0x12, &page)]);
        radio.write(0x4800, &page).expect("write");
        let bytes = sent_bytes(&sent);
        let (frame, read) = bytes[ENTER.len()..].split_at(PAGE_BYTES + 4);
        assert_eq!(&frame[..5], &[0x91, 0x00, 0x02, 0x44, 0x55]);
        assert!(frame[5..PAGE_BYTES + 3].iter().all(|byte| *byte == 0x33));
        assert_eq!(frame[PAGE_BYTES + 3], sum8(&frame[..PAGE_BYTES + 3]));
        assert_eq!(read, [0x52, 0x00, 0x12, 0x64]);
    }

    #[test]
    fn a_page_that_reads_back_differently_fails_the_write() {
        let (mut radio, _) = session(vec![
            vec![ACK],
            vec![ACK],
            page_reply(0x10, &[0x22; PAGE_BYTES]),
        ]);
        assert!(matches!(
            radio.write(0x4000, &[0x33; PAGE_BYTES]),
            Err(CpsError::Protocol { step: "verify", .. })
        ));
    }

    #[test]
    fn finish_leaves_programming_once() {
        let (mut radio, sent) = session(identity(&[0xff; PAGE_BYTES], &contacts_page()));
        radio.identify().expect("identify");
        radio.finish().expect("finish");
        radio.finish().expect("finish twice");
        drop(radio);
        assert!(sent_bytes(&sent).ends_with(&LEAVE));
        assert_eq!(
            sent_bytes(&sent)
                .windows(LEAVE.len())
                .filter(|window| *window == LEAVE)
                .count(),
            1
        );
    }
}
