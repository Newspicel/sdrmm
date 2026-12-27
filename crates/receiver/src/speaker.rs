use std::{
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    thread::JoinHandle,
};

use sdrmm_audio_out::{Output, Voice};
use sdrmm_engine::{PcmBlock, Stereo};
use tokio::sync::broadcast::{self, error::RecvError};

use crate::Error;

/// The default sound card playing one channel until the channel closes.
pub struct Speaker {
    output: Output,
    gain: Arc<AtomicU32>,
    feed: Option<JoinHandle<()>>,
}

impl Speaker {
    pub fn start(pcm: broadcast::Receiver<PcmBlock>, gain: f32) -> Result<Self, Error> {
        let mut output = Output::open(None)?;
        let voice = output.voice()?;
        let gain = Arc::new(AtomicU32::new(gain.to_bits()));
        let rate = output.rate();
        let level = Arc::clone(&gain);
        let feed = std::thread::Builder::new()
            .name("lite-speaker".to_owned())
            .spawn(move || play(pcm, voice, rate, &level))?;
        Ok(Self {
            output,
            gain,
            feed: Some(feed),
        })
    }

    pub fn set_gain(&self, gain: f32) {
        self.gain.store(gain.to_bits(), Ordering::Relaxed);
    }

    #[must_use]
    pub fn gain(&self) -> f32 {
        f32::from_bits(self.gain.load(Ordering::Relaxed))
    }

    /// Why the card stopped, once it has.
    #[must_use]
    pub fn fault(&self) -> Option<String> {
        self.output.fault()
    }

    #[must_use]
    pub fn underruns(&self) -> u64 {
        self.output.underruns()
    }

    /// Waits for the feed to end, which it does once the channel it plays is gone.
    pub fn join(mut self) {
        if let Some(feed) = self.feed.take()
            && feed.join().is_err()
        {
            tracing::error!("the speaker feed panicked");
        }
    }
}

fn play(mut pcm: broadcast::Receiver<PcmBlock>, mut voice: Voice, rate: u32, gain: &AtomicU32) {
    let mut stereo = Stereo::new(rate);
    loop {
        match pcm.blocking_recv() {
            Ok(block) => {
                let level = f32::from_bits(gain.load(Ordering::Relaxed));
                let dropped = voice.push(stereo.shape(&block, level));
                if dropped > 0 {
                    tracing::warn!(frames = dropped, "the sound card could not take audio");
                }
            }
            Err(RecvError::Lagged(blocks)) => {
                tracing::warn!(blocks, "the speaker fell behind and skipped audio");
            }
            Err(RecvError::Closed) => return,
        }
    }
}
