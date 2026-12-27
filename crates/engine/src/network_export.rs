use std::{
    io::Write,
    net::{SocketAddr, TcpStream, ToSocketAddrs, UdpSocket},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU8, AtomicU64, Ordering},
    },
    time::Duration,
};

use num_complex::Complex;
use rtrb::{Consumer, Producer, RingBuffer};
use sdrmm_device::{Latency, Stop};
use sdrmm_wire::{NetworkExportSettings, NetworkSampleFormat, NetworkTransport};

use crate::{
    EngineError,
    armed::{Armed, Writer},
    relay::{Follow, Refeed, Relay, lasting_relay},
};

mod rtl_tcp;

const NETWORK_RING_CAPACITY: usize = 1 << 20;
const UDP_PAYLOAD_BYTES: usize = 1_400;
const NETWORK_IO_TIMEOUT: Duration = Duration::from_secs(3);
const IDLE_SLEEP: Duration = Duration::from_millis(1);

#[repr(u8)]
enum FeedFault {
    Overflow = 1,
    WriterStopped = 2,
    Lost = 3,
}

#[derive(Debug)]
pub(crate) struct NetworkExportShared {
    bytes_per_sample: u64,
    bytes: AtomicU64,
    packets: AtomicU64,
    clients: std::sync::atomic::AtomicU32,
    error: OnceLock<String>,
    feed_fault: AtomicU8,
}

impl NetworkExportShared {
    fn new(format: NetworkSampleFormat) -> Self {
        Self {
            bytes_per_sample: format.bytes_per_sample() as u64,
            bytes: AtomicU64::new(0),
            packets: AtomicU64::new(0),
            clients: std::sync::atomic::AtomicU32::new(0),
            error: OnceLock::new(),
            feed_fault: AtomicU8::new(0),
        }
    }

    pub(crate) fn samples(&self) -> u64 {
        self.bytes() / self.bytes_per_sample
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }

    pub(crate) fn packets(&self) -> u64 {
        self.packets.load(Ordering::Relaxed)
    }

    pub(crate) fn clients(&self) -> u32 {
        self.clients.load(Ordering::Relaxed)
    }

    pub(crate) fn error(&self) -> Option<String> {
        self.error
            .get()
            .cloned()
            .or_else(|| match self.feed_fault.load(Ordering::Acquire) {
                code if code == FeedFault::Overflow as u8 => {
                    Some("network export queue overflow: destination too slow".to_owned())
                }
                code if code == FeedFault::WriterStopped as u8 => {
                    Some("network export writer stopped".to_owned())
                }
                _ => None,
            })
    }

    pub(crate) fn fail(&self, message: String) {
        let _ = self.error.set(message);
    }

    /// As [`Self::fail`], for a stream that ends here: the tap that feeds it stops too.
    pub(crate) fn lose(&self, message: String) {
        self.fail(message);
        self.feed_fault
            .store(FeedFault::Lost as u8, Ordering::Release);
    }

    /// A faulted feed takes no samples from any later tap, so the writer stops waiting for one.
    fn feed_faulted(&self) -> bool {
        self.feed_fault.load(Ordering::Acquire) != 0
    }
}

pub(crate) struct NetworkExportTap {
    samples: Producer<Complex<f32>>,
    shared: Arc<NetworkExportShared>,
}

impl NetworkExportTap {
    pub(crate) fn feeds(&self, shared: &Arc<NetworkExportShared>) -> bool {
        Arc::ptr_eq(&self.shared, shared)
    }

    #[must_use]
    pub(crate) fn push(&mut self, samples: &[Complex<f32>]) -> bool {
        if self.shared.feed_fault.load(Ordering::Acquire) != 0 {
            return false;
        }
        if self.samples.is_abandoned() {
            self.shared
                .feed_fault
                .store(FeedFault::WriterStopped as u8, Ordering::Release);
            return false;
        }
        if samples.is_empty() {
            return true;
        }
        if let Ok(()) = self.samples.push_entire_slice(samples) {
            true
        } else {
            self.shared
                .feed_fault
                .store(FeedFault::Overflow as u8, Ordering::Release);
            false
        }
    }
}

type Feed = Consumer<Complex<f32>>;

/// Hands the writer a new feed when the runtime behind the export restarts. The writer waits for
/// one for as long as this lives.
pub(crate) struct NetworkRefeed {
    feeds: Refeed<Feed>,
    shared: Arc<NetworkExportShared>,
    /// The feed queued for a radio that is gone. The writer waits on it for as long as it is
    /// kept here.
    parked: Option<NetworkExportTap>,
}

impl NetworkRefeed {
    /// The writer drains the current feed, then moves on to this one.
    pub(crate) fn tap(&self) -> Result<NetworkExportTap, EngineError> {
        let (samples, feed) = RingBuffer::new(NETWORK_RING_CAPACITY);
        self.feeds
            .queue(feed)
            .map_err(|_| EngineError::NetworkExport("the export writer stopped".to_owned()))?;
        Ok(NetworkExportTap {
            samples,
            shared: self.shared.clone(),
        })
    }

    pub(crate) fn park(&mut self, tap: Option<NetworkExportTap>) {
        self.parked = tap;
    }

    pub(crate) fn unpark(&mut self) -> Option<NetworkExportTap> {
        self.parked.take()
    }
}

/// The first tap goes with the refeed, so rolling back lets go of both before the writer is
/// joined.
pub(crate) struct Started {
    pub(crate) armed: Armed<(NetworkExportTap, NetworkRefeed)>,
    pub(crate) shared: Arc<NetworkExportShared>,
}

enum Connection {
    Udp(UdpSocket),
    Tcp(TcpStream),
    RtlTcp(rtl_tcp::Server),
}

pub(crate) fn start(settings: &NetworkExportSettings) -> Result<Started, EngineError> {
    let connection = connect(settings)?;
    let (producer, consumer) = RingBuffer::new(NETWORK_RING_CAPACITY);
    let shared = Arc::new(NetworkExportShared::new(settings.format));
    let tap = NetworkExportTap {
        samples: producer,
        shared: shared.clone(),
    };
    let (samples, feeds) = lasting_relay(consumer);
    let (worker_shared, failed) = (shared.clone(), shared.clone());
    let format = settings.format;
    let writer = Writer::spawn(
        "sdrmm-network-export",
        Latency::Ordinary,
        move |fault| {
            failed.fail(fault);
            failed.clients.store(0, Ordering::Relaxed);
        },
        move |stop| {
            write_loop(connection, format, samples, &worker_shared, &stop);
            worker_shared.clients.store(0, Ordering::Relaxed);
        },
    )
    .map_err(|error| EngineError::NetworkExport(format!("spawn writer thread: {error}")))?;
    let refeed = NetworkRefeed {
        feeds,
        shared: shared.clone(),
        parked: None,
    };
    Ok(Started {
        armed: Armed::new((tap, refeed), writer),
        shared,
    })
}

fn connect(settings: &NetworkExportSettings) -> Result<Connection, EngineError> {
    let target = settings
        .address
        .to_socket_addrs()
        .map_err(|error| {
            EngineError::NetworkExport(format!("resolve {}: {error}", settings.address))
        })?
        .next()
        .ok_or_else(|| {
            EngineError::NetworkExport(format!(
                "resolve {}: no destination address",
                settings.address
            ))
        })?;
    if target.port() == 0 {
        return Err(EngineError::NetworkExport(
            "destination port must be non-zero".to_owned(),
        ));
    }
    match settings.transport {
        NetworkTransport::RtlTcp => {
            if !settings.valid_format() {
                return Err(EngineError::NetworkExport(
                    "rtl_tcp requires CU8 samples".to_owned(),
                ));
            }
            rtl_tcp::Server::bind(target)
                .map(Connection::RtlTcp)
                .map_err(|error| {
                    EngineError::NetworkExport(format!("listen on {}: {error}", settings.address))
                })
        }
        NetworkTransport::Udp => {
            let bind = if target.is_ipv4() {
                SocketAddr::from(([0, 0, 0, 0], 0))
            } else {
                SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 0], 0))
            };
            let socket = UdpSocket::bind(bind)
                .and_then(|socket| {
                    socket.connect(target)?;
                    socket.set_write_timeout(Some(NETWORK_IO_TIMEOUT))?;
                    Ok(socket)
                })
                .map_err(|error| {
                    EngineError::NetworkExport(format!(
                        "open UDP destination {}: {error}",
                        settings.address
                    ))
                })?;
            Ok(Connection::Udp(socket))
        }
        NetworkTransport::Tcp => TcpStream::connect_timeout(&target, NETWORK_IO_TIMEOUT)
            .and_then(|stream| {
                stream.set_write_timeout(Some(NETWORK_IO_TIMEOUT))?;
                Ok(stream)
            })
            .map(Connection::Tcp)
            .map_err(|error| {
                EngineError::NetworkExport(format!(
                    "connect TCP destination {}: {error}",
                    settings.address
                ))
            }),
    }
}

fn write_loop(
    mut connection: Connection,
    format: NetworkSampleFormat,
    mut samples: Relay<Feed>,
    shared: &NetworkExportShared,
    stop: &Stop,
) {
    let mut encoded = Vec::new();
    loop {
        if let Connection::RtlTcp(server) = &mut connection
            && let Err(error) = server.poll(shared)
        {
            shared.fail(format!("rtl_tcp server failed: {error}"));
            return;
        }
        let available = samples.feed().slots();
        if available == 0 {
            match samples.follow() {
                Follow::Moved => {}
                Follow::Reading if stop.sleep(IDLE_SLEEP) => {}
                Follow::Waiting if !shared.feed_faulted() && stop.sleep(IDLE_SLEEP) => {}
                Follow::Reading | Follow::Waiting | Follow::Ended => return,
            }
            continue;
        }
        let Ok(chunk) = samples.feed_mut().read_chunk(available) else {
            continue;
        };
        let (first, second) = chunk.as_slices();
        for slice in [first, second] {
            if slice.is_empty() {
                continue;
            }
            encode(format, slice, &mut encoded);
            let result = match &mut connection {
                Connection::Udp(socket) => write_udp(socket, &encoded, format, shared),
                Connection::Tcp(stream) => write_tcp(stream, &encoded, shared),
                Connection::RtlTcp(server) => server.broadcast(&encoded, shared),
            };
            if let Err(error) = result {
                shared.fail(format!("network export write failed: {error}"));
                return;
            }
        }
        chunk.commit_all();
    }
}

fn write_udp(
    socket: &UdpSocket,
    encoded: &[u8],
    format: NetworkSampleFormat,
    shared: &NetworkExportShared,
) -> std::io::Result<()> {
    let bytes_per_sample = format.bytes_per_sample();
    let payload = UDP_PAYLOAD_BYTES - UDP_PAYLOAD_BYTES % bytes_per_sample;
    for chunk in encoded.chunks(payload) {
        let sent = socket.send(chunk)?;
        if sent != chunk.len() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                format!("UDP sent {sent} of {} bytes", chunk.len()),
            ));
        }
        shared.bytes.fetch_add(sent as u64, Ordering::Relaxed);
        shared.packets.fetch_add(1, Ordering::Relaxed);
    }
    Ok(())
}

fn write_tcp(
    stream: &mut TcpStream,
    encoded: &[u8],
    shared: &NetworkExportShared,
) -> std::io::Result<()> {
    let mut written = 0;
    while written < encoded.len() {
        match stream.write(&encoded[written..]) {
            Ok(0) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    format!("TCP accepted {written} of {} bytes", encoded.len()),
                ));
            }
            Ok(sent) => {
                written += sent;
                shared.bytes.fetch_add(sent as u64, Ordering::Relaxed);
                shared.packets.fetch_add(1, Ordering::Relaxed);
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn encode(format: NetworkSampleFormat, samples: &[Complex<f32>], output: &mut Vec<u8>) {
    output.clear();
    output.reserve(samples.len() * format.bytes_per_sample());
    match format {
        NetworkSampleFormat::Cf32Le => {
            for sample in samples {
                output.extend_from_slice(&sample.re.to_le_bytes());
                output.extend_from_slice(&sample.im.to_le_bytes());
            }
        }
        NetworkSampleFormat::Ci16Le => {
            for sample in samples {
                for component in [sample.re, sample.im] {
                    let value = (component.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
                    output.extend_from_slice(&value.to_le_bytes());
                }
            }
        }
        NetworkSampleFormat::Cu8 => {
            for sample in samples {
                for component in [sample.re, sample.im] {
                    output.push((component.clamp(-1.0, 1.0) * 127.5 + 127.5).round() as u8);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VECTOR: [Complex<f32>; 3] = [
        Complex::new(-1.0, 1.0),
        Complex::new(0.0, -0.5),
        Complex::new(1.5, -2.0),
    ];

    #[test]
    fn a_slow_destination_fails_without_allocating_or_resuming_after_a_gap() {
        let (samples, mut reader) = RingBuffer::new(4);
        let shared = Arc::new(NetworkExportShared::new(NetworkSampleFormat::Cf32Le));
        let mut tap = NetworkExportTap {
            samples,
            shared: shared.clone(),
        };
        assert!(tap.push(&VECTOR));
        sdrmm_test_support::assert_no_alloc("network overflow", || {
            assert!(!tap.push(&VECTOR));
        });
        assert_eq!(reader.slots(), VECTOR.len());
        reader
            .read_chunk(VECTOR.len())
            .expect("prefix")
            .commit_all();
        assert!(!tap.push(&VECTOR));
        assert_eq!(reader.slots(), 0);
        assert!(shared.error().expect("error").contains("overflow"));
    }

    #[test]
    fn a_stopped_writer_rejects_samples_without_allocating() {
        let (samples, reader) = RingBuffer::new(4);
        let shared = Arc::new(NetworkExportShared::new(NetworkSampleFormat::Cf32Le));
        let mut tap = NetworkExportTap {
            samples,
            shared: shared.clone(),
        };
        drop(reader);
        sdrmm_test_support::assert_no_alloc("network stopped", || {
            assert!(!tap.push(&VECTOR));
        });
        assert!(shared.error().expect("error").contains("stopped"));
    }

    #[test]
    fn cf32_le_is_interleaved_ieee754() {
        let mut bytes = Vec::new();
        encode(NetworkSampleFormat::Cf32Le, &VECTOR, &mut bytes);
        let expected: Vec<u8> = VECTOR
            .iter()
            .flat_map(|sample| [sample.re.to_le_bytes(), sample.im.to_le_bytes()].concat())
            .collect();
        assert_eq!(bytes, expected);
    }

    #[test]
    fn ci16_le_clamps_and_interleaves() {
        let mut bytes = Vec::new();
        encode(NetworkSampleFormat::Ci16Le, &VECTOR, &mut bytes);
        let expected: Vec<u8> = [-32_767i16, 32_767, 0, -16_384, 32_767, -32_767]
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .collect();
        assert_eq!(bytes, expected);
    }

    #[test]
    fn cu8_clamps_and_centers_between_127_and_128() {
        let mut bytes = Vec::new();
        encode(NetworkSampleFormat::Cu8, &VECTOR, &mut bytes);
        assert_eq!(bytes, [0, 255, 128, 64, 255, 0]);
    }

    #[test]
    fn an_export_waits_out_a_lost_feed_and_sends_on_the_next() {
        let receiver = UdpSocket::bind("127.0.0.1:0").expect("receiver");
        receiver
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("timeout");
        let settings = NetworkExportSettings {
            address: receiver.local_addr().expect("address").to_string(),
            transport: NetworkTransport::Udp,
            format: NetworkSampleFormat::Cf32Le,
        };
        let Started { armed, shared } = start(&settings).expect("export");
        let ((mut tap, refeed), mut writer) = armed.commit();
        assert!(tap.push(&VECTOR[..1]));
        drop(tap);
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            !writer.is_finished(),
            "the writer took a lost feed for its end"
        );
        let mut refed = refeed.tap().expect("refeed");
        assert!(refed.push(&VECTOR[1..]));
        let mut received = Vec::new();
        let mut packet = [0u8; UDP_PAYLOAD_BYTES];
        while received.len() < VECTOR.len() * 8 {
            let len = receiver.recv(&mut packet).expect("a packet");
            received.extend_from_slice(&packet[..len]);
        }
        let mut expected = Vec::new();
        encode(NetworkSampleFormat::Cf32Le, &VECTOR, &mut expected);
        assert_eq!(received, expected);
        drop(refed);
        drop(refeed);
        assert!(writer.finish(), "the writer ends with its last feed");
        assert_eq!(shared.error(), None);
    }

    #[test]
    fn a_faulted_feed_ends_its_writer_instead_of_waiting() {
        let receiver = UdpSocket::bind("127.0.0.1:0").expect("receiver");
        let settings = NetworkExportSettings {
            address: receiver.local_addr().expect("address").to_string(),
            transport: NetworkTransport::Udp,
            format: NetworkSampleFormat::Cf32Le,
        };
        let Started { armed, shared } = start(&settings).expect("export");
        let ((tap, refeed), mut writer) = armed.commit();
        drop(tap);
        shared
            .feed_fault
            .store(FeedFault::Overflow as u8, Ordering::Release);
        assert!(writer.finish());
        assert!(
            refeed.tap().is_err(),
            "a feed queued for a writer that ended"
        );
    }

    #[test]
    fn an_export_rolled_back_unfed_ends_its_writer() {
        let receiver = UdpSocket::bind("127.0.0.1:0").expect("receiver");
        let settings = NetworkExportSettings {
            address: receiver.local_addr().expect("address").to_string(),
            transport: NetworkTransport::Udp,
            format: NetworkSampleFormat::Cf32Le,
        };
        let Started { armed, shared } = start(&settings).expect("export");
        drop(armed);
        assert_eq!(Arc::strong_count(&shared), 1, "the writer still runs");
    }

    #[test]
    fn zero_destination_port_is_rejected_before_start() {
        let settings = NetworkExportSettings {
            address: "127.0.0.1:0".to_owned(),
            ..NetworkExportSettings::default()
        };
        let Err(error) = connect(&settings) else {
            panic!("port zero must be rejected");
        };
        assert!(error.to_string().contains("non-zero"));
    }
}
