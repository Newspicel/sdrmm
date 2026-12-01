use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    },
    time::Duration,
};

use sdrmm_device::{
    CaptureStream, Latency, Loss, Next, StopHandle, StreamFailure, Supervised, lock,
};

use super::{Assembler, Chunk, QUEUE};
use crate::error::{Error, Result};

const THREAD: &str = "sdrmm-funcube-usb";

#[derive(Debug, Default)]
pub(crate) struct PumpState {
    stop: AtomicBool,
    gone: AtomicBool,
    failure: Mutex<Option<String>>,
}

impl PumpState {
    pub(crate) fn stopping(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    fn fail(&self, error: &Error) {
        self.gone.store(error.is_disconnected(), Ordering::Release);
        *lock(&self.failure) = Some(error.to_string());
    }

    fn fault(&self, fault: String) {
        *lock(&self.failure) = Some(fault);
    }
}

/// Records a pump panic while `open` still holds the chunk channel open, so the reader that
/// sees the stream end finds the reason waiting.
fn fault_before_the_end(
    state: Arc<PumpState>,
    open: SyncSender<Chunk>,
) -> impl FnOnce(String) + Send + 'static {
    move |fault| {
        state.fault(fault);
        drop(open);
    }
}

pub(crate) trait Pump: Send + 'static {
    fn run(self, assembler: &mut Assembler, state: &PumpState) -> Result<()>;
}

#[derive(Clone, Debug)]
pub(crate) struct RawStop(Arc<PumpState>);

impl StopHandle for RawStop {
    fn stop(&self) {
        self.0.stop.store(true, Ordering::Release);
    }
}

pub(crate) struct RawStream {
    chunks: Receiver<Chunk>,
    state: Arc<PumpState>,
    pump: Supervised,
}

impl RawStream {
    pub(crate) fn spawn(pump: impl Pump) -> Result<Self> {
        let (out, chunks) = mpsc::sync_channel(QUEUE);
        let state = Arc::new(PumpState::default());
        let shared = state.clone();
        let pump = Supervised::spawn(
            THREAD,
            Latency::Critical,
            fault_before_the_end(state.clone(), out.clone()),
            move |_| {
                let mut assembler = Assembler::new(out);
                if let Err(error) = pump.run(&mut assembler, &shared) {
                    shared.fail(&error);
                }
                assembler.flush();
            },
        )
        .map_err(|_| Error::protocol("start stream", "no thread for the USB pump"))?;
        Ok(Self {
            chunks,
            state,
            pump,
        })
    }
}

impl CaptureStream for RawStream {
    type Block = Chunk;
    type Stop = RawStop;

    fn stop_handle(&self) -> RawStop {
        RawStop(self.state.clone())
    }

    fn next_block(&self, timeout: Duration) -> Next<Chunk> {
        match self.chunks.recv_timeout(timeout) {
            Ok(chunk) => Next::Block(chunk),
            Err(RecvTimeoutError::Timeout) => Next::Idle,
            Err(RecvTimeoutError::Disconnected) => Next::Ended,
        }
    }

    fn loss(&self, chunk: &Chunk, _bytes_per_sample: u64) -> Loss {
        Loss::samples(chunk.gap)
    }

    fn failure(&self) -> StreamFailure {
        StreamFailure {
            reason: lock(&self.state.failure)
                .clone()
                .unwrap_or_else(|| "funcube stream ended".to_string()),
            gone: self.state.gone.load(Ordering::Acquire),
        }
    }
}

impl Drop for RawStream {
    fn drop(&mut self) {
        self.state.stop.store(true, Ordering::Release);
        self.pump.stop_and_join();
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::raw::{FORMAT, Packet, SAMPLES_PER_PACKET};

    const DEADLINE: Duration = Duration::from_secs(5);
    const PACKET: usize = SAMPLES_PER_PACKET as usize * FORMAT.width();

    struct Fake<F>(F);

    impl<F> Pump for Fake<F>
    where
        F: FnOnce(&mut Assembler, &PumpState) -> Result<()> + Send + 'static,
    {
        fn run(self, assembler: &mut Assembler, state: &PumpState) -> Result<()> {
            (self.0)(assembler, state)
        }
    }

    fn stream(
        pump: impl FnOnce(&mut Assembler, &PumpState) -> Result<()> + Send + 'static,
    ) -> RawStream {
        RawStream::spawn(Fake(pump)).expect("pump thread")
    }

    fn one_packet(assembler: &mut Assembler) {
        assembler.transfer(
            &[7u8; PACKET],
            [Packet {
                offset: 0,
                length: PACKET,
                ok: true,
            }],
        );
    }

    fn until_stopped(state: &PumpState) {
        while !state.stopping() {
            std::thread::yield_now();
        }
    }

    fn ended(stream: &RawStream) -> StreamFailure {
        let deadline = Instant::now() + DEADLINE;
        loop {
            match stream.next_block(Duration::from_millis(50)) {
                Next::Ended => return stream.failure(),
                Next::Block(_) | Next::Idle => {
                    assert!(Instant::now() < deadline, "the stream never ended");
                }
            }
        }
    }

    #[test]
    fn a_panicking_pump_ends_the_stream_with_its_name_and_text() {
        let stream = stream(|assembler, _| {
            one_packet(assembler);
            panic!("boom");
        });
        let failure = ended(&stream);
        assert_eq!(failure.reason, format!("{THREAD} panicked: boom"));
        assert!(!failure.gone);
        assert_eq!(stream.pump.fault(), Some(failure.reason.as_str()));
    }

    #[test]
    fn a_failing_pump_ends_the_stream_with_its_error() {
        let stream = stream(|_, _| Err(Error::protocol("reap", "short transfer")));
        let failure = ended(&stream);
        assert_eq!(failure.reason, "reap: short transfer");
        assert!(!failure.gone);
        assert_eq!(stream.pump.fault(), None);
    }

    #[test]
    fn what_the_pump_assembled_is_flushed_when_it_stops() {
        let stream = stream(|assembler, state| {
            one_packet(assembler);
            until_stopped(state);
            Ok(())
        });
        stream.stop_handle().stop();
        let Next::Block(chunk) = stream.next_block(DEADLINE) else {
            panic!("the partial block was dropped");
        };
        assert_eq!(&*chunk, &[7u8; PACKET][..]);
        assert_eq!(ended(&stream).reason, "funcube stream ended");
    }

    #[test]
    fn dropping_the_stream_stops_and_joins_the_pump() {
        let (pump_left, left) = mpsc::channel();
        let stream = stream(move |_, state| {
            until_stopped(state);
            pump_left.send(()).expect("the test outlives the pump");
            Ok(())
        });
        assert!(stream.pump.alive());
        drop(stream);
        left.try_recv()
            .expect("the pump returned before the drop did");
    }
}
