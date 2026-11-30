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

fn opened() -> i32 {
    store(ChannelSlot {
        channel: Box::new(Cuts),
        input: Vec::new(),
        out: ChannelOutputs::default(),
        sent: ChannelOutputs::default(),
        wire: OutputWire::default(),
        header: [0; OutputHeader::BYTES],
    })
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
