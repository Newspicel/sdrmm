#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use sdrmm_cps::{
    CpsError, Image, RadioModel, RadioSession, SerialLink, Transfer, TransferControl, WritePlan,
    models,
};

const FIXTURE: &[u8] = include_bytes!("../../../../fixtures/cps/radtel-rt4d-handbuilt.img");
const PAGE: usize = 1024;

/// Start and length of each stretch the firmware writes, by write code from 0x90.
const SEGMENTS: [(usize, usize); 9] = [
    (0x0_2000, 0x0_1000),
    (0x0_4000, 0x0_c000),
    (0x1_c000, 0x0_1000),
    (0x1_e000, 0x2_0000),
    (0x5_e000, 0x3_4000),
    (0xc_6000, 0x0_5000),
    (0xd_0000, 0x0_3000),
    (0xd_6000, 0x0_1000),
    (0xf_0000, 0x0_1000),
];

struct Flash {
    bytes: Vec<u8>,
    written: Vec<u8>,
    swallow: u32,
}

/// Behaves like the flash of a real RT-4D: page 0 erases its segment, other pages clear bits.
#[derive(Clone)]
struct Radio(Arc<Mutex<Flash>>);

impl Radio {
    fn loaded() -> Self {
        let model = model();
        let mut image = model.blank_image();
        let fixture = Image::from_bytes(FIXTURE).expect("the RT-4D image parses");
        let codeplug = model.decode(&fixture).expect("decode");
        for (addr, data) in fixture.segments() {
            image.put(addr, data);
        }
        model.encode(&codeplug, &mut image).expect("encode");
        image.put(0x2000 + 12, &[0xcd, 0xab]);
        let mut bytes = vec![0xff; 0x10_0000];
        for (addr, data) in image.segments() {
            bytes[addr as usize..addr as usize + data.len()].copy_from_slice(data);
        }
        Self(Arc::new(Mutex::new(Flash {
            bytes,
            written: Vec::new(),
            swallow: 0,
        })))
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

    fn write(&self, before: &Image, after: &Image) {
        let mut session = self.session();
        let plan = WritePlan::new(session.as_mut(), before, after, &Quiet).expect("plan");
        Transfer::write(session.as_mut(), &plan, &Quiet).expect("write");
        session.finish().expect("finish");
    }

    fn written(&self) -> Vec<u8> {
        self.0.lock().unwrap().written.clone()
    }
}

struct Quiet;

impl TransferControl for Quiet {}

struct Link {
    radio: Radio,
    pending: Vec<u8>,
}

fn sum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0, |sum, byte| sum.wrapping_add(*byte))
}

impl Link {
    fn answer_read(&mut self, page: [u8; 2]) {
        let at = usize::from(u16::from_be_bytes(page)) * PAGE;
        let mut reply = vec![0x52, page[0], page[1]];
        reply.extend_from_slice(&self.radio.0.lock().unwrap().bytes[at..at + PAGE]);
        reply.push(sum(&reply));
        self.pending.extend(reply);
    }

    fn answer_write(&mut self, code: u8, page: [u8; 2], data: &[u8]) {
        let mut flash = self.radio.0.lock().unwrap();
        let (start, len) = SEGMENTS[usize::from(code - 0x90)];
        let page = usize::from(u16::from_be_bytes(page));
        if page == 0 {
            flash.bytes[start..start + len].fill(0xff);
            flash.written.push(code);
        }
        if page == 1 && flash.swallow > 0 {
            flash.swallow -= 1;
            return;
        }
        let at = start + page * PAGE;
        for (held, new) in flash.bytes[at..at + PAGE].iter_mut().zip(data) {
            *held &= *new;
        }
        self.pending.push(0x06);
    }
}

impl SerialLink for Link {
    fn send(&mut self, data: &[u8]) -> Result<(), CpsError> {
        let (body, check) = data.split_at(data.len() - 1);
        assert_eq!(sum(body), check[0], "a frame without its checksum");
        match body {
            [0x34, 0x52, 0x05, 0x10] => self.pending.push(0x06),
            [0x34, 0x52, 0x05, 0xee] => {}
            [0x52, hi, lo] => self.answer_read([*hi, *lo]),
            [code @ 0x90..=0x98, hi, lo, page @ ..] if page.len() == PAGE => {
                self.answer_write(*code, [*hi, *lo], page);
            }
            _ => panic!("a frame the radio does not answer: {:02x?}", &body[..4]),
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
    models().get("radtel-rt4d").expect("RT4D")
}

#[test]
fn writing_back_what_was_read_sends_nothing() {
    let radio = Radio::loaded();
    let before = radio.read();
    let mut after = before.clone();
    let codeplug = model().decode(&before).expect("decode");
    model().encode(&codeplug, &mut after).expect("encode");
    radio.write(&before, &after);
    assert!(radio.written().is_empty());
}

#[test]
fn an_edit_rewrites_its_segment_and_every_neighbour_survives() {
    let radio = Radio::loaded();
    let before = radio.read();
    let mut codeplug = model().decode(&before).expect("decode");
    codeplug.channels[3].name = "PMR one".to_owned();
    codeplug.zones[1].channels_a[1] = "PMR one".to_owned();
    let mut after = before.clone();
    model().encode(&codeplug, &mut after).expect("encode");
    radio.write(&before, &after);
    assert_eq!(radio.written(), [0x91]);
    assert_eq!(radio.read(), after);
}

#[test]
fn a_page_the_radio_misses_starts_the_segment_over() {
    let radio = Radio::loaded();
    let before = radio.read();
    let mut codeplug = model().decode(&before).expect("decode");
    codeplug.channels[0].rx_hz += 12_500;
    let mut after = before.clone();
    model().encode(&codeplug, &mut after).expect("encode");
    radio.0.lock().unwrap().swallow = 1;
    radio.write(&before, &after);
    assert_eq!(radio.written(), [0x91, 0x91]);
    assert_eq!(radio.read(), after);
}
