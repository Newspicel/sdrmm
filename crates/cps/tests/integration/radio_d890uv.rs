#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use sdrmm_cps::{
    CpsError, Image, RadioModel, RadioSession, SerialLink, Transfer, TransferControl, WritePlan,
    models,
};
use sdrmm_wire::cps::{ChannelMode, Codeplug, Contact, ContactKind, EncryptionKey, KeyKind};

const FIXTURE: &[u8] = include_bytes!("../../../../fixtures/cps/anytone-d890uv.img");
const UNIT: u32 = 0x4_0000;
const BLOCK: usize = 16;
/// Something no table covers, in the unit the directory lives in.
const NEIGHBOUR: u32 = 0x0348_0400;
const MARKER: u32 = 0x0348_0000 + 0x3_fff0;

#[derive(Default)]
struct Flash {
    blocks: BTreeMap<u32, [u8; BLOCK]>,
    staged: Vec<(u32, [u8; BLOCK])>,
    erased: BTreeSet<u32>,
}

impl Flash {
    /// The radio takes a write for good only when the session ends.
    fn commit(&mut self) {
        for (addr, data) in std::mem::take(&mut self.staged) {
            let unit = addr - addr % UNIT;
            if self.erased.insert(unit) {
                self.blocks
                    .retain(|at, _| !(unit..unit + UNIT).contains(at));
            }
            self.blocks.insert(addr, data);
        }
    }
}

#[derive(Clone)]
struct Radio(Arc<Mutex<Flash>>);

impl Radio {
    fn loaded() -> Self {
        let image = Image::from_bytes(FIXTURE).expect("the D890UV image parses");
        let mut flash = Flash::default();
        for (addr, data) in image.segments() {
            for (at, block) in (addr..).step_by(BLOCK).zip(data.chunks(BLOCK)) {
                flash.blocks.insert(at, block.try_into().expect("a block"));
            }
        }
        flash.blocks.insert(NEIGHBOUR, [0x5a; BLOCK]);
        flash.blocks.insert(MARKER, [0xa5; BLOCK]);
        Self(Arc::new(Mutex::new(flash)))
    }

    fn session(&self) -> Box<dyn RadioSession> {
        let link = Link {
            radio: self.clone(),
            pending: Vec::new(),
        };
        let mut session = model().open(Box::new(link)).expect("open");
        session.identify().expect("identify");
        session
    }

    fn read(&self) -> Image {
        Transfer::read(model(), self.session().as_mut(), &Quiet).expect("read")
    }

    /// Writes, starts over and checks, the way the server does. Tells the units it erased.
    fn write(&self, codeplug: &Codeplug) -> Vec<u32> {
        self.0.lock().unwrap().erased.clear();
        let mut session = self.session();
        let before = Transfer::read(model(), session.as_mut(), &Quiet).expect("read");
        let mut after = before.clone();
        model().encode(codeplug, &mut after).expect("encode");
        let plan = WritePlan::new(session.as_mut(), &before, &after, &Quiet).expect("plan");
        Transfer::write(session.as_mut(), &plan, &Quiet).expect("write");
        session.finish().expect("finish");
        Transfer::verify(self.session().as_mut(), &plan, &Quiet).expect("verify");
        self.0.lock().unwrap().erased.iter().copied().collect()
    }

    fn decode(&self) -> Codeplug {
        model().decode(&self.read()).expect("decode")
    }

    fn block(&self, addr: u32) -> Option<[u8; BLOCK]> {
        self.0.lock().unwrap().blocks.get(&addr).copied()
    }
}

struct Quiet;

impl TransferControl for Quiet {}

struct Link {
    radio: Radio,
    pending: Vec<u8>,
}

impl Link {
    fn answer_read(&mut self, addr: u32) {
        let flash = self.radio.0.lock().unwrap();
        assert!(flash.staged.is_empty(), "a read loses what was written");
        let mut frame = vec![b'W'];
        frame.extend(addr.to_be_bytes());
        frame.push(BLOCK as u8);
        frame.extend(flash.blocks.get(&addr).unwrap_or(&[0xff; BLOCK]));
        frame.push(sum(&frame[1..]));
        frame.push(0x06);
        self.pending.extend(frame);
    }

    fn answer_write(&mut self, addr: u32, data: [u8; BLOCK]) {
        assert!(
            ![0x3_fbf0, 0x3_fdf0, 0x3_fff0].contains(&(addr % UNIT)),
            "a write to a marker resets the radio"
        );
        self.radio.0.lock().unwrap().staged.push((addr, data));
        self.pending.push(0x06);
    }
}

fn sum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0, |sum, byte| sum.wrapping_add(*byte))
}

impl SerialLink for Link {
    fn send(&mut self, data: &[u8]) -> Result<(), CpsError> {
        match data {
            b"PROGRAM" => self.pending.extend(b"QX\x06"),
            [0x02] => self.pending.extend(b"ID890UV\0\0V100\0\0\x06"),
            b"END" => {
                self.radio.0.lock().unwrap().commit();
                self.pending.push(0x06);
            }
            [b'R', a, b, c, d, 16] => self.answer_read(u32::from_be_bytes([*a, *b, *c, *d])),
            [b'W', a, b, c, d, 16, block @ .., check, 0x06] => {
                assert_eq!(sum(&data[1..data.len() - 2]), *check);
                let addr = u32::from_be_bytes([*a, *b, *c, *d]);
                assert!(addr.is_multiple_of(BLOCK as u32));
                self.answer_write(addr, block.try_into().expect("a block"));
            }
            _ => panic!("a frame the radio does not answer: {data:02x?}"),
        }
        Ok(())
    }

    fn receive(&mut self, buffer: &mut [u8], _timeout: Duration) -> Result<(), CpsError> {
        if self.pending.len() < buffer.len() {
            return Err(CpsError::Timeout {
                wanted: buffer.len(),
                got: self.pending.len(),
            });
        }
        let rest = self.pending.split_off(buffer.len());
        buffer.copy_from_slice(&self.pending);
        self.pending = rest;
        Ok(())
    }

    fn discard_input(&mut self) -> Result<(), CpsError> {
        self.pending.clear();
        Ok(())
    }

    fn set_control_lines(&mut self, _asserted: bool) -> Result<(), CpsError> {
        Ok(())
    }

    fn set_baud(&mut self, _baud: u32) -> Result<(), CpsError> {
        Ok(())
    }
}

fn model() -> &'static dyn RadioModel {
    models().get("anytone-d890uv").expect("D890UV")
}

fn contacts(count: u32) -> Vec<Contact> {
    (1..=count)
        .map(|number| Contact {
            name: format!("Person {number}"),
            kind: ContactKind::Private,
            number,
            ring: false,
        })
        .collect()
}

#[test]
fn writing_back_what_was_read_sends_nothing() {
    let radio = Radio::loaded();
    let codeplug = radio.decode();
    assert!(radio.write(&codeplug).is_empty());
}

#[test]
fn a_new_channel_exists_for_the_radio_and_every_neighbour_survives() {
    let radio = Radio::loaded();
    let mut codeplug = radio.decode();
    let mut added = codeplug.channels[33].clone();
    added.name = "Added".to_owned();
    if let ChannelMode::Dmr(dmr) = &mut added.mode {
        dmr.key = Some(codeplug.keys[0].name.clone());
    }
    codeplug.channels.push(added);
    codeplug.zones[0].channels_a.push("Added".to_owned());
    let erased = radio.write(&codeplug);
    assert_eq!(erased, [0x0100_0000, 0x0200_0000, 0x0348_0000]);
    assert_eq!(radio.decode(), codeplug);
    assert_eq!(radio.block(NEIGHBOUR), Some([0x5a; BLOCK]));
    let directory = radio.block(0x0348_2a00).expect("the channel directory");
    assert_eq!(directory[..5], [0xff, 0xff, 0xff, 0xff, 0x0f]);
    let vfo = radio.block(0x0348_2bf0).expect("the end of it");
    assert_eq!(vfo[4], 0x03);
}

#[test]
fn a_long_phone_book_fills_its_banks_and_shrinks_again() {
    let radio = Radio::loaded();
    let original = radio.decode();
    let mut codeplug = original.clone();
    codeplug.contacts.extend(contacts(1200));
    radio.write(&codeplug);
    assert_eq!(radio.decode(), codeplug);
    let order = radio.block(0x0390_0000 + 1200 * 4).expect("the order");
    assert_eq!(order[..8], [0xb0, 0x04, 0, 0, 0xff, 0xff, 0xff, 0xff]);

    radio.write(&original);
    assert_eq!(radio.decode(), original);
    assert!(
        radio
            .block(0x03a8_0000)
            .is_none_or(|block| block == [0xff; BLOCK])
    );
    let order = radio.block(0x0390_0000).expect("the order");
    assert_eq!(order[..8], [0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff]);
}

#[test]
fn removing_entries_closes_the_gap_and_keeps_every_link() {
    let radio = Radio::loaded();
    let mut codeplug = radio.decode();
    let gone = codeplug.channels.remove(0).name;
    for zone in &mut codeplug.zones {
        zone.channels_a.retain(|name| *name != gone);
    }
    for list in &mut codeplug.scan_lists {
        list.channels.retain(|name| *name != gone);
    }
    radio.write(&codeplug);
    assert_eq!(radio.decode(), codeplug);
}

#[test]
fn keys_reach_the_radio_with_their_channels() {
    let radio = Radio::loaded();
    let mut codeplug = radio.decode();
    codeplug.keys.insert(
        0,
        EncryptionKey::new("AES256 9", KeyKind::Aes256, 9, &[0x3c; 32]),
    );
    if let ChannelMode::Dmr(dmr) = &mut codeplug.channels[33].mode {
        dmr.key = Some("AES256 9".to_owned());
    }
    radio.write(&codeplug);
    assert_eq!(radio.decode(), codeplug);
}

#[test]
fn a_codeplug_without_a_zone_still_leaves_one_for_the_radio_to_stand_on() {
    let radio = Radio::loaded();
    let mut codeplug = radio.decode();
    codeplug.zones.clear();
    radio.write(&codeplug);
    let zones = radio.decode().zones;
    assert_eq!(zones.len(), 1);
    assert_eq!(zones[0].channels_a.len(), 35);
}

#[test]
fn a_block_the_radio_lost_is_noticed() {
    let radio = Radio::loaded();
    let mut session = radio.session();
    let before = Transfer::read(model(), session.as_mut(), &Quiet).expect("read");
    let mut codeplug = model().decode(&before).expect("decode");
    codeplug.contacts[0].name = "Changed".to_owned();
    let mut after = before.clone();
    model().encode(&codeplug, &mut after).expect("encode");
    let plan = WritePlan::new(session.as_mut(), &before, &after, &Quiet).expect("plan");
    let error = Transfer::verify(session.as_mut(), &plan, &Quiet).expect_err("not written");
    assert!(matches!(error, CpsError::NotKept { .. }), "{error}");
}
