use super::*;
use crate::builtin::fixtures::{Fixture, Positive, reads, with_tail};
use sdrmm_wire::ChannelParams;

/// What a default channel may reserve as it opens: three pictures a whole pass long.
const RESERVE: usize = 30 << 20;

pub(crate) fn lrpt_decoder() -> Positive {
    reads(&[
        r#""mode":"oqpsk72""#,
        r#""apids":[64,65,66]"#,
        r#""complete":true"#,
    ])
    .pictures(1)
    .reserving(RESERVE)
    .hearing(signal)
}

fn signal() -> Fixture {
    let mode = LrptMode::Oqpsk72;
    let params = ChannelParams::new("lrpt", &LrptParams { mode }).expect("lrpt settings");
    let rate = Fixture::rate(&params);
    let iq = synth::transmission(mode, 2, rate);
    Fixture::new(params, with_tail(iq, rate, 2.5))
}
