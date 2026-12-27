#![allow(clippy::expect_used)]
use std::{
    collections::HashMap,
    io::{Read as _, Write as _},
    net::TcpStream,
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

use sdrmm_device::{
    DeviceDriver, DeviceError, RxSink, Sample, SdrDevice, lock,
    net::testing::{DEADLINE, FakeServer, eventually},
};
use sdrmm_device_rtltcp::RtlTcpDriver;
use sdrmm_wire::{Agc, AgcSetting, DeviceSettings, GainKind, GainValue};

type Observed = Arc<Mutex<HashMap<usize, Vec<(u8, u32)>>>>;

const GREETED: usize = 0;
const RECONNECTED: usize = 1;

const REPLAY_IN_AGC: usize = 6;

fn greeting(magic: [u8; 4], tuner: u32, gain_steps: u32) -> [u8; 12] {
    let mut bytes = [0u8; 12];
    bytes[..4].copy_from_slice(&magic);
    bytes[4..8].copy_from_slice(&tuner.to_be_bytes());
    bytes[8..].copy_from_slice(&gain_steps.to_be_bytes());
    bytes
}

fn ramp() -> Vec<u8> {
    (0..=255u8).collect()
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum FirstClient {
    Streams,
    HangsUp,
    GoesQuiet,
}

fn rtl_tcp_session(
    magic: [u8; 4],
    tuner: u32,
    gain_steps: u32,
    first: FirstClient,
    recorder: Observed,
) -> impl Fn(TcpStream, usize) + Send + Sync + 'static {
    move |mut stream: TcpStream, nth| {
        if stream
            .write_all(&greeting(magic, tuner, gain_steps))
            .is_err()
        {
            return;
        }
        let commands = recorder.clone();
        let mut reader = stream.try_clone().expect("clone for reading");
        let (hung_up, gone) = mpsc::channel();
        std::thread::spawn(move || {
            let mut frame = [0u8; 5];
            while reader.read_exact(&mut frame).is_ok() {
                let param = u32::from_be_bytes([frame[1], frame[2], frame[3], frame[4]]);
                lock(&commands)
                    .entry(nth)
                    .or_default()
                    .push((frame[0], param));
            }
            let _ = hung_up.send(());
        });
        let block = ramp();
        let started = std::time::Instant::now();
        while stream.write_all(&block).is_ok() {
            if nth == GREETED && started.elapsed() > Duration::from_millis(100) {
                match first {
                    FirstClient::Streams => {}
                    FirstClient::HangsUp => return,
                    FirstClient::GoesQuiet => {
                        let _ = gone.recv_timeout(DEADLINE);
                        return;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

fn fake_rtl_tcp(
    magic: [u8; 4],
    tuner: u32,
    gain_steps: u32,
    first: FirstClient,
) -> (FakeServer, Observed) {
    let observed: Observed = Arc::new(Mutex::new(HashMap::new()));
    let session = rtl_tcp_session(magic, tuner, gain_steps, first, observed.clone());
    (FakeServer::spawn(session), observed)
}

fn late_rtl_tcp(away: Duration) -> (FakeServer, Observed) {
    let observed: Observed = Arc::new(Mutex::new(HashMap::new()));
    let session = rtl_tcp_session(*b"RTL0", 5, 29, FirstClient::Streams, observed.clone());
    (FakeServer::spawn_after(away, session), observed)
}

fn one_client_rtl_tcp(teardown: Duration, first: FirstClient) -> (FakeServer, Observed) {
    let observed: Observed = Arc::new(Mutex::new(HashMap::new()));
    let session = rtl_tcp_session(*b"RTL0", 5, 29, first, observed.clone());
    (FakeServer::spawn_single_client(teardown, session), observed)
}

fn open(driver: &RtlTcpDriver, endpoint: &str) -> Result<Box<dyn SdrDevice>, DeviceError> {
    let info = driver.resolve(endpoint).expect("an addressable endpoint");
    driver.open(&info)
}

fn blocking_sink() -> (RxSink, mpsc::Receiver<Vec<Sample>>) {
    let (tx, rx) = mpsc::channel();
    (
        RxSink::new(move |samples: &[Sample], _| {
            let _ = tx.send(samples.to_vec());
        }),
        rx,
    )
}

fn commands(observed: &Observed, connection: usize) -> Vec<(u8, u32)> {
    lock(observed).get(&connection).cloned().unwrap_or_default()
}

#[test]
fn opening_reads_the_greeting_and_reports_that_tuners_capabilities() {
    let (server, _) = fake_rtl_tcp(*b"RTL0", 5, 29, FirstClient::Streams);
    let driver = RtlTcpDriver::new();
    let device = open(&driver, &server.endpoint()).expect("opens");

    let caps = device.capabilities();
    assert_eq!(caps.freq_ranges.len(), 2, "HF and the R820T's own range");
    assert_eq!(caps.freq_ranges[1].min, 24e6);
    assert_eq!(caps.gains[0].name, "TUNER");
    assert_eq!(caps.gains[0].range.max, 49.6, "the tuner's own table");
    assert_eq!(caps.gains[0].values.len(), 29, "the slider snaps to it");
    assert!(caps.sample_rates.contains(&2_048_000.0));
    assert!(caps.bias_tee);
    assert_eq!(caps.agc, Agc::Switch);

    assert_eq!(server.connections(), GREETED + 1);
    let settings = device.settings();
    assert_eq!(settings.center_hz, Some(100_000_000.0));
    assert_eq!(settings.sample_rate, Some(2_048_000.0));
    assert_eq!(settings.bias_tee, Some(false));
    assert_eq!(settings.agc, Some(AgcSetting::switched(true)));
}

#[test]
fn a_tuner_this_backend_has_no_table_for_still_opens() {
    let (server, _) = fake_rtl_tcp(*b"RTL0", 0, 0, FirstClient::Streams);
    let driver = RtlTcpDriver::new();
    let device = open(&driver, &server.endpoint()).expect("opens");
    assert!(
        device.capabilities().freq_ranges.is_empty(),
        "an unknown tuner is filtered on nothing rather than on a guess"
    );
}

#[test]
fn a_port_that_is_not_an_rtl_tcp_server_is_refused_by_name() {
    let (server, _) = fake_rtl_tcp(*b"HTTP", 5, 29, FirstClient::Streams);
    let driver = RtlTcpDriver::new();
    let Err(error) = open(&driver, &server.endpoint()) else {
        panic!("a server that is not rtl_tcp must be refused");
    };
    assert!(error.to_string().contains("RTL0"), "{error}");
}

#[test]
fn nothing_listening_is_an_error_naming_the_endpoint() {
    let driver = RtlTcpDriver::new();
    let Err(error) = open(&driver, "127.0.0.1:1") else {
        panic!("nothing is listening on port 1");
    };
    assert!(error.to_string().contains("127.0.0.1:1"), "{error}");
}

#[test]
fn capturing_replays_every_setting_before_the_first_sample_and_streams() {
    let (server, observed) = fake_rtl_tcp(*b"RTL0", 5, 29, FirstClient::Streams);
    let driver = RtlTcpDriver::new();
    let mut device = open(&driver, &server.endpoint()).expect("opens");
    device
        .apply(&DeviceSettings {
            center_hz: Some(433_920_000.0),
            sample_rate: Some(2_400_000.0),
            gains: vec![GainValue::new(GainKind::Tuner, 25.4)],
            bias_tee: Some(true),
            ..DeviceSettings::default()
        })
        .expect("accepted while not streaming");
    assert_eq!(device.settings().bias_tee, Some(true));
    assert_eq!(device.settings().agc, Some(AgcSetting::switched(false)));

    let (sink, blocks) = blocking_sink();
    device.rx_start(vec![sink]).expect("streams");

    let block = blocks.recv_timeout(DEADLINE).expect("samples arrive");
    assert!(!block.is_empty());

    eventually("the replay", || {
        (commands(&observed, GREETED).len() > REPLAY_IN_AGC).then_some(())
    });
    assert_eq!(
        commands(&observed, GREETED),
        vec![
            (0x02, 2_400_000),
            (0x01, 433_920_000),
            (0x05, 0),
            (0x03, 1),
            (0x04, 254),
            (0x08, 0),
            (0x0e, 1),
        ]
    );

    device.rx_stop();
}

#[test]
fn a_retune_while_streaming_reaches_the_server() {
    let (server, observed) = fake_rtl_tcp(*b"RTL0", 5, 29, FirstClient::Streams);
    let driver = RtlTcpDriver::new();
    let mut device = open(&driver, &server.endpoint()).expect("opens");
    let (sink, blocks) = blocking_sink();
    device.rx_start(vec![sink]).expect("streams");
    blocks.recv_timeout(DEADLINE).expect("samples arrive");
    eventually("the replay", || {
        (commands(&observed, GREETED).len() >= REPLAY_IN_AGC).then_some(())
    });

    device
        .apply(&DeviceSettings {
            center_hz: Some(144_800_000.0),
            ..DeviceSettings::default()
        })
        .expect("retunes");
    eventually("the retune", || {
        (commands(&observed, GREETED).contains(&(0x01, 144_800_000))).then_some(())
    });
    assert_eq!(device.settings().center_hz, Some(144_800_000.0));
    device.rx_stop();
}

#[test]
fn the_bytes_on_the_wire_arrive_as_rtl_sdr_samples() {
    let (server, _) = fake_rtl_tcp(*b"RTL0", 5, 29, FirstClient::Streams);
    let driver = RtlTcpDriver::new();
    let mut device = open(&driver, &server.endpoint()).expect("opens");
    let (sink, blocks) = blocking_sink();
    device.rx_start(vec![sink]).expect("streams");

    let block = blocks.recv_timeout(DEADLINE).expect("samples arrive");
    let expected = |code: u8| sdrmm_device::rtl2832::CODING.level(code);
    assert!((block[0].re - expected(0)).abs() < 1e-6, "{:?}", block[0]);
    assert!((block[0].im - expected(1)).abs() < 1e-6, "{:?}", block[0]);
    assert!((block[1].re - expected(2)).abs() < 1e-6, "{:?}", block[1]);
    device.rx_stop();
}

#[test]
fn a_dropped_connection_reconnects_and_replays_the_tuning() {
    let (server, observed) = fake_rtl_tcp(*b"RTL0", 5, 29, FirstClient::HangsUp);
    let driver = RtlTcpDriver::new();
    let mut device = open(&driver, &server.endpoint()).expect("opens");
    device
        .apply(&DeviceSettings {
            center_hz: Some(433_920_000.0),
            ..DeviceSettings::default()
        })
        .expect("accepted");

    let (sink, blocks) = blocking_sink();
    device.rx_start(vec![sink]).expect("streams");
    blocks
        .recv_timeout(DEADLINE)
        .expect("samples before the drop");

    eventually("a reconnect", || {
        (server.connections() > RECONNECTED).then_some(())
    });
    eventually("the replay", || {
        (commands(&observed, RECONNECTED).len() >= REPLAY_IN_AGC).then_some(())
    });
    assert!(commands(&observed, RECONNECTED).contains(&(0x01, 433_920_000)));
    assert_eq!(
        commands(&observed, RECONNECTED).len(),
        REPLAY_IN_AGC,
        "a fresh connection is a dongle at its defaults: every setting goes again"
    );

    let deadline = std::time::Instant::now() + DEADLINE;
    while blocks.recv_timeout(Duration::from_millis(100)).is_err() {
        assert!(
            std::time::Instant::now() < deadline,
            "the stream never resumed"
        );
    }
    device.rx_stop();
}

#[test]
fn stopping_closes_the_connection_and_the_device_can_stream_again() {
    let (server, _) = fake_rtl_tcp(*b"RTL0", 5, 29, FirstClient::Streams);
    let driver = RtlTcpDriver::new();
    let mut device = open(&driver, &server.endpoint()).expect("opens");
    let (sink, blocks) = blocking_sink();
    device.rx_start(vec![sink]).expect("streams");
    blocks.recv_timeout(DEADLINE).expect("samples arrive");
    device.rx_stop();
    device.rx_stop();

    let (sink, blocks) = blocking_sink();
    device.rx_start(vec![sink]).expect("streams again");
    blocks.recv_timeout(DEADLINE).expect("samples arrive again");
    device.rx_stop();
    assert_eq!(
        server.connections(),
        2,
        "one to open and stream, one to resume"
    );
}

#[test]
fn a_server_that_serves_one_client_streams_on_the_connection_it_greeted() {
    let (server, observed) = one_client_rtl_tcp(Duration::from_millis(0), FirstClient::Streams);
    let driver = RtlTcpDriver::new();
    let mut device = open(&driver, &server.endpoint()).expect("opens");
    let (sink, blocks) = blocking_sink();
    device.rx_start(vec![sink]).expect("streams");
    blocks.recv_timeout(DEADLINE).expect("samples arrive");

    assert_eq!(
        server.connections(),
        1,
        "a second connection would queue behind the client it already has"
    );
    eventually("the replay", || {
        (commands(&observed, GREETED).len() >= REPLAY_IN_AGC).then_some(())
    });
    device.rx_stop();
}

#[test]
fn opening_waits_out_a_server_whose_port_is_not_answering_yet() {
    let (server, _) = late_rtl_tcp(Duration::from_secs(7));
    let driver = RtlTcpDriver::new();
    let mut device = open(&driver, &server.endpoint()).expect("opens once the server is back");
    let (sink, blocks) = blocking_sink();
    device.rx_start(vec![sink]).expect("streams");
    blocks.recv_timeout(DEADLINE).expect("samples arrive");
    device.rx_stop();
    assert_eq!(server.connections(), 1);
}

#[test]
fn streaming_again_waits_out_a_server_still_letting_go_of_its_last_client() {
    let teardown = Duration::from_secs(6);
    let (server, _) = one_client_rtl_tcp(teardown, FirstClient::Streams);
    let driver = RtlTcpDriver::new();
    let mut device = open(&driver, &server.endpoint()).expect("opens");
    let (sink, blocks) = blocking_sink();
    device.rx_start(vec![sink]).expect("streams");
    blocks.recv_timeout(DEADLINE).expect("samples arrive");
    device.rx_stop();

    let (sink, blocks) = blocking_sink();
    device
        .rx_start(vec![sink])
        .expect("streams again once the server is free");
    blocks
        .recv_timeout(DEADLINE)
        .expect("samples arrive on the second client");
    device.rx_stop();
    assert_eq!(server.connections(), 2);
}

#[test]
fn a_server_that_went_quiet_is_let_go_of_before_the_next_dial() {
    let (server, observed) = one_client_rtl_tcp(Duration::from_millis(0), FirstClient::GoesQuiet);
    let driver = RtlTcpDriver::new();
    let mut device = open(&driver, &server.endpoint()).expect("opens");
    let (sink, blocks) = blocking_sink();
    device.rx_start(vec![sink]).expect("streams");
    blocks
        .recv_timeout(DEADLINE)
        .expect("samples before the server goes quiet");

    eventually("a reconnect", || {
        (server.connections() > RECONNECTED).then_some(())
    });
    eventually("the replay", || {
        (commands(&observed, RECONNECTED).len() >= REPLAY_IN_AGC).then_some(())
    });
    let deadline = std::time::Instant::now() + DEADLINE;
    while blocks.recv_timeout(Duration::from_millis(100)).is_err() {
        assert!(
            std::time::Instant::now() < deadline,
            "the stream never resumed"
        );
    }
    device.rx_stop();
}

#[test]
fn stopping_does_not_wait_out_a_server_that_accepts_and_says_nothing() {
    let session = rtl_tcp_session(*b"RTL0", 5, 29, FirstClient::HangsUp, Observed::default());
    let (release, held) = mpsc::channel::<()>();
    let held = Mutex::new(held);
    let server = FakeServer::spawn(move |stream, nth| {
        if nth == GREETED {
            session(stream, nth);
        } else {
            let _ = lock(&held).recv();
        }
    });
    let driver = RtlTcpDriver::new();
    let mut device = open(&driver, &server.endpoint()).expect("opens");
    let (sink, blocks) = blocking_sink();
    device.rx_start(vec![sink]).expect("streams");
    blocks.recv_timeout(DEADLINE).expect("samples arrive");
    eventually("the redial", || {
        (server.connections() > RECONNECTED).then_some(())
    });

    let asked = std::time::Instant::now();
    device.rx_stop();
    assert!(
        asked.elapsed() < Duration::from_secs(2),
        "the stop waited for the greeting: {:?}",
        asked.elapsed()
    );
    drop(release);
}
