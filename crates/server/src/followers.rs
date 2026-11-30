use crate::{
    AppState, array, audio_fx, df_fusion,
    resolved::{self, Follower},
    speakers, survey, sweeps, transmit, voice_chat,
};

/// Every part that follows the patch and can refuse a node, each under its own problem source.
pub(crate) const FOLLOWERS: [Follower; 8] = [
    transmit::FOLLOWER,
    audio_fx::FOLLOWER,
    speakers::FOLLOWER,
    voice_chat::FOLLOWER,
    df_fusion::FOLLOWER,
    survey::FOLLOWER,
    sweeps::FOLLOWER,
    array::RECORDINGS,
];

pub(crate) fn start(state: &AppState) {
    for follower in FOLLOWERS {
        resolved::follow(state, follower);
    }
}

#[cfg(test)]
mod tests;
