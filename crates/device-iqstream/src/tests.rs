use std::{
    io::{Read as _, Write as _},
    net::{Ipv4Addr, TcpStream, UdpSocket},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use sdrmm_device::{
    CaptureStream, LaneEvent, Next, Sample, SinkItem,
    net::testing::{DEADLINE, FakeServer, eventually},
};

use super::*;
use crate::{
    proto::{Coding, testing::scaled},
    source::Bare,
    stream::Tuning,
};

const WAIT: Duration = Duration::from_secs(5);
const RATE: u32 = 200_000;
const CENTER: u64 = 100_800_000;

fn hold(mut client: TcpStream) {
    let _ = client.read(&mut [0u8; 1]);
}

/// A sender that writes `bytes` to every client in pieces of `piece` bytes and then stays
/// connected and silent.
fn sender(bytes: Vec<u8>, piece: usize) -> FakeServer {
    FakeServer::spawn(move |mut client, _| {
        for part in bytes.chunks(piece) {
            if client.write_all(part).is_err() {
                return;
            }
            let _ = client.flush();
        }
        hold(client);
    })
}

fn tone(sequence: u32, center: u64, code: i8) -> Vec<u8> {
    scaled(sequence, RATE, center, 64.0, &[code, -code, code, -code])
}

fn open(key: &str) -> Box<dyn SdrDevice> {
    let driver = IqStreamDriver::new();
    let info = driver.resolve(key).expect("addressable");
    driver.open(&info).expect("open")
}

fn free_udp() -> String {
    let probe = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("a free port");
    format!("udp://{}", probe.local_addr().expect("addr"))
}

fn floats(frame: &[u8]) -> Vec<f32> {
    frame
        .as_chunks::<4>()
        .0
        .iter()
        .map(|bytes| f32::from_ne_bytes(*bytes))
        .collect()
}

fn blocks(stream: &IqStream, count: usize) -> Vec<Vec<f32>> {
    let deadline = Instant::now() + DEADLINE;
    let mut got = Vec::new();
    while got.len() < count && Instant::now() < deadline {
        match stream.next_block(Duration::from_millis(50)) {
            Next::Block(frame) => got.push(floats(&frame)),
            Next::Idle => {}
            Next::Ended => panic!("the stream ended: {}", stream.failure().reason),
        }
    }
    got
}

fn quiet(stream: &IqStream) -> bool {
    matches!(stream.next_block(Duration::from_millis(100)), Next::Idle)
}

#[test]
fn the_driver_lists_only_the_streams_it_was_told_about() {
    let driver = IqStreamDriver::new();
    assert!(driver.probe().is_empty());
    let info = driver.resolve("Radio.local").expect("addressable");
    assert_eq!(info.id(), "iqstream:radio.local:12000");
    assert_eq!(info.label, "IQ stream radio.local:12000");
    assert_eq!(driver.resolve("radio.local:12000"), Some(info.clone()));
    assert_eq!(driver.probe(), vec![info]);
    assert!(driver.resolve("radio.local?samples=cs16").is_none());
    assert!(driver.forget("radio.local:12000"));
    assert!(driver.probe().is_empty());
}

#[test]
fn a_stream_with_a_header_opens_where_its_sender_is() {
    let server = sender(tone(0, 5_800_000_000, 32), usize::MAX);
    let device = open(&server.endpoint());
    assert_eq!(device.settings().center_hz, Some(5.8e9));
    assert_eq!(device.settings().sample_rate, Some(f64::from(RATE)));
    assert_eq!(device.capabilities().sample_rates, [f64::from(RATE)]);
}

#[test]
fn packets_that_arrive_in_pieces_reach_the_sink_whole_and_scaled() {
    let mut bytes = tone(0, CENTER, 32);
    bytes.extend(tone(1, CENTER, -64));
    let server = sender(bytes, 7);
    let mut device = open(&server.endpoint());
    device
        .apply(&DeviceSettings {
            gains: vec![caps::gain(20.0)],
            ..DeviceSettings::default()
        })
        .expect("gain");
    let (tx, rx) = mpsc::channel();
    device
        .rx_start(vec![RxSink::new(move |samples: &[Sample], _| {
            tx.send(samples.to_vec()).expect("receiver lives");
        })])
        .expect("start");
    let first = rx.recv_timeout(WAIT).expect("first packet");
    let second = rx.recv_timeout(WAIT).expect("second packet");
    assert_eq!(first, [Sample::new(5.0, -5.0); 2]);
    assert_eq!(second, [Sample::new(-10.0, 10.0); 2]);
    device.rx_stop();
}

#[test]
fn a_missing_sequence_number_steps_the_sample_index() {
    let mut bytes = tone(10, CENTER, 1);
    bytes.extend(tone(13, CENTER, 1));
    let server = sender(bytes, usize::MAX);
    let mut device = open(&server.endpoint());
    let (tx, rx) = mpsc::channel();
    device
        .rx_start(vec![RxSink::with_items(
            move |item| {
                let seen = match item {
                    SinkItem::Samples { samples, index } => Some((index, samples.len())),
                    SinkItem::Event(LaneEvent::Uncertain { .. }) => None,
                    SinkItem::Event(_) => return,
                };
                tx.send(seen).expect("receiver lives");
            },
            |_| {},
        )])
        .expect("start");
    assert_eq!(rx.recv_timeout(WAIT).expect("first"), Some((0, 2)));
    assert_eq!(rx.recv_timeout(WAIT).expect("gap"), None);
    assert_eq!(rx.recv_timeout(WAIT).expect("second"), Some((6, 2)));
    device.rx_stop();
}

#[test]
fn a_sender_that_retunes_is_reported_as_moved_and_its_samples_are_held_back() {
    let mut bytes = tone(0, CENTER, 1);
    bytes.extend(tone(1, CENTER + 200_000, 2));
    bytes.extend(tone(2, CENTER + 200_000, 3));
    let server = sender(bytes, usize::MAX);
    let mut device = open(&server.endpoint());
    assert!(!device.moved());
    let (tx, rx) = mpsc::channel();
    device
        .rx_start(vec![RxSink::new(move |samples: &[Sample], _| {
            tx.send(samples.to_vec()).expect("receiver lives");
        })])
        .expect("start");
    assert_eq!(
        rx.recv_timeout(WAIT).expect("where it was opened"),
        [Sample::new(1.0 / 64.0, -1.0 / 64.0); 2]
    );
    eventually("the retune to be seen", || device.moved().then_some(()));
    assert!(
        rx.recv_timeout(Duration::from_millis(200)).is_err(),
        "samples of another centre must not pass as this one's"
    );
    device.rx_stop();
}

#[test]
fn a_stream_opened_after_a_retune_is_where_the_sender_went() {
    let server = FakeServer::spawn(|mut client, nth| {
        let center = if nth < 2 { CENTER } else { CENTER + 200_000 };
        let _ = client.write_all(&tone(0, center, 1));
        if nth == 1 {
            let _ = client.write_all(&tone(1, CENTER + 200_000, 1));
        }
        hold(client);
    });
    let driver = IqStreamDriver::new();
    let info = driver.resolve(&server.endpoint()).expect("addressable");
    let mut device = driver.open(&info).expect("open");
    device
        .rx_start(vec![RxSink::new(|_, _| {})])
        .expect("start");
    eventually("the retune to be seen", || device.moved().then_some(()));
    drop(device);
    let reopened = driver.open(&info).expect("open again");
    assert_eq!(
        reopened.settings().center_hz,
        Some((CENTER + 200_000) as f64)
    );
    assert!(!reopened.moved());
}

#[test]
fn something_else_on_the_port_is_refused_by_name() {
    let server = sender(vec![0x55; 4096], usize::MAX);
    let driver = IqStreamDriver::new();
    let info = driver.resolve(&server.endpoint()).expect("addressable");
    let refused = driver.open(&info).err().expect("not a stream").to_string();
    assert!(
        refused.contains("not an IQ stream with a header"),
        "{refused}"
    );
}

#[test]
fn a_silent_sender_is_reported_after_the_wait() {
    let server = FakeServer::spawn(|client, _| hold(client));
    let source = Source::parse(&server.endpoint()).expect("parses");
    let refused = stream::learn(&source, Duration::from_millis(200))
        .expect_err("silent")
        .to_string();
    assert!(refused.contains("no packet"), "{refused}");
}

#[test]
fn the_tuner_stays_with_the_sender_and_the_gain_is_ours() {
    let server = sender(tone(0, CENTER, 1), usize::MAX);
    let mut device = open(&server.endpoint());
    device
        .apply(&DeviceSettings {
            center_hz: Some(433e6),
            sample_rate: Some(1e6),
            gains: vec![caps::gain(12.0)],
            ..DeviceSettings::default()
        })
        .expect("never refused");
    assert_eq!(device.settings().center_hz, Some(CENTER as f64));
    assert_eq!(device.settings().sample_rate, Some(f64::from(RATE)));
    assert_eq!(device.settings().gain(GAIN), Some(12.0));
}

#[test]
fn datagrams_are_taken_from_one_sender_in_order_and_once() {
    let key = free_udp();
    let source = Source::parse(&key).expect("parses");
    let stream = IqStream::open(&source, Framing::Packets(None)).expect("listens");
    let at = source.listen_at().expect("an address");
    let first = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("sender");
    let second = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("another sender");
    let send = |socket: &UdpSocket, bytes: &[u8]| {
        socket.send_to(bytes, at).expect("sent");
    };
    send(&first, b"not a packet");
    send(&first, &tone(5, CENTER, 10));
    send(&first, &tone(5, CENTER, 20));
    send(&first, &tone(4, CENTER, 30));
    send(&second, &tone(900, CENTER, 40));
    send(&first, &tone(6, CENTER, 50));
    let got = blocks(&stream, 2);
    let level = |code: i8| f32::from(code) / 64.0;
    assert_eq!(got.len(), 2);
    assert_eq!(got[0][0], level(10));
    assert_eq!(got[1][0], level(50));
    assert!(quiet(&stream));
    assert_eq!(
        stream.tuning(),
        Some(Tuning {
            rate: RATE,
            center: CENTER,
            bandwidth: RATE / 2,
        })
    );
}

#[test]
fn a_stream_over_udp_opens_and_delivers() {
    let key = free_udp();
    let at = Source::parse(&key)
        .expect("parses")
        .listen_at()
        .expect("an address");
    let running = Arc::new(AtomicBool::new(true));
    let sending = running.clone();
    let feeder = std::thread::spawn(move || {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("sender");
        let mut sequence = 0;
        while sending.load(Ordering::Acquire) {
            let _ = socket.send_to(&tone(sequence, CENTER, 64), at);
            sequence += 1;
            std::thread::sleep(Duration::from_millis(2));
        }
    });
    let mut device = open(&key);
    assert_eq!(device.settings().center_hz, Some(CENTER as f64));
    let (tx, rx) = mpsc::channel();
    device
        .rx_start(vec![RxSink::new(move |samples: &[Sample], _| {
            let _ = tx.send(samples.to_vec());
        })])
        .expect("start");
    assert_eq!(
        rx.recv_timeout(WAIT).expect("a packet"),
        [Sample::new(1.0, -1.0); 2]
    );
    device.rx_stop();
    running.store(false, Ordering::Release);
    feeder.join().expect("feeder");
}

#[test]
fn a_bare_tcp_stream_skips_its_preamble_and_keeps_split_pairs_together() {
    let mut bytes = b"HEADER".to_vec();
    for value in [16_384i16, -16_384, 8_192, -32_768] {
        bytes.extend(value.to_le_bytes());
    }
    let server = sender(bytes, 3);
    let key = format!("{}?samples=cs16&rate=48000&skip=6", server.endpoint());
    let source = Source::parse(&key).expect("parses");
    let framing = Framing::Bare(source.bare.expect("bare"));
    let stream = IqStream::open(&source, framing).expect("connects");
    let mut got = Vec::new();
    let deadline = Instant::now() + DEADLINE;
    while got.len() < 4 && Instant::now() < deadline {
        if let Next::Block(frame) = stream.next_block(Duration::from_millis(50)) {
            got.extend(floats(&frame));
        }
    }
    assert_eq!(got, [0.5, -0.5, 0.25, -1.0]);
}

#[test]
fn a_bare_udp_stream_skips_the_front_of_every_datagram() {
    let key = format!("{}?samples=cu8&rate=250000&skip=2", free_udp());
    let source = Source::parse(&key).expect("parses");
    let framing = Framing::Bare(Bare {
        coding: Coding::Cu8,
        rate: 250_000,
        skip: 2,
    });
    assert_eq!(source.bare.map(Framing::Bare), Some(framing));
    let stream = IqStream::open(&source, framing).expect("listens");
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("sender");
    let at = source.listen_at().expect("an address");
    socket.send_to(&[9, 9, 255, 0, 255], at).expect("sent");
    socket.send_to(&[9, 9], at).expect("sent");
    socket.send_to(&[9, 9, 0, 255], at).expect("sent");
    assert_eq!(blocks(&stream, 2), [[1.0, -1.0], [-1.0, 1.0]]);
    assert!(quiet(&stream));
}

#[test]
fn a_bare_stream_is_labelled_with_the_centre_it_is_given() {
    let server = FakeServer::spawn(|client, _| hold(client));
    let key = format!("{}?samples=cf32&rate=2000000", server.endpoint());
    let mut device = open(&key);
    assert_eq!(device.settings().sample_rate, Some(2e6));
    device
        .apply(&DeviceSettings {
            center_hz: Some(1.62e9),
            ..DeviceSettings::default()
        })
        .expect("labelled");
    assert_eq!(device.settings().center_hz, Some(1.62e9));
}

/// `SDRMM_IQSTREAM_LIVE=host:port cargo test -p sdrmm-device-iqstream -- --ignored --nocapture`
#[test]
#[ignore = "requires a sender of an IQ stream with a header, named in SDRMM_IQSTREAM_LIVE"]
fn a_live_sender_delivers_its_rate_without_loss() {
    const LISTEN: Duration = Duration::from_secs(5);
    let key = std::env::var("SDRMM_IQSTREAM_LIVE").expect("SDRMM_IQSTREAM_LIVE names the sender");
    let mut device = open(&key);
    let rate = device.settings().sample_rate.expect("a rate");
    println!(
        "{key}: {:?} Hz at {rate} S/s",
        device.settings().center_hz.expect("a centre")
    );
    let (tx, rx) = mpsc::channel();
    device
        .rx_start(vec![RxSink::with_items(
            move |item| {
                let seen = match item {
                    SinkItem::Samples { samples, .. } => Ok(samples.len()),
                    SinkItem::Event(event) => Err(format!("{event:?}")),
                };
                let _ = tx.send(seen);
            },
            |error| panic!("{error}"),
        )])
        .expect("start");
    let started = Instant::now();
    let mut samples = 0;
    while started.elapsed() < LISTEN {
        match rx.recv_timeout(WAIT).expect("the sender keeps sending") {
            Ok(count) => samples += count,
            Err(event) => panic!("the stream was not whole: {event}"),
        }
    }
    device.rx_stop();
    let expected = rate * LISTEN.as_secs_f64();
    println!("{samples} samples in {LISTEN:?}, {expected} expected");
    assert!((samples as f64 - expected).abs() < expected * 0.1);
}
