use num_complex::Complex;
use sdrmm_decoder::{Channel, ChannelError, ChannelOutputs};
use sdrmm_wire::{ChannelSettings, DecoderEvent, EventKind};

use super::*;

/// A decoder whose retune always cuts something short.
struct Cuts;

impl Channel for Cuts {
    fn apply(
        &mut self,
        _settings: ChannelSettings,
        _out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        Ok(())
    }

    fn retuned(&mut self, out: &mut ChannelOutputs) {
        out.events
            .push(DecoderEvent::tagged(EventKind::new("cut"), &"short"));
    }

    fn process(&mut self, _iq: &[Complex<f32>], _out: &mut ChannelOutputs) {}
}

const BLOCK: usize = 64;

fn opened() -> i32 {
    store(ChannelSlot::new(
        Box::new(Cuts),
        ChannelCtx {
            input_rate: 48_000.0,
            largest_block: BLOCK,
        },
    ))
}

#[test]
fn the_input_holds_the_largest_block_from_the_start() {
    let handle = opened();
    let held = with_channel(handle, |slot| address(&slot.input));
    assert_eq!(Some(input(handle, BLOCK as u32)), held);
    close(handle);
}

fn sent(handle: i32) -> usize {
    with_channel(handle, |slot| slot.sent.events.len()).unwrap_or_default()
}

#[test]
fn what_a_retune_cuts_short_goes_out_once_with_the_next_block() {
    let handle = opened();
    retuned(handle);
    input(handle, 8);
    process(handle, 8, 0);
    assert_eq!(sent(handle), 1);
    process(handle, 8, 0);
    assert_eq!(sent(handle), 0);
    close(handle);
}
