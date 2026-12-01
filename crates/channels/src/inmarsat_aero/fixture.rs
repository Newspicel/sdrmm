use super::*;
use crate::builtin::fixtures::{Fixture, Positive, ci16_le, reads};
use sdrmm_wire::ChannelParams;

pub(crate) fn inmarsat_aero_decoder() -> Positive {
    reads(&[r#""station":"HL8217""#, r#""tail":"HL8217""#]).hearing(signal)
}

/// A frame waits for the first interleaver block of the next to settle its last bits: 432 bits,
/// 0.72 s at 600 bit/s.
pub(crate) const FRAME_WAIT_S: f64 =
    (frame::FRAME_BITS - frame::CODED_BITS + frame::block_bits_for(600)) as f64 / 600.0 + 1.0;

fn signal() -> Fixture {
    Fixture::new(
        ChannelParams::new("inmarsat_aero", &InmarsatAeroParams::default())
            .expect("inmarsat_aero settings"),
        ci16_le(include_bytes!(
            "../../../../fixtures/inmarsat_aero_offair_48k.sigmf-data"
        )),
    )
    .listening(FRAME_WAIT_S)
}
