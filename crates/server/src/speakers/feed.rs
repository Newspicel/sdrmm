use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

use sdrmm_audio_out::Voice;
use sdrmm_engine::{PcmBlock, Stereo};
use tokio::sync::broadcast::{self, error::RecvError};

/// Plays one wire into a voice until the channel stops or the speaker lets go.
pub(super) async fn run(
    mut pcm: broadcast::Receiver<PcmBlock>,
    mut voice: Voice,
    rate: u32,
    gain: Arc<AtomicU32>,
) {
    let mut shaper = Stereo::new(rate);
    let mut lost = 0u64;
    loop {
        match pcm.recv().await {
            Ok(block) => {
                let level = f32::from_bits(gain.load(Ordering::Relaxed));
                let dropped = voice.push(shaper.shape(&block, level));
                if dropped > 0 && voice.overflow() >= lost.saturating_mul(2).max(1) {
                    lost = voice.overflow();
                    tracing::warn!(
                        frames = lost,
                        "server speaker dropped audio the card could not take"
                    );
                }
            }
            Err(RecvError::Lagged(blocks)) => {
                tracing::warn!(
                    blocks,
                    "server speaker fell behind the channel and skipped audio"
                );
            }
            Err(RecvError::Closed) => return,
        }
    }
}
