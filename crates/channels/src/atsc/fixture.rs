use super::*;
use crate::builtin::fixtures::{Fixture, Positive, ci16_le, reads, with_tail};
use sdrmm_wire::ChannelParams;

pub(crate) fn atsc_decoder() -> Positive {
    reads(&[r#""locked":true"#]).hearing(nextgen_signal)
}

fn nextgen_signal() -> Fixture {
    let settings = AtscParams {
        standard: AtscStandard::Atsc3,
        ..AtscParams::default()
    };
    let params = ChannelParams::new("atsc", &settings).expect("atsc settings");
    let rate = Fixture::rate(&params);
    let iq = ci16_le(include_bytes!(
        "../../../../fixtures/atsc3/rf/frame_8k_256qam_6m912.sigmf-data"
    ));
    Fixture::new(params, with_tail(iq, rate, 0.01))
}
