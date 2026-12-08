use std::time::SystemTime;

use num_complex::Complex;
use sdrmm_decoder::{Channel, ChannelError, ChannelOutputs, Tally};
use sdrmm_wire::{ChannelSettings, PositionFix};

/// A channel that adds up what every block booked lost, as the engine publishes it.
pub struct Tallied<C> {
    pub channel: C,
    total: Tally,
}

impl<C: Channel> Tallied<C> {
    pub fn new(channel: C) -> Self {
        Self {
            channel,
            total: Tally::default(),
        }
    }

    /// What the channel lost since it was wrapped.
    pub fn losses(&self) -> Tally {
        self.total
    }

    /// Runs `call` on the channel and adds what it booked into `out` to the total.
    fn tally<R>(
        &mut self,
        out: &mut ChannelOutputs,
        call: impl FnOnce(&mut C, &mut ChannelOutputs) -> R,
    ) -> R {
        let before = std::mem::take(out.losses_mut());
        let result = call(&mut self.channel, out);
        self.total += out.losses();
        *out.losses_mut() += before;
        result
    }
}

impl<C: Channel> Channel for Tallied<C> {
    fn apply(
        &mut self,
        settings: ChannelSettings,
        out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        self.tally(out, |channel, out| channel.apply(settings, out))
    }

    fn retuned(&mut self, out: &mut ChannelOutputs) {
        self.tally(out, Channel::retuned);
    }

    fn skipped(&mut self, samples: u64, out: &mut ChannelOutputs) -> bool {
        self.tally(out, |channel, out| channel.skipped(samples, out))
    }

    fn position_changed(&mut self, fix: Option<&PositionFix>) {
        self.channel.position_changed(fix);
    }

    fn captured_at(&mut self, time: SystemTime) {
        self.channel.captured_at(time);
    }

    fn lo_artifact_at(&mut self, offset_hz: Option<f64>) {
        self.channel.lo_artifact_at(offset_hz);
    }

    fn needs_gated_input(&self) -> bool {
        self.channel.needs_gated_input()
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        self.tally(out, |channel, out| channel.process(iq, out));
    }
}
