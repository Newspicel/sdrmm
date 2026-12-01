use super::*;
use crate::builtin::fixtures::{Fixture, Positive, reads};
use sdrmm_decoder::{Channel, ChannelCtx, ChannelError, ChannelOutputs, NativeChannel};
use sdrmm_modem_test_support::ber::rng::Rng;
use sdrmm_wire::ChannelParams;

/// `len` samples of white Gaussian audio of `sigma`, repeatable by `seed`.
pub(crate) fn white(len: usize, sigma: f32, seed: u64) -> Vec<f32> {
    let mut rng = Rng::new(seed);
    (0..len).map(|_| sigma * rng.normal() as f32).collect()
}

/// A whole number under `limit`.
pub(crate) fn below(rng: &mut Rng, limit: u64) -> u64 {
    rng.next_u64() % limit
}

/// A weak-signal channel that waits out its decode thread after every block.
struct Settling<C>(C);

impl<C: Channel + Settles> Channel for Settling<C> {
    fn apply(
        &mut self,
        settings: ChannelSettings,
        out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        self.0.apply(settings, out)
    }

    fn retuned(&mut self, out: &mut ChannelOutputs) {
        self.0.retuned(out);
    }

    fn captured_at(&mut self, time: SystemTime) {
        self.0.captured_at(time);
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        self.0.process(iq, out);
        self.0.settle(out);
    }
}

pub(crate) fn settling<C: NativeChannel + Settles + 'static>(
    ctx: ChannelCtx,
    settings: &ChannelSettings,
) -> Result<Box<dyn Channel>, ChannelError> {
    Ok(Box::new(Settling(C::new(ctx, settings.clone())?)))
}

fn slot<C: NativeChannel + Settles + 'static>(
    params: ChannelParams,
    iq: Vec<Complex<f32>>,
) -> Fixture {
    Fixture::new(params, iq).opened_by(settling::<C>)
}

/// What a default channel with two-minute slots may reserve as it opens: the slot it fills
/// and the ones waiting on the decode thread.
const LONG_SLOT_RESERVE: usize = 30 << 20;

fn wsjt(type_id: &str) -> ChannelParams {
    ChannelParams::new(type_id, &WsjtParams::default()).expect("weak-signal settings")
}

pub(crate) fn ft8_decoder() -> Positive {
    reads(&[r#""text":"CQ W1AW FN42""#]).hearing(|| {
        slot::<Ft8Channel>(
            wsjt("ft8"),
            synth::ft8_slot("W1AW", "FN42", 1_500.0).expect("a synthetic signal"),
        )
    })
}

pub(crate) fn ft4_decoder() -> Positive {
    reads(&[r#""text":"CQ JA1ABC PM95""#]).hearing(|| {
        slot::<Ft4Channel>(
            wsjt("ft4"),
            synth::ft4_slot("JA1ABC", "PM95", 1_000.0).expect("a synthetic signal"),
        )
    })
}

pub(crate) fn wspr_decoder() -> Positive {
    reads(&[
        r#""callsign":"K1ABC""#,
        r#""grid":"FN42""#,
        r#""power_dbm":37"#,
    ])
    .reserving(LONG_SLOT_RESERVE)
    .hearing(|| {
        slot::<WsprChannel>(
            ChannelParams::new("wspr", &WsprParams::default()).expect("wspr settings"),
            synth::wspr_slot("K1ABC", "FN42", 37, 1_500.0).expect("a synthetic signal"),
        )
    })
}

pub(crate) fn msk144_decoder() -> Positive {
    reads(&[r#""text":"CQ K1JT FN20""#]).hearing(msk144::tests::fixture)
}

/// The shortest Q65 period and a few candidates a pass: a window that cuts the signal short
/// tries every candidate in vain, and a fixture read twice slides through many of them.
fn q65_brief() -> Q65Params {
    Q65Params {
        period: Q65Period::S15,
        max_candidates: 4,
        ..Q65Params::default()
    }
}

pub(crate) fn q65_decoder() -> Positive {
    reads(&[r#""text":"CQ W1AW FN42""#]).hearing(|| {
        slot::<Q65Channel>(
            ChannelParams::of(&q65_brief()).expect("q65 settings"),
            synth::q65_period(&q65_brief(), "W1AW", "FN42", 1_500.0).expect("a synthetic signal"),
        )
    })
}

pub(crate) fn fst4_decoder() -> Positive {
    reads(&[r#""text":"CQ K1ABC FN42""#]).hearing(|| {
        slot::<Fst4Channel>(
            ChannelParams::of(&Fst4Params::default()).expect("fst4 settings"),
            synth::fst4_slot("K1ABC", "FN42", 1_200.0).expect("a synthetic signal"),
        )
    })
}

pub(crate) fn fst4w_decoder() -> Positive {
    reads(&[r#""callsign":"K1ABC""#, r#""power_dbm":37"#])
        .reserving(LONG_SLOT_RESERVE)
        .hearing(|| {
            slot::<Fst4wChannel>(
                ChannelParams::of(&Fst4wParams::default()).expect("fst4w settings"),
                synth::fst4w_slot("K1ABC", "FN42", 37, 1_500.0).expect("a synthetic signal"),
            )
        })
}

pub(crate) fn jt65_decoder() -> Positive {
    reads(&[r#""text":"CQ K1ABC FN42""#]).hearing(|| {
        slot::<Jt65Channel>(
            wsjt("jt65"),
            synth::jt65_slot("K1ABC", "FN42", 1_200.0).expect("a synthetic signal"),
        )
    })
}

pub(crate) fn jt9_decoder() -> Positive {
    reads(&[r#""text":"CQ K1ABC FN42""#]).hearing(|| {
        slot::<Jt9Channel>(
            wsjt("jt9"),
            synth::jt9_slot("K1ABC", "FN42", 1_200.0).expect("a synthetic signal"),
        )
    })
}

/// The 12 kHz audio of a committed fixture, held as the in-phase part.
pub(crate) fn recording(stem: &str) -> Vec<f32> {
    let bytes = std::fs::read(format!(
        "{}/../../fixtures/{stem}.sigmf-data",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("fixture");
    bytes
        .as_chunks::<8>()
        .0
        .iter()
        .map(|sample| f32::from_le_bytes([sample[0], sample[1], sample[2], sample[3]]))
        .collect()
}

pub(crate) fn js8_decoder() -> Positive {
    reads(&[r#""text":"KN4CRD: @HB HEARTBEAT EM73""#, r#""grid":"EM73""#]).hearing(|| {
        let payload = js8::pack::heartbeat("KN4CRD", "EM73", false, 3);
        slot::<Js8Channel>(wsjt("js8"), js8::normal_slot(payload, 1_500.0))
    })
}
