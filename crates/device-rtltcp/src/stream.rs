use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use sdrmm_device::{
    Block, BlockPool, ByteConverter, CaptureStream, Next, StreamFailure,
    net::{Connection, Read, SocketStop},
    rtl2832::CODING,
};

const BLOCK_BYTES: usize = 32_768;

/// How long a block waits for the rest of itself. A server sends its buffers in pieces, and
/// each block handed on wakes the signal path.
const GATHER: Duration = Duration::from_millis(5);

pub(crate) fn converter() -> ByteConverter {
    ByteConverter::new(CODING, BLOCK_BYTES / 2)
}

#[derive(Debug)]
pub(crate) struct RtlTcpStream {
    connection: Arc<Connection>,
    pool: BlockPool,
}

impl RtlTcpStream {
    pub(crate) fn new(connection: Arc<Connection>, pool: BlockPool) -> Self {
        Self { connection, pool }
    }
}

impl CaptureStream for RtlTcpStream {
    type Block = Block;
    type Stop = SocketStop;

    fn stop_handle(&self) -> SocketStop {
        self.connection.stop_handle()
    }

    fn next_block(&self, timeout: Duration) -> Next<Block> {
        let mut block = self.pool.take(BLOCK_BYTES);
        let mut filled = match self.connection.read(block.bytes_mut(), timeout) {
            Read::Got(n) => n,
            Read::Idle => return Next::Idle,
            Read::Ended => return Next::Ended,
        };
        let started = Instant::now();
        while filled < BLOCK_BYTES && started.elapsed() < GATHER {
            match self
                .connection
                .read(&mut block.bytes_mut()[filled..], GATHER)
            {
                Read::Got(n) => filled += n,
                Read::Idle | Read::Ended => break,
            }
        }
        block.truncate(filled);
        Next::Block(block)
    }

    fn failure(&self) -> StreamFailure {
        self.connection.failure()
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::Write as _,
        net::{TcpListener, TcpStream},
    };

    use sdrmm_device::SampleConverter;

    use super::*;

    fn code(code: u8) -> f32 {
        CODING.level(code)
    }

    fn streaming() -> (TcpStream, RtlTcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let client = TcpStream::connect(listener.local_addr().expect("addr")).expect("connect");
        let (server, _) = listener.accept().expect("accept");
        let connection = Arc::new(Connection::new(client));
        (server, RtlTcpStream::new(connection, BlockPool::default()))
    }

    #[test]
    fn pieces_that_arrive_together_leave_as_one_block() {
        let (mut server, stream) = streaming();
        let sent: Vec<u8> = (0..BLOCK_BYTES).map(|n| (n % 251) as u8).collect();
        for piece in sent.chunks(1_448) {
            server.write_all(piece).expect("send");
        }
        std::thread::sleep(Duration::from_millis(50));
        let Next::Block(block) = stream.next_block(Duration::from_secs(5)) else {
            panic!("a block was sent");
        };
        assert_eq!(*block, sent[..]);
    }

    #[test]
    fn a_short_piece_is_handed_on_before_the_next_one_and_an_end_is_reported_after_it() {
        let (mut server, stream) = streaming();
        server.write_all(&[1, 2, 3]).expect("send");
        let started = Instant::now();
        let Next::Block(block) = stream.next_block(Duration::from_secs(5)) else {
            panic!("a block was sent");
        };
        assert_eq!(*block, [1, 2, 3]);
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(matches!(
            stream.next_block(Duration::from_millis(5)),
            Next::Idle
        ));
        server.write_all(&[4]).expect("send");
        drop(server);
        assert!(matches!(
            stream.next_block(Duration::from_secs(5)),
            Next::Block(_)
        ));
        assert!(matches!(
            stream.next_block(Duration::from_secs(5)),
            Next::Ended
        ));
    }

    #[test]
    fn every_code_converts_in_the_rtl2832_coding() {
        let codes: Vec<u8> = (0..=255u8).collect();
        let samples = converter().convert(&codes).to_vec();
        for (pair, sample) in codes.as_chunks::<2>().0.iter().zip(samples) {
            let [i, q] = pair.map(|raw| code(raw).to_bits());
            assert_eq!((sample.re.to_bits(), sample.im.to_bits()), (i, q));
        }
    }

    #[test]
    fn a_block_arrives_as_interleaved_complex_samples() {
        let samples = converter().convert(&[0, 255, 127, 128]).to_vec();
        assert_eq!(samples.len(), 2);
        assert_eq!(samples[0].re, code(0));
        assert_eq!(samples[0].im, code(255));
        assert_eq!(samples[1].re, code(127));
        assert_eq!(samples[1].im, code(128));
    }

    #[test]
    fn the_converter_is_sized_for_a_whole_block() {
        let block = vec![0u8; BLOCK_BYTES];
        let mut converter = converter();
        let first = converter.convert(&block).as_ptr();
        assert_eq!(
            converter.convert(&block).as_ptr(),
            first,
            "the capture thread must not allocate per block"
        );
    }
}
