use std::{sync::mpsc::RecvTimeoutError, time::Duration};

use sdrmm_usb_stream::{Block, RxStream, Stopper};

use super::{BlockGap, CaptureStream, Loss, Next, StopHandle, StreamFailure};

impl StopHandle for Stopper {
    fn stop(&self) {
        Self::stop(self);
    }
}

impl CaptureStream for RxStream {
    type Block = Block;
    type Stop = Stopper;

    fn stop_handle(&self) -> Stopper {
        self.stopper()
    }

    fn next_block(&self, timeout: Duration) -> Next<Block> {
        match self.recv_timeout(timeout) {
            Ok(block) => Next::Block(block),
            Err(RecvTimeoutError::Timeout) => Next::Idle,
            Err(RecvTimeoutError::Disconnected) => Next::Ended,
        }
    }

    fn loss(&self, block: &Block, bytes_per_sample: u64) -> Loss {
        Loss::samples(BlockGap::from_bytes(
            block.missing_exact_bytes(),
            block.missing_estimated_bytes(),
            bytes_per_sample,
        ))
    }

    fn failure(&self) -> StreamFailure {
        self.error().map_or_else(
            || StreamFailure {
                reason: "usb stream ended".to_string(),
                gone: false,
            },
            |error| StreamFailure {
                reason: error.to_string(),
                gone: error.is_disconnected(),
            },
        )
    }
}
