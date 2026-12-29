use std::time::Duration;

use crate::{
    AppState, atlas, decoded::Decoded, decoderlog, event_output, rest::lock_gate, sky_maps,
    supervise, workspace,
};

const STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// The parts that hold records back and end by themselves once the feed says none follow.
const FINISHING: [&str; 4] = [
    decoderlog::PART,
    event_output::PART,
    sky_maps::READINGS_PART,
    atlas::PART,
];

/// Lets a server finish before its process ends.
#[derive(Clone)]
pub struct Stopper {
    state: AppState,
}

impl Stopper {
    pub(crate) fn new(state: &AppState) -> Self {
        Self {
            state: state.clone(),
        }
    }

    /// Takes every transmitter off the air, saves the live settings and writes out the records still waiting. Call it while the
    /// server handle is held and before the engine shuts down, which closes the radios.
    pub async fn stop(&self) {
        let work = async {
            tokio::join!(
                silence(&self.state),
                save_settings(&self.state),
                finish_records(&self.state)
            );
        };
        if tokio::time::timeout(STOP_TIMEOUT, work).await.is_err() {
            tracing::error!("stopped before everything was saved and sent");
        }
    }
}

async fn silence(state: &AppState) {
    let engine = state.engine.clone();
    if let Err(panicked) = supervise::blocking(move || engine.silence_transmitters()).await {
        tracing::error!(%panicked, "a transmitter may still be on the air");
    }
}

async fn save_settings(state: &AppState) {
    let kept = state.clone();
    let saved = supervise::blocking(move || {
        let _serialized = lock_gate(&kept.apply_gate);
        workspace::save_active(&kept)
    })
    .await;
    match saved {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::error!(%error, "could not save the settings on exit"),
        Err(panicked) => tracing::error!(%panicked, "saving the settings on exit crashed"),
    }
}

async fn finish_records(state: &AppState) {
    let _ = state.decoded.send(Decoded::End);
    state.supervisor.finished(&FINISHING).await;
    let kept = state.clone();
    let flushed = supervise::blocking(move || {
        kept.sky_maps.flush(&kept.store);
        kept.atlas.flush(&kept.store);
    })
    .await;
    if let Err(panicked) = flushed {
        tracing::error!(%panicked, "saving sky readings and atlases on exit crashed");
    }
}
