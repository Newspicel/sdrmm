//! A decoder built ahead on the publisher thread, so the DSP thread swaps decoders, after a crash
//! or a retune, without building or dropping one itself.

use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use rtrb::{Consumer, Producer, RingBuffer};
use sdrmm_decoder::{Channel, ChannelError};

/// How long a frequency no decoder would build at is left alone.
const REBUILD_PAUSE: Duration = Duration::from_secs(1);

/// Builds a decoder for the frequency it is given.
pub(crate) type Make = Box<dyn FnMut(f64) -> Result<Box<dyn Channel>, ChannelError> + Send>;

/// A decoder built for one frequency, waiting to take over.
struct Built {
    rx: Box<dyn Channel>,
    frequency_bits: u64,
}

/// The DSP thread's end: swaps the running decoder for the spare and hands the old one back.
pub(crate) struct Spare {
    tuning: Arc<AtomicU64>,
    ready: Consumer<Built>,
    retired: Producer<Box<dyn Channel>>,
}

/// The publisher thread's end: drops what the DSP thread hands back and builds the next spare at
/// the frequency the DSP thread last tuned.
pub(crate) struct SpareMaker {
    make: Make,
    tuning: Arc<AtomicU64>,
    ready: Producer<Built>,
    retired: Consumer<Box<dyn Channel>>,
    due: bool,
    failed: Option<Failed>,
}

/// The last build that failed.
struct Failed {
    frequency_bits: u64,
    at: Instant,
}

impl Failed {
    fn holds_off(&self, frequency_bits: u64) -> bool {
        self.frequency_bits == frequency_bits && self.at.elapsed() < REBUILD_PAUSE
    }
}

/// A spare built now for `frequency_hz`, and the maker that builds each one after it.
pub(crate) fn spare(
    mut make: Make,
    frequency_hz: f64,
) -> Result<(Spare, SpareMaker), ChannelError> {
    let (retired, old) = RingBuffer::new(1);
    let (mut fresh, ready) = RingBuffer::new(1);
    let frequency_bits = frequency_hz.to_bits();
    let built = Built {
        rx: make(frequency_hz)?,
        frequency_bits,
    };
    if fresh.push(built).is_err() {
        return Err(ChannelError::InvalidSettings(
            "the spare decoder found no room".to_owned(),
        ));
    }
    let tuning = Arc::new(AtomicU64::new(frequency_bits));
    let spare = Spare {
        tuning: tuning.clone(),
        ready,
        retired,
    };
    let maker = SpareMaker {
        make,
        tuning,
        ready: fresh,
        retired: old,
        due: false,
        failed: None,
    };
    Ok((spare, maker))
}

impl Spare {
    /// Spares are built at `frequency_hz` from now on; one built elsewhere goes back at once,
    /// so its replacement is under way before the next block asks for it.
    pub(crate) fn tune(&mut self, frequency_hz: f64) {
        self.tuning.store(frequency_hz.to_bits(), Ordering::Relaxed);
        self.hand_back_stale();
    }

    /// Swaps `rx` for the spare built at the tuned frequency and hands the old decoder back.
    /// False, leaving `rx` as it is, while no such spare is ready.
    pub(crate) fn take_over(&mut self, rx: &mut Box<dyn Channel>) -> bool {
        if !self.matches() {
            self.hand_back_stale();
            return false;
        }
        let Ok(slot) = self.retired.write_chunk_uninit(1) else {
            return false;
        };
        let Ok(Built { rx: mut fresh, .. }) = self.ready.pop() else {
            return false;
        };
        std::mem::swap(rx, &mut fresh);
        slot.fill_from_iter(std::iter::once(fresh));
        true
    }

    fn matches(&self) -> bool {
        let tuned = self.tuning.load(Ordering::Relaxed);
        self.ready
            .peek()
            .is_ok_and(|built| built.frequency_bits == tuned)
    }

    fn hand_back_stale(&mut self) {
        if self.ready.is_empty() || self.matches() {
            return;
        }
        let Ok(slot) = self.retired.write_chunk_uninit(1) else {
            return;
        };
        if let Ok(stale) = self.ready.pop() {
            slot.fill_from_iter(std::iter::once(stale.rx));
        }
    }

    /// Whether a spare built at the tuned frequency is waiting.
    #[cfg(test)]
    pub(crate) fn is_ready(&self) -> bool {
        self.matches()
    }
}

impl SpareMaker {
    /// Drops a decoder handed back and builds its successor at the tuned frequency.
    pub(crate) fn poll(&mut self) {
        if let Ok(old) = self.retired.pop() {
            drop(old);
            self.due = true;
        }
        if !self.due {
            return;
        }
        let frequency_bits = self.tuning.load(Ordering::Relaxed);
        if self
            .failed
            .as_ref()
            .is_some_and(|failed| failed.holds_off(frequency_bits))
        {
            return;
        }
        match (self.make)(f64::from_bits(frequency_bits)) {
            Ok(rx) => {
                self.failed = None;
                self.due = self.ready.push(Built { rx, frequency_bits }).is_err();
            }
            Err(error) => {
                if self.failed.is_none() {
                    tracing::error!(%error, "a spare decoder failed to build");
                }
                self.failed = Some(Failed {
                    frequency_bits,
                    at: Instant::now(),
                });
            }
        }
    }
}
