use std::{
    cell::RefCell,
    io::ErrorKind,
    net::{SocketAddr, UdpSocket},
    ops::{Deref, Range},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use sdrmm_device::{
    BlockGap, CaptureStream, DeviceError, Next, Sample, SampleConverter, StopHandle, StreamFailure,
    lock,
    net::{Connection, Read, SocketStop, udp_listener},
};

use crate::{
    pacer::Pacer,
    proto::{HEADER_LEN, Header, MAX_PACKET},
    source::{Bare, Source, Transport},
};

const READ_BYTES: usize = 256 << 10;
const DATAGRAM_BYTES: usize = 65_536;
const BYTES_PER_SAMPLE: usize = 2 * size_of::<f32>();
const SPARE_FRAMES: usize = 8;
const LEARN_SLICE: Duration = Duration::from_millis(100);

/// Over UDP another sender is taken once the one listened to was silent this long.
const SENDER_HOLD: Duration = Duration::from_secs(2);
/// How far behind a datagram may be and still count as late or repeated.
const LATE_WINDOW: u32 = 1_024;
/// A jump in the sequence longer than this is a sender starting over, not that many packets lost.
const RESTART_JUMP: u32 = 100_000;

/// What a stream with a header says about itself. The sender has the tuner, so these are read,
/// never set.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Tuning {
    pub rate: u32,
    pub center: u64,
    pub bandwidth: u32,
}

impl Tuning {
    const fn of(header: &Header) -> Self {
        Self {
            rate: header.rate,
            center: header.center,
            bandwidth: header.bandwidth,
        }
    }

    const fn moved(&self, to: &Self) -> bool {
        self.rate != to.rate || self.center != to.center
    }
}

/// How the samples are told apart from what surrounds them. `Packets(None)` learns the tuning
/// from the first packet; `Packets(Some(_))` hands nothing on once the sender has left it, and
/// says so, since those samples belong to another centre or rate.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Framing {
    Packets(Option<Tuning>),
    Bare(Bare),
}

/// The digital gain, as the factor the capture thread reads without a lock.
#[derive(Debug)]
pub struct Gain(AtomicU32);

impl Default for Gain {
    fn default() -> Self {
        Self(AtomicU32::new(1f32.to_bits()))
    }
}

impl Gain {
    pub fn set_db(&self, db: f64) {
        let factor = 10f64.powf(db / 20.0) as f32;
        self.0.store(factor.to_bits(), Ordering::Release);
    }

    #[must_use]
    pub fn factor(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Acquire))
    }
}

enum Carrier {
    Tcp(Box<Connection>),
    Udp(UdpSocket),
}

#[derive(Clone, Debug)]
pub struct Stop {
    stopped: Arc<AtomicBool>,
    socket: Option<SocketStop>,
}

impl StopHandle for Stop {
    fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        if let Some(socket) = &self.socket {
            socket.stop();
        }
    }
}

type Spares = Arc<Mutex<Vec<Vec<f32>>>>;

/// One block of interleaved floats in a buffer that goes back to its stream when dropped.
pub struct Frame {
    samples: Vec<f32>,
    lost: u64,
    spares: Spares,
}

impl Deref for Frame {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        let floats = self.samples.as_slice();
        unsafe { std::slice::from_raw_parts(floats.as_ptr().cast::<u8>(), size_of_val(floats)) }
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        let mut spares = lock(&self.spares);
        if spares.len() < SPARE_FRAMES {
            spares.push(std::mem::take(&mut self.samples));
        }
    }
}

enum Step {
    Frame(Frame),
    More,
    Idle,
    Ended,
}

/// Where a packet's sequence number puts it.
#[derive(Debug, Eq, PartialEq)]
enum Order {
    Late,
    Fresh { missed: u32 },
}

fn order(expected: Option<u32>, sequence: u32, datagrams: bool) -> Order {
    let Some(expected) = expected else {
        return Order::Fresh { missed: 0 };
    };
    let ahead = sequence.wrapping_sub(expected);
    if ahead <= RESTART_JUMP {
        return Order::Fresh { missed: ahead };
    }
    if datagrams && expected.wrapping_sub(sequence) <= LATE_WINDOW {
        Order::Late
    } else {
        Order::Fresh { missed: 0 }
    }
}

struct State {
    bytes: Vec<u8>,
    start: usize,
    end: usize,
    to_skip: usize,
    tuning: Option<Tuning>,
    expected: Option<u32>,
    sender: Option<(SocketAddr, Instant)>,
    pacer: Pacer,
    held: Option<(Frame, Instant)>,
    failure: Option<StreamFailure>,
}

impl State {
    fn fail(&mut self, reason: String, gone: bool) -> Step {
        self.failure = Some(StreamFailure { reason, gone });
        Step::Ended
    }

    fn make_room(&mut self) {
        if self.start == self.end {
            self.start = 0;
            self.end = 0;
        } else if self.bytes.len() - self.end < READ_BYTES {
            self.bytes.copy_within(self.start..self.end, 0);
            self.end -= self.start;
            self.start = 0;
        }
    }

    /// Whether `from` is the sender listened to, taking it when the last one fell silent.
    fn hears(&mut self, from: SocketAddr) -> bool {
        match self.sender {
            Some((held, last)) if held != from && last.elapsed() < SENDER_HOLD => false,
            Some((held, _)) if held == from => {
                self.sender = Some((from, Instant::now()));
                true
            }
            _ => {
                self.sender = Some((from, Instant::now()));
                self.expected = None;
                true
            }
        }
    }
}

pub struct IqStream {
    carrier: Carrier,
    framing: Framing,
    stop: Stop,
    spares: Spares,
    moved: Arc<AtomicBool>,
    state: RefCell<State>,
}

impl IqStream {
    pub fn open(source: &Source, framing: Framing) -> Result<Self, DeviceError> {
        let (carrier, socket, room) = match source.transport {
            Transport::Tcp => {
                let connection = Connection::dial(&source.endpoint)?;
                let stop = connection.stop_handle();
                (
                    Carrier::Tcp(Box::new(connection)),
                    Some(stop),
                    READ_BYTES + MAX_PACKET,
                )
            }
            Transport::Udp => (
                Carrier::Udp(udp_listener(source.listen_at()?)?),
                None,
                DATAGRAM_BYTES,
            ),
        };
        let (tuning, to_skip) = match framing {
            Framing::Packets(tuning) => (tuning, 0),
            Framing::Bare(bare) => (None, usize::from(bare.skip)),
        };
        Ok(Self {
            carrier,
            framing,
            stop: Stop {
                stopped: Arc::new(AtomicBool::new(false)),
                socket,
            },
            spares: Spares::default(),
            moved: Arc::default(),
            state: RefCell::new(State {
                bytes: vec![0; room],
                start: 0,
                end: 0,
                to_skip,
                tuning,
                expected: None,
                sender: None,
                pacer: Pacer::default(),
                held: None,
                failure: None,
            }),
        })
    }

    /// Raises `moved` when the sender leaves the tuning the stream was opened at.
    #[must_use]
    pub fn reporting(mut self, moved: Arc<AtomicBool>) -> Self {
        self.moved = moved;
        self
    }

    /// What the stream says it is, once a packet has said so.
    #[must_use]
    pub fn tuning(&self) -> Option<Tuning> {
        self.state.borrow().tuning
    }

    fn frame(&self, lost: u64, fill: impl FnOnce(&mut Vec<f32>)) -> Step {
        let mut samples = lock(&self.spares).pop().unwrap_or_default();
        samples.clear();
        fill(&mut samples);
        Step::Frame(Frame {
            samples,
            lost,
            spares: self.spares.clone(),
        })
    }

    fn rate(&self, state: &State) -> u32 {
        match self.framing {
            Framing::Packets(_) => state.tuning.map_or(0, |tuning| tuning.rate),
            Framing::Bare(bare) => bare.rate,
        }
    }

    /// Hands `frame` on now, or holds it until the pacer lets it go.
    fn paced(&self, state: &mut State, frame: Frame) -> Option<Frame> {
        let pairs = frame.samples.len() as f64 / 2.0;
        let span = Duration::from_secs_f64(pairs / f64::from(self.rate(state).max(1)));
        let now = Instant::now();
        let wait = state.pacer.admit(now, span);
        if wait.is_zero() {
            return Some(frame);
        }
        state.held = Some((frame, now + wait));
        None
    }

    fn packet(&self, state: &mut State, header: &Header, body: Range<usize>) -> Step {
        let said = Tuning::of(header);
        match state.tuning {
            Some(held) if held.moved(&said) => {
                self.moved.store(true, Ordering::Release);
                return Step::More;
            }
            Some(_) => {}
            None => state.tuning = Some(said),
        }
        let datagrams = matches!(self.carrier, Carrier::Udp(_));
        let Order::Fresh { missed } = order(state.expected, header.sequence, datagrams) else {
            return Step::More;
        };
        state.expected = Some(header.sequence.wrapping_add(1));
        let lost = u64::from(missed) * header.pairs() as u64;
        self.frame(lost, |out| header.decode(&state.bytes[body], out))
    }

    fn buffered(&self, state: &mut State) -> Option<Step> {
        match self.framing {
            Framing::Packets(_) => {
                let held = &state.bytes[state.start..state.end];
                let head = held.first_chunk::<HEADER_LEN>()?;
                let Some(header) = Header::parse(head) else {
                    return Some(
                        state.fail(
                            "what arrives is not an IQ stream with a header; name its samples in \
                         the address"
                                .to_string(),
                            false,
                        ),
                    );
                };
                if held.len() < header.size {
                    return None;
                }
                let body = state.start + HEADER_LEN..state.start + header.size;
                state.start += header.size;
                Some(self.packet(state, &header, body))
            }
            Framing::Bare(bare) => {
                let cut = state.to_skip.min(state.end - state.start);
                state.start += cut;
                state.to_skip -= cut;
                let width = bare.coding.pair_bytes();
                let whole = (state.end - state.start) / width * width;
                if whole == 0 {
                    return None;
                }
                let body = state.start..state.start + whole;
                state.start += whole;
                Some(self.frame(0, |out| bare.coding.decode(&state.bytes[body], out)))
            }
        }
    }

    fn read_connection(&self, connection: &Connection, state: &mut State, left: Duration) -> Step {
        if let Some(step) = self.buffered(state) {
            return step;
        }
        state.make_room();
        let end = state.end;
        match connection.read(&mut state.bytes[end..], left) {
            Read::Got(n) => {
                state.end += n;
                Step::More
            }
            Read::Idle => Step::Idle,
            Read::Ended => {
                state.failure = Some(connection.failure());
                Step::Ended
            }
        }
    }

    fn read_datagram(&self, socket: &UdpSocket, state: &mut State) -> Step {
        let (len, from) = match socket.recv_from(&mut state.bytes) {
            Ok(heard) => heard,
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock
                        | ErrorKind::TimedOut
                        | ErrorKind::Interrupted
                        | ErrorKind::ConnectionReset
                ) =>
            {
                return Step::More;
            }
            Err(e) => return state.fail(e.to_string(), false),
        };
        match self.framing {
            Framing::Packets(_) => {
                let header = state.bytes[..len]
                    .first_chunk::<HEADER_LEN>()
                    .and_then(Header::parse)
                    .filter(|header| header.size == len);
                match header {
                    Some(header) if state.hears(from) => {
                        self.packet(state, &header, HEADER_LEN..len)
                    }
                    _ => Step::More,
                }
            }
            Framing::Bare(bare) => {
                let width = bare.coding.pair_bytes();
                let skip = usize::from(bare.skip).min(len);
                let whole = (len - skip) / width * width;
                if whole == 0 || !state.hears(from) {
                    return Step::More;
                }
                self.frame(0, |out| {
                    bare.coding.decode(&state.bytes[skip..skip + whole], out);
                })
            }
        }
    }
}

impl CaptureStream for IqStream {
    type Block = Frame;
    type Stop = Stop;

    fn stop_handle(&self) -> Stop {
        self.stop.clone()
    }

    fn next_block(&self, timeout: Duration) -> Next<Frame> {
        let deadline = Instant::now() + timeout;
        let mut state = self.state.borrow_mut();
        while !self.stop.stopped.load(Ordering::Acquire) {
            let now = Instant::now();
            let left = deadline.saturating_duration_since(now);
            if left.is_zero() {
                break;
            }
            if let Some((frame, due)) = state.held.take() {
                if due <= now {
                    return Next::Block(frame);
                }
                state.held = Some((frame, due));
                std::thread::sleep((due - now).min(left));
                continue;
            }
            let step = match &self.carrier {
                Carrier::Tcp(connection) => self.read_connection(connection, &mut state, left),
                Carrier::Udp(socket) => self.read_datagram(socket, &mut state),
            };
            match step {
                Step::Frame(frame) => {
                    if let Some(frame) = self.paced(&mut state, frame) {
                        return Next::Block(frame);
                    }
                }
                Step::More => {}
                Step::Idle => break,
                Step::Ended => return Next::Ended,
            }
        }
        Next::Idle
    }

    fn dropped(&self) -> u64 {
        0
    }

    /// A stream without a header numbers nothing, so what it loses cannot be seen.
    fn block_gap(&self, block: &Frame, _bytes_per_sample: u64) -> Option<BlockGap> {
        matches!(self.framing, Framing::Packets(_)).then_some(BlockGap {
            exact: 0,
            estimated: block.lost,
        })
    }

    fn failure(&self) -> StreamFailure {
        self.state
            .borrow()
            .failure
            .clone()
            .unwrap_or(StreamFailure {
                reason: "the IQ stream ended".to_string(),
                gone: false,
            })
    }
}

/// Waits for a stream with a header to say what it is.
pub fn learn(source: &Source, patience: Duration) -> Result<Tuning, DeviceError> {
    let stream = IqStream::open(source, Framing::Packets(None))?;
    let deadline = Instant::now() + patience;
    while Instant::now() < deadline {
        match stream.next_block(LEARN_SLICE) {
            Next::Block(_) | Next::Idle => {}
            Next::Ended => {
                return Err(DeviceError::Io(format!(
                    "{source}: {}",
                    stream.failure().reason
                )));
            }
        }
        if let Some(tuning) = stream.tuning() {
            return Ok(tuning);
        }
    }
    Err(DeviceError::Io(format!(
        "{source}: no packet of an IQ stream with a header within {patience:?}"
    )))
}

pub struct FloatConverter {
    gain: Arc<Gain>,
    out: Vec<Sample>,
}

impl FloatConverter {
    #[must_use]
    pub fn new(gain: Arc<Gain>) -> Self {
        Self {
            gain,
            out: Vec::with_capacity(READ_BYTES / 2),
        }
    }
}

impl SampleConverter for FloatConverter {
    fn convert(&mut self, bytes: &[u8]) -> &[Sample] {
        let gain = self.gain.factor();
        self.out.clear();
        let (pairs, _) = bytes.as_chunks::<BYTES_PER_SAMPLE>();
        self.out.extend(pairs.iter().map(|pair| {
            let [i0, i1, i2, i3, q0, q1, q2, q3] = *pair;
            Sample::new(
                f32::from_ne_bytes([i0, i1, i2, i3]) * gain,
                f32::from_ne_bytes([q0, q1, q2, q3]) * gain,
            )
        }));
        &self.out
    }

    fn reset(&mut self) {}

    fn bytes_per_sample(&self) -> u64 {
        BYTES_PER_SAMPLE as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_packet_is_in_order_whatever_its_number() {
        assert_eq!(order(None, 4_000_000_000, true), Order::Fresh { missed: 0 });
    }

    #[test]
    fn a_skipped_number_is_that_many_packets_missed() {
        assert_eq!(order(Some(10), 10, false), Order::Fresh { missed: 0 });
        assert_eq!(order(Some(10), 13, false), Order::Fresh { missed: 3 });
        assert_eq!(order(Some(u32::MAX), 1, false), Order::Fresh { missed: 2 });
    }

    #[test]
    fn a_datagram_from_the_past_is_late_and_a_stream_never_is() {
        assert_eq!(order(Some(10), 9, true), Order::Late);
        assert_eq!(order(Some(10), 9, false), Order::Fresh { missed: 0 });
        assert_eq!(order(Some(2), u32::MAX, true), Order::Late);
    }

    #[test]
    fn a_sender_that_starts_over_loses_nothing() {
        assert_eq!(order(Some(900_000), 0, true), Order::Fresh { missed: 0 });
        assert_eq!(order(Some(5), 900_000, false), Order::Fresh { missed: 0 });
    }

    #[test]
    fn the_gain_is_a_factor_on_every_sample() {
        let gain = Arc::new(Gain::default());
        let mut converter = FloatConverter::new(gain.clone());
        let bytes: Vec<u8> = [0.25f32, -0.5]
            .iter()
            .flat_map(|value| value.to_ne_bytes())
            .collect();
        assert_eq!(converter.convert(&bytes), &[Sample::new(0.25, -0.5)]);
        gain.set_db(20.0);
        assert_eq!(converter.convert(&bytes), &[Sample::new(2.5, -5.0)]);
    }
}
